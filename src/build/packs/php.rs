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

/// A type as PHP writes it (`int`, `?Foo`, `(A&B)|null`, `static|false`),
/// read whole or not at all: one it can't read types nothing.
fn declared_type(text: &str) -> Option<WrittenType> {
    let mut spelling = Spelling { rest: text.trim_start() };
    let read = spelling.union();
    spelling.rest.is_empty().then_some(read).flatten()
}

/// What is left of a type's spelling, read from its start. A reader
/// moves past what it reads even where the part means nothing to us, so what
/// follows is still read as what it is.
struct Spelling<'s> {
    rest: &'s str,
}

impl<'s> Spelling<'s> {
    fn eat(&mut self, token: char) -> bool {
        let Some(rest) = self.rest.strip_prefix(token) else { return false };
        self.rest = rest.trim_start();
        true
    }

    fn word(&mut self) -> &'s str {
        let end = self.rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\\')).unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest.trim_start();
        word
    }

    /// `A|B`.
    fn union(&mut self) -> Option<WrittenType> {
        let mut arms = vec![self.intersection()];
        while self.eat('|') {
            arms.push(self.intersection());
        }
        WrittenType::any_of(arms, &PHP_LATTICE)
    }

    /// `A&B`, which an object is all of.
    fn intersection(&mut self) -> Option<WrittenType> {
        let mut parts = vec![self.single()];
        while self.eat('&') {
            parts.push(self.single());
        }
        match parts.len() {
            1 => parts.remove(0),
            _ => WrittenType::all_of(parts, &PHP_LATTICE),
        }
    }

    /// `?T`, `(T)` or a name.
    fn single(&mut self) -> Option<WrittenType> {
        if self.eat('?') {
            let null = WrittenType::Says(StatedType::null());
            return WrittenType::any_of(vec![self.single(), Some(null)], &PHP_LATTICE);
        }
        if self.eat('(') {
            let inner = self.union();
            return self.eat(')').then_some(inner).flatten();
        }
        named_type(self.word())
    }
}

/// The type one name spells. A class spelling resolves through the use-map
/// at its site.
fn named_type(name: &str) -> Option<WrittenType> {
    let says = match name.to_ascii_lowercase().as_str() {
        "self" => return Some(WrittenType::Relative(RelativeClass::Enclosing)),
        "static" => return Some(WrittenType::Relative(RelativeClass::Called)),
        "parent" => return Some(WrittenType::Relative(RelativeClass::Super)),
        "int" | "float" => StatedType::number(),
        "string" => StatedType::string(),
        "bool" | "true" | "false" => StatedType::boolean(),
        "null" => StatedType::null(),
        // A callable's body is not in its type.
        "callable" => StatedType::callable(None),
        // An array is a map (a list is one under `ListIntoMap`), and so is
        // what an `iterable` is read as.
        "array" | "iterable" => StatedType::any_map(),
        "" | "object" | "mixed" | "void" | "never" => return None,
        _ => StatedType::class(name),
    };
    Some(WrittenType::Says(says))
}
