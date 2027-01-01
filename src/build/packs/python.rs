//! Python's pack.

use crate::model::roots::{RootMember, RootReach, RootSurface};
use crate::build::query_extract::*;
use crate::model::file_analysis::{
    ClassCall, ClassSpelling, ConstructionKey, ImportBinding, ImportPrefix, InstanceSlots, ImportReach, ImportRule, ListForm,
    MemberSpaces, NameSpellings,
};
use crate::build::walk_markers::MarkedDirs;
use crate::model::witnesses::StatedType;
use crate::model::file_analysis::CallableForm;
use std::path::Path;

/// What `object` gives every class, as far as making one needs: the rest of
/// it, and `object` as a class code names, come with the standard library
/// (`TODO(python-stdlib-roots)`).
const PYTHON_ROOT: RootSurface = RootSurface {
    class: None,
    keyword_members: &[],
    members: &[RootMember {
        name: "__init__",
        reach: RootReach::Both,
        params: &[],
        doc: "No class here declares an `__init__`, so this is `object`'s, which takes nothing.",
    }],
};

/// Python's subsumption rules: `bool <: int`.
const PYTHON_LATTICE: crate::model::file_analysis::LatticeRules =
    crate::model::file_analysis::LatticeRules::new(&[
        crate::model::file_analysis::Subsumption::BoolIntoNumeric,
        crate::model::file_analysis::Subsumption::StringIntoLetters,
    ]);

pub fn python_pack() -> LangPack {
    LangPack {
        id: "python",
        query_source: include_str!("../../../queries/python/skeleton.scm"),
        // `.` qualifies, and a class spelling names what the file's imports
        // and its own module say it does (`User` after `from pkg.models
        // import User`). An import is a statement that runs, so it binds
        // from where it is written; a leading `.` climbs from the file's
        // package. A module's top-level import is a member of that module,
        // so a package's `__init__` re-exports what it imports. Calling a
        // class constructs it, so the call is keyed by
        // the class and runs its `__init__`. One member namespace: the
        // nearest declaration of a name wins, whether it is a data member
        // or a member function. An instance holds its own attributes (the
        // slots `self.x = …` writes), read before its class's members.
        names: NameSpellings {
            namespace_sep: Some(std::borrow::Cow::Borrowed(".")),
            class_spelling: ClassSpelling::UseMap,
            imports: ImportRule {
                reach: ImportReach::FromImport,
                prefix: ImportPrefix::PackageRelative,
                binds: ImportBinding::ModuleMember,
            },
            class_call: ClassCall::Constructs,
            instance_slots: InstanceSlots::BeforeClass,
            called_object: Some(std::borrow::Cow::Borrowed("__call__")),
            ..NameSpellings::NONE
        },
        free_names: FreeNameLookup::Module,
        construction: ConstructionKey::Class,
        // One member namespace (see `names`).
        member_spaces: MemberSpaces::SHARED,
        family_reach: crate::model::file_analysis::FamilyReach::Descendants,
        // `import pkg.models` names the file, wherever its classes live.
        file_identity: FileIdentity::FileModule,
        root: PYTHON_ROOT,
        iteration_source: include_str!("../../../queries/python/iteration"),
        comments_source: include_str!("../../../queries/python/comments.scm"),
        paths_source: "",
        imports_source: "",
        // `bool` is a subclass of `int`.
        lattice: PYTHON_LATTICE,
        type_display: |tag| (tag == "Undef").then_some("None"),
        carrier_display: display_carrier,
        shape_name: |raw| raw.to_string(),
        // A lambda is named by what Python calls it.
        default_name: |kind, _| match kind {
            DefCap::Anon => Some("<lambda>".to_string()),
            _ => None,
        },
        literal_text: |_| None,
        annot_type: |text| annotation_type(text).map(WrittenType::Says),
        annot_enforcement: crate::model::witnesses::Enforcement::Advisory,
        doc: |_, _| Doc::default(),
        module_paths: |m| {
            let base = m.replace('.', "/");
            vec![format!("{base}.py"), format!("{base}/__init__.py")]
        },
        narrow_guard: |_| None,
        entrypoint_symbols: &[],
        brace_scoped_members: false,
        trigger_chars: &["."],
        recv_peel: &["parenthesized_expression"],
        simple_var_kinds: &["identifier"],
        skip_kinds: &["string", "string_content", "comment", "concatenated_string"],
        domain_compare_kinds: &[],
        domain_compare_ops: &[],
    }
}

/// An annotation's type. `A | B` and `Union[A, B]` are the join of their
/// arms, `Optional[A]` is `A | None`; a spelling with an arm this can't
/// read types nothing, rather than claiming the arms it can.
fn annotation_type(text: &str) -> Option<StatedType> {
    let t = text.trim();
    let arms: Vec<&str> = if let Some(inner) = subscript(t, "Optional") {
        vec![inner, "None"]
    } else if let Some(inner) = subscript(t, "Union") {
        split_top_level(inner, ',')
    } else {
        split_top_level(t, '|')
    };
    if arms.len() > 1 {
        let arms = arms.into_iter().map(|arm| if arm == "None" { Some(StatedType::null()) } else { annotation_type(arm) });
        // An annotation names no classes' relations, only the language's.
        return StatedType::any_of(arms, &PYTHON_LATTICE);
    }
    if let Some(t) = container_annotation(t) {
        return Some(t);
    }
    match t {
        "str" => Some(StatedType::string()),
        "int" | "float" => Some(StatedType::number()),
        // `None` is the null value's type: an arm of a union, no type alone.
        "None" => None,
        "list" => Some(StatedType::any_list()),
        "Callable" | "typing.Callable" => Some(StatedType::callable(None)),
        "dict" => Some(StatedType::any_map()),
        // A subscript or string annotation is no class spelling.
        t if t.chars().next().is_some_and(|c| c.is_uppercase())
            && t.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') =>
        {
            Some(StatedType::class(t))
        }
        _ => None,
    }
}

/// A subscripted container: `list[int]`, `dict[str, int]`,
/// `tuple[int, str]`, `tuple[int, ...]` (and their `typing.List` / `Dict`
/// / `Tuple` spellings). An element no annotation reads is a list or map
/// of anything.
fn container_annotation(t: &str) -> Option<StatedType> {
    let elem = |a: &str| annotation_type(a).unwrap_or_else(StatedType::unknown);
    let form = ListForm::Ref;
    if let Some(inner) = subscript(t, "list").or_else(|| subscript(t, "List")) {
        return Some(StatedType::list_of(elem(inner), form));
    }
    if let Some(inner) = subscript(t, "dict").or_else(|| subscript(t, "Dict")) {
        return match split_top_level(inner, ',').as_slice() {
            [k, v] => Some(StatedType::map_of(elem(k), elem(v), form)),
            _ => Some(StatedType::any_map()),
        };
    }
    if let Some(inner) = subscript(t, "tuple").or_else(|| subscript(t, "Tuple")) {
        return Some(match split_top_level(inner, ',').as_slice() {
            // `tuple[()]` is the empty tuple.
            ["()"] => StatedType::tuple_of(vec![], form),
            [one, "..."] => StatedType::list_of(elem(one), form),
            slots => StatedType::tuple_of(slots.iter().map(|a| elem(a)).collect(), form),
        });
    }
    // `Callable[[int], str]`; one of any parameters writes `...` for them.
    if let Some(inner) = subscript(t, "Callable") {
        let parts = split_top_level(inner, ',');
        let [takes, returns] = parts[..] else { return Some(StatedType::callable(None)) };
        let listed = takes.strip_prefix('[').and_then(|t| t.strip_suffix(']'));
        let each = listed.map(|t| split_top_level(t, ',')).unwrap_or_default();
        let takes = each.into_iter().filter(|a| !a.is_empty()).map(elem).collect();
        let returns = if returns == "None" { StatedType::null() } else { elem(returns) };
        return Some(StatedType::callable_type(takes, CallableForm { on: None, open: listed.is_none() }, returns));
    }
    // A qualifier on a binding's type is the type (`Final[int]`,
    // `Annotated[int, ...]`); a type that names a value or a class object
    // is none we model.
    for qualifier in ["Final", "ClassVar", "Annotated", "Required", "NotRequired", "ReadOnly"] {
        if let Some(inner) = subscript(t, qualifier) {
            return split_top_level(inner, ',').first().and_then(|a| annotation_type(a));
        }
    }
    if subscript(t, "Literal").or_else(|| subscript(t, "Type")).or_else(|| subscript(t, "type")).is_some() {
        return None;
    }
    // Any other subscript is a generic class over its arguments (`set[int]`,
    // `Iterator[str]`), which the iteration protocol reads.
    let (base, inner) = t.strip_suffix(']')?.split_once('[')?;
    let base = base.trim();
    let named = !base.is_empty() && base.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
    named.then(|| {
        let args = split_top_level(inner, ',').into_iter().map(elem).collect();
        StatedType::generic(base, args)
    })
}

/// `inner` of `name[inner]`, also spelled `typing.name[inner]`.
fn subscript<'a>(t: &'a str, name: &str) -> Option<&'a str> {
    let rest = t.strip_prefix("typing.").unwrap_or(t).strip_prefix(name)?;
    rest.trim_start().strip_prefix('[')?.strip_suffix(']')
}

/// `t` split on `sep` outside any brackets.
fn split_top_level(t: &str, sep: char) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    for (i, c) in t.char_indices() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(t[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(t[start..].trim());
    out
}

/// The file that makes its directory a package.
pub const PACKAGE_MARKER: &str = "__init__.py";
/// That file's stem: it names its package, not a module of its own.
const PACKAGE_STEM: &str = "__init__";

/// The module `path` is: its stem under the chain of package directories
/// above it (walk up while the directory is marked — holds `__init__.py`;
/// the first unmarked one is the import root), `__init__` naming its
/// package. A file whose own directory is no package (a namespace package,
/// a script dir) is named from the root instead, when it lies under one.
pub fn python_file_module(path: &Path, dirs: &MarkedDirs<'_>) -> Option<FileModule> {
    let stem = path.file_stem()?.to_str()?;
    let is_package = stem == PACKAGE_STEM;
    let mut segments: Vec<String> = Vec::new();
    if !is_package {
        segments.push(stem.to_string());
    }
    let mut dir = path.parent();
    let in_package = dir.is_some_and(|d| dirs.is_marked(d));
    if in_package {
        while let Some(d) = dir.filter(|d| dirs.is_marked(d)) {
            segments.push(d.file_name()?.to_str()?.to_string());
            dir = d.parent();
        }
    } else if let Some(rel) = path.parent().and_then(|d| dirs.root_relative(d)) {
        for c in rel.components().rev() {
            segments.push(c.as_os_str().to_str()?.to_string());
        }
    }
    segments.reverse();
    (!segments.is_empty()).then_some(FileModule { segments, is_package })
}

/// Python writes a list as `list[int]`, a tuple as `tuple[int, str]` and a
/// map as `dict[str, int]`; a keyed shape has no spelling of its own.
fn display_carrier(kind: crate::model::conventions::CarrierKind) -> Option<crate::model::conventions::CarrierSpelling> {
    use crate::model::conventions::{CarrierKind, CarrierSpelling};
    match kind {
        CarrierKind::List => Some(CarrierSpelling::new("list[", "]")),
        CarrierKind::Tuple => Some(CarrierSpelling::new("tuple[", "]")),
        CarrierKind::Map => Some(CarrierSpelling::keyed("dict[", "]")),
        CarrierKind::Shape => None,
    }
}
