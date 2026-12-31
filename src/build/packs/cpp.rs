//! C/C++'s pack.

use crate::build::query_extract::*;
use crate::model::file_analysis::{ClassCall, MemberSpaces, NameSpellings};
use crate::model::witnesses::StatedType;

/// C++'s scope-resolution separator, as the pack declares it.
const CPP_SEP: &str = "::";

pub fn cpp_pack() -> LangPack {
    LangPack {
        id: "cpp",
        query_source: include_str!("../../../queries/cpp/skeleton.scm"),
        // One member namespace: the nearest declaration of a name wins,
        // whether it is a data member or a member function. Calling a class
        // constructs it (a functional cast, `Foo(x)`).
        names: NameSpellings {
            class_call: ClassCall::Constructs,
            // TODO(construction-navigation): `Foo(x)` reaches no
            // constructor yet, so a constructor's references do not list it.
            ..NameSpellings::with_separator(CPP_SEP)
        },
        free_names: FreeNameLookup::Global,
        construction: crate::model::file_analysis::ConstructionKey::Constructor,
        // One member namespace (see `names`).
        member_spaces: MemberSpaces::SHARED,
        // A derived class reaches its bases' protected members, a base
        // never a derived class's.
        family_reach: crate::model::file_analysis::FamilyReach::Descendants,
        // A translation unit is reached by `#include`, never by a module
        // path; its classes are what a name finds.
        file_identity: FileIdentity::Classes,
        // C++ gives each class its own constructors and inherits none, so
        // nothing answers after the whole walk.
        root: crate::model::roots::RootSurface::NONE,
        iteration_source: include_str!("../../../queries/cpp/iteration"),
        comments_source: include_str!("../../../queries/cpp/comments.scm"),
        paths_source: "",
        imports_source: "",
        // `bool` promotes to `int`.
        lattice: crate::model::file_analysis::LatticeRules::new(&[crate::model::file_analysis::Subsumption::BoolIntoNumeric]),
        type_display: |tag| (tag == "Undef").then_some("std::nullptr_t"),
        carrier_display: crate::model::conventions::engine_carriers,
        // Template spellings get ONE canonical whitespace form so a
        // specialization's identity (`formatter<int, char>`) matches
        // however the source wrapped it. Identity for every non-template
        // name (no whitespace, no comma → unchanged).
        shape_name: |raw| canonical_template_spelling(raw),
        // an anonymous inline union has no name token of its own; the
        // synthetic container is outline structure, not an addressable
        // member (the "anonymous" attribute keeps it out of completion).
        default_name: |kind, _| match kind {
            DefCap::UnionField => Some("(union)".to_string()),
            _ => None,
        },
        // C++ declared types ARE the witness source. Primitives → the
        // value lattice; `auto`/`void` defer (None → edge carries);
        // anything else identifier-shaped is a class instance.
        // TODO(cpp-char-pointer-string): the text is the pointee, so a
        // `char *s` is bounded by `Numeric` and a string written to it reads
        // as a number (docs/adr/declared-bounds.md).
        literal_text: |_| None,
        annot_type: |text| {
            let says = match text.trim() {
                "int" | "long" | "short" | "unsigned" | "size_t" | "int32_t" | "int64_t"
                | "uint32_t" | "uint64_t" | "double" | "float" | "char" => Some(StatedType::number()),
                "bool" => Some(StatedType::boolean()),
                "std::string" | "string" | "std::string_view" => Some(StatedType::string()),
                "auto" | "void" => None,
                t => {
                    // Elaborated type specifier `struct op` / `union u` /
                    // `enum e` — the dominant C spelling (`struct op* o`).
                    // The tag names the type; strip the keyword so it resolves
                    // the same as the bare/typedef'd name.
                    let tag = t
                        .strip_prefix("struct ")
                        .or_else(|| t.strip_prefix("union "))
                        .or_else(|| t.strip_prefix("enum "))
                        .unwrap_or(t)
                        .trim();
                    // A template spelling (`Box<Widget>`, `vector<int>`)
                    // peels into the Instance flavor: dispatch keys the
                    // BASE so members resolve through the plain-class
                    // machinery; the args ride along for substitution.
                    let typeish = !tag.is_empty()
                        && !tag.contains(' ')
                        && tag.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_');
                    // Strip the namespace qualifier — classes/members are
                    // keyed by the unqualified name (@context.class), so
                    // `geo::Circle` must type as `Circle` to resolve.
                    StatedType::template_spelling(tag)
                        .or_else(|| typeish.then(|| StatedType::class(tag.rsplit(CPP_SEP).next().unwrap_or(tag))))
                }
            };
            says.map(WrittenType::Says)
        },
        annot_enforcement: crate::model::witnesses::Enforcement::Converted,
        doc: |_, _| Doc::default(),
        // #include "a/b.h" / <vector>: strip the delimiters; a quoted
        // path is workspace-relative verbatim, a system header resolves
        // through include dirs (library_roots, later). Tier 1: identity.
        module_paths: |m| {
            let p = m.trim_matches(|c: char| c == '"' || c == '<' || c == '>');
            vec![p.to_string()]
        },
        // An engaged `std::optional<T>` holds a T. A stand-in: the optional is a
        // class whose `->`/`*` reach the T and `.` its own members.
        // TODO(cpp-wrapper-deref): /mnt/project-files/design/php-rollout/cpp-wrapper-deref-brief.md
        narrow_guard: |declared| optional_inner(declared).map(StatedType::class),
        entrypoint_symbols: &["main"],
        brace_scoped_members: true,
        trigger_chars: &[".", ">", ":"],
        // `field_identifier` only ever names a struct/class member (the
        // grammar's own distinction from a plain `identifier` local), so
        // `Field` matches the plain (non-pointer) field pattern above.
        // Shared with the member-block synth lane (rule #10).
        recv_peel: &["parenthesized_expression", "pointer_expression"],
        simple_var_kinds: &["identifier"],
        skip_kinds: &["string_literal", "char_literal", "raw_string_literal", "comment"],
        domain_compare_kinds: &["binary_expression"],
        domain_compare_ops: &["==", "!="],
    }
}

/// Peel `T` out of a `std::optional<T>` declared-type text, unqualified
/// (matching how `annot_type` keys classes by their last `::` segment). `None`
/// when the text isn't an optional — the type-side gate that keeps the
/// token-less `if (opt)` narrowing from firing on non-optional subjects.
fn optional_inner(ty: &str) -> Option<String> {
    let inner = ty
        .trim()
        .strip_prefix("std::optional<")
        .or_else(|| ty.trim().strip_prefix("optional<"))?
        .strip_suffix('>')?
        .trim();
    let leaf = inner.rsplit(CPP_SEP).next().unwrap_or(inner).trim();
    (!leaf.is_empty()
        && !leaf.contains(' ')
        && leaf.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_'))
    .then(|| leaf.to_string())
}
