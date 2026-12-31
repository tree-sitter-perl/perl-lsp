//! Perl-convention name predicates.
//!
//! Each convention the analyzer leans on is asked through ONE predicate here
//! instead of being re-spelled as a string match at every consumer (rule #10:
//! the value answers the question). When a convention grows — a plugin
//! declaring extra invocant names, configurable constructor verbs — the
//! change lands here once and every consumer inherits it.
//!
//! Pure `&str` predicates only: no tree-sitter, so `file_analysis.rs` (which
//! must stay tree-free) can use them. Node-level semantics live in `cst.rs`.
//!
//! Perl's name spellings — the `::` separator and the `$`/`@`/`%` sigils —
//! are declared here once (`PERL_SPELLINGS`) exactly as a pack declares
//! its own, and the key functions below take the spellings of the language
//! whose name they handle: nothing in the model assumes a separator or a
//! sigil (CLAUDE.md rule #12).

use super::roots::{RootMember, RootReach, RootSurface};
use crate::model::file_analysis::{ClassSpelling, ConstructionKey, FamilyReach, LatticeRules, MemberSpaces, NameSpellings, Subsumption};

/// Perl's namespace separator. Source-side Perl code (the builder, the CST
/// view, the cursor detector) spells it through this; a consumer that serves
/// every language asks the analysis's `NameSpellings` instead.
pub const PERL_SEP: &str = "::";

/// Whether a class name is `namespace` or a name in it: `DBIx::Class::Core`
/// is in `DBIx::Class`, `DBIx::Classy` is not.
pub fn in_namespace(name: &str, namespace: &str) -> bool {
    name.strip_prefix(namespace).is_some_and(|rest| rest.is_empty() || rest.starts_with(PERL_SEP))
}

/// The package code runs in before any `package` statement.
pub const PERL_ROOT_PACKAGE: &str = "main";
/// The namespace Perl gives its own functions (`CORE::push`): what a call of
/// one is bound to, so no sub of the name is mistaken for its callee.
pub const PERL_CORE: &str = "CORE";

/// The sub `use Module LIST` calls, found up `Module`'s MRO.
pub const IMPORT_SUB: &str = "import";

/// `Exporter`'s own ways to export into a package an `import` picks: the sub
/// takes the module whose lists to read, the method reads its invocant's.
pub const EXPORTER_EXPORT: &str = "Exporter::export";
pub const EXPORT_TO_LEVEL: &str = "export_to_level";

/// The pragma a class overloads its operators with.
pub const OVERLOAD: &str = "overload";

/// The key of a `use overload` line that names no operator: what Perl does
/// where the class has no overload.
pub const OVERLOAD_FALLBACK: &str = "fallback";

/// The key of the overload that runs for any operator a class has none for.
pub const NOMETHOD: &str = "nomethod";

/// The key of unary minus, which `-` between two operands is not.
pub const NEGATION: &str = "neg";

/// The key `use overload` files the named operator `name` under, `None` for
/// a builtin no class can overload.
pub fn overloaded_builtin(name: &str) -> Option<&'static str> {
    const KEYS: &[&str] = &["abs", "atan2", "cos", "exp", "int", "log", "sin", "sqrt"];
    KEYS.iter().copied().find(|k| *k == name)
}

/// What an operator gives where a class has one of its overloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverloadGives {
    /// What the overload returns.
    Returned,
    /// The object, which the overload changed: its return is thrown away.
    Object,
    /// The object or what the overload returns, by how the object compares
    /// with zero.
    Either,
    /// The operator's own value, over what the overload makes of the object.
    Plain,
}

/// One overload an operator looks for: the method `use overload` declares,
/// what the operator gives by it, and the methods one of which the class
/// must have as well (none asked where empty).
#[derive(Debug, Clone, Copy)]
pub struct OverloadStep<'a> {
    key: &'a str,
    pub gives: OverloadGives,
    beside: &'static [&'static str],
}

impl OverloadStep<'_> {
    pub fn method(&self) -> String {
        overload_method(self.key)
    }

    pub fn beside(&self) -> impl Iterator<Item = String> + '_ {
        self.beside.iter().map(|key| overload_method(key))
    }

    /// Whether it runs with a number Perl puts beside the one operand of
    /// `op` (`-$n` as `0 - $n`, `$n++` as `$n + 1`).
    pub fn passes_number(&self, op: &str) -> bool {
        matches!(self.key, "+" | "-") && matches!(op, "++" | "--" | "abs" | NEGATION)
    }

    pub fn is_nomethod(&self) -> bool {
        self.key == NOMETHOD
    }
}

/// The overloads the operator `op` looks for on the operand `asked` of, in
/// the order Perl tries them (`perldoc overload`, "Magic Autogeneration"):
/// `-=` runs the left operand's `-=`, else its `-`, and the right operand's
/// `-` alone.
pub fn overload_steps(op: &str, asked: crate::model::witnesses::OverloadAsk) -> Vec<OverloadStep<'_>> {
    use crate::model::witnesses::OverloadAsk;
    use OverloadGives::{Either, Object, Plain, Returned};
    const CONVERSIONS: &[&str] = &["bool", "\"\"", "0+"];
    let step = |key, gives| OverloadStep { key, gives, beside: &[] };
    let plainly = |keys: &'static [&'static str]| keys.iter().map(move |key| step(*key, Plain));
    let mut steps = Vec::new();
    let mut otherwise = Returned;
    match op {
        "++" | "--" => {
            let (assign, plain) = if op == "++" { ("+=", "+") } else { ("-=", "-") };
            steps.extend([step(op, Object), step(assign, Object), step(plain, Returned)]);
            otherwise = Object;
        }
        NEGATION => steps.extend([step(op, Returned), step("-", Returned)]),
        "abs" => {
            steps.push(step(op, Returned));
            steps.extend([NEGATION, "-"].map(|key| OverloadStep { key, gives: Either, beside: &["<", "<=>"] }));
        }
        "!" => {
            steps.push(step(op, Returned));
            steps.extend(plainly(CONVERSIONS));
        }
        "<" | "<=" | ">" | ">=" | "==" | "!=" => steps.extend([step(op, Returned), step("<=>", Plain)]),
        "lt" | "le" | "gt" | "ge" | "eq" | "ne" => steps.extend([step(op, Returned), step("cmp", Plain)]),
        "<=>" => steps.push(step(op, Returned)),
        _ => {
            let assigned = op.strip_suffix('=');
            if assigned.is_none() || asked == OverloadAsk::Left {
                steps.push(step(op, Returned));
            }
            steps.extend(assigned.map(|op| step(op, Returned)));
            if matches!(op, "." | ".=" | "int") {
                steps.extend(plainly(CONVERSIONS));
            }
        }
    }
    if asked != OverloadAsk::BeforeNomethod && op != "int" {
        steps.push(step(NOMETHOD, otherwise));
    }
    steps
}

/// The method `use overload` declares for the key `op`: Perl keeps an
/// overload as a method named `(` and the operator, a name no program can
/// spell in a call.
pub fn overload_method(op: &str) -> String {
    format!("({op}")
}

/// How a call writes a named argument after its key: Perl's fat comma.
pub const NAMED_ARG_WRITTEN: &str = " => ";

/// Perl's name spellings: `::` qualifies, `$` / `@` / `%` lead variables.
pub const PERL_SPELLINGS: NameSpellings = NameSpellings {
    namespace_sep: Some(std::borrow::Cow::Borrowed(PERL_SEP)),
    sigils: std::borrow::Cow::Borrowed(&['$', '@', '%']),
    class_spelling: ClassSpelling::Identity,
    root_package: Some(std::borrow::Cow::Borrowed(PERL_ROOT_PACKAGE)),
    imports: NameSpellings::NONE.imports,
    // `Foo()` calls a sub; construction is `Foo->new`.
    class_call: crate::model::file_analysis::ClassCall::FunctionCall,
    // A package is both the namespace and the class its code belongs to.
    enclosing_class: crate::model::file_analysis::EnclosingClass::NamespaceInForce,
    // `$obj->{key}` reaches a slot; `$obj->key` never does.
    instance_slots: crate::model::file_analysis::InstanceSlots::Apart,
    // A method's receiver is `$_[0]`, whatever the sub names it.
    receiver: crate::model::file_analysis::ReceiverParam::First,
    // `use overload '&{}'` names the sub, class by class.
    called_object: None,
    called_missing: std::borrow::Cow::Borrowed(&[std::borrow::Cow::Borrowed("AUTOLOAD")]),
    calls_ignore_case: false,
    // `&$name` runs the sub a string names only without `strict 'refs'`.
    called_name: None,
};

/// Perl's language id: the native builder's, and `FileAnalysis::language`'s
/// default for blobs that predate the field.
pub const PERL_LANGUAGE: &str = "perl";

/// What every file of one language shares, asked of the language by its id
/// (`conventions_of`): no file carries it and no consumer branches on which
/// language it serves (rules #10, #14).
pub struct LanguageConventions {
    /// Which cross-family types the language's joins fold into one another
    /// (`docs/adr/union-types.md`).
    pub lattice: LatticeRules,
    /// Whether the runtime owns a variable of this (sigil-led) name.
    special_variable: fn(&str) -> bool,
    /// The variables the runtime defines, sigil-led, as source spells them:
    /// what a bare sigil completes to besides the file's own.
    runtime_variables: crate::model::builtins::RuntimeVariables,
    /// What the runtime keeps in a variable of its own, by its sigil-led
    /// name.
    pub variable_holds: fn(&str) -> Option<crate::model::builtins::Holds>,
    /// The functions the runtime defines under a namespace no file declares,
    /// by the namespace's name: what a qualified path into it completes to.
    runtime_functions: fn(&str) -> Vec<&'static str>,
    /// The words that fill a position only the runtime's own closed
    /// vocabulary does.
    runtime_words: fn(&RuntimeVocabulary) -> &'static [&'static str],
    /// Whether a bare call of this name runs the runtime's own function even
    /// where its package declares one of that name.
    runs_over_a_sub: fn(&str) -> bool,
    /// The slots whose words name classes.
    class_slots: &'static [ClassSlot],
    /// The language's own word for an engine type tag (`Bool` → php
    /// `bool`); `None` keeps the engine's.
    type_display: fn(&str) -> Option<&'static str>,
    /// How the language writes a list or a keyed shape on a human surface
    /// (`list<int>`, `tuple[int, str]`); `None` keeps the engine's.
    carrier_display: fn(CarrierKind) -> Option<CarrierSpelling>,
    /// How a human surface writes a reference back to a recursion's shape
    /// by what it is the value of (`tail: $n`, `kids: Sequence<tree()>`).
    back_reference: fn(&crate::model::file_analysis::RecName) -> String,
    /// What a construction's reference to its constructor is keyed by.
    pub construction: ConstructionKey,
    /// The namespaces its classes hold their members in
    /// (`docs/adr/member-kinds.md`).
    pub member_spaces: crate::model::file_analysis::MemberSpaces,
    /// Where an unqualified, unimported function or constant spelling
    /// finds its name.
    pub free_names: FreeNameLookup,
    /// Which classes a protected member reaches beyond its own.
    pub family_reach: FamilyReach,
    /// What a file is loaded as: the names an import path completes to.
    pub file_identity: FileIdentity,
    /// What one pass of a loop over a class value binds.
    pub iteration: IterationProtocol,
    /// What every class has without anyone declaring it.
    pub root: RootSurface,
}

/// A closed set of words the runtime reads somewhere a name cannot stand, so
/// that no declaration spells them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeVocabulary {
    /// What the pragma named takes in its import list (`use feature 'say'`).
    PragmaWords(String),
    /// The versions of the language a file can ask for (`use v5.36`).
    Versions,
    /// What starts a paragraph of the language's documentation (`=head1`).
    DocCommands,
}

/// An import list whose words name classes the package inherits from, by where
/// it is written and never by how a word in it looks. The one declaration the
/// build makes its references and parent edges from, and the cursor its slot.
#[derive(Debug, PartialEq, Eq)]
pub struct ClassSlot {
    /// The module whose import list it is.
    pub import_of: &'static str,
    /// The first word after which the module loads no file, so that a class may
    /// be a package some file at hand declares. `None` where the module finds
    /// such a package by itself.
    pub loads_nothing: Option<&'static str>,
}

impl ClassSlot {
    /// Whether `word` of the list names a class: a flag (`-norequire`) is none.
    pub fn names_class(&self, word: &str) -> bool {
        !word.starts_with('-')
    }

    /// Whether a class of a list that starts with `first` may be a package no
    /// file is loaded for.
    pub fn finds_declared(&self, first: Option<&str>) -> bool {
        self.loads_nothing.is_none_or(|flag| first == Some(flag))
    }
}

/// What one pass of a loop over a class value binds, read from the
/// language's iteration document (`queries/<lang>/iteration`): the methods
/// that lead from the collection to an element (`__iter__` then `__next__`,
/// `begin` then `operator*`), and the classes with no source to chase whose
/// type arguments say it (`set[T]`, `Traversable<K, V>`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IterationProtocol {
    /// Each a chain of methods: each is called on the previous one's
    /// return, and the last returns the element.
    pub through: Vec<Vec<String>>,
    /// Classes iterated by their type arguments.
    pub classes: Vec<IteratedClass>,
    /// A loop over nothing proves its body never runs. It does where every
    /// call that may write what it is handed is recorded as an escape
    /// (Perl). A pack's extractor cannot see that a callee takes its
    /// argument by reference (`preg_match_all($re, $s, $found)`), so an
    /// empty value there says only that nothing in sight fills it.
    pub empty_is_proof: bool,
}

/// A class whose type argument `element` is what a pass binds, and `key`
/// (where it has one) what a keyed pass binds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IteratedClass {
    pub class: String,
    pub element: usize,
    pub key: Option<usize>,
}

impl IterationProtocol {
    /// A language that iterates no class by a protocol.
    pub const NONE: IterationProtocol = IterationProtocol { through: Vec::new(), classes: Vec::new(), empty_is_proof: false };

    /// Read an iteration document: `#` comments, `through m1 m2 …` lines
    /// and `class Name element=N [key=M]` lines. A line it cannot read is
    /// an error naming it, so a bundled document is checked by its test.
    pub fn parse(doc: &str) -> Result<IterationProtocol, String> {
        let mut out = IterationProtocol::default();
        for (n, line) in doc.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            let mut words = line.split_whitespace();
            match words.next() {
                None => {}
                Some("through") => {
                    let chain: Vec<String> = words.map(str::to_string).collect();
                    if chain.is_empty() {
                        return Err(format!("line {}: `through` names no method", n + 1));
                    }
                    out.through.push(chain);
                }
                Some("class") => {
                    let class = words.next().ok_or_else(|| format!("line {}: `class` names no class", n + 1))?;
                    let (mut element, mut key) = (None, None);
                    for w in words {
                        let arg = |v: &str| v.parse::<usize>().map_err(|_| format!("line {}: `{w}` is no argument index", n + 1));
                        match w.split_once('=') {
                            Some(("element", v)) => element = Some(arg(v)?),
                            Some(("key", v)) => key = Some(arg(v)?),
                            _ => return Err(format!("line {}: `{w}` is neither `element=N` nor `key=N`", n + 1)),
                        }
                    }
                    let element = element.ok_or_else(|| format!("line {}: `{class}` states no `element=N`", n + 1))?;
                    out.classes.push(IteratedClass { class: class.to_string(), element, key });
                }
                Some(other) => return Err(format!("line {}: `{other}` is neither `through` nor `class`", n + 1)),
            }
        }
        Ok(out)
    }

    /// The class `class` (an identity) iterated by its type arguments, if
    /// the document names it.
    pub fn class(&self, class: &str) -> Option<&IteratedClass> {
        self.classes.iter().find(|c| c.class == class)
    }
}

/// What one of a language's files is loaded as — its identities, the names
/// an import path or `use` line names it by — as opposed to the members it
/// declares, which are reached through it. Each variant names the fact the
/// identity is already minted as, so registration reads that fact and the
/// dependency map spells the same names for an installed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileIdentity {
    /// Every package or class it declares: `require` loads a file by the
    /// package it is named for, and one file may declare several.
    Packages,
    /// Every class it declares: an autoloader loads a file for a class, and
    /// a namespace or a function only lives inside one.
    Classes,
    /// The module its place on disk names (`PackFacts::file_module`).
    // Python's, and its pack is feature-gated.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    FileModule,
}

impl FileIdentity {
    /// Whether a file at `path` that declares `name` is the file a load of
    /// `name` finds, given some search root: the one that hides another copy
    /// of `name`. Perl's `require Class::DBI` finds `Class/DBI.pm` by its
    /// path, so a file elsewhere that says `package Class::DBI;` adds to the
    /// package and hides nothing. The other languages find a declaration by
    /// a table or by the module its place already spells, so each file that
    /// declares a name is one the name can load.
    pub fn loads_from(self, path: &std::path::Path, name: &str) -> bool {
        match self {
            FileIdentity::Packages => perl_path_spells_module(path, name),
            FileIdentity::Classes | FileIdentity::FileModule => true,
        }
    }

    /// The search root a load of `name` must start from to find `path`, for a
    /// language that finds a module by path. `None` where no root decides it,
    /// and for a file no load of `name` finds.
    pub fn load_root<'a>(self, path: &'a std::path::Path, name: &str) -> Option<&'a std::path::Path> {
        match self {
            FileIdentity::Packages if perl_path_spells_module(path, name) => {
                path.ancestors().nth(std::path::Path::new(&perl_module_rel_path(name)).components().count())
            }
            _ => None,
        }
    }
}

/// Where a bare free name — a function or a constant spelling — no import
/// row binds finds its name, in a use-map language. A qualified spelling resolves like a
/// class spelling, and one an import row binds names that row's, in every
/// language (`UseMap::free_name_ladder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FreeNameLookup {
    /// The global name of that spelling.
    #[default]
    Global,
    /// The namespace in force first, then the global namespace: PHP's
    /// fallback for an unqualified function or constant, decided at run
    /// time by which of the two is declared.
    NamespaceThenGlobal,
    /// The file's own module, whose names its imports bind too: Python. A
    /// name neither gives is one `import *` or the language itself brings,
    /// which the second rung stands for.
    Module,
}

impl FreeNameLookup {
    /// Whether a free name is filed under its namespace, so two files that
    /// file one name declare the same function.
    pub fn files_identities(self) -> bool {
        self != FreeNameLookup::Global
    }

    /// Whether a declaration of the same leaf in another namespace may stand
    /// in for a free name nothing indexed declares. An import that states
    /// the module it reads from names that module's own.
    pub fn widens(self) -> bool {
        self != FreeNameLookup::Module
    }
}

impl LanguageConventions {
    /// A pack language's: its declared lattice and type words. No pack
    /// declares variables or namespaces its runtime owns, so another
    /// language's `$_` is an ordinary name and its `CORE` an ordinary
    /// namespace.
    pub fn of_pack(
        lattice: LatticeRules,
        type_display: fn(&str) -> Option<&'static str>,
        carrier_display: fn(CarrierKind) -> Option<CarrierSpelling>,
        construction: ConstructionKey,
        member_spaces: crate::model::file_analysis::MemberSpaces,
        free_names: FreeNameLookup,
        family_reach: FamilyReach,
        file_identity: FileIdentity,
        iteration: IterationProtocol,
        root: RootSurface,
    ) -> Self {
        LanguageConventions {
            lattice,
            special_variable: no_special_variable,
            runtime_variables: &[],
            variable_holds: |_| None,
            runtime_functions: no_runtime_functions,
            runtime_words: no_runtime_words,
            runs_over_a_sub: |_| false,
            class_slots: &[],
            type_display,
            carrier_display,
            back_reference: named_as_written,
            construction,
            member_spaces,
            free_names,
            family_reach,
            file_identity,
            iteration,
            root,
        }
    }

    /// The runtime owns a special variable's name (`@_`, `$_`, `%ENV`): it
    /// has occurrences, but no rename.
    pub fn is_special_variable(&self, name: &str) -> bool {
        (self.special_variable)(name)
    }

    /// The variables the runtime defines (`$_`, `@ARGV`, `${^MATCH}`).
    pub fn runtime_variables(&self) -> crate::model::builtins::RuntimeVariables {
        self.runtime_variables
    }

    /// The functions the runtime defines under `namespace` (`CORE::say`,
    /// `builtin::true`); empty for a namespace the runtime does not own.
    pub fn runtime_functions(&self, namespace: &str) -> Vec<&'static str> {
        (self.runtime_functions)(namespace)
    }

    /// The words of the runtime's vocabulary `of`; empty for one the runtime
    /// does not close.
    pub fn runtime_words(&self, of: &RuntimeVocabulary) -> &'static [&'static str] {
        (self.runtime_words)(of)
    }

    /// Whether a bare call of `name` runs the runtime's own function even
    /// where its package declares one of that name (`push` beside a `sub
    /// push`).
    pub fn runs_over_a_sub(&self, name: &str) -> bool {
        (self.runs_over_a_sub)(name)
    }

    /// The slot `module`'s import list is, where its words name classes.
    pub fn class_slot(&self, module: &str) -> Option<&'static ClassSlot> {
        self.class_slots.iter().find(|slot| slot.import_of == module)
    }

    /// How a human surface spells the engine type tag `tag` in this
    /// language; `None` keeps the engine's spelling.
    pub fn type_label(&self, tag: &str) -> Option<&'static str> {
        (self.type_display)(tag)
    }

    /// How a human surface writes a container of `kind`; `None` keeps the
    /// engine's spelling.
    pub fn carrier_spelling(&self, kind: CarrierKind) -> Option<CarrierSpelling> {
        (self.carrier_display)(kind)
    }

    /// How a human surface writes a back-reference to the shape `name` is
    /// the value of.
    pub fn back_reference(&self, name: &crate::model::file_analysis::RecName) -> String {
        (self.back_reference)(name)
    }
}

/// A variable as its extractor minted it (Perl's and PHP's `$n` carry the
/// sigil, Python's `n` has none), and a callable's return as a call to it.
/// Every language served today writes both so.
fn named_as_written(name: &crate::model::file_analysis::RecName) -> String {
    use crate::model::file_analysis::RecName;
    match name {
        RecName::Variable(v) => v.clone(),
        RecName::Returns(f) => format!("{f}()"),
    }
}

fn no_special_variable(_: &str) -> bool {
    false
}

fn no_runtime_functions(_: &str) -> Vec<&'static str> {
    Vec::new()
}

fn no_runtime_words(_: &RuntimeVocabulary) -> &'static [&'static str] {
    &[]
}

/// The engine's tags are Perl's own words.
fn engine_type_words(_: &str) -> Option<&'static str> {
    None
}

/// The containers a human surface may write in a language's own spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CarrierKind {
    /// A list of any length, every slot one type (`list<int>`).
    List,
    /// A list of known length, a type per slot (`tuple[int, str]`).
    Tuple,
    /// A map from one key type to one value type (`dict[str, int]`).
    Map,
    /// A keyed shape, a type per named key (`array{id: int}`).
    Shape,
}

/// How a language writes one [`CarrierKind`]: what opens and closes it,
/// with its parts between, comma-separated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CarrierSpelling {
    pub open: &'static str,
    pub close: &'static str,
    /// A map writes its key type before its value type.
    pub writes_key: bool,
}

impl CarrierSpelling {
    pub const fn new(open: &'static str, close: &'static str) -> Self {
        CarrierSpelling { open, close, writes_key: false }
    }

    pub const fn keyed(open: &'static str, close: &'static str) -> Self {
        CarrierSpelling { open, close, writes_key: true }
    }
}

/// The engine writes every container its own way.
pub fn engine_carriers(_: CarrierKind) -> Option<CarrierSpelling> {
    None
}

/// Perl writes a list of one type and a map as its type libraries do
/// (`ArrayRef[Int]`, `HashRef[Str]`); a tuple and a shape have no spelling
/// there, so they keep the engine's.
pub fn perl_carriers(kind: CarrierKind) -> Option<CarrierSpelling> {
    match kind {
        CarrierKind::List => Some(CarrierSpelling::new("ArrayRef[", "]")),
        CarrierKind::Map => Some(CarrierSpelling::new("HashRef[", "]")),
        CarrierKind::Tuple | CarrierKind::Shape => None,
    }
}

/// Perl's conventions, declared beside its spellings and never registered.
/// Its subsumption rules: an object is a blessed hash, and truth is a number
/// (`1` / `''`).
pub static PERL_CONVENTIONS: LanguageConventions = LanguageConventions {
    lattice: LatticeRules::new(&[Subsumption::BoolIntoNumeric]),
    special_variable: is_special_variable,
    runtime_variables: crate::model::builtins::PERL_VARIABLES,
    variable_holds: crate::model::builtins::variable_holds,
    runtime_functions: perl_runtime_functions,
    runtime_words: perl_runtime_words,
    runs_over_a_sub: crate::model::builtins::runs_over_a_sub,
    class_slots: &[
        ClassSlot { import_of: "parent", loads_nothing: Some("-norequire") },
        ClassSlot { import_of: "base", loads_nothing: None },
    ],
    type_display: engine_type_words,
    carrier_display: perl_carriers,
    back_reference: named_as_written,
    // `Foo->new` calls its constructor by name.
    construction: ConstructionKey::Constructor,
    // A call reaches a sub, never a `field` of the same name.
    member_spaces: MemberSpaces::PER_FAMILY,
    free_names: FreeNameLookup::Global,
    // No Perl member is protected.
    family_reach: FamilyReach::Descendants,
    file_identity: FileIdentity::Packages,
    iteration: IterationProtocol { through: Vec::new(), classes: Vec::new(), empty_is_proof: true },
    root: PERL_ROOT,
};

/// Every class inherits from `UNIVERSAL`, searched after all of `@ISA`.
const PERL_ROOT: RootSurface = {
    const fn method(name: &'static str, params: &'static [&'static str], doc: &'static str) -> RootMember {
        RootMember { name, reach: RootReach::Name, params, doc }
    }
    RootSurface {
        class: Some("UNIVERSAL"),
        members: &[
            method("can", &["$method"], "The code reference a call of `$method` runs, or undef."),
            method("isa", &["$class"], "Whether this is a `$class`, or a class that inherits from it."),
            method("DOES", &["$role"], "Whether this takes the role `$role`. The same as `isa` unless the class says otherwise."),
            method("VERSION", &["$at_least"], "The package's `$VERSION`. Dies when it is below `$at_least`."),
            // `use` and `no` call these on every module, and skip a missing one.
            method("import", &["@names"], "Called by `use`. Does nothing in a class that declares none."),
            method("unimport", &["@names"], "Called by `no`. Does nothing in a class that declares none."),
        ],
    }
};

/// Each pack language's conventions, by `FileAnalysis::language`. The model
/// cannot see the packs that declare them, so the build layer registers each
/// served language's; Perl's are declared here. Append-only slots, not a
/// locked map: every bag query reads the lattice, and a shared lock's reader
/// count is one contended cache line across a sweep's workers.
static LANGUAGE_CONVENTIONS: [std::sync::OnceLock<(&'static str, LanguageConventions)>; 16] =
    [const { std::sync::OnceLock::new() }; 16];

/// Register `language`'s conventions once; later calls are no-ops, so
/// `conventions` is built only on the first.
pub fn register_conventions(language: &'static str, conventions: impl FnOnce() -> LanguageConventions) {
    debug_assert_ne!(language, PERL_LANGUAGE, "Perl's conventions are declared, not registered");
    let mut conventions = Some(conventions);
    for slot in &LANGUAGE_CONVENTIONS {
        // A racing registration of another language can take this slot
        // between the check and the init; the loop then moves on.
        let (id, _) = slot.get_or_init(|| (language, (conventions.take().expect("init runs once"))()));
        if *id == language {
            return;
        }
    }
    panic!("more than {} languages registered", LANGUAGE_CONVENTIONS.len());
}

/// The conventions of the language an analysis was built in. A language
/// nobody registered has none: it never borrows another's.
pub fn conventions_of(language: &str) -> &'static LanguageConventions {
    registered_conventions(language).unwrap_or(&UNREGISTERED)
}

static UNREGISTERED: LanguageConventions =
    LanguageConventions {
        lattice: LatticeRules::new(&[]),
        special_variable: no_special_variable,
        runtime_variables: &[],
        variable_holds: |_| None,
        runtime_functions: no_runtime_functions,
        runtime_words: no_runtime_words,
        runs_over_a_sub: |_| false,
        class_slots: &[],
        type_display: engine_type_words,
        carrier_display: engine_carriers,
        back_reference: named_as_written,
        construction: ConstructionKey::Constructor,
        member_spaces: MemberSpaces::PER_FAMILY,
        free_names: FreeNameLookup::Global,
        family_reach: FamilyReach::Descendants,
        file_identity: FileIdentity::Classes,
        iteration: IterationProtocol::NONE,
        root: RootSurface::NONE,
    };

fn registered_conventions(language: &str) -> Option<&'static LanguageConventions> {
    if language == PERL_LANGUAGE {
        return Some(&PERL_CONVENTIONS);
    }
    LANGUAGE_CONVENTIONS
        .iter()
        .map_while(|slot| slot.get())
        .find(|(id, _)| *id == language)
        .map(|(_, conventions)| conventions)
}

/// The member namespaces of the language an analysis was built in.
pub fn member_spaces_for(language: &str) -> &'static crate::model::file_analysis::MemberSpaces {
    &conventions_of(language).member_spaces
}

/// The subsumption rules of the language an analysis was built in.
pub fn lattice_for(language: &str) -> &'static LatticeRules {
    let registered = registered_conventions(language);
    debug_assert!(registered.is_some(), "no lattice registered for language {language:?}");
    &registered.unwrap_or(&UNREGISTERED).lattice
}

/// The last word of `name`, less its sigil and qualifiers: what every
/// spelling of it ends with, in any language.
pub fn last_word(name: &str) -> &str {
    name.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).find(|w| !w.is_empty()).unwrap_or(name)
}

/// Split a possibly-qualified name into `(Option<package>, basename)`.
///
/// A name token may carry a `Pkg::` qualifier (`Foo::Bar::baz`, `@Pkg::EXPORT`,
/// `$Foo::Bar::x`). Resolution is always `(qualifier ?? current_package,
/// basename)`. This is the ONE place that decides "is this name qualified" —
/// every per-construct stripper (`Ref::unqualified_target_name`,
/// `Builder::export_var_basename`, FQ-variable ref emission) routes through it
/// (rule #10: encode the "is qualified" property once).
///
/// Input must be sigil-free (callers strip the sigils first). The text
/// after the last separator is the basename; everything before it is the
/// package. An unqualified name yields `(None, name)`. A leading separator
/// (`::foo`, Perl's `main::` shorthand) yields an empty-string package,
/// preserved verbatim.
///
/// The separator is `names`' — the language of the name — and nothing
/// else: a name is split on exactly the separator its language declares,
/// so a name that joins a class and a member (`App\Foo::bar`) must never
/// reach here; the extractor mints those as two fields.
pub fn split_qualified<'a>(name: &'a str, names: &NameSpellings) -> (Option<&'a str>, &'a str) {
    match names.sep().and_then(|sep| name.rsplit_once(sep)) {
        Some((pkg, base)) => (Some(pkg), base),
        None => (None, name),
    }
}

/// The class and the method a string that is called names, in a language
/// where one can (`NameSpellings::called_name`).
pub fn called_member<'a>(text: &'a str, names: &NameSpellings) -> Option<(&'a str, &'a str)> {
    text.split_once(names.called_name.as_deref()?)
}

/// Whether `other` is `name` but for case, or has its first part, its last
/// part and its depth (`PPI::Token::Subscript`, `PPI::Structure::Subscript`):
/// how a name written wrong differs from the one meant.
pub fn nearly_same_name(name: &str, other: &str, names: &NameSpellings) -> bool {
    let frame = |name: &str| {
        let (mut rest, last) = split_qualified(name, names);
        let (mut first, mut depth) = (last.to_string(), 1);
        while let Some(qualifier) = rest {
            let (outer, part) = split_qualified(qualifier, names);
            (rest, first, depth) = (outer, part.to_string(), depth + 1);
        }
        (first, last.to_string(), depth)
    };
    name != other && (name.to_lowercase() == other.to_lowercase() || frame(name) == frame(other))
}

/// A Perl module's path relative to an `@INC` root: `Foo::Bar` → `Foo/Bar.pm`.
pub fn perl_module_rel_path(module: &str) -> String {
    format!("{}.pm", module.replace(PERL_SEP, "/"))
}

/// Whether `path` is a module's by its name, not a script's.
pub fn is_perl_module_file(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| e == "pm")
}

/// Whether `path` ends in `perl_module_rel_path(module)`, so that some
/// directory above it is a search root `require` would find it under. Read
/// once per candidate of a name hundreds of files declare (`main`), so the
/// file's own name is compared before a path is spelled.
pub fn perl_path_spells_module(path: &std::path::Path, module: &str) -> bool {
    is_perl_module_file(path)
        && path.file_stem().and_then(|s| s.to_str()).is_some_and(|leaf| module.ends_with(leaf))
        && path.ends_with(perl_module_rel_path(module))
}

/// `perl_module_rel_path`'s inverse, over a root-relative path whose `.pm`
/// the caller has already checked.
pub fn perl_module_from_rel_path(rel: &std::path::Path) -> String {
    rel.to_string_lossy().trim_end_matches(".pm").replace(std::path::MAIN_SEPARATOR, PERL_SEP)
}

/// `split_qualified`'s inverse: a namespace and a leaf as one qualified
/// name. The global namespace (an empty `namespace`) yields the bare leaf,
/// never a dangling separator, so a caller need not ask first whether the
/// name has a namespace.
pub fn join_qualified(namespace: &str, leaf: &str, sep: &str) -> String {
    if namespace.is_empty() {
        leaf.to_string()
    } else {
        format!("{namespace}{sep}{leaf}")
    }
}

/// The key a construction whose receiver is a value (`new $cls`) is filed
/// under: which class it builds is known only when asked, so a constructor's
/// references retrieve every such site and resolve its receiver then. No
/// language spells a name with these characters.
pub const CONSTRUCTED_BY_VALUE: &str = "(constructed)";

/// The relational ref index's shared key function: rows are keyed by
/// `name_match_key(ref.target_name)`, retrieval probes
/// `name_match_key(target.name)` — one function on both sides, so a row can
/// never be missed by a spelling the matcher would accept (arms compare
/// exact names or their unqualified tails; equal names have equal tails).
/// Sigil variables keep the sigil on the tail (`$Foo::x` → `$x`) because
/// variable identities carry it — under the language's OWN sigils, so a
/// `$` in a language that declares none is identifier text.
pub fn name_match_key(name: &str, names: &NameSpellings) -> String {
    let mut chars = name.chars();
    if let Some(sigil) = chars.next() {
        if names.is_sigil(sigil) {
            let (_, base) = split_qualified(chars.as_str(), names);
            return format!("{sigil}{base}");
        }
    }
    split_qualified(name, names).1.to_string()
}

/// Split a sigil-led qualified variable into the package it names and the
/// sigil-bearing basename that keys its declaring symbol (`$Foo::Bar::x` →
/// `("Foo::Bar", "$x")`). An empty qualifier names the language's root
/// package (`$::x` → `("main", "$x")`). `None` for an unqualified or
/// sigil-less name.
pub fn split_qualified_var<'a>(name: &'a str, names: &'a NameSpellings) -> Option<(&'a str, String)> {
    let mut chars = name.chars();
    let sigil = chars.next()?;
    if !names.is_sigil(sigil) {
        return None;
    }
    let (pkg, base) = split_qualified(chars.as_str(), names);
    pkg.map(|p| (names.qualifier_package(p), format!("{sigil}{base}")))
}

/// Whether a sigil-led basename (`split_qualified_var`'s, or a bare
/// spelling) is `@ISA`, the array that holds a package's parents.
pub fn is_isa_var(base: &str) -> bool {
    base == "@ISA"
}

/// The qualified spelling of a variable: `('$', "Foo", "x")` → `$Foo::x`.
/// The inverse of `split_qualified_var`.
pub fn qualify_var(sigil: char, package: &str, base: &str, names: &NameSpellings) -> String {
    format!("{sigil}{package}{}{base}", names.sep().unwrap_or_default())
}

/// Conventional invocant variable names — `sub f { my ($self) = @_ }` and
/// friends. Accepts the bare identifier or the `$`-sigiled spelling so both
/// param names (`"$self"`) and canonical varnames (`"self"`) route here.
///
/// "Conventional" means: the *name alone* signals receiver-ness. A variable
/// not on this list can still be the invocant (`my ($c) = @_;`) — callers
/// that know the position (first param of a method) must not gate on this.
pub fn is_conventional_invocant_name(name: &str) -> bool {
    matches!(invocant_word(name), "self" | "class" | "this" | "proto")
}

/// A scalar's name with or without its sigil: params carry `"$self"`,
/// canonical varnames `"self"`.
fn invocant_word(name: &str) -> &str {
    name.strip_prefix('$').unwrap_or(name)
}

/// Whether a pattern's text holds code (`(?{ … })`, `(??{ … })`,
/// `(*{ … })`), read as perl's lexer looks for it: past an escape
/// (`\(?{`), a character class (`[(?{]`) and a comment (`(?#…)`). A `[`
/// nothing closes opens no class.
pub fn pattern_holds_code(text: &str) -> bool {
    let mut rest = text;
    while let Some(at) = rest.find(['\\', '[', '(']) {
        let from = &rest[at + 1..];
        rest = match rest.as_bytes()[at] {
            b'\\' => from.strip_prefix(|_: char| true).unwrap_or(from),
            b'[' => class_end(from).map_or(from, |end| &from[end..]),
            _ if ["?{", "??{", "*{"].iter().any(|open| from.starts_with(open)) => return true,
            _ if from.starts_with("?#") => from.find(')').map_or("", |end| &from[end + 1..]),
            _ => from,
        };
    }
    false
}

/// Where a character class ends, `body` being the text past its `[`. A `]`
/// that comes first (`[]a]`, `[^]a]`) is one of its characters.
fn class_end(body: &str) -> Option<usize> {
    let negated = usize::from(body.starts_with('^'));
    let first = negated + usize::from(body[negated..].starts_with(']'));
    let mut escaped = false;
    body[first..].char_indices().find_map(|(i, c)| {
        let ends = c == ']' && !escaped;
        escaped = c == '\\' && !escaped;
        ends.then_some(first + i + 1)
    })
}

/// Perl's `@_`: each call's own arguments, so it names a different array
/// in every callable rather than one package variable.
pub fn is_argument_array(name: &str) -> bool {
    name == ARGUMENT_ARRAY
}

/// The argument array's spelling.
pub const ARGUMENT_ARRAY: &str = "@_";

/// Where a `method` holds the object it is called on.
pub const SUPPLIED_RECEIVER: &str = "$self";

/// A parameter no name binds, as a signature spells it (`sub f ($, $x)`).
pub const UNNAMED_PARAM: &str = "$";

/// The rest of the arguments, taken but kept in no variable (`sub f ($x, @)`).
pub const UNNAMED_REST_PARAM: &str = "@";

/// What a handle read ends each line at; undef reads all that is left as one.
pub const RECORD_SEPARATOR: &str = "$/";

/// The topic: what a loop without a variable, and a `map` / `grep` block,
/// binds to each element.
pub const TOPIC_VARIABLE: &str = "$_";

/// What a `sort` block binds to the two elements it compares.
pub const SORT_OPERANDS: [&str; 2] = ["$a", "$b"];

/// Whether `name` is a numbered capture (`$1`, `$12`; not `$0`).
pub fn names_a_capture(name: &str) -> bool {
    name.strip_prefix('$').is_some_and(|d| !d.is_empty() && !d.starts_with('0') && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether the pattern `text` writes a group that captures: a `(` that is
/// not escaped, not in a character class or a comment, and opens neither an
/// extended group (`(?:`, `(?=`) nor a verb (`(*SKIP)`), or a named one
/// (`(?<year>`, `(?'year'`, `(?P<year>`).
pub fn pattern_captures(text: &str) -> bool {
    let mut rest = text;
    let mut in_class = false;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        rest = match c {
            '\\' => after.chars().next().map_or("", |e| &after[e.len_utf8()..]),
            // A `]` that opens a class is one of its characters.
            '[' if !in_class => {
                in_class = true;
                let body = after.strip_prefix('^').unwrap_or(after);
                body.strip_prefix(']').unwrap_or(body)
            }
            // `[[:alpha:]]`: the inner brackets are the class's own.
            '[' if after.starts_with(':') => after.split_once(":]").map_or(after, |(_, r)| r),
            ']' => {
                in_class = false;
                after
            }
            '(' if !in_class => match after.strip_prefix('?') {
                Some(ext) => {
                    let named = ext.strip_prefix('P').unwrap_or(ext);
                    let named = named.strip_prefix('<').is_some_and(|n| !n.starts_with(['=', '!'])) || ext.starts_with('\'');
                    if named {
                        return true;
                    }
                    match ext.strip_prefix('#') {
                        Some(comment) => comment.split_once(')').map_or("", |(_, r)| r),
                        None => ext,
                    }
                }
                None if after.starts_with('*') => after,
                None => return true,
            },
            _ => after,
        };
    }
    false
}

/// A variable Perl itself defines (perlvar): punctuation (`$_`, `$@`, `@_`),
/// digit (`$0`, `$1`), caret (`${^W}`) and the identifiers Perl forces into
/// `main` (`%ENV`, `@ARGV`, `%SIG`, ...). Such a name never needs a
/// declaration and never names user state, so an undeclared use of one is
/// not an implicit global. `name` is sigil-led, as a variable ref spells it.
pub fn is_special_variable(name: &str) -> bool {
    crate::model::builtins::is_forced_into_main(name)
}

/// What sets a status variable, with no assignment in the code (perlvar
/// §Error Variables).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusSetter {
    /// The end of an `eval`.
    Eval,
    /// An operation that may fail, run a child or read a line.
    Operation,
}

/// What sets `name`, a sigil-led variable, where Perl sets it itself to
/// report how something went.
pub fn status_set_by(name: &str) -> Option<StatusSetter> {
    match name {
        "$@" => Some(StatusSetter::Eval),
        "$!" | "$?" | "$^E" | "${^CHILD_ERROR_NATIVE}" | "$." => Some(StatusSetter::Operation),
        _ => None,
    }
}

/// Whether `keyword` declares a new lexical name (`my`, `state`, a class's
/// `field`), as opposed to `our` / `local`, which name a package variable
/// that may be one of Perl's own.
pub fn declares_new_lexical(keyword: &str) -> bool {
    matches!(keyword, "my" | "state" | "field")
}

/// Whether `use VERSION` turns `strict` on: every version from 5.11 does.
/// Reads both spellings, the v-string (`v5.36`, `5.36.0`) and the decimal
/// (`5.012`, `5.010_001`, whose minor is the first three fraction digits).
pub fn version_enables_strict(version: &str) -> bool {
    use_version(version).is_some_and(|v| v >= (5, 11))
}

/// The `(major, minor)` a `use VERSION` names.
fn use_version(version: &str) -> Option<(u32, u32)> {
    let text = version.replace('_', "");
    let (vstring, text) = match text.strip_prefix('v') {
        Some(rest) => (true, rest.to_string()),
        None => (text.matches('.').count() > 1, text.clone()),
    };
    let mut parts = text.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = match parts.next() {
        None => 0,
        Some(m) if vstring => m.parse::<u32>().unwrap_or(0),
        Some(m) => format!("{m:0<3}").get(..3).and_then(|d| d.parse::<u32>().ok()).unwrap_or(0),
    };
    Some((major, minor))
}

/// What a prototype's slot takes of its argument.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PrototypeSlot {
    /// Its value (`$`, `_`, `&`, `*`).
    Value,
    /// A reference to the variable it names (`\@`, `\[$@%]`): `f @l, 1`
    /// of `sub f(\@@)` passes `\@l`.
    Reference,
    /// A reference to the array or hash it names, else its value (`+`).
    ContainerReference,
    /// Every argument from here on (`@`, `%`).
    Rest,
}

/// The slots of a prototype, the text between its parentheses.
pub fn prototype_slots(proto: &str) -> Vec<PrototypeSlot> {
    spelled_slots(proto).into_iter().map(|(slot, _)| slot).collect()
}

/// `prototype_slots`, each with its spelling: `\@$;$` is `\@`, `$`, `$`, and
/// `\[$@%]` is one slot. The `;` that makes the rest optional is none.
fn spelled_slots(proto: &str) -> Vec<(PrototypeSlot, &str)> {
    let mut out = Vec::new();
    let mut chars = proto.char_indices().filter(|(_, c)| !c.is_whitespace() && *c != ';');
    while let Some((start, c)) = chars.next() {
        let slot = match c {
            '\\' => {
                if chars.next().is_some_and(|(_, c)| c == '[') {
                    chars.by_ref().find(|(_, c)| *c == ']');
                }
                PrototypeSlot::Reference
            }
            '+' => PrototypeSlot::ContainerReference,
            '@' | '%' => PrototypeSlot::Rest,
            _ => PrototypeSlot::Value,
        };
        let end = chars.clone().next().map_or(proto.len(), |(next, _)| next);
        out.push((slot, proto[start..end].trim_end_matches(|c: char| c.is_whitespace() || c == ';')));
    }
    out
}

/// Whether a prototype passes one of its arguments by reference.
pub fn takes_by_reference(proto: &str) -> bool {
    prototype_slots(proto).iter().any(|s| matches!(s, PrototypeSlot::Reference | PrototypeSlot::ContainerReference))
}

/// Whether a prototype makes its sub a named unary operator: one slot for
/// one argument, optional or not (`$`, `_`, `;$`, `\@`, `+`). A parenless
/// call of such a sub takes one argument and stops at the first operator
/// that binds looser (`f $x, 2` is `f($x), 2`; `f $x < 3` is `f($x) < 3`).
/// `proto` is the text between the parentheses.
pub fn prototype_is_unary(proto: &str) -> bool {
    let block_or_glob = proto.contains(['&', '*']);
    matches!(prototype_slots(proto)[..], [slot] if slot != PrototypeSlot::Rest) && !block_or_glob
}

/// Whether a prototype takes a block first (`&`, `&;$`, `;&`): a parenless
/// call's first argument written `{ … }` is then an anonymous sub, and what
/// follows it is the rest of the arguments with no comma between
/// (`try_ok { … } 'name'`). `proto` is the text between the parentheses.
pub fn prototype_takes_block(proto: &str) -> bool {
    proto.chars().find(|c| !c.is_whitespace() && *c != ';') == Some('&')
}

/// A prototype's slots as the parameters a call fills, each named as it is
/// written: a list slot (`@`, `%`) takes every argument left.
pub fn prototype_params(proto: &str) -> Vec<crate::model::file_analysis::ParamInfo> {
    use crate::model::file_analysis::{Invocant, ParamInfo, ParamPass};
    spelled_slots(proto)
        .into_iter()
        .map(|(slot, spelled)| ParamInfo {
            name: spelled.to_string(),
            pass: if slot == PrototypeSlot::Rest { ParamPass::RestPositional } else { ParamPass::Positional },
            default: None,
            key: None,
            invocant: Invocant::No,
            binding_site: None,
        })
        .collect()
}

/// `use strict 'vars'` exempts these from declaration on top of the special
/// variables: `$a`/`$b` are `sort`'s comparator globals.
pub fn is_strict_vars_exempt(name: &str) -> bool {
    is_special_variable(name) || matches!(name, "$a" | "$b")
}

/// A name spelled as a variable or a glob (`$x`, `@x`, `*x`) rather than a
/// sub — an import list carries both.
pub fn is_variable_or_glob_spelling(name: &str) -> bool {
    name.starts_with('*') || name.chars().next().is_some_and(|c| PERL_SPELLINGS.is_sigil(c))
}

/// The typeglob holding a variable's slot (`$x` → `*x`). Exporting the
/// glob exports every sigil's variable of that name.
pub fn glob_of_variable(name: &str) -> String {
    format!("*{}", name.get(1..).unwrap_or(""))
}

/// The name an entry of an export list gives, as `Exporter` reads it: `&foo`
/// is the sub `foo`, a variable or a glob keeps its sigil. `None` for what
/// picks other entries (`:tag`, `-tag`, `!name`, `/pattern/`).
pub fn exported_name(entry: &str) -> Option<&str> {
    let name = entry.strip_prefix('&').unwrap_or(entry);
    (!name.is_empty() && !name.starts_with([':', '-', '!', '/'])).then_some(name)
}

/// One entry of a `use` list, as `Exporter` reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportEntry<'a> {
    Name(&'a str),
    /// `:tag`, `-tag`: every name under the tag.
    Tag(&'a str),
    /// `/pattern/`: every exported name that matches.
    Pattern,
    /// `!entry`: takes out what `entry` brings.
    Not(&'a str),
    /// No name can be spelled like this (`"1.02"`, `3`): a version, or an
    /// argument of the module's own `import`.
    Argument,
}

pub fn import_entry(entry: &str) -> ImportEntry<'_> {
    if let Some(out) = entry.strip_prefix('!') {
        return ImportEntry::Not(out);
    }
    if let Some(tag) = entry.strip_prefix([':', '-']) {
        return ImportEntry::Tag(tag);
    }
    if entry.starts_with('/') {
        return ImportEntry::Pattern;
    }
    let name = exported_name(entry).unwrap_or(entry);
    match name.chars().next() {
        Some(c) if c == '_' || c.is_alphabetic() || c == '*' || PERL_SPELLINGS.is_sigil(c) => ImportEntry::Name(name),
        _ => ImportEntry::Argument,
    }
}

/// The variable of `glob` with the sigil `name` has (`$x`, `*y` → `$y`).
pub fn variable_of_glob(name: &str, glob: &str) -> String {
    format!("{}{}", name.get(..1).unwrap_or(""), glob.get(1..).unwrap_or(""))
}

/// Conventional constructor method name. Perl has no `new` keyword — this is
/// pure convention, but it's the convention every framework and the inference
/// rules ("`Class->new` returns `Class`") build on.
pub const CONSTRUCTOR: &str = "new";

pub fn is_constructor_name(name: &str) -> bool {
    name == CONSTRUCTOR
}

/// The slot of an object the field `variable` of `class` is. A field is seen
/// in its own class block alone, so a child's of the same name is another
/// slot; no hash key is spelled this way.
pub fn field_slot(class: &str, variable: &str) -> String {
    format!("{class}::{variable}")
}

/// The methods that say whether an object is of a class. Every class answers
/// them from its parents, unless it has a method of that name itself.
pub fn is_instance_test_name(name: &str) -> bool {
    INSTANCE_TESTS.contains(&name)
}

pub const INSTANCE_TESTS: [&str; 2] = ["isa", "DOES"];

/// The methods every class has that only ask about their invocant: a call of
/// one writes nothing, neither what it was handed nor a package variable.
pub fn is_class_question_name(name: &str) -> bool {
    is_instance_test_name(name) || name == "can"
}

/// The class every class inherits from without saying so: `isa` it holds of
/// any object, whatever its class.
pub fn is_universal_class(name: &str) -> bool {
    name == "UNIVERSAL"
}

/// A sub whose leading underscore says it is its package's own business
/// (`_build_sku`, `__helper`): Perl's only privacy is this spelling.
pub fn is_internal_sub_name(name: &str) -> bool {
    name.starts_with('_')
}

/// A sub Perl, or a module loading it, calls without the code naming it:
/// the all-capitals names perl reserves for its own callbacks (`DESTROY`,
/// `AUTOLOAD`, `CLONE`, `MODIFY_CODE_ATTRIBUTES`) and the object systems
/// copy (`BUILDARGS`, `DEMOLISHALL`), and the two `use` calls (`import`,
/// `unimport`). All capitals is also how a constant sub is spelled
/// (`DEBUG`), which a member list ranks the same way.
pub fn is_hook_sub_name(name: &str) -> bool {
    matches!(name, "import" | "unimport")
        || (name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
}

/// What a Perl sub's names say about it, as the flags every minting site
/// stamps: the builder's walk and a plugin's gated emission alike. Its own
/// name says whether it constructs, is internal, or is the runtime's to
/// call; its invocant's name whether it is the class's method
/// (`SymbolFlags::STATIC`): `my ($class, …) = @_` is called on a class.
pub fn sub_flags(
    kind: crate::model::file_analysis::SymKind,
    name: &str,
    detail: &crate::model::file_analysis::SymbolDetail,
) -> crate::model::file_analysis::SymbolFlags {
    use crate::model::file_analysis::{SymKind, SymbolDetail, SymbolFlags as F};
    let mut f = F::empty();
    if matches!(kind, SymKind::Sub | SymKind::Method) {
        f.set(F::CONSTRUCTOR, is_constructor_name(name));
        f.set(F::INTERNAL, is_internal_sub_name(name));
        f.set(F::HOOK, is_hook_sub_name(name));
        if let SymbolDetail::Sub { params, .. } = detail {
            f.set(F::STATIC, params.first().is_some_and(|p| is_class_invocant_name(&p.name)));
        }
    }
    f
}

/// An invocant named for a class (`$class`, `$pkg`, `$package`): Perl's
/// convention for a method called on the class, not an instance. `$proto`
/// is the one spelling for either, so it says nothing.
pub fn is_class_invocant_name(name: &str) -> bool {
    matches!(invocant_word(name), "class" | "pkg" | "package")
}

/// A syntactically valid bareword package/class name: `Foo`, `Foo::Bar`,
/// `_Private`. The tolerant grammar hands `->new`'s invocant back as raw
/// text, and a computed receiver — `(ref $self)->new`, the DBIC
/// receiver-polymorphic constructor idiom — parses to a leading `(`, which
/// must NEVER be frozen as a class name (that produced `return_type: "("`).
/// A class here is `InferredType::ClassName(text)`; only accept text a
/// package could actually be spelled as.
pub fn is_bareword_class_name(text: &str, names: &NameSpellings) -> bool {
    // Every segment between the language's separator must be a plain
    // identifier, so a receiver EXPRESSION (`(new Coll([1]))->wrapUp([2])`)
    // never passes as a class token. A leading separator is the language's
    // ABSOLUTE spelling (`\A\F`, `::main`): still a class token, resolved
    // as written. The identifier class is ASCII today — known debt
    // (docs/PARKED.md, identifier classification per language).
    let is_ident = |seg: &str| {
        let mut chars = seg.chars();
        matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let Some(sep) = names.sep() else { return is_ident(text) };
    let text = text.strip_prefix(sep).unwrap_or(text);
    if text.is_empty() {
        return false;
    }
    text.split(sep).all(is_ident)
}

/// Perl's spellings of a Corinna `field` attribute, mapped onto the
/// canonical attribute vocabulary (`TryFrom<&str> for SymbolFlags`, the one
/// spelling → flag table) the way a pack maps its own: `:param`, `:reader`,
/// and the writer family `:writer` / `:mutator` / `:accessor`. A spelling
/// with no declaration fact (`:ro` style hints) is display-only.
pub fn field_attribute_flag(attr: &str) -> Option<crate::model::file_analysis::SymbolFlags> {
    let canonical = match attr {
        "param" | "reader" | "writer" => attr,
        "mutator" | "accessor" => "writer",
        _ => return None,
    };
    crate::model::file_analysis::SymbolFlags::try_from(canonical).ok()
}

/// A Perl sigil: what kind of thing a name, or a deref, denotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sigil {
    Scalar,
    Array,
    Hash,
    Code,
    Glob,
}

impl Sigil {
    pub fn char(self) -> char {
        match self {
            Sigil::Scalar => '$',
            Sigil::Array => '@',
            Sigil::Hash => '%',
            Sigil::Code => '&',
            Sigil::Glob => '*',
        }
    }
}

/// `sigil_states` for the sigil a variable's name is written with.
pub fn name_states(name: &str, container: crate::model::file_analysis::BareContainer) -> bool {
    name.chars().next().is_some_and(|sigil| sigil_states(sigil, container))
}

/// Whether a variable's sigil alone already says it holds a `container` of
/// which nothing more would be written.
pub fn sigil_states(sigil: char, container: crate::model::file_analysis::BareContainer) -> bool {
    use crate::model::file_analysis::BareContainer;
    sigil
        == match container {
            BareContainer::Hash => Sigil::Hash,
            BareContainer::Array => Sigil::Array,
        }
        .char()
}

/// How a variable of this name holds a container: an array or a hash is its
/// values, a scalar holds a reference to one.
pub fn variable_form(name: &str) -> crate::model::file_analysis::ListForm {
    use crate::model::file_analysis::{BareContainer, ListForm};
    match [BareContainer::Array, BareContainer::Hash].iter().any(|c| name_states(name, *c)) {
        true => ListForm::Values,
        false => ListForm::Ref,
    }
}

/// How an `@_` unpack's variable takes its arguments: an array collects the
/// rest by place, a hash the rest as pairs, a scalar its one place.
pub fn unpacked_param_pass(name: &str) -> crate::model::file_analysis::ParamPass {
    use crate::model::file_analysis::ParamPass;
    match name.chars().next() {
        Some(c) if c == Sigil::Array.char() => ParamPass::RestPositional,
        Some(c) if c == Sigil::Hash.char() => ParamPass::RestNamed,
        _ => ParamPass::Positional,
    }
}

/// `__PACKAGE__` — the compile-time token for the enclosing package. Perl's
/// own word: a pack mints the class its receiver names, never this token
/// (`layering_tests::packs_do_not_borrow_perls_current_package_token`).
pub const CURRENT_PACKAGE_TOKEN: &str = "__PACKAGE__";

/// Whether `text` is `CURRENT_PACKAGE_TOKEN`.
pub fn is_current_package_token(text: &str) -> bool {
    text == CURRENT_PACKAGE_TOKEN
}

/// Whether a name's qualifier names a package a `package` statement can
/// declare. Perl's pseudo-packages do not: `CORE` and `CORE::GLOBAL` reach
/// the built-ins, and `SUPER` as the WHOLE qualifier is the dispatch keyword
/// `MethodToken::Super` reads (`Foo::SUPER` is an ordinary package there
/// and here). A bare leading separator (`::foo`, main) has no qualifier text.
pub fn qualifier_names_a_package(qualifier: &str) -> bool {
    let core = in_namespace(qualifier, PERL_CORE);
    !(qualifier.is_empty() || qualifier == "SUPER" || core)
}

/// Whether a `use` of `module` names features of the language, so a word it
/// lists (`use feature 'say'`) is Perl's own and no sub it brings.
pub fn turns_on_features(module: &str) -> bool {
    matches!(module, "feature" | "experimental")
}

/// The builtin `name` calls when it reaches one through `CORE::`
/// (`CORE::push` is `push`), else `name` as it is. `CORE::GLOBAL::push` is
/// the sub a module put in the builtin's place, not the builtin.
pub fn core_function(name: &str) -> &str {
    name.strip_prefix("CORE::").unwrap_or(name)
}

/// The functions Perl defines under `namespace`: its built-ins under their
/// own names in `CORE` (`CORE::say`) and `CORE::GLOBAL` (where a module
/// overrides one), and the `builtin` namespace's (`builtin::true`).
fn perl_runtime_functions(namespace: &str) -> Vec<&'static str> {
    let core =
        namespace.strip_prefix("CORE").is_some_and(|rest| rest.is_empty() || rest.strip_prefix(PERL_SEP) == Some("GLOBAL"));
    if core {
        crate::model::builtins::builtin_functions().collect()
    } else if namespace == "builtin" {
        crate::model::builtins::BUILTIN_NAMESPACE_FUNCTIONS.to_vec()
    } else {
        Vec::new()
    }
}

fn perl_runtime_words(of: &RuntimeVocabulary) -> &'static [&'static str] {
    match of {
        RuntimeVocabulary::PragmaWords(module) => crate::model::builtins::pragma_words(module),
        RuntimeVocabulary::Versions => crate::model::builtins::PERL_VERSIONS,
        RuntimeVocabulary::DocCommands => crate::model::builtins::POD_COMMANDS,
    }
}

/// The compile-time tokens that name where they are written. Each is a value,
/// typed in one place (the builder's `func0op` arm).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileTimeToken {
    /// `__PACKAGE__`: the enclosing package's name.
    Package,
    /// `__SUB__`: a reference to the enclosing sub (`use feature 'current_sub'`).
    Sub,
    /// `__FILE__`: the file's name.
    File,
    /// `__LINE__`: the line number.
    Line,
}

impl CompileTimeToken {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            CURRENT_PACKAGE_TOKEN => Some(Self::Package),
            "__SUB__" => Some(Self::Sub),
            "__FILE__" => Some(Self::File),
            "__LINE__" => Some(Self::Line),
            _ => None,
        }
    }
}

/// Whether `name` is the `ref` builtin, which reports what a reference is.
/// The library functions that do the same are plugin-declared
/// (`ref_tag_functions()`).
pub fn is_ref_builtin(name: &str) -> bool {
    core_function(name) == "ref"
}

/// A name that can be written as a method / sub call — a syntactically valid
/// Perl identifier (or `::`-qualified chain of them). Synthetic symbols the
/// analyzer mints for value-carrying constructs — an anonymous `sub { ... }`
/// gets the placeholder name `(anon)` — are NOT callable by name, so they must
/// never surface as method-completion candidates (`$obj->(anon)` is not a
/// thing). Gate completion sources on this property, not on the literal
/// `(anon)` spelling (rule #10).
pub fn is_callable_sub_name(name: &str, names: &NameSpellings) -> bool {
    is_bareword_class_name(name, names)
}

/// A method-call invocant in canonical spelling: variable invocants are
/// sigil + bare varname (`${ sner }` stores as `$sner`, via the grammar's
/// `varname` child), `__PACKAGE__` resolved to the enclosing package,
/// anything else raw expression text. The newtype exists so a raw
/// `node.utf8_text()` can't be slotted into an invocant field by
/// accident — every producer either goes through the builder's
/// canonicalizing path or owns the claim with [`assume_canonical`].
///
/// [`assume_canonical`]: InvocantName::assume_canonical
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct InvocantName(String);

impl InvocantName {
    /// The caller asserts the text is already canonical: plugin manifests
    /// declaring a literal receiver class, synthesized refs spelled
    /// `$self`, tests. Named so the assertion is grep-able — there is
    /// deliberately no blanket `From<String>`.
    pub fn assume_canonical(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn classify(&self) -> InvocantText<'_> {
        InvocantText::parse(&self.0)
    }
}

impl std::ops::Deref for InvocantName {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl PartialEq<str> for InvocantName {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for InvocantName {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl std::fmt::Display for InvocantName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The mark an [`Invocant::Marked`] reads: the plugin `plugin`'s `key` mark
/// on the value at `value`, matched like a bridged token by `match_mode`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InvocantMark {
    pub plugin: String,
    pub value: crate::model::file_analysis::Span,
    pub key: String,
    pub match_mode: BridgedMatch,
}

/// A method-call invocant, structurally split by *who resolves it*.
///
/// The ordinary [`Name`](Invocant::Name) case is a receiver written in
/// the source — a variable, class, `__PACKAGE__`, or positional `shift` /
/// `$_[0]` — resolved by the model's own inference. The
/// [`Bridged`](Invocant::Bridged) case is a *token* a plugin routed here
/// that is NOT a Perl receiver expression (a Mojo route controller key:
/// `->to('users#list')` carries `Bridged { plugin: "mojo-routes", token:
/// "users" }`). It is deliberately a distinct variant — not a
/// guessed-by-leading-case string — so:
///   * the builder never freezes the raw token as a class
///     (its `Method` binding stays unstamped), and
///   * the model asks the *owning plugin* to resolve it instead of
///     encoding the plugin's algorithm in core (rule #10 + rule #8).
///
/// Mirrors the existing "Bridged" naming (`HashKeyOwner::Bridged`,
/// `TargetKind::HashKeyOfBridged`): a thing whose identity is owned by a
/// plugin, not a Perl class.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Invocant {
    Name(InvocantName),
    /// A receiver EXPRESSION (`f()->m`, a pack's `a.b.m`): its value is
    /// whatever the bag types at its span. It holds no text: receivers
    /// nest, so the texts of one chain add up to its length squared.
    Expr,
    Bridged { plugin: String, token: String, match_mode: BridgedMatch },
    /// A plugin-routed token read off a VALUE at query time: the `key` mark
    /// the plugin `plugin` laid on the value at `value` (`docs/adr/brands.md`),
    /// resolved like a [`Bridged`](Invocant::Bridged) token once read. The
    /// mark may ride in from another file, so the build never reads it.
    /// Boxed: every method call carries an `Invocant`.
    Marked(Box<InvocantMark>),
    /// A receiver that is a part of a variable (`$self->{a}->m`): its value
    /// is that place's, narrowings included, and its text is never a class
    /// spelling. The place rides here, on the receiver it describes, so
    /// every member ref carries it at no cost to the ones without.
    Place { name: InvocantName, place: Box<crate::model::file_analysis::Place> },
    /// A receiver whose token can only name a class (php's `Arr::wrap`,
    /// `parent::x`): the extractor resolved which as it minted the ref, so
    /// typing it reads nothing else. Boxed like the other rare payloads.
    Class(Box<SpelledClass>),
}

/// The class an [`Invocant::Class`] receiver names.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SpelledClass {
    /// The token as written (`Arr`, `parent`).
    pub written: InvocantName,
    pub identity: String,
}

/// How a [`Bridged`](Invocant::Bridged) token resolves to a class. Strict
/// (exact name) by default; tail is **opt-in** for framework tokens that
/// drop the namespace — a Mojo controller key camelizes to `Users` and
/// resolves to any indexed `*::Users` that owns the action. The emitting
/// plugin declares the mode; core never guesses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BridgedMatch {
    /// The token is the exact fully-qualified class name.
    #[default]
    Exact,
    /// The token is a `::`-tail; match any class whose tail equals it.
    Tail,
}

impl Invocant {
    /// Wrap an already-canonical receiver text (the producer owns the
    /// claim — same contract as [`InvocantName::assume_canonical`]).
    pub fn assume_canonical(s: impl Into<String>) -> Self {
        Invocant::Name(InvocantName::assume_canonical(s))
    }

    /// The receiver whose token `written` names the class `identity`.
    pub fn naming_class(written: &str, identity: String) -> Self {
        Invocant::Class(Box::new(SpelledClass { written: InvocantName::assume_canonical(written), identity }))
    }

    /// The receiver the source writes as `text`: a name where one token
    /// names it, else an expression, whose text stays in the source.
    pub fn written(text: &str, names: &NameSpellings) -> Self {
        match InvocantText::parse(text) {
            InvocantText::CurrentPackage | InvocantText::PositionalReceiver => Self::assume_canonical(text),
            _ if is_bareword_class_name(text, names) => Self::assume_canonical(text),
            _ => Invocant::Expr,
        }
    }

    /// A plugin-routed token: `plugin` names the emitting plugin (provenance),
    /// `token` is the class key it already transformed (e.g. a camelized Mojo
    /// controller name), and `match_mode` says how core matches it to a class.
    pub fn bridged(
        plugin: impl Into<String>,
        token: impl Into<String>,
        match_mode: BridgedMatch,
    ) -> Self {
        Invocant::Bridged { plugin: plugin.into(), token: token.into(), match_mode }
    }

    /// The receiver as the source spells it, where it is a name or a part
    /// of a variable: `None` for an expression and for a plugin's token.
    pub fn as_name(&self) -> Option<&InvocantName> {
        match self {
            Invocant::Name(n) | Invocant::Place { name: n, .. } => Some(n),
            Invocant::Class(c) => Some(&c.written),
            Invocant::Expr | Invocant::Bridged { .. } | Invocant::Marked(_) => None,
        }
    }

    /// Whether the code writes the value or class the method runs on, so
    /// its class is the code's claim: not the class the body itself runs on
    /// (`__PACKAGE__`, `shift`), and not a plugin's token.
    pub fn is_stated_by_code(&self) -> bool {
        match self {
            Invocant::Name(n) | Invocant::Place { name: n, .. } => {
                matches!(n.classify(), InvocantText::Bareword(_) | InvocantText::Scalar(_))
            }
            Invocant::Expr | Invocant::Class(_) => true,
            Invocant::Bridged { .. } | Invocant::Marked(_) => false,
        }
    }

    /// The receiver's place, when it is a part of a variable.
    pub fn place(&self) -> Option<&crate::model::file_analysis::Place> {
        match self {
            Invocant::Place { place, .. } => Some(place),
            Invocant::Name(_) | Invocant::Expr | Invocant::Class(_) | Invocant::Bridged { .. } | Invocant::Marked(_) => None,
        }
    }

    pub fn is_bridged(&self) -> bool {
        matches!(self, Invocant::Bridged { .. } | Invocant::Marked(_))
    }
}

impl Default for Invocant {
    fn default() -> Self {
        Invocant::Name(InvocantName::default())
    }
}

/// The text of a method-call invocant, classified once. Consumers match
/// the variant instead of re-deriving the shape with sigil/keyword string
/// checks at each site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvocantText<'a> {
    /// `$obj` — a scalar variable, carried WITHOUT its sigil (only a
    /// scalar can dispatch, so the `$` is content-free). Its class comes
    /// from inference, never from the spelling — bag lookups key on the
    /// original sigiled text the caller still holds.
    Scalar(&'a str),
    /// `__PACKAGE__` — the enclosing package.
    CurrentPackage,
    /// `shift` / `$_[0]` / `@_[0]` — the method's own receiver argument
    /// read positionally (`my $self = shift`); resolves to the enclosing
    /// class. Not real variables — the bag has no witness for them.
    PositionalReceiver,
    /// `@list` / `%h` — not a legal invocant (Perl methods dispatch on a
    /// scalar or a class), but tree-sitter-perl's tolerant grammar still
    /// parses `@list->m` as a method call, and mid-edit completion text
    /// can spell anything. Unresolvable by construction; consumers
    /// answer `None`, never a class.
    NonScalar(&'a str),
    /// Anything else — a bareword: a class name, or a class-returning
    /// zero-arg sub (`app->routes`).
    Bareword(&'a str),
}

impl<'a> InvocantText<'a> {
    /// Classify invocant text. Callers with a node in hand canonicalize
    /// FIRST (`cst::canonical_var_name` — the grammar's `varname` child
    /// already strips `${...}` brace spellings); this never re-derives
    /// node structure from text.
    pub fn parse(text: &'a str) -> Self {
        match text {
            t if is_current_package_token(t) => Self::CurrentPackage,
            "shift" | "$_[0]" | "@_[0]" => Self::PositionalReceiver,
            t if t.starts_with('$') => Self::Scalar(&t[1..]),
            t if t.starts_with('@') || t.starts_with('%') => Self::NonScalar(&t[1..]),
            t => Self::Bareword(t),
        }
    }
}

/// A method-call name token (`$obj->Foo::Bar::m`, `$self->SUPER::m`,
/// `->::m`, `->m`), parsed once. Consumers match the variant instead of
/// re-deriving qualifier semantics with string ops — the qualifier's
/// *meaning* (SUPER is not a class; `::` is the `main` shorthand; anything
/// else is the literal dispatch package) lives here and nowhere else.
///
/// Scope: method tokens only. Function/decl names (`Foo::bar()`, glob
/// splices, `our @Pkg::EXPORT`) have no SUPER keyword — they keep
/// `file_analysis::split_qualified`, the raw `(package, basename)` seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodToken<'a> {
    /// `m` — dispatch starts at the invocant's class.
    Bare(&'a str),
    /// `SUPER::m` — the one qualifier that does NOT name a class: dispatch
    /// starts at the parents of the package the call is *written* in
    /// (and there may be several).
    Super(&'a str),
    /// `::m` — `main::` shorthand; the dispatch package is `main`.
    Main(&'a str),
    /// `Foo::Bar::m` — the qualifier is the literal dispatch package.
    Qualified { package: &'a str, name: &'a str },
}

impl<'a> MethodToken<'a> {
    pub fn parse(token: &'a str) -> Self {
        match token.rsplit_once(PERL_SEP) {
            None => Self::Bare(token),
            Some(("SUPER", tail)) => Self::Super(tail),
            Some(("", tail)) => Self::Main(tail),
            Some((pkg, tail)) => Self::Qualified { package: pkg, name: tail },
        }
    }

    /// The bare method name — the tail after any qualifier.
    pub fn name(&self) -> &'a str {
        match self {
            Self::Bare(n) | Self::Super(n) | Self::Main(n) => n,
            Self::Qualified { name, .. } => name,
        }
    }

    /// The literal dispatch package, when the qualifier names one.
    /// `None` for `Bare` (the invocant decides) and `Super` (the writing
    /// package's parent MRO decides — resolving it needs ancestry).
    pub fn literal_package(&self) -> Option<&'a str> {
        match self {
            Self::Qualified { package, .. } => Some(package),
            Self::Main(_) => Some("main"),
            Self::Bare(_) | Self::Super(_) => None,
        }
    }
}

/// The name an anonymous sub's scope and symbol carry.
pub const ANONYMOUS_SUB: &str = "(anon)";

/// The name of the `nth` callable (from 1) a package runs in the place of
/// its method `method` (`around`). No call spells it, and nothing reads the
/// method back out of it: a lookup makes the name it asks for.
pub fn wrapper_name(method: &str, nth: u32) -> String {
    format!("(around {nth} {method})")
}

/// The name of the callable that says what `callable` passes to parameter
/// `nth` (from 0) of the callback it takes as `argument`: a place (from 0),
/// or the name a call may pass it by. A declaration that says so has one,
/// returning that type, so whoever makes the call reads it as it reads what
/// `callable` itself returns. No call spells it. A constructor's is under
/// `None`, for a construction never names it.
pub fn handed_name(callable: Option<&str>, argument: &str, nth: usize) -> String {
    format!("(argument {nth} of {argument} to {})", callable.unwrap_or("(construction)"))
}

/// The name of the callable that says what `callable` leaves in the variable
/// it takes by reference as `argument`, spelled as [`handed_name`] spells its
/// own. A parameter taken by value has none, so a call finds nothing there and
/// its variable keeps what it held.
pub fn left_name(callable: Option<&str>, argument: &str) -> String {
    format!("(left in {argument} by {})", callable.unwrap_or("(construction)"))
}

/// Whether a method token re-dispatches to the next class (`next::method`,
/// `maybe::next::method`): a call of the method the enclosing sub is, which
/// the token never names.
pub fn is_next_method_token(token: &str) -> bool {
    matches!(token, "next::method" | "maybe::next::method")
}

#[cfg(test)]
mod tests {
    use super::{is_bareword_class_name, InvocantText, MethodToken, PERL_SPELLINGS};
    use crate::model::file_analysis::{ClassSpelling, NameSpellings};

    #[test]
    fn a_pattern_captures_where_perl_opens_a_group() {
        use super::pattern_captures;
        for text in ["(a)", "a|(b)", "(?<n>a)", "(?'n'a)", "(?P<n>a)", "(?:a(b))", "[(](a)", "[]](a)", "[[:alpha:](](a)", "(?#x)(a)", "\\\\(a)"] {
            assert!(pattern_captures(text), "{text}");
        }
        for text in ["a", "\\(a\\)", "(?:a)", "(?=a)", "(?<=a)", "(?<!a)", "(?i)a", "[(a)]", "[](a)]", "[^](a)]", "(*SKIP)", "(?#(a)"] {
            assert!(!pattern_captures(text), "{text}");
        }
    }

    #[test]
    fn a_prototype_names_the_slots_a_call_fills() {
        let slots = |proto: &str| super::prototype_params(proto).into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(slots("&@"), ["&", "@"]);
        assert_eq!(slots("\\@$;$"), ["\\@", "$", "$"]);
        assert_eq!(slots("\\[$@%];_"), ["\\[$@%]", "_"]);
        assert_eq!(slots(" "), [""; 0]);
    }

    #[test]
    fn a_name_through_core_is_the_builtins() {
        use super::core_function;
        assert_eq!(core_function("CORE::push"), "push");
        assert_eq!(core_function("push"), "push");
        assert_eq!(core_function("Foo::push"), "Foo::push");
        // The sub a module put in the builtin's place.
        assert_ne!(core_function("CORE::GLOBAL::push"), "push");
    }

    #[test]
    fn a_pattern_holds_code_where_perl_reads_it() {
        use super::pattern_holds_code;
        for code in ["(?{ 1 })", "a(??{ $r })", "(*{ 1 })", "[a](?{1})", r"\\(?{1})", "(?# note )(?{1})", r"[\]](?{1})", "[]a](?{1})", "[^]](?{1})", "[(?{1})", "[[:alpha:]](?{1})"] {
            assert!(pattern_holds_code(code), "{code}");
        }
        for text in [r"\(?{", r"\\\(?{", "[(?{]", "[](?{]", r"[\](?{]", "(?# (?{ )", "(?:a)", "(a)?{2}", "", r"\"] {
            assert!(!pattern_holds_code(text), "{text}");
        }
    }

    #[test]
    fn a_sub_name_states_its_role() {
        use super::sub_flags;
        use crate::model::file_analysis::{SymKind, SymbolFlags as F};
        let none = crate::model::file_analysis::SymbolDetail::None;
        let role = |n: &str| sub_flags(SymKind::Method, n, &none) & (F::INTERNAL | F::HOOK);
        for hook in ["DESTROY", "AUTOLOAD", "BUILDARGS", "MODIFY_CODE_ATTRIBUTES", "DEBUG", "V2", "import", "unimport"] {
            assert_eq!(role(hook), F::HOOK, "{hook}");
        }
        for internal in ["_build_sku", "__helper", "_"] {
            assert_eq!(role(internal), F::INTERNAL, "{internal}");
        }
        for public in ["new", "display_name", "Price", "isA", "importer"] {
            assert_eq!(role(public), F::empty(), "{public}");
        }
        assert!(sub_flags(SymKind::Method, "new", &none).contains(F::CONSTRUCTOR));
        // a variable's name says nothing
        assert_eq!(sub_flags(SymKind::Variable, "_x", &none), F::empty());
    }

    /// `CORE`, `CORE::GLOBAL` and `builtin` are Perl's runtime namespaces;
    /// a namespace another language spells the same is its own.
    #[test]
    fn runtime_namespaces_are_perls_own() {
        use super::{conventions_of, PERL_CONVENTIONS};
        for core in ["CORE", "CORE::GLOBAL"] {
            let functions = PERL_CONVENTIONS.runtime_functions(core);
            assert!(functions.contains(&"say") && functions.contains(&"push"), "{core}: {functions:?}");
        }
        let builtin = PERL_CONVENTIONS.runtime_functions("builtin");
        assert!(builtin.contains(&"true") && !builtin.contains(&"say"), "{builtin:?}");
        for other in ["COREX", "CORE::GLOBALS", "CORE::Foo", "Builtin", "main", ""] {
            assert!(PERL_CONVENTIONS.runtime_functions(other).is_empty(), "{other:?}");
        }
        assert!(conventions_of("php").runtime_functions("CORE").is_empty());
    }

    #[test]
    fn a_nearly_same_name_keeps_its_frame() {
        let near = |a, b| super::nearly_same_name(a, b, &PERL_SPELLINGS);
        assert!(near("PPI::Token::Subscript", "PPI::Structure::Subscript"));
        assert!(near("B::Special", "B::SPECIAL"));
        assert!(near("App::A::B::Row", "App::C::D::Row"));
        for other in ["PPI::Token::Subscript", "PPI::Subscript", "XML::Token::Subscript", "PPI::Token::Structure"] {
            assert!(!near("PPI::Token::Subscript", other), "{other}");
        }
    }

    #[test]
    fn the_ref_builtin_is_read_through_core() {
        assert!(super::is_ref_builtin("ref") && super::is_ref_builtin("CORE::ref"));
        assert!(!super::is_ref_builtin("Foo::ref") && !super::is_ref_builtin("CORE::GLOBAL::ref"));
    }

    #[test]
    fn bareword_class_name_rejects_computed_receivers() {
        for ok in ["Foo", "Foo::Bar", "_Private", "DBIx::Class::ResultSet", "a1"] {
            assert!(is_bareword_class_name(ok, &PERL_SPELLINGS), "{ok} should be a class name");
        }
        // The DBIC `(ref $self)->new` idiom parses to these — never a class.
        for bad in ["(ref $self)", "(", "(ref $self", "$self", "1Foo", "Foo::", ""] {
            assert!(!is_bareword_class_name(bad, &PERL_SPELLINGS), "{bad:?} must NOT be a class name");
        }
    }

    /// Each language's names split on ITS separator and keep ITS sigils —
    /// never another's. A php-shaped language declares `\` and `$`; a
    /// JavaScript-shaped one declares nothing, so `$el` is identifier text.
    #[test]
    fn a_name_splits_on_its_own_language_s_spellings_only() {
        let php = NameSpellings {
            namespace_sep: Some(std::borrow::Cow::Borrowed("\\")),
            sigils: std::borrow::Cow::Borrowed(&['$']),
            class_spelling: ClassSpelling::UseMap,
            ..NameSpellings::NONE
        };
        assert_eq!(super::split_qualified("App\\Models\\User", &php), (Some("App\\Models"), "User"));
        assert_eq!(super::name_match_key("App\\Models\\User", &php), "User");
        assert_eq!(super::name_match_key("$App\\x", &php), "$x");
        // An empty qualifier stays empty where the language names no root.
        assert_eq!(super::split_qualified_var("$\\x", &php), Some(("", "$x".to_string())));
        assert_eq!(super::split_qualified_var("$::x", &PERL_SPELLINGS), Some(("main", "$x".to_string())));
        assert_eq!(super::split_qualified_var("@Foo::Bar::l", &PERL_SPELLINGS), Some(("Foo::Bar", "@l".to_string())));
        assert_eq!(super::split_qualified_var("$x", &PERL_SPELLINGS), None);
        assert!(is_bareword_class_name("App\\Support\\Str", &php));
        assert!(is_bareword_class_name("\\A\\F", &php), "an absolute spelling is a class token");
        assert!(!is_bareword_class_name("(new Coll([1]))", &php));
        assert!(!is_bareword_class_name("A\\", &php));
        // Perl's `::` is not php's separator and php's `\` is not Perl's.
        assert_eq!(super::split_qualified("Foo::Bar", &php), (None, "Foo::Bar"));
        assert_eq!(super::split_qualified("App\\User", &PERL_SPELLINGS), (None, "App\\User"));
        assert_eq!(super::split_qualified("Foo::Bar::baz", &PERL_SPELLINGS), (Some("Foo::Bar"), "baz"));
        assert_eq!(super::name_match_key("$Foo::x", &PERL_SPELLINGS), "$x");
        let js = NameSpellings::NONE;
        assert_eq!(super::name_match_key("$el", &js), "$el", "no sigils declared: `$` is identifier text");
        assert_eq!(super::split_qualified("a.b", &js), (None, "a.b"));
        // A separator does not make a use-map language: Perl qualifies with
        // `::` and every spelling is its own identity.
        assert_eq!(PERL_SPELLINGS.use_map_sep(), None);
        assert_eq!(php.use_map_sep(), Some("\\"));
    }

    #[test]
    fn invocant_text_variants() {
        // Scalar carries the bare name — the sigil is content-free since
        // only a scalar can dispatch.
        assert_eq!(InvocantText::parse("$obj"), InvocantText::Scalar("obj"));
        assert_eq!(InvocantText::parse("@list"), InvocantText::NonScalar("list"));
        assert_eq!(InvocantText::parse("%h"), InvocantText::NonScalar("h"));
        assert_eq!(InvocantText::parse("__PACKAGE__"), InvocantText::CurrentPackage);
        assert_eq!(InvocantText::parse("shift"), InvocantText::PositionalReceiver);
        assert_eq!(InvocantText::parse("$_[0]"), InvocantText::PositionalReceiver);
        assert_eq!(InvocantText::parse("@_[0]"), InvocantText::PositionalReceiver);
        assert_eq!(InvocantText::parse("Foo::Bar"), InvocantText::Bareword("Foo::Bar"));
    }

    #[test]
    fn method_token_variants() {
        assert_eq!(MethodToken::parse("m"), MethodToken::Bare("m"));
        assert_eq!(MethodToken::parse("SUPER::m"), MethodToken::Super("m"));
        assert_eq!(MethodToken::parse("::m"), MethodToken::Main("m"));
        assert_eq!(
            MethodToken::parse("Foo::Bar::m"),
            MethodToken::Qualified { package: "Foo::Bar", name: "m" }
        );
        // SUPER is only the keyword when it is the WHOLE qualifier.
        assert_eq!(
            MethodToken::parse("Foo::SUPER::m"),
            MethodToken::Qualified { package: "Foo::SUPER", name: "m" }
        );
    }

    #[test]
    fn method_token_projections() {
        assert_eq!(MethodToken::parse("SUPER::m").name(), "m");
        assert_eq!(MethodToken::parse("Foo::Bar::m").literal_package(), Some("Foo::Bar"));
        assert_eq!(MethodToken::parse("::m").literal_package(), Some("main"));
        assert_eq!(MethodToken::parse("SUPER::m").literal_package(), None);
        assert_eq!(MethodToken::parse("m").literal_package(), None);
    }
}
