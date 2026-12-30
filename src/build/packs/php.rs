//! PHP's pack.

use crate::build::query_extract::*;
use crate::model::file_analysis::{ClassCall, ClassSpelling, ConstructionKey, LatticeRules, MemberSpaces, Subsumption, NameSpellings, NamespaceId, SpaceSet};
use crate::model::witnesses::StatedType;
use std::borrow::Cow;

/// PHP's subsumption rules: a list is a map (one `array`). `bool` is not
/// an `int`, so `bool|int` is a union a signature spells.
const PHP_LATTICE: LatticeRules = LatticeRules::new(&[Subsumption::ListIntoMap, Subsumption::StringIntoLetters]);

pub fn php_pack() -> LangPack {
    LangPack {
        id: "php",
        query_source: include_str!("../../../queries/php/skeleton.scm"),
        // `\` qualifies, `$` leads every variable, and a written class
        // spelling names the class the file's `use` rows and namespace say
        // it does (`Collection` after `use A\B\Collection;`). `Foo()` calls
        // a function even where a class `Foo` is in scope: construction is
        // `new Foo`.
        names: NameSpellings {
            namespace_sep: Some(std::borrow::Cow::Borrowed("\\")),
            sigils: std::borrow::Cow::Borrowed(&['$']),
            class_spelling: ClassSpelling::UseMap,
            class_call: ClassCall::FunctionCall,
            ..NameSpellings::NONE
        },
        // A bare call or constant names the one its namespace declares,
        // else the global one.
        free_names: FreeNameLookup::NamespaceThenGlobal,
        construction: ConstructionKey::Class,
        // Methods, properties, static properties and constants are four
        // namespaces: `X()`, `$obj->X`, `Foo::$X` and `Foo::X` never answer
        // one another (`PhpSpace`).
        member_spaces: PhpSpace::SPACES,
        // Protected reaches the declaring class's ancestors as well as its
        // descendants.
        family_reach: crate::model::file_analysis::FamilyReach::Lineage,
        // Composer's autoloader loads a file for the class it declares; a
        // namespace, function or constant lives inside one.
        file_identity: FileIdentity::Classes,
        iteration_source: include_str!("../../../queries/php/iteration"),
        comments_source: include_str!("../../../queries/php/comments.scm"),
        paths_source: include_str!("../../../queries/php/paths.scm"),
        lattice: PHP_LATTICE,
        type_display: display_type,
        carrier_display: display_carrier,
        shape_name: |raw| raw.to_string(),
        // An anonymous class is one class per place it is written: PHP
        // names it `class@anonymous` and where it stands; a closure is
        // `{closure}`.
        default_name: |kind, at| match kind {
            DefCap::Class => Some(format!("class@anonymous:{}:{}", at.row + 1, at.column + 1)),
            DefCap::Anon => Some("{closure}".to_string()),
            _ => None,
        },
        annot_type: declared_type,
        annot_enforcement: crate::model::witnesses::Enforcement::Checked,
        doc_text: docblock_description,
        // Where a namespace lives is composer's autoload map, not a rule
        // over the name.
        module_paths: |_| Vec::new(),
        narrow_guard: |_| None,
        entrypoint_symbols: &[],
        brace_scoped_members: true,
        // `->` and `?->` end on `>`, `::` on `:`, and a variable and a
        // static property (`Foo::$x`) start with `$`.
        trigger_chars: &[">", ":", "$"],
        recv_peel: &[],
        simple_var_kinds: &[],
        skip_kinds: &[],
        domain_compare_kinds: &[],
        domain_compare_ops: &[],
    }
}

/// PHP's member namespaces, closed here; the model sees only their ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PhpSpace {
    /// First: calls land here untagged (`NamespaceId::CALLABLES`).
    Method,
    Property,
    StaticProperty,
    Constant,
}

impl PhpSpace {
    const SPACES: MemberSpaces = MemberSpaces {
        names: Cow::Borrowed(&[
            Cow::Borrowed("method"),
            Cow::Borrowed("property"),
            Cow::Borrowed("static_property"),
            Cow::Borrowed("constant"),
        ]),
        values: NamespaceId(PhpSpace::Property as u8),
        fixed: SpaceSet(1 << PhpSpace::Constant as u8),
    };
}

impl TryFrom<NamespaceId> for PhpSpace {
    type Error = NamespaceId;
    fn try_from(id: NamespaceId) -> Result<Self, NamespaceId> {
        [PhpSpace::Method, PhpSpace::Property, PhpSpace::StaticProperty, PhpSpace::Constant]
            .into_iter()
            .find(|s| *s as u8 == id.0)
            .ok_or(id)
    }
}

/// PHP's word for an engine type tag: the keyword a declaration would read
/// (`declared_type` read backwards). `int` and `float` share the engine's
/// `Numeric`, so it reads as both.
fn display_type(tag: &str) -> Option<&'static str> {
    match tag {
        "Numeric" => Some("int|float"),
        "String" => Some("string"),
        "Bool" => Some("bool"),
        "HashRef" | "ArrayRef" => Some("array"),
        "CodeRef" => Some("callable"),
        "Undef" => Some("null"),
        _ => None,
    }
}

/// PHP writes a list as `list<int>`, a tuple and a shape as `array{…}`, a
/// map as `array<string, int>`.
fn display_carrier(kind: crate::model::conventions::CarrierKind) -> Option<crate::model::conventions::CarrierSpelling> {
    use crate::model::conventions::{CarrierKind, CarrierSpelling};
    Some(match kind {
        CarrierKind::List => CarrierSpelling::new("list<", ">"),
        CarrierKind::Tuple | CarrierKind::Shape => CarrierSpelling::new("array{", "}"),
        CarrierKind::Map => CarrierSpelling::keyed("array<", ">"),
    })
}

/// A docblock's description: the text before its first tag, the `/** */`
/// frame and each line's leading `*` stripped. A block of tags alone
/// (`/** @var int */`) describes nothing.
fn docblock_description(comment: &str) -> Option<String> {
    let body = comment.strip_prefix("/**")?;
    let body = body.strip_suffix("*/").unwrap_or(body);
    let lines: Vec<&str> = body
        .lines()
        .map(|l| {
            let l = l.trim();
            l.strip_prefix('*').map_or(l, |rest| rest.strip_prefix(' ').unwrap_or(rest)).trim_end()
        })
        .take_while(|l| !l.starts_with('@'))
        .collect();
    let text = lines.join("\n");
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// A declared type as written (`int`, `?Foo`, `\App\User`, `int|string`).
/// A union is the join of its arms and `?T` is `T|null`; a spelling with
/// an arm this can't read (`object`, `static&T`) types nothing, rather
/// than claiming the arms it can. A lone `self`, `static` or `parent` is
/// marked `@type.enclosing` / `@type.called` / `@type.super` and never
/// reaches here; inside a union it is an arm this can't read. A class
/// spelling resolves through the use-map at its site.
fn declared_type(text: &str) -> Option<StatedType> {
    let t = text.trim();
    let alternatives: Vec<&str> = match t.strip_prefix('?') {
        Some(inner) => vec![inner.trim(), "null"],
        None => t.split('|').map(str::trim).collect(),
    };
    StatedType::any_of(alternatives.into_iter().map(arm_type), &PHP_LATTICE)
}

/// One arm of a declared type: a name, or several joined by `&`
/// (`A&B`, in parentheses inside a union), which an object is all of.
fn arm_type(arm: &str) -> Option<StatedType> {
    let group = arm.strip_prefix('(').and_then(|a| a.strip_suffix(')')).unwrap_or(arm);
    if group.contains('&') {
        return StatedType::all_of(group.split('&').map(|a| named_type(a.trim())), &PHP_LATTICE);
    }
    named_type(arm)
}

/// The type one name spells.
fn named_type(arm: &str) -> Option<StatedType> {
    match arm.to_ascii_lowercase().as_str() {
        "int" | "float" => Some(StatedType::number()),
        "string" => Some(StatedType::string()),
        "bool" | "true" | "false" => Some(StatedType::boolean()),
        "null" => Some(StatedType::null()),
        // A callable's body is not in its type.
        "callable" => Some(StatedType::callable(None)),
        // An array is a map (a list is one under `ListIntoMap`), and so is
        // what an `iterable` is read as.
        "array" | "iterable" => Some(StatedType::any_map()),
        "object" | "mixed" | "void" | "never" | "self" | "static" | "parent" => None,
        // A class spelling is a name, possibly qualified.
        _ if !arm.is_empty() && arm.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '\\') => {
            Some(StatedType::class(arm))
        }
        _ => None,
    }
}
