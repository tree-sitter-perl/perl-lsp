//! PHP's pack.

mod doc;
mod spelling;
pub use spelling::php_string;

use crate::model::roots::{RootMember, RootReach, RootSurface};
use crate::build::query_extract::*;
use crate::model::file_analysis::{ClassCall, ClassSpelling, ConstructionKey, LatticeRules, MemberSpaces, Subsumption, NameSpellings, NamespaceId, SpaceSet};
use std::borrow::Cow;

/// `new C(…)` works where no class of C's line declares `__construct`; a
/// call of `__construct` by name does not.
const PHP_ROOT: RootSurface = RootSurface {
    class: None,
    keyword_members: &[],
    members: &[RootMember {
        name: "__construct",
        reach: RootReach::Construction,
        params: &[],
        doc: "No class here declares a constructor, so this one takes nothing.",
    }],
};

/// PHP's subsumption rules: a list is a map (one `array`). `bool` is not
/// an `int`, so `bool|int` is a union a signature spells.
const PHP_LATTICE: LatticeRules = LatticeRules::new(&[Subsumption::ListIntoMap, Subsumption::StringIntoLetters, Subsumption::OneParent]);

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
            called_object: Some(std::borrow::Cow::Borrowed("__invoke")),
            called_missing: std::borrow::Cow::Borrowed(&[
                std::borrow::Cow::Borrowed("__call"),
                std::borrow::Cow::Borrowed("__callStatic"),
            ]),
            calls_ignore_case: true,
            called_name: Some(std::borrow::Cow::Borrowed("::")),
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
        root: PHP_ROOT,
        iteration_source: include_str!("../../../queries/php/iteration"),
        comments_source: include_str!("../../../queries/php/comments.scm"),
        paths_source: include_str!("../../../queries/php/paths.scm"),
        imports_source: include_str!("../../../queries/php/imports.scm"),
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
        literal_text: spelling::php_string,
        annot_type: spelling::declared,
        annot_enforcement: crate::model::witnesses::Enforcement::Checked,
        doc: doc::docblock,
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
