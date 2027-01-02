//! Core vocabulary types: spans, scopes, symbols, refs, deref stacks — the
//! serde-cacheable building blocks every layer speaks.

use super::*;

// ---- Serde proxy for tree_sitter::Point ----

/// Remote-derive proxy for `tree_sitter::Point`, which doesn't implement serde.
/// Fields mirror `Point` exactly — use `#[serde(with = "PointDef")]` on Point fields.
#[derive(Serialize, Deserialize)]
#[serde(remote = "Point")]
pub(crate) struct PointDef {
    pub row: usize,
    pub column: usize,
}

/// Helper module for `Option<Point>` serialization via the remote-derived proxy.
pub(crate) mod point_opt_serde {
    use super::PointDef;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use tree_sitter::Point;

    pub fn serialize<S: Serializer>(val: &Option<Point>, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct W<'a>(#[serde(with = "PointDef")] &'a Point);
        val.as_ref().map(W).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Point>, D::Error> {
        #[derive(Deserialize)]
        struct W(#[serde(with = "PointDef")] Point);
        Option::<W>::deserialize(d).map(|o| o.map(|W(p)| p))
    }
}

// ---- Shared types ----

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Ord, Eq, Hash, Serialize, Deserialize)]
pub struct Span {
    #[serde(with = "PointDef")]
    pub start: Point,
    #[serde(with = "PointDef")]
    pub end: Point,
}


/// A single `#define` — the identity/navigation lane's view of a macro (the
/// type lane models the same `#define` as a `TypeName` edge; this is the
/// symbol/edge side goto-def consults). One per `#define`, so a config-variant
/// macro `#define`d N times under N different `#if`s is N `MacroDef`s sharing a
/// name — the complete set `cpp_macro_model` ranks. `#[serde(default)]` on the
/// field: cache blobs written before this lane deserialize with no macro defs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroDef {
    pub name: String,
    /// `Some(params)` = function-like; `None` = object-like.
    pub params: Option<Vec<String>>,
    pub body: String,
    /// Enclosing `#if`/`#ifdef`/`#else` conditions, OUTERMOST first — the config
    /// guard trail (`cpp_macro_model`). Empty = unconditional. What the
    /// reachability rank is computed from.
    pub guards: Vec<String>,
    /// The `#define NAME` span — where goto-def lands.
    pub selection_span: Span,
    /// A direct-delegation wrapper's callee: when the body is a single call
    /// `G(args)`, `Some("G")` — the see-through target goto-def also offers
    /// (`SvREFCNT_inc → Perl_SvREFCNT_inc`). `None` otherwise.
    pub delegate: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoldRange {
    pub start_line: usize,
    pub end_line: usize,
    pub kind: FoldKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FoldKind {
    Region,
    Comment,
}

// ---- IDs ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ScopeId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Ord, Eq, Hash, Serialize, Deserialize)]
pub struct SymbolId(pub u32);

// ---- Scope ----

/// A name a callable body takes from outside it (`Scope::captures`).
/// By value, the body holds the variable as it stood at the body's making;
/// by reference, the body's name IS the outer variable: no local is
/// declared, a write inside writes it, and the later-running rules
/// (`docs/adr/cfg-tier.md` §Later-running bodies) apply as to any variable
/// the body reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capture {
    pub name: String,
    pub from: CaptureFrom,
    pub by: CaptureBy,
}

/// Where a captured name is looked up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptureFrom {
    /// The code around the body (php's `use`, python's `nonlocal`).
    Enclosing,
    /// The file's top level, past every callable around the body (php's
    /// and python's `global`).
    Module,
}

/// How a captured name binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptureBy {
    Value,
    Reference,
}


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scope {
    pub id: ScopeId,
    pub parent: Option<ScopeId>,
    pub kind: ScopeKind,
    pub span: Span,
    /// The enclosing package/class name at this scope level.
    /// For `package Foo;` regions, this is "Foo".
    /// Inherited from parent when not overridden.
    pub package: Option<String>,
    /// The callable this scope is the body of (a Sub / Method scope's own
    /// symbol), minted when the scope is pushed. The one hop from a scope
    /// to its parameters — `binding_site_of`, the enclosing-callable
    /// question — so neither is a span scan. `None` for every other scope.
    #[serde(default)]
    pub owner: Option<SymbolId>,
    /// A bare name in this scope may leave the member receiver unwritten:
    /// the language's rule, stated by the capture that mints the scope
    /// (`@scope.sub.implicit_receiver`). The chain carries it, so a block or
    /// lambda nested in such a body elides too. Whether a class is there is
    /// resolution: a free function's body carries the flag and its owner
    /// names no package, so nothing binds.
    #[serde(default)]
    pub implicit_receiver: bool,
    /// The method whose object this body runs on: the nearest enclosing
    /// method's, a closure inside one included; `None` in a class-level
    /// (`STATIC`) method and in code no method encloses. What every site
    /// that refers to the object reads (`docs/adr/capture-vocabulary.md`).
    /// Minted by the pack extractor; Perl's receiver is a parameter.
    #[serde(default)]
    pub runs_on: Option<SymbolId>,
    /// A body that sees no variable of the code around it but the ones it
    /// captures (`@scope.sub.closed`: php's functions, methods and
    /// closures). Read through `variable_lookup_chain`.
    #[serde(default)]
    pub closed: bool,
    /// A callable body its caller runs where it is written, before the
    /// call returns (a plugin's callback contract, `runs: once`): control
    /// flows through it as through a block, so what it writes reaches past
    /// the call by the joins around it.
    #[serde(default)]
    pub in_place: bool,
    /// The names this body takes from outside it, each saying from where
    /// and how (`@closure.capture[.ref|.global]`): php's `use ($x)` /
    /// `use (&$x)` / `global $x`, python's `nonlocal x` / `global x`.
    #[serde(default)]
    pub captures: Vec<Capture>,
    /// The names declared in this scope are in force only for code
    /// written directly in it (`@scope.direct`): a use inside a callable,
    /// or inside another such scope, nested here looks past the scope, as
    /// Python's class body does for its methods and its nested classes.
    /// Read through `lookup_chain`, the one walk every name lookup takes,
    /// so a language states the rule once.
    #[serde(default)]
    pub direct: bool,
    /// The lexical pragma switches made in this scope, in source order
    /// (`use strict 'vars'`, `no autovivification`). A nested scope
    /// inherits each hint in force where it opens, and its own switches
    /// end with it.
    #[serde(default)]
    pub hints: Vec<HintSwitch>,
}

/// One switch of a lexical hint: from `at` on, `hint` is on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HintSwitch {
    #[serde(with = "PointDef")]
    pub at: Point,
    pub hint: LexicalHint,
    pub on: bool,
}

/// A compile-time pragma bit, lexically scoped the way `$^H` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LexicalHint {
    /// Every variable must be declared (`strict 'vars'`).
    RequireDeclaration,
    /// Accesses of this kind through undef don't autovivify
    /// (`no autovivification` and its categories).
    NoVivify(VivifyAccess),
    /// A vivification an on `NoVivify` category avoids dies instead
    /// (`no autovivification 'strict'`).
    VivifyStrict,
    /// A string used as a reference names a package variable (`no strict
    /// 'refs'`). Off everywhere else, even where no `use strict` is in
    /// force: code that wants symbolic references says so.
    SymbolicRefs,
    /// A pattern runs the code blocks held in the variables it interpolates
    /// (`use re 'eval'`).
    PatternsRunText,
    /// A sub declared here may take over a name on purpose (`no warnings
    /// 'redefine'`).
    RedefinesSubs,
    /// A method call on a value that is no object runs a class picked for
    /// its kind, instead of dying (`use autobox`).
    MethodsOnPlainValues,
}

/// An autovivification category: how an element access reaches through
/// its receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VivifyAccess {
    /// An rvalue read (`$y = $x->{k}`).
    Fetch,
    /// An lvalue (`$x->{k} = v`, a sub argument, a `foreach` list).
    Store,
    /// Under `exists`.
    Exists,
    /// Under `delete`.
    Delete,
}

/// The category an element access falls in, as far as its syntax says.
/// Perl decides lvalue-ness per op (a sub's arguments and `sprintf`'s are
/// lvalues, `join`'s are not), so a context the syntax can't place is
/// either, and dies only where both would.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VivifyContext {
    Is(VivifyAccess),
    FetchOrStore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeKind {
    File,
    /// `class Foo { ... }` block.
    Class { name: String },
    /// `sub foo { ... }` block.
    Sub { name: String },
    /// `method foo { ... }` block.
    Method { name: String },
    /// Bare `{ ... }`, if/while/for bodies, etc.
    Block,
    /// `for my $x (...) { }` — loop variable scoped to block.
    ForLoop { vars: Vec<String> },
    /// The expression a statement or a call runs once per element
    /// (`EXPR for LIST`, `map EXPR, LIST`): the topic is bound in it, and
    /// nothing is declared in it. A `my` there is the scope's around it.
    Pass,
}

impl ScopeKind {
    /// A callable's body: the boundary `callable_reach` ends at.
    pub fn is_callable(&self) -> bool {
        matches!(self, ScopeKind::Sub { .. } | ScopeKind::Method { .. })
    }
}

// ---- Package context ----

/// How loud a plugin's diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LintSeverity {
    Error,
    Warning,
    Info,
    Hint,
}

/// One plugin-emitted diagnostic — the payload of
/// `EmitAction::Diagnostic`, stamped with the emitting plugin's id.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginDiagnostic {
    pub message: String,
    pub span: Span,
    pub severity: LintSeverity,
    /// Diagnostic code shown in the editor (e.g. `"ddp-debug-left"`).
    pub code: String,
    /// Emitting plugin id — surfaced as the diagnostic source.
    pub plugin_id: String,
}

/// One section of a file's namespace lane (`FileAnalysis::namespace_ranges`):
/// the namespace a declaration puts in force over a range — Perl's
/// `package Foo;` / `class Foo { … }`, PHP's `namespace A;` / `namespace A
/// { … }`, a Python module's whole file. Independent of the lexical scope
/// tree: `package Foo;` is not a lexical boundary in Perl, so collapsing
/// the two would force shims (lift `my` past the package "scope", merge
/// buckets in the outline).
///
/// Written through `OpenSections`, read through `Nested::at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamespaceRange {
    pub namespace: String,
    pub span: Span,
    pub kind: SectionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SectionKind {
    /// `package Foo;` / `namespace A;` — in force until the next statement
    /// form in the same region, or the region's end.
    Statement,
    /// `package Foo { … }` / `namespace A { … }` — span equals the block.
    Block,
}

/// Orders spans that hold one point innermost first: the latest start, then
/// the earliest end. Nested spans order by containment whatever their size
/// in rows, so two spans ending on one row never tie.
pub fn inner_first(span: &Span) -> (std::cmp::Reverse<Point>, Point) {
    (std::cmp::Reverse(span.start), span.end)
}

/// The callable whose body is `from` or encloses it: the first scope up the
/// chain that names its owner.
pub fn owning_callable(scopes: &[Scope], from: Option<ScopeId>) -> Option<SymbolId> {
    owning_callable_where(scopes, from, |_| true)
}

/// The nearest callable around `from` that `is` holds of.
pub fn owning_callable_where(scopes: &[Scope], from: Option<ScopeId>, is: impl Fn(SymbolId) -> bool) -> Option<SymbolId> {
    let mut cur = from;
    while let Some(id) = cur {
        let sc = scopes.get(id.0 as usize)?;
        if let Some(owner) = sc.owner.filter(|&s| is(s)) {
            return Some(owner);
        }
        cur = sc.parent;
    }
    None
}

/// How many scopes enclose `id` (the file scope is 0). "Nearer" between two
/// scopes on one chain is the deeper one; a span's size never says so.
pub fn scope_depth(scopes: &[Scope], id: ScopeId) -> usize {
    std::iter::successors(scopes.get(id.0 as usize).and_then(|s| s.parent), |p| {
        scopes.get(p.0 as usize).and_then(|s| s.parent)
    })
    .count()
}

/// The statement-form sections a builder's walk still has running, by the
/// region depth each was declared at — the one closing rule both builders
/// write their lane by. A region is whatever bounds a statement form in
/// the language (a Perl `{ … }` block, a pack scope); depth is how many
/// enclose the declaration.
#[derive(Debug, Default, Clone)]
pub struct OpenSections(Vec<RunningSection>);

/// One statement-form section still running. It holds the lane index, not
/// a reference, because the lane keeps growing while the section runs.
#[derive(Debug, Clone, Copy)]
struct RunningSection {
    /// Regions enclosing the declaration.
    depth: usize,
    /// Its entry in the namespace lane.
    lane_index: usize,
}

impl OpenSections {
    /// A statement form at `start`, `depth` regions deep: in force to
    /// `region_end` — the end of the region it is written in — and ending
    /// every section still running at its depth or deeper where it starts.
    /// A section only ever shortens: one a closed deeper region left
    /// behind keeps that region's end.
    pub fn open_statement(
        &mut self,
        lane: &mut Nested<NamespaceRange>,
        namespace: String,
        start: Point,
        region_end: Point,
        depth: usize,
    ) {
        while let Some(running) = self.0.pop_if(|r| r.depth >= depth) {
            lane.edit(running.lane_index, |section| section.span.end = section.span.end.min(start));
        }
        self.0.push(RunningSection { depth, lane_index: lane.len() });
        lane.push(NamespaceRange { namespace, span: Span { start, end: region_end }, kind: SectionKind::Statement });
    }

    /// A braced form: its block is its section, and it ends nothing.
    pub fn push_block(lane: &mut Nested<NamespaceRange>, namespace: String, span: Span) {
        lane.push(NamespaceRange { namespace, span, kind: SectionKind::Block });
    }
}

// ---- Namespace ----

/// Origin tag for symbols and refs: native Perl vs produced by a framework
/// rule (built-in or plugin). Downstream features (completion bucketing,
/// diagnostic suppression, plugin-aware rename) read this tag instead of
/// reconstructing provenance from names and positions.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Namespace {
    /// Native Perl: subs, variables, packages, classes, hash keys extracted
    /// directly from the CST by the builder.
    Language,
    /// Produced by a framework plugin. `id` is the plugin identifier
    /// (e.g. `"mojo-base"`, `"moo"`, `"dbic-columns"`), allowing per-plugin
    /// filtering, rename coordination, and diagnostic attribution.
    Framework { id: String },
}

impl Default for Namespace {
    fn default() -> Self { Self::Language }
}

impl Namespace {
    pub fn framework(id: impl Into<String>) -> Self {
        Self::Framework { id: id.into() }
    }

    pub fn is_framework(&self) -> bool {
        matches!(self, Self::Framework { .. })
    }
}

impl Span {
    /// `other` lies within this span (inclusive at both ends).
    pub fn contains(&self, other: &Span) -> bool {
        (self.start.row, self.start.column) <= (other.start.row, other.start.column)
            && (other.end.row, other.end.column) <= (self.end.row, self.end.column)
    }
}

/// How a language spells names: the separator its qualified names split on
/// and the sigils its variables carry. Every key function
/// (`split_qualified`, `name_match_key`, `is_bareword_class_name`) takes
/// the spellings of the language whose name it is handling, so no
/// separator or sigil is ever assumed and no language's spelling can
/// mis-key another's. Perl declares its own (`conventions::PERL_SPELLINGS`)
/// exactly as a pack declares its (`LangPack::names`); an analysis carries
/// the ones it was built under (`PackFacts::names`). Borrowed for the
/// languages the binary declares, owned when read back from a blob.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct NameSpellings {
    /// The namespace separator (`::`, `\`); `None` for a language whose
    /// names are never qualified (a flat linkage).
    pub namespace_sep: Option<std::borrow::Cow<'static, str>>,
    /// Variable sigils a name may lead with (`$`, `@`, `%`); a language
    /// with none declares none, so a `$` in its identifiers is identifier
    /// text.
    pub sigils: std::borrow::Cow<'static, [char]>,
    /// What a written class spelling denotes.
    pub class_spelling: ClassSpelling,
    /// The package an empty qualifier names (Perl's `$::x` is `$main::x`);
    /// `None` keeps the empty qualifier as written.
    pub root_package: Option<std::borrow::Cow<'static, str>>,
    /// How a use-map language's import rows bind — read by the extractor
    /// as it mints each row, never by a consumer.
    pub imports: ImportRule,
    /// What calling a name that is a class does.
    ///
    /// TODO(names-class-predicate): a per-language switch a consumer reads
    /// (`FileAnalysis::class_named_by_call`). The rule belongs in the
    /// language's query document, as a `#names-class?` predicate on the
    /// call pattern that is decided at query time; this field and
    /// `ClassCall` go when it does.
    pub class_call: ClassCall,
    /// Which class a site's code belongs to (`FileAnalysis::package_at`).
    pub enclosing_class: EnclosingClass,
    /// Whether a member access reaches an instance's slots
    /// (`FileAnalysis::slot_class_of`).
    pub instance_slots: InstanceSlots,
    /// Which of a callable's parameters a member call's receiver binds.
    #[serde(default)]
    pub receiver: ReceiverParam,
    /// The method a call of an object runs (php's `__invoke`, python's
    /// `__call__`); `None` where calling one runs none.
    #[serde(default)]
    pub called_object: Option<std::borrow::Cow<'static, str>>,
    /// The methods that run for a call of one the class doesn't have (Perl's
    /// `AUTOLOAD`, php's `__call`): with one, any method may be there.
    #[serde(default)]
    pub called_missing: std::borrow::Cow<'static, [std::borrow::Cow<'static, str>]>,
    /// Whether a call finds a callable whatever the case of its name (php:
    /// `$dog->BARK()` runs `bark`).
    #[serde(default)]
    pub calls_ignore_case: bool,
    /// What parts a class from its method in a string that is called
    /// (php's `'Dog::make'`), in a language where a string names the function
    /// it is called as and a list of an object and a name that object's
    /// method. `None` where neither is callable.
    #[serde(default)]
    pub called_name: Option<std::borrow::Cow<'static, str>>,
}

/// Which parameter a member call's receiver fills. The written arguments
/// fill the rest in order, so a call's place names a parameter only once
/// the receiver's is set aside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ReceiverParam {
    /// The one the signature declares as the receiver (python's `self`),
    /// or none (php's `$this` is no parameter).
    #[default]
    Declared,
    /// The first, whatever its name: Perl's receiver is `$_[0]`, so
    /// `my $c = shift` takes it as surely as `my $self = shift`.
    First,
}

/// Whether a language's member access (`obj.x`) reaches the slots an
/// instance holds (a class-owned `HashKeyDef`) as well as its class's
/// members. A language declares it on its spellings; the member walk reads
/// the value and never asks which language it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum InstanceSlots {
    /// Member access reaches only the class's members. Perl's slots are
    /// reached by `$obj->{key}`, a syntax of their own.
    #[default]
    Apart,
    /// Member access reads the instance's slots first, then its class's
    /// members, ancestors included in each: Python's instance `__dict__`
    /// before the class.
    BeforeClass,
}

/// Where a language's code finds the class it belongs to — the class
/// `$self` / `$this` names, the outline container, the package a trigger
/// view gates on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum EnclosingClass {
    /// The innermost scope a class body names. A namespace only qualifies
    /// names: PHP's `namespace App;` and a Python module hold classes, and
    /// the class is the body they declare.
    #[default]
    ScopeChain,
    /// The namespace in force: Perl's `package Foo;` makes the code after
    /// it Foo's, so the namespace lane answers.
    NamespaceInForce,
}

/// What a construction's reference to its constructor is keyed by, so a
/// constructor's references know where to look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ConstructionKey {
    /// The constructor's own name: the site calls it by name (Perl's
    /// `Foo->new`), like any other call.
    #[default]
    Constructor,
    /// The class the site spells (php's `new Foo`, python's `Foo()`): the
    /// site never names its constructor, so a constructor's references are
    /// retrieved under the classes that construct through it — a
    /// `RefKind::MethodCall::constructs` ref, or a call whose name is a
    /// class where calling a class constructs it.
    Class,
}

/// What a call whose callee names a class means in a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ClassCall {
    /// It is a function call like any other: construction has a syntax of
    /// its own (PHP's `new Foo`, Perl's `Foo->new`), so `Foo()` never
    /// reaches the class.
    #[default]
    FunctionCall,
    /// It constructs an instance: Python's `User()`, C++'s functional
    /// cast `Foo(x)`.
    Constructs,
}

/// A use-map language's import semantics, as data the extractor mints a
/// row by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct ImportRule {
    pub reach: ImportReach,
    pub prefix: ImportPrefix,
    pub binds: ImportBinding,
}

/// What an import at a module's top level makes of the imported name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ImportBinding {
    /// A spelling local to the importing file (PHP's `use`): no other
    /// file can name the class through it.
    #[default]
    Local,
    /// A member of the importing module, which another file reaches by
    /// the module's name (Python's `from .core import Group` in
    /// `click/__init__.py` makes `click.Group` the class `click.core.Group`).
    ModuleMember,
}

/// Where in its scope a row binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ImportReach {
    /// Its whole scope and namespace section, wherever it is written
    /// (PHP's `use`, resolved at compile time).
    #[default]
    Section,
    /// From the import statement onward (Python's `import`, a statement
    /// that runs): a site above it never sees the row.
    FromImport,
}

/// What a relative import's level (the separators an `@import.relative`
/// capture holds) climbs from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ImportPrefix {
    /// Nothing: every module path is absolute (PHP's `use \A\B` is `A\B`).
    #[default]
    Absolute,
    /// The file's own package, one level up per separator past the first:
    /// Python's `from .x import C` / `from .. import y`.
    PackageRelative,
}

/// What a class spelling written in a file denotes — the capability the
/// use-map questions (`use_map`, `identity_namespace`, `spelled_identity`)
/// gate on. A separator alone does not decide it: Perl qualifies with
/// `::` and every spelling is its own identity, while a use-map language
/// resolves a bare leaf through the file's imports and namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ClassSpelling {
    /// The spelling IS the identity (Perl's `Foo::Bar`, C's flat linkage).
    #[default]
    Identity,
    /// The spelling resolves through the file's use-map: its import rows,
    /// aliases and own namespace (`use A\B\Collection;` then `Collection`).
    UseMap,
}

impl NameSpellings {
    /// A language whose names carry no separator and no sigil.
    pub const NONE: NameSpellings = NameSpellings {
        namespace_sep: None,
        sigils: std::borrow::Cow::Borrowed(&[]),
        class_spelling: ClassSpelling::Identity,
        root_package: None,
        imports: ImportRule { reach: ImportReach::Section, prefix: ImportPrefix::Absolute, binds: ImportBinding::Local },
        class_call: ClassCall::FunctionCall,
        enclosing_class: EnclosingClass::ScopeChain,
        instance_slots: InstanceSlots::Apart,
        receiver: ReceiverParam::Declared,
        called_object: None,
        called_missing: std::borrow::Cow::Borrowed(&[]),
        calls_ignore_case: false,
        called_name: None,
    };

    /// A language with a namespace separator, no sigils, and spellings
    /// that are identities as written (C++ until its `using` directives
    /// are modeled).
    pub const fn with_separator(sep: &'static str) -> NameSpellings {
        NameSpellings {
            namespace_sep: Some(std::borrow::Cow::Borrowed(sep)),
            sigils: std::borrow::Cow::Borrowed(&[]),
            class_spelling: ClassSpelling::Identity,
            root_package: None,
            imports: ImportRule { reach: ImportReach::Section, prefix: ImportPrefix::Absolute, binds: ImportBinding::Local },
            class_call: ClassCall::FunctionCall,
            enclosing_class: EnclosingClass::ScopeChain,
            instance_slots: InstanceSlots::Apart,
            receiver: ReceiverParam::Declared,
            called_object: None,
            called_missing: std::borrow::Cow::Borrowed(&[]),
            calls_ignore_case: false,
            called_name: None,
        }
    }

    /// Whether any file may add to a package another one declares (Perl's
    /// `package Foo;`), so which of its subs a program has turns on the files
    /// it loads. Elsewhere a class is all there wherever its name finds it.
    pub fn packages_are_open(&self) -> bool {
        match self.enclosing_class {
            EnclosingClass::NamespaceInForce => true,
            EnclosingClass::ScopeChain => false,
        }
    }

    pub fn sep(&self) -> Option<&str> {
        self.namespace_sep.as_deref()
    }

    /// The separator a use-map resolves with — `None` for a language whose
    /// class spellings are identities as written, whether or not it
    /// qualifies names. The one gate the use-map questions read.
    pub fn use_map_sep(&self) -> Option<&str> {
        match self.class_spelling {
            ClassSpelling::UseMap => self.sep(),
            ClassSpelling::Identity => None,
        }
    }

    /// The separator a call-shaped token resolves with when it can name a
    /// class: a use-map language whose calls construct. `None` leaves every
    /// call a call (`FileAnalysis::class_named_by_call`).
    pub fn class_call_sep(&self) -> Option<&str> {
        match self.class_call {
            ClassCall::Constructs => self.use_map_sep(),
            ClassCall::FunctionCall => None,
        }
    }

    /// Whether a variable and a function are named the same way, so a bare
    /// name can mean either: C calls a function pointer by its name, Python
    /// a variable holding a function. A sigil tells them apart: PHP's
    /// `$response` is never what `response()` calls.
    pub fn values_share_function_names(&self) -> bool {
        self.sigils.is_empty()
    }

    pub fn is_sigil(&self, c: char) -> bool {
        self.sigils.contains(&c)
    }

    /// `name` as written, and led by each of the language's sigils.
    pub fn spellings_of(&self, name: &str) -> Vec<String> {
        std::iter::once(name.to_string()).chain(self.sigils.iter().map(|c| format!("{c}{name}"))).collect()
    }

    /// A typed name without its leading sigils: the bare identity token a
    /// rename writes (`$total` → `total`). A language with no sigils keeps
    /// every character — a `$` in its identifiers is identifier text.
    pub fn strip_sigils<'n>(&self, name: &'n str) -> &'n str {
        name.trim_start_matches(&self.sigils[..])
    }

    /// The package a written qualifier names: an empty one (a leading
    /// separator) is the root package, when the language declares one.
    pub fn qualifier_package<'a>(&'a self, qualifier: &'a str) -> &'a str {
        match (qualifier.is_empty(), self.root_package.as_deref()) {
            (true, Some(root)) => root,
            _ => qualifier,
        }
    }
}

// ---- Symbol ----

bitflags::bitflags! {
    /// Declaration facts a symbol carries, as a closed flag set. Every
    /// language maps its own attribute spellings onto these where it
    /// mints the symbol — a pack at skeleton conversion through
    /// `TryFrom<&str>` over the canonical names, Perl through
    /// `conventions::field_attribute_flag` onto those same names — and consumers ask
    /// `contains(..)`, never compare an attribute string. Closed on
    /// purpose: every flag so far has a language-generic meaning, and the
    /// set rides the cache blob (`docs/adr/symbol-flags.md`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct SymbolFlags: u64 {
        /// A class-level member (`static`), reached through the class, not an instance.
        const STATIC = 1 << 0;
        /// A `Class` symbol that is an interface: its members are contracts, and a
        /// concrete definer outranks it on the MRO.
        const INTERFACE = 1 << 1;
        /// Declared abstract.
        const ABSTRACT = 1 << 2;
        /// A default-named container (`(union)`): structure, not an addressable name.
        const ANONYMOUS = 1 << 3;
        /// Named only from its declaring class's own code
        /// (`SymbolFlags::access_scope`).
        const PRIVATE = 1 << 4;
        /// A union container: its body nests its members in the outline.
        const UNION = 1 << 5;
        /// An `extern` declaration: a definition elsewhere is the landing.
        const EXTERN = 1 << 6;
        /// An inline namespace: its members are visible from the parent.
        const INLINE = 1 << 7;
        /// A re-export (`using Base::m;`): API surface, not a definition.
        const REEXPORT = 1 << 8;
        /// An include-guard `#define`: compilation plumbing, folded from listings.
        const INCLUDE_GUARD = 1 << 9;
        /// A function-like `#define`: a real callable that hover labels a macro.
        const MACRO = 1 << 10;
        /// Marked deprecated (the notice text rides `Presentation::deprecation`).
        const DEPRECATED = 1 << 11;
        /// A storage slot with a constructor key (Corinna `:param`, a promoted
        /// constructor parameter): `Class->new(name => …)` binds it.
        const PARAM = 1 << 12;
        /// A storage slot with a generated reader (Corinna `:reader`, Moo
        /// `is => 'ro'`).
        const READER = 1 << 13;
        /// A storage slot with a generated writer (Corinna `:writer` /
        /// `:mutator` / `:accessor`, Moo `is => 'rw'`).
        const WRITER = 1 << 14;
        /// A method's receiver parameter (python `self`/`cls`): the object,
        /// not a member, though it sits inside the class body. Minted from
        /// a capture, never spelled as an attribute. A guessed Perl head
        /// carries no flag: readers ask `FileAnalysis::is_receiver`.
        const RECEIVER = 1 << 15;
        /// A `Class` symbol that is a trait (php): its members are composed
        /// into the class that uses it, which never makes the trait an
        /// instance's class.
        const TRAIT = 1 << 16;
        /// The method a construction invokes (Perl's `new`, php
        /// `__construct`, python `__init__`). A construction can reach it without naming it, so
        /// no reference to it is not evidence that it is dead.
        const CONSTRUCTOR = 1 << 17;
        /// A callable declared for a composer to provide (a Perl role's
        /// `requires`, an interface's method, an abstract method): a require
        /// of the role its container is, never a provision of it.
        const CONTRACT = 1 << 18;
        /// A `Class` symbol that answers ANY member name at runtime (php's
        /// `__call` / `__get`): it has no closed member surface to check a
        /// name against.
        const DYNAMIC_MEMBERS = 1 << 19;
        /// A variable declared for its whole scope, wherever it is written
        /// (a function-scoped variable its first write declares, php's
        /// `$x = …`): a use above the write reaches it. Minted from a
        /// capture (`@def.assigned`), never spelled as an attribute.
        const SCOPE_WIDE = 1 << 20;
        /// A storage slot written at most once (php `readonly`). Unless a
        /// set scope says otherwise, its class family sets it
        /// (`SymbolFlags::set_scope`).
        const READONLY = 1 << 21;
        /// A storage slot any code may write (php `public(set)`).
        const SET_PUBLIC = 1 << 22;
        /// A storage slot only its declaring class and that class's
        /// descendants may write (php `protected(set)`).
        const SET_PROTECTED = 1 << 23;
        /// A storage slot only its declaring class may write (php
        /// `private(set)`).
        const SET_PRIVATE = 1 << 24;
        /// Named only from its declaring class's code and its descendants'
        /// (`SymbolFlags::access_scope`).
        const PROTECTED = 1 << 25;
        /// A free constant (php's namespace `const X`, `define('X', …)`):
        /// it binds in its language's constant table (`NameTable::Constant`),
        /// so a constant reference reaches it and a variable read never
        /// does. Minted from a capture (`@mark.constant`), never spelled as
        /// an attribute.
        const CONSTANT = 1 << 26;
        /// A method its language runs on an object no constructor built
        /// (php's `__clone`, `__wakeup`, `__unserialize`): what the
        /// constructor left behind says nothing about the state it starts
        /// in. Minted from a capture (`@mark.unconstructed`).
        const UNCONSTRUCTED = 1 << 27;
        /// A callable whose return type its declaration writes (`-> int`,
        /// `: Foo`, a Moo `has x => (isa => Str)` accessor): showing it
        /// again says nothing new.
        const DECLARED_RETURN = 1 << 28;
        /// Its name marks it as the declaring code's own business, not a
        /// caller's (Perl and python `_name`): legal to call from anywhere,
        /// but a member list leaves it to whoever asks for it by name.
        const INTERNAL = 1 << 29;
        /// A name its language keeps for the runtime to call (Perl's
        /// `DESTROY`, `BUILDARGS`, `import`; python's `__eq__`; php's
        /// `__get`): code rarely writes the call itself.
        const HOOK = 1 << 30;
        /// A callable that may assign the arguments it is handed (Perl's
        /// `$_[0] = …`, `for (@_)`; a by-reference parameter): a caller's
        /// scalar passed to it may hold anything after the call. Minted from
        /// the body that makes the write, never spelled as an attribute.
        const WRITES_ARGS = 1 << 31;
        /// Its name is given to it as the file runs (Perl's `*x = sub {…}`,
        /// a `has`, a plugin's generated method), after every sub the
        /// compiler installed. What `SymbolTable::settle_declarations` orders
        /// a name's declarations by, with the two below.
        const INSTALLED_AT_RUN_TIME = 1 << 32;
        /// Some paths through the code around it never declare it (an arm of
        /// an `if`, a loop's body).
        const ON_SOME_PATHS = 1 << 33;
        /// It stands only where nothing else declares the name (a sub
        /// AutoLoader reads from the file's data section).
        const FALLBACK = 1 << 34;
        /// A later declaration of this file always holds the name instead,
        /// so no use of the name reaches this one.
        const REPLACED = 1 << 35;
        /// It may hold the name in place of the one that answers for it (a
        /// redefinition some call makes).
        const ALTERNATE = 1 << 36;
        /// The language gives it its name, which no code writes (python's
        /// `__init__` of a `@dataclass`, a php enum's `value`): its token
        /// spells something else, so it cannot be renamed. Minted from the
        /// pattern that names it, never spelled as an attribute.
        const NAMED_BY_LANGUAGE = 1 << 37;
        /// It has a name only the engine asks for, which no code can write
        /// (`conventions::handed_name`): other files find it by that name
        /// (`is_linkage_visible`) and nothing lists it. Set beside
        /// `ANONYMOUS`, never spelled as an attribute.
        const UNSPELLED = 1 << 38;
        /// A callable declared without a body (Perl's `sub f;`, an XS sub's
        /// declaration): a definition of the same name, in any file, is
        /// where it lands; the declaration answers only when none exists.
        /// Minted by the walker, never spelled as an attribute.
        const BODILESS = 1 << 39;
    }
}

/// Where a member may be reached from: named at all
/// (`SymbolFlags::access_scope`), or written (`SymbolFlags::set_scope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessScope {
    Anywhere,
    /// The declaring class and its family, as far as the language's
    /// `FamilyReach` goes.
    Family,
    /// The declaring class alone.
    Class,
}

/// Which classes `AccessScope::Family` admits besides the declaring class:
/// a language's rule for what "protected" reaches
/// (`LanguageConventions::family_reach`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FamilyReach {
    /// The classes that descend from it: C++'s derived class reaches its
    /// bases' protected members, a base never a derived class's.
    #[default]
    Descendants,
    /// Its whole lineage, the classes it descends from too: PHP admits code
    /// of a class either one descends from (`is_protected_compatible_scope`,
    /// `zend_check_protected`), so a parent's method sets a `protected(set)`
    /// member its child declares.
    // The PHP pack is feature-gated.
    #[cfg_attr(not(feature = "php"), allow(dead_code))]
    Lineage,
}

impl SymbolFlags {
    /// Whether another declaration of the name answers for it.
    pub fn stands_behind(self) -> bool {
        self.intersects(SymbolFlags::REPLACED | SymbolFlags::ALTERNATE)
    }

    /// Where the member these flags describe may be named from: its
    /// declaring class alone when private, its class family when
    /// protected, else anywhere.
    pub fn access_scope(self) -> AccessScope {
        if self.contains(SymbolFlags::PRIVATE) {
            AccessScope::Class
        } else if self.contains(SymbolFlags::PROTECTED) {
            AccessScope::Family
        } else {
            AccessScope::Anywhere
        }
    }

    /// Where the slot these flags describe may be written from: its stated
    /// set scope, else its class family for a write-once slot, else
    /// anywhere. `access_scope` is not consulted: a private member with
    /// no set scope answers `Anywhere`.
    pub fn set_scope(self) -> AccessScope {
        if self.contains(SymbolFlags::SET_PUBLIC) {
            AccessScope::Anywhere
        } else if self.contains(SymbolFlags::SET_PRIVATE) {
            AccessScope::Class
        } else if self.intersects(SymbolFlags::SET_PROTECTED | SymbolFlags::READONLY) {
            AccessScope::Family
        } else {
            AccessScope::Anywhere
        }
    }
}

/// The wire form is the bare bit set, so a flag added at the tail reads old blobs unchanged.
impl Serialize for SymbolFlags {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.bits().serialize(s)
    }
}

impl<'de> Deserialize<'de> for SymbolFlags {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        u64::deserialize(d).map(SymbolFlags::from_bits_retain)
    }
}

/// An attribute spelling no flag answers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownAttribute(pub String);

impl std::fmt::Display for UnknownAttribute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unknown symbol attribute `{}`", self.0)
    }
}

/// The canonical attribute vocabulary — the ONE table from a spelling to
/// a flag. A pack's skeleton conversion, its overlay validation and Perl's
/// field attributes all go through it
/// (`layering_tests::one_table_maps_spellings_to_flags`), so a spelling that mints nothing is an error at the
/// producer rather than a silent skip.
impl TryFrom<&str> for SymbolFlags {
    type Error = UnknownAttribute;
    fn try_from(name: &str) -> Result<Self, Self::Error> {
        Ok(match name {
            "static" => SymbolFlags::STATIC,
            "interface" => SymbolFlags::INTERFACE,
            "abstract" => SymbolFlags::ABSTRACT,
            "anonymous" => SymbolFlags::ANONYMOUS,
            "private" => SymbolFlags::PRIVATE,
            "protected" => SymbolFlags::PROTECTED,
            "union" => SymbolFlags::UNION,
            "extern" => SymbolFlags::EXTERN,
            "inline" => SymbolFlags::INLINE,
            "reexport" => SymbolFlags::REEXPORT,
            "include_guard" => SymbolFlags::INCLUDE_GUARD,
            "macro" => SymbolFlags::MACRO,
            "deprecated" => SymbolFlags::DEPRECATED,
            "param" => SymbolFlags::PARAM,
            "reader" => SymbolFlags::READER,
            "writer" => SymbolFlags::WRITER,
            "trait" => SymbolFlags::TRAIT,
            "readonly" => SymbolFlags::READONLY,
            "set_public" => SymbolFlags::SET_PUBLIC,
            "set_protected" => SymbolFlags::SET_PROTECTED,
            "set_private" => SymbolFlags::SET_PRIVATE,
            other => return Err(UnknownAttribute(other.to_string())),
        })
    }
}

/// How a symbol presents to humans — the ONE policy home for listing
/// views (document outline, workspace-symbol, heatmap, completion
/// icons). Minted at symbol synthesis by whoever creates the symbol
/// (builder, plugin emit, pack skeleton conversion); every view reads
/// it and never re-derives presentation from the detail. Kind-semantic
/// facts (`is_constant`, `opaque_return`, `lexical`) stay on
/// `SymbolDetail` — they change behavior, not rendering.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Presentation {
    /// Suppress this symbol in listing views. Set for presentation
    /// duplicates (the arity-variant accessor twin sharing its getter's
    /// name/span), plugin-synthesized DSL infrastructure
    /// (Mojolicious::Lite's `get`/`post`/`app`/…), anonymous subs, and
    /// include-guard `#define`s — hover/gd/completion still resolve the
    /// name (rule #7); the outline stays focused on user-visible
    /// structure.
    #[serde(default)]
    pub hide_in_outline: bool,
    /// The declaration's documentation text (a php docblock's summary
    /// paragraph, rendered under the hover signature). Types parsed from
    /// the same comment ride the witness bag, never this string.
    #[serde(default)]
    pub doc: Option<String>,
    /// The deprecation notice (`@deprecated text`), shown by the lane that
    /// flags uses; the `deprecated` symbol attribute is the flag itself.
    #[serde(default)]
    pub deprecation: Option<String>,
    /// Plugin's final word on the LSP kind this symbol renders as
    /// (helper/route/task/event/…). Framework-synthesized entities
    /// resolve/complete/goto-def like regular symbols; `None` leaves
    /// the default `SymKind` → LSP mapping.
    #[serde(default)]
    pub display: Option<HandlerDisplay>,
    /// How listing views name the symbol, when not by `name` alone. Boxed:
    /// only plugin-made and spelled symbols carry one, and every symbol
    /// pays for the field inline.
    #[serde(default)]
    pub listing: Option<Box<Listing>>,
}

/// The listed name's parts beyond `name`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Listing {
    /// The name the symbol is listed by, when it is not `name`: read
    /// through `Symbol::listed_name` by every listing view. A chained
    /// Mojo helper leaf has `name: "create"` (so method resolution works
    /// on `$c->users->create`) but lists as `"users.create"`; a php
    /// property lists as written (`$x`). Doesn't affect resolution,
    /// rename, or workspace-symbol.
    #[serde(default)]
    pub label: Option<String>,
    /// The call that registered a framework-made symbol, as written
    /// (`on`, `helper`, `add_task`, `get`). The outline leads the name
    /// with it (`on shipped`): `name` is the one field every client
    /// shows, so the verb is how such an entry says what made it.
    #[serde(default)]
    pub verb: Option<String>,
}

impl Presentation {
    /// The listing for a label and a verb; none when both are absent.
    pub fn listing(label: Option<String>, verb: Option<String>) -> Option<Box<Listing>> {
        (label.is_some() || verb.is_some()).then(|| Box::new(Listing { label, verb }))
    }

    pub fn label(&self) -> Option<&str> {
        self.listing.as_ref()?.label.as_deref()
    }

    pub fn verb(&self) -> Option<&str> {
        self.listing.as_ref()?.verb.as_deref()
    }

    pub fn set_label(&mut self, label: Option<String>) {
        let verb = self.listing.take().and_then(|l| l.verb);
        self.listing = Self::listing(label, verb);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Symbol {
    pub id: SymbolId,
    pub name: String,
    pub kind: SymKind,
    pub span: Span,
    pub selection_span: Span,
    /// Scope this symbol is declared in.
    pub scope: ScopeId,
    /// The package this symbol belongs to (captured at creation time).
    pub package: Option<String>,
    /// Kind-specific extra data.
    pub detail: SymbolDetail,
    /// Provenance tag. Defaults to `Language` for builder-native symbols;
    /// framework plugins stamp their plugin id.
    #[serde(default)]
    pub namespace: Namespace,
    /// How this symbol presents in listing views — see [`Presentation`].
    #[serde(default)]
    pub presentation: Presentation,
    /// Free-string annotations the language pack attaches to this symbol
    /// — the pack's OWN vocabulary (a php `readonly`, the signal a recovered
    /// C++ attribute macro carried), surfaced in pack hover. Display only:
    /// the model reasons on `flags`, never on these strings (rule #12).
    #[serde(default)]
    pub attributes: Vec<String>,
    /// The closed set of declaration facts the model reasons on, minted by
    /// whoever creates the symbol — the pack maps its attribute vocabulary
    /// onto them at conversion, the Perl builder sets them directly.
    #[serde(default)]
    pub flags: SymbolFlags,
    /// The member namespace the query document tagged this declaration
    /// with (`@space.<name>`); `None` lives where its kind does
    /// (`MemberSpaces::of_decl`).
    #[serde(default)]
    pub member_space: Option<NamespaceId>,
    /// The next symbol the same declaration token minted, in a ring
    /// through every one of them: a `has` accessor and its constructor key,
    /// a promoted constructor parameter's field, local and key. Minted
    /// where the declaration is synthesized, so no consumer re-derives the
    /// grouping from span equality or column arithmetic (rule #11). Read it
    /// through [`declared_together`], never as one twin.
    #[serde(default)]
    pub declared_with: Option<SymbolId>,
    /// The pointer/reference declarator stack a typed variable carries,
    /// outermost→leaf (`Box** pp` → `[Pointer, Pointer]`, `Box*& rp` →
    /// `[Reference, Pointer]`). Pointer-ness is dropped for type RESOLUTION
    /// (the leaf class answers member access), so this rides alongside for
    /// the consumers that need the real shape: hover renders the exact type
    /// (`pp: Box**`), and member-access DX knows which operator the depth
    /// requires (`pp->` wants `(*pp)->`). Empty for non-pointer symbols and
    /// every non-pack language. See `docs/adr/pointer-stack.md`.
    #[serde(default)]
    pub deref_stack: Vec<DerefStep>,
    /// Declared parameter arity for a callable (`Sub`/`Method`), minted by a
    /// pack that reads the parameter list structurally. Drives overload
    /// arity ranking. `None` for non-callables and languages that carry
    /// params elsewhere (Perl keeps them in `SymbolDetail::Sub` — ask
    /// `param_arity()`, which reads both sources).
    #[serde(default)]
    pub arity: Option<ParamArity>,
    /// Where a lexical comes into force, when that is later than where it
    /// is declared: Perl introduces a `my` after its statement, so
    /// `my $x = $x` reads the outer `$x`. Minted by the producer that sees
    /// the statement; `None` is "from the declaration on" (`in_force_from`).
    #[serde(default, with = "point_opt_serde")]
    pub in_force: Option<Point>,
}

/// A callable's declared parameter shape, as a set of counts — the fuel for
/// overload arity ranking. Structural: whoever mints it counts the parameter
/// list; the "which overload wins" interpretation lives on `fit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamArity {
    /// Declared parameters, NOT counting a trailing `...`.
    pub total: usize,
    /// Parameters without a default value — the minimum acceptable arg count.
    pub required: usize,
    /// A trailing `...` (C variadic / template pack): any arg count ≥
    /// `required` is accepted.
    pub variadic: bool,
}

impl ParamArity {
    /// How well `argc` written arguments fit this signature, as a ranking key
    /// (higher = better) — never a hard filter, since overload sets stay
    /// visible unpruned. `2` = exact (`argc == total`, no variadic); `1` =
    /// compatible (defaults fill the gap, or a variadic tail absorbs the
    /// extra); `0` = mismatch (too few required, or too many for a fixed arity).
    pub fn fit(&self, argc: usize) -> u8 {
        let compatible = argc >= self.required && (self.variadic || argc <= self.total);
        if !compatible {
            0
        } else if !self.variadic && argc == self.total {
            2
        } else {
            1
        }
    }
}

/// One level of a pointer/reference declarator chain. `annotations` holds
/// the per-level qualifiers as written (`const`, `volatile`, `restrict`,
/// `_Atomic`, …) — kept GENERIC rather than typed flags so new qualifiers
/// and the diagnostics that read them (const-correctness: "write through a
/// `const` pointer") needn't reshape the type. They don't change deref depth
/// — display + diagnostics only, never navigation. Mirrors the free-string
/// approach of `Symbol.attributes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerefStep {
    pub kind: DerefKind,
    #[serde(default)]
    pub annotations: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DerefKind {
    Pointer,
    Reference,
}

impl DerefStep {
    /// The written symbol for this level (`*` / `&`) plus any per-level
    /// qualifiers, as it reads left-to-right after the base type.
    pub fn render(&self) -> String {
        let mut s = String::from(match self.kind {
            DerefKind::Pointer => "*",
            DerefKind::Reference => "&",
        });
        for a in &self.annotations {
            s.push(' ');
            s.push_str(a);
        }
        s
    }
}

/// The member-access operator a receiver requires, in the single-level
/// `.`↔`->` regime. Computed purely from a receiver's `deref_stack` (rule
/// #10 — the depth, not an operator-string branch, decides). A DEEP stack
/// (`Box**` = `[Pointer, Pointer]`) wants `(*pp)->`, an expression WRAP not
/// a token swap, so it has no `MemberOp` — `expected_member_op` returns
/// `None` there and consumers leave the access untouched (show-only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemberOp {
    Dot,
    Arrow,
}

impl MemberOp {
    pub fn as_str(self) -> &'static str {
        match self {
            MemberOp::Dot => ".",
            MemberOp::Arrow => "->",
        }
    }
}

/// The operator a receiver with this deref stack requires, when one
/// single-level `.`↔`->` token swap can express it. `None` for a DEEP
/// stack (≥2 levels: `Box**` needs `(*pp)->`, an expression wrap) — the
/// caller shows members without an auto-fix. The OUTERMOST level (closest
/// to the variable name) is the last element; in the single-level case
/// that is also the only element.
pub fn expected_member_op(stack: &[DerefStep]) -> Option<MemberOp> {
    match stack {
        // value, or a reference (auto-derefs) → `.`
        [] => Some(MemberOp::Dot),
        [one] => Some(match one.kind {
            DerefKind::Pointer => MemberOp::Arrow,
            DerefKind::Reference => MemberOp::Dot,
        }),
        _ => None,
    }
}

/// A member-access whose typed operator disagrees with the operator its
/// receiver's pointer depth requires. `op_span` covers the written
/// operator token; replace it with `expected.as_str()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberOpMismatch {
    pub op_span: Span,
    pub typed: MemberOp,
    pub expected: MemberOp,
}

/// A member-access whose receiver is too deeply indirected for ANY single
/// `.`/`->` token — the fix is an expression WRAP (`(*pp)->m`), not a swap,
/// so there is no auto-fix. Complements `MemberOpMismatch`: the two partition
/// the flagged accesses by whether `expected_member_op` can name one operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberOpPeel {
    /// The written operator token (`.`/`->`) — where the hint is anchored.
    pub op_span: Span,
    /// The receiver rewritten to reach a single-indirection value, e.g.
    /// `(*op_p)`. The caller composes `<wrap>-><member>`.
    pub wrap: String,
    /// Pointer indirection levels on the receiver (≥2).
    pub depth: usize,
}

/// A write made where its member may not be set, or, for a write-once
/// member, where it is not set in good form
/// (`FileAnalysis::misplaced_member_writes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MisplacedWrite {
    /// The written member token.
    pub span: Span,
    /// The member as the site names it.
    pub member: String,
    /// The class declaring the member, one per receiver arm, deduplicated.
    pub classes: Vec<String>,
    pub kind: MisplacedWriteKind,
}

/// Ordered strictest first: a site whose receiver arms disagree reports
/// the most lenient verdict any arm gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MisplacedWriteKind {
    /// Code of the class family writing a write-once member where it
    /// surely holds a value already: the write fails at runtime.
    AlreadySet,
    /// Code outside the declaring class of a member only that class may
    /// set (`AccessScope::Class`): the write fails at runtime.
    OutsideClass,
    /// Code outside the declaring class and its descendants
    /// (`AccessScope::Family`): the write fails at runtime.
    OutsideFamily,
    /// Code of the class family that no constructor encloses, writing a
    /// write-once member it may set.
    OutsideConstructor,
}

/// The peeled receiver spelling for a DEEP stack — one whose pointer depth
/// exceeds what a single `.`/`->` can reach (`expected_member_op` is `None`).
/// Returns `(wrap, depth)`: a plain pointer chain of depth N peels to
/// `(` + `*`×(N-1) + name + `)`, accessed with `->`. `None` when a single
/// token already suffices, or the stack isn't a plain pointer chain we can
/// spell (reference-mixed shapes stay silent — rule #10: the stack
/// composition, not a name, decides). The pointer count, not `stack.len()`,
/// drives the star count so an interleaved reference (which auto-derefs)
/// neither adds a `*` nor blocks the hint.
pub fn deref_peel(stack: &[DerefStep], receiver: &str) -> Option<(String, usize)> {
    // A single token already reaches the members — not a peel case.
    if expected_member_op(stack).is_some() {
        return None;
    }
    let pointers = stack
        .iter()
        .filter(|s| s.kind == DerefKind::Pointer)
        .count();
    if pointers < 2 {
        return None;
    }
    let stars = "*".repeat(pointers - 1);
    Some((format!("({stars}{receiver})"), pointers))
}

/// How a value is taken out of its source when it flows to a target — the
/// shape of the assignment. `Whole` is `$x = RHS`; the rest model list /
/// destructuring / element / key binding. An OPEN ontology: Rust makes adding
/// a variant + its lowering cheap, so it grows as the producers need it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Extraction {
    /// The whole source value (`my $x = f()`, `T x = init`).
    Whole,
    /// The Nth element of a list/tuple source (`my ($a, $b) = LIST` → 0, 1).
    Positional(usize),
    /// The list tail from index N onward (a slurpy `@rest`/`%opts`).
    Slurpy(usize),
    /// The value at a literal key of the source (`my %h = (k => v)` keyed).
    KeyOf(String),
    /// A scalar bind that CLEARS to undef — `my $x;` / `local $x;`. The undef
    /// is a REGION assertion (true from the bind until the next rebind: `my $x;
    /// $x->[0]` autovivifies, ending it), so its TYPING composes with the
    /// narrowing tier (region + cutoff), NOT a plain position-blind bag
    /// witness. Producers emit `Rebind` for the cutoff today; this variant +
    /// its `Undef` lowering land when narrowing goes edge-driven.
    Cleared,
    /// A rebind event whose inflowing type we don't (yet) determine —
    /// `foreach my $x (…)` (element), `our $x;` (alias), lvalue-sub. Lowers to
    /// NO type witness; it exists for provenance + the narrowing cutoff (an
    /// edge targeting the subject ends a narrowed region).
    Rebind,
    /// What the target held, or what the site adds to it: a call handed the
    /// variable, a comment typing a `global`. The source's value is the two
    /// together; its last witness, the added one alone
    /// (`WitnessPayload::added`).
    HeldOr,
}

/// A VALUE-FLOW EDGE: a value flows from a `source` expression to a `target`
/// binding, taken via `extraction`. THE one concept every assignment/binding
/// shape mints (cpp `@flow`, the Perl builder, the Perl port) and every
/// flow-aware feature reads. It LOWERS to the type-tier witness (`Variable →
/// Edge(Expr)`) so type inference is undisturbed, while keeping the `source`
/// span + `extraction` that the witness discards — the provenance the
/// narrowing / `folded_from` / instance-brand consumers need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowEdge {
    /// Target binding name (sigiled, as the bag keys variables).
    pub target_name: String,
    pub target_scope: ScopeId,
    /// Where the write lands, for the lowered witness's span (temporal
    /// ordering).
    #[serde(with = "PointDef")]
    pub target_at: Point,
    /// The token the write names its target by: what it denotes is the value
    /// the write leaves at `target_at` (`FileAnalysis::write_lands_at`).
    #[serde(default)]
    pub target_token: Option<Span>,
    /// The source expression's span — resolved to a type at query time via
    /// `expr_type_whole`, and the value-provenance anchor.
    pub source: Span,
    pub extraction: Extraction,
    /// A plain assignment to a name the scope ALREADY binds (`$x = …`, never
    /// `my $x = …` / a parameter / a class member). Provenance: the reset a
    /// write performs is its own witness (`WitnessPayload::Reset`, minted
    /// at every write site), not a property of this edge.
    #[serde(default)]
    pub reassigns: bool,
}

impl FlowEdge {
    /// The expression whose whole value the write stores, where it stores
    /// one (`Extraction::Whole`, `Extraction::HeldOr`).
    pub fn stored_value(&self) -> Option<Span> {
        matches!(self.extraction, Extraction::Whole | Extraction::HeldOr).then_some(self.source)
    }

    /// Lower to the type-tier witness — the target's type flows from the
    /// source expression. `Whole` is a direct `Variable → Edge(Expr(source))`;
    /// the projecting extractions (Positional/Slurpy/KeyOf) await their
    /// projected-edge lowering and return `None` for now (no type witness yet,
    /// the FlowEdge itself still records the provenance).
    pub fn lower_to_witness(&self) -> Option<crate::model::witnesses::Witness> {
        use crate::model::witnesses::{
            Composite, HashPart, ProjectionStep, Witness, WitnessAttachment, WitnessPayload, WitnessSource,
        };
        let payload = match &self.extraction {
            // The whole source value flows in.
            Extraction::Whole | Extraction::HeldOr => WitnessPayload::Edge(WitnessAttachment::Expr(self.source)),
            // The Nth list element — a projection through `element_at(n)` at
            // query time (`None` for a scalar source, which has no element n).
            Extraction::Positional(n) => WitnessPayload::Projected {
                base: WitnessAttachment::Expr(self.source),
                step: ProjectionStep::Slot(*n as u32),
            },
            // `my (@all) = …` IS the source, and a later slurpy array is
            // its tail; a hash is what is left read as pairs.
            Extraction::Slurpy(0) if self.target_name.starts_with('@') => {
                WitnessPayload::Edge(WitnessAttachment::Expr(self.source))
            }
            Extraction::Slurpy(n) if self.target_name.starts_with('@') => WitnessPayload::Projected {
                base: WitnessAttachment::Expr(self.source),
                step: ProjectionStep::Tail(*n as u32),
            },
            Extraction::Slurpy(n) => WitnessPayload::Composite(Box::new(Composite::Hash {
                parts: vec![HashPart::Spread { of: WitnessAttachment::Expr(self.source), past: *n as u32 }],
                form: super::ListForm::Values,
            })),
            // The value at a literal key of the source — a keyed
            // destructure (`['k' => $v] = f()`) projecting through the
            // source's keyed shape (`HashWithKeys`) at query time.
            Extraction::KeyOf(k) => WitnessPayload::Projected {
                base: WitnessAttachment::Expr(self.source),
                step: ProjectionStep::HashKey(k.clone()),
            },
            // A bare bind clears to undef — a value the bind uniquely knows
            // (like a literal), so a stated type, not an edge.
            Extraction::Cleared => crate::model::witnesses::StatedType::null().into(),
            // Rebind-only: recorded in `flow_edges` for the cutoff, no type.
            Extraction::Rebind => return None,
        };
        Some(Witness {
            attachment: WitnessAttachment::Variable {
                name: self.target_name.clone(),
                scope: self.target_scope,
            },
            source: WitnessSource::Builder("flow".into()),
            payload,
            span: Span { start: self.target_at, end: self.target_at },
        })
    }
}

/// The part of `region` a region fact (a narrowing, a moved-from state)
/// still holds over: from its start up to the earliest cut inside it — a
/// rebind, a disturbance, a reset — or to its end. `None` when a cut lands
/// at or before the start, so nothing holds. Every cutoff site in Perl and
/// the packs goes through here; only where its cuts come from differs.
///
/// A region's end is inclusive, but a cut is not: a read at the cut's own
/// point already sees what cut it (a write lands at its point), so the fact
/// ends just short of it — also when the cut falls on the region's last
/// point, as a write ending a modified statement does.
pub fn cut_region(region: Span, cuts: impl IntoIterator<Item = Option<Point>>) -> Option<Span> {
    let key = |p: &Point| (p.row, p.column);
    let end = match cuts.into_iter().flatten().filter(|p| key(p) <= key(&region.end)).min_by_key(key) {
        Some(cut) if cut.column > 0 => Point { row: cut.row, column: cut.column - 1 },
        Some(cut) if cut.row > 0 => Point { row: cut.row - 1, column: usize::MAX },
        Some(_) => return None,
        None => region.end,
    };
    (key(&region.start) < key(&end)).then_some(Span { start: region.start, end })
}

/// A fact about a variable that holds over a region, before the variable is
/// bound.
#[derive(Debug, Clone)]
pub struct VariableRegion {
    pub fact: crate::model::witnesses::Witness,
    /// For what a test proves: what of its condition runs after it.
    pub since: Option<Span>,
}

/// Where what a test proves of a place holds over `region`. The proof is of
/// the value the test read, so a write in what ran between that read and the
/// region (`since`: `$x->isa('A') and $x = f()`) leaves nothing of it, and a
/// write inside the region ends it there; but one in an arm of a branch
/// inside the region never runs before that branch's other arms, so there it
/// still holds (`paths`). One in a loop ends it where the write reaches
/// (`Paths::reached`). `disturbed` answers the earliest write
/// of the place in a span.
pub fn proved_region(joined: bool, region: Span, since: &[Span], paths: &super::Paths, disturbed: impl Fn(Span) -> Option<Point>) -> Vec<Span> {
    let mut held = Vec::new();
    let mut left = Vec::from_iter(still_proved(since, &disturbed).then_some(region));
    while let Some(over) = left.pop() {
        let cut = disturbed(over);
        let reached = cut.map(|at| paths.reached(joined, at, over));
        held.extend(cut_region(over, [reached]));
        if let Some(at) = cut.filter(|at| *at <= over.end) {
            left.extend(paths.around_write(at, over));
        }
    }
    held
}

/// Whether nothing that ran `since` a test read a place wrote it.
pub fn still_proved(since: &[Span], disturbed: impl Fn(Span) -> Option<Point>) -> bool {
    since.iter().all(|ran| {
        // A write that ends where the read does is the one the test read.
        let start = Point { row: ran.start.row, column: ran.start.column + 1 };
        start > ran.end || disturbed(Span { start, end: ran.end }).is_none()
    })
}

/// The other symbols `sym`'s declaration token minted: the ring
/// `Symbol::declared_with` links, `sym` left out.
pub fn declared_together<'s>(symbols: &'s SymbolTable, sym: &'s Symbol) -> impl Iterator<Item = &'s Symbol> + 's {
    let mut at = sym.declared_with;
    let mut left = symbols.len();
    std::iter::from_fn(move || {
        let id = at.filter(|id| *id != sym.id && left > 0)?;
        left -= 1;
        let next = symbols.get(id.0 as usize)?;
        at = next.declared_with;
        Some(next)
    })
}

impl Symbol {
    /// Whether it is a constant declared outside a class, which its
    /// language keeps in a table of its own (`NameTable::Constant`).
    pub fn is_free_constant(&self) -> bool {
        self.flags.contains(SymbolFlags::CONSTANT)
    }

    /// What the symbol declares for a variable use of its name to bind
    /// (`variable_use`): a variable, or a field declared as one (Corinna's
    /// `field $x`, in lexical view of its methods). A global minted from
    /// its uses declares nothing (a use reaches it as a global), and a
    /// member reached through a receiver is no variable.
    pub fn variable_decl(&self) -> Option<VariableDecl<'_, SymbolId>> {
        let declared = match (self.kind, &self.detail) {
            (_, SymbolDetail::Variable { decl_kind: DeclKind::Implicit | DeclKind::Mention, .. }) => false,
            // a free constant is named through its table, never read as a variable
            _ if self.is_free_constant() => false,
            (SymKind::Variable, _) | (SymKind::Field, SymbolDetail::Field { .. }) => true,
            _ => false,
        };
        declared.then(|| VariableDecl {
            id: self.id,
            view: InView { from: self.selection_span.start, ..self.in_view() },
            gate: match &self.detail {
                SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_global() => self.package.as_deref(),
                _ => None,
            },
            scope_wide: self.flags.contains(SymbolFlags::SCOPE_WIDE),
        })
    }

    /// The declaration's documentation, from whichever of its two homes
    /// the producer wrote (`docs/PARKED.md`, "Two homes for a
    /// declaration's documentation text").
    pub fn doc(&self) -> Option<&str> {
        match &self.detail {
            SymbolDetail::Sub { doc: Some(d), .. } => Some(d),
            _ => self.presentation.doc.as_deref(),
        }
    }

    /// The prototype a sub's declaration states, without its parentheses.
    pub fn prototype(&self) -> Option<&str> {
        match &self.detail {
            SymbolDetail::Sub { prototype, .. } => prototype.as_deref(),
            _ => None,
        }
    }

    /// The name listing views (outline, hover) show the symbol by.
    pub fn listed_name(&self) -> &str {
        self.presentation.label().unwrap_or(&self.name)
    }

    /// The outline's title: `listed_name`, led by the registering verb
    /// when a framework made the symbol (`on shipped`, `helper users.create`).
    pub fn titled_name(&self) -> String {
        match self.presentation.verb() {
            Some(verb) => format!("{} {}", verb, self.listed_name()),
            None => self.listed_name().to_string(),
        }
    }

    /// The label a member completion offers: as declared (`listed_name`)
    /// where the operator reaching its namespace has members written so
    /// (`@space.<name>.spelled`), else its name.
    pub fn offered_as(&self, spelled: bool) -> String {
        if spelled { self.listed_name() } else { &self.name }.to_string()
    }

    /// The first point a use of this name can see the declaration.
    pub fn in_force_from(&self) -> Point {
        self.in_force.unwrap_or(self.span.start)
    }

    /// Where a use of this name sees the declaration (`InView`).
    pub fn in_view(&self) -> InView {
        InView { from: self.span.start, shadowed: (self.span.end, self.in_force_from()) }
    }

    /// A member RE-EXPORT (`using Base::insert;` in a class body): part of
    /// the class's API surface (outline/completion) but not a definition —
    /// member resolution sees through it to the origin ancestor.
    pub fn is_reexport(&self) -> bool {
        self.flags.contains(SymbolFlags::REEXPORT)
    }

    /// The method a construction invokes, whichever language's convention
    /// named it.
    pub fn is_constructor(&self) -> bool {
        self.flags.contains(SymbolFlags::CONSTRUCTOR)
    }

    /// Bare variable/field name without the sigil. Uses the sigil stored
    /// in `detail` so we never re-derive it by text-stripping (which would
    /// mis-handle forms like `$$ref` if the name ever carried that shape).
    /// For non-variable symbols, returns `name` unchanged.
    pub fn bare_name(&self) -> &str {
        match &self.detail {
            SymbolDetail::Variable { sigil, .. } | SymbolDetail::Field { sigil, .. } => {
                let off = sigil.len_utf8();
                self.name.get(off..).unwrap_or(&self.name)
            }
            _ => &self.name,
        }
    }

    /// Whether this variable's sigil already says it holds `ty`.
    pub fn sigil_states(&self, ty: &super::Shown) -> bool {
        match &self.detail {
            SymbolDetail::Variable { sigil, .. } | SymbolDetail::Field { sigil, .. } => {
                ty.bare_container().is_some_and(|c| crate::model::conventions::sigil_states(*sigil, c))
            }
            _ => false,
        }
    }

    /// The displayed TYPE of this symbol: the inferred type's exact class (or
    /// the generic primitive name) plus this symbol's pointer/reference stack
    /// (`Box**`, `const Box*`). THE single "name: type" projection — hover,
    /// member hover, inlay hints, and signature help all render through it, so
    /// the pointer stars can't vanish on some surfaces and not others.
    pub fn display_type(&self, ty: impl Into<super::Shown>) -> String {
        self.display_type_with(ty, &super::shown::EngineWords)
    }

    /// `display_type` through a language's type vocabulary
    /// (`FileAnalysis::display_type_of` supplies the file's).
    pub fn display_type_with(&self, ty: impl Into<super::Shown>, vocab: super::shown::TypeVocab) -> String {
        self.display_type_in(ty, vocab, super::shown::TypeDetail::Label).to_string()
    }

    /// `display_type_with` writing a shape at `detail`, as its parts.
    pub fn display_type_in(
        &self,
        ty: impl Into<super::Shown>,
        vocab: super::shown::TypeVocab,
        detail: super::shown::TypeDetail,
    ) -> super::shown::TypeLabel {
        let stars: String = self.deref_stack.iter().map(|s| s.render()).collect();
        ty.into().declared_label(vocab, detail).then_str(&stars)
    }

    /// This callable's declared parameter arity, from whichever source carries
    /// it: the pack-minted `arity` field, else the Perl `SymbolDetail::Sub`
    /// param list (a rest or a by-name parameter → variadic, a `default` →
    /// optional; only a parameter a position reaches counts). One
    /// question, both answers — overload ranking asks the symbol, never the
    /// shape (rule #10). `None` for non-callables.
    ///
    /// `params` is the symbol's parameter list as its file settles it
    /// (`FileAnalysis::param_arity` passes it).
    pub(crate) fn param_arity_with(&self, params: Option<&[ParamInfo]>) -> Option<ParamArity> {
        if let Some(a) = self.arity {
            return Some(a);
        }
        if let Some(params) = params {
            // A by-name parameter is not a place in the argument list: its
            // key and value ride in whatever count the call passes.
            let placed = |p: &&ParamInfo| p.pass.takes_position() && !p.pass.is_rest() && !p.is_invocant();
            let total = params.iter().filter(placed).count();
            let required = params.iter().filter(placed).filter(|p| p.default.is_none()).count();
            let variadic = params.iter().any(|p| p.pass.is_rest() || p.pass == ParamPass::Named);
            return Some(ParamArity { total, required, variadic });
        }
        None
    }

    /// The arity the source states: a guessed head is a place, as a call
    /// that says nothing of it fills it. What the Surface projects.
    pub fn stated_param_arity(&self) -> Option<ParamArity> {
        match &self.detail {
            SymbolDetail::Sub { params, .. } => self.param_arity_with(Some(params)),
            _ => self.param_arity_with(None),
        }
    }

    /// True when this symbol is a presentation duplicate that symbol-listing
    /// views should fold away — the getter/primary carries the listing; the
    /// hidden twin exists only so arity-discriminated type inference can
    /// answer both `$o->attr` and `$o->attr($v)`. Every view that enumerates
    /// symbols for humans (outline, workspace-symbol, usage heatmap) asks
    /// this; the verdict is stamped on `presentation` at synthesis.
    pub fn hidden_in_outline(&self) -> bool {
        self.presentation.hide_in_outline
    }

    /// A local bound once for every run of the code around it, so a run finds
    /// what the last one left (Perl's `state`, a function's `static`).
    pub fn keeps_its_value(&self) -> bool {
        self.kind == SymKind::Variable && self.flags.contains(SymbolFlags::STATIC)
    }

    /// A global this file only mentions (`DeclKind::Mention`): its uses
    /// bind to it, but it declares nothing here.
    pub fn is_mention(&self) -> bool {
        matches!(self.detail, SymbolDetail::Variable { decl_kind: DeclKind::Mention, .. })
    }
}

/// What a member walk looks for on each class of an MRO: a member by its
/// name, or the class's constructor — the callable its language flags
/// `CONSTRUCTOR`, whatever it is called (`__construct`, `__init__`). A
/// construction spells its class, never its constructor, so it asks by
/// role (`Ref::member_key`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberKey<'a> {
    Named(&'a str),
    Constructor,
}

impl<'a> MemberKey<'a> {
    /// Does `sym` answer this key (its name or its role)? The kind and
    /// class gates stay the walk's.
    pub fn admits(self, sym: &Symbol) -> bool {
        match self {
            MemberKey::Named(n) => sym.name == n,
            MemberKey::Constructor => sym.is_constructor(),
        }
    }

    /// The name this key asks for, when it asks by name: the lanes keyed
    /// by name (the row prefilter, typeglob installs, plugin bridges)
    /// answer only these.
    pub fn name(self) -> Option<&'a str> {
        match self {
            MemberKey::Named(n) => Some(n),
            MemberKey::Constructor => None,
        }
    }
}

impl<'a> From<&'a str> for MemberKey<'a> {
    fn from(name: &'a str) -> Self {
        MemberKey::Named(name)
    }
}

/// One of a language's member namespaces, by its index in the language's
/// `MemberSpaces`. Opaque to the model: two ids are compared, never read.
/// Each language owns the closed enum its ids stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct NamespaceId(pub u8);

impl NamespaceId {
    /// Where a call, and a callable declaration, lives untagged, in every
    /// language: a language lists its callables' namespace first. A plugin
    /// manifest stating what a call returns names no namespace, so it
    /// means this one.
    pub const CALLABLES: NamespaceId = NamespaceId(0);
}

/// The namespaces a language's classes hold their members in, by name, and
/// the one each mode of access reaches when its site states none. A
/// declaration or a member site the query document tags (`@space.<name>`)
/// lives in that namespace instead (php's `const X` beside `$X` and `X()`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberSpaces {
    /// By id: the first is where calls land untagged
    /// (`NamespaceId::CALLABLES`).
    pub names: std::borrow::Cow<'static, [std::borrow::Cow<'static, str>]>,
    /// Where a value read, and a stored declaration, lives untagged.
    pub values: NamespaceId,
    /// The namespaces whose members the language lets no code write: each
    /// holds what its declaration states, for good (php's `const X`).
    #[serde(default)]
    pub fixed: SpaceSet,
}

impl Default for MemberSpaces {
    fn default() -> Self {
        MemberSpaces::PER_FAMILY
    }
}

impl MemberSpaces {
    /// A namespace per mode: a read reaches only a stored value and a call
    /// only a callable (Perl's sub beside a same-named `field`).
    pub const PER_FAMILY: MemberSpaces = MemberSpaces {
        names: std::borrow::Cow::Borrowed(&[std::borrow::Cow::Borrowed("callable"), std::borrow::Cow::Borrowed("value")]),
        values: NamespaceId(1),
        fixed: SpaceSet(0),
    };
    /// One namespace: a name is one member whatever its kind, so every ask
    /// reaches the nearest declaration of it. C++'s `d.hook()` reads member
    /// `hook` and calls whatever it holds, so a derived function pointer
    /// hides a base method of that name.
    pub const SHARED: MemberSpaces = MemberSpaces {
        names: std::borrow::Cow::Borrowed(&[std::borrow::Cow::Borrowed("member")]),
        values: NamespaceId(0),
        fixed: SpaceSet(0),
    };

    /// The id a query document's `@space.<name>` names.
    pub fn id_of(&self, name: &str) -> Option<NamespaceId> {
        self.names.iter().position(|n| n == name).and_then(|i| u8::try_from(i).ok()).map(NamespaceId)
    }

    /// The namespaces an ask is answered from.
    ///
    /// TODO(mandatory-space-tags): an untagged site or declaration falls
    /// back to the namespace its mode implies, here and in `of_decl`. The
    /// tag should be mandatory in every pack document, so a member pattern
    /// that forgets it fails the vocabulary test instead of defaulting. Not
    /// done with the namespaces: it touches every member pattern in the
    /// cpp, python and php documents (cpp alone has 33 method defs), and a
    /// name node already carrying three captures silently drops a fourth,
    /// so each pattern has to be restructured, not tagged.
    pub fn of_ask(&self, ask: MemberKind) -> SpaceSet {
        match ask.spaces {
            Some(a) => a.search,
            None => SpaceSet::of(match ask.mode {
                MemberMode::Value => self.values,
                MemberMode::Callable => NamespaceId::CALLABLES,
            }),
        }
    }

    /// The namespace a declaration of `kind` lives in.
    pub fn of_decl(&self, kind: SymKind, space: Option<NamespaceId>) -> NamespaceId {
        space.unwrap_or(match MemberKind::of_sym(kind, None).mode {
            MemberMode::Value => self.values,
            MemberMode::Callable => NamespaceId::CALLABLES,
        })
    }
}

/// A set of a language's member namespaces (at most 32).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct SpaceSet(pub u32);

impl SpaceSet {
    /// Its namespaces, by id.
    pub fn iter(self) -> impl Iterator<Item = NamespaceId> {
        (0..32u8).filter(move |i| self.0 & (1 << i) != 0).map(NamespaceId)
    }

    pub fn of(id: NamespaceId) -> SpaceSet {
        SpaceSet(1 << id.0)
    }
    pub fn with(self, id: NamespaceId) -> SpaceSet {
        SpaceSet(self.0 | 1 << id.0)
    }
    pub fn contains(self, id: NamespaceId) -> bool {
        self.0 & (1 << id.0) != 0
    }
    pub fn intersects(self, other: SpaceSet) -> bool {
        self.0 & other.0 != 0
    }
    /// Its namespaces that are also `other`'s.
    pub fn within(self, other: SpaceSet) -> SpaceSet {
        SpaceSet(self.0 & other.0)
    }
}

/// What a member operator reaches, as its query document tags its token
/// (`@space.<name>[.<mark>]`): the namespaces a member written after it
/// lives in, those whose instance members it reaches only on the object
/// the site runs on (`.forward`), and those whose members are written after
/// it as declared (`.spelled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MemberReach {
    pub spaces: SpaceSet,
    pub forward: SpaceSet,
    pub spelled: SpaceSet,
}

/// The namespaces a member site may land in, as its query document tagged
/// them (`@space.<name>`), and those of them it may not legally reach
/// (`@space.<name>.illegal`: php's `$obj->x` finds a static `$x`, wrongly).
/// Resolution searches every one; a landing in an illegal one resolves and
/// is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct SpaceAsk {
    pub search: SpaceSet,
    pub illegal: SpaceSet,
}

impl SpaceAsk {
    /// One namespace, legally reached.
    pub fn only(id: NamespaceId) -> SpaceAsk {
        SpaceAsk { search: SpaceSet::of(id), illegal: SpaceSet::default() }
    }

    /// The namespaces to search, in the order a site's member is resolved
    /// in: the legal ones, then the illegal ones.
    pub fn in_order(self) -> impl Iterator<Item = NamespaceId> {
        let legal = SpaceSet(self.search.0 & !self.illegal.0);
        legal.iter().chain(self.illegal.iter())
    }
}

/// How a member site uses what it names: reads a stored value or invokes a
/// callable. The model gives each its own meaning (a call has a return and
/// an out-of-line body; a read has a slot's value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemberMode {
    Value,
    Callable,
}

/// A member ask: what the site does with the member, and the namespaces it
/// asks in (`None`: the one its mode reaches in its language,
/// `MemberSpaces::of_ask`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemberKind {
    pub mode: MemberMode,
    pub spaces: Option<SpaceAsk>,
}

impl MemberKind {
    pub const VALUE: MemberKind = MemberKind { mode: MemberMode::Value, spaces: None };
    pub const CALLABLE: MemberKind = MemberKind { mode: MemberMode::Callable, spaces: None };

    pub fn of_sym(kind: SymKind, space: Option<NamespaceId>) -> MemberKind {
        let mode = match kind {
            SymKind::Sub | SymKind::Method => MemberMode::Callable,
            _ => MemberMode::Value,
        };
        MemberKind { mode, spaces: space.map(|id| SpaceAsk { search: SpaceSet::of(id), illegal: SpaceSet::default() }) }
    }

    pub fn of_symbol(sym: &Symbol) -> MemberKind {
        MemberKind::of_sym(sym.kind, sym.member_space)
    }

    /// May a declaration of `kind`, living in `space`, answer this ask, in
    /// a language whose classes hold their members in `spaces`? Only one
    /// in the namespace the ask is answered from.
    pub fn admits_decl(self, kind: SymKind, space: Option<NamespaceId>, spaces: &MemberSpaces) -> bool {
        spaces.of_ask(self).contains(spaces.of_decl(kind, space))
    }

    /// This ask over the namespaces its site may legally reach.
    pub fn legal(self) -> MemberKind {
        MemberKind {
            spaces: self.spaces.map(|a| SpaceAsk { search: SpaceSet(a.search.0 & !a.illegal.0), illegal: SpaceSet::default() }),
            ..self
        }
    }

    /// This ask over only the namespaces its site may not legally reach;
    /// `None` when it has none.
    pub fn illegal_only(self) -> Option<MemberKind> {
        let a = self.spaces.filter(|a| a.illegal.0 != 0)?;
        Some(MemberKind { spaces: Some(SpaceAsk { search: a.illegal, illegal: a.illegal }), ..self })
    }

    /// Whether this ask reaches `sym` only through a namespace its site
    /// may not legally reach.
    pub fn reaches_illegally(self, sym: &Symbol, spaces: &MemberSpaces) -> bool {
        self.spaces.is_some_and(|a| a.illegal.contains(spaces.of_decl(sym.kind, sym.member_space)))
    }

    /// The ask a ref's own kind states: a value read or a call, in the
    /// namespace its site was tagged with; anything else no member at all.
    pub fn of_ref(kind: &RefKind) -> Option<MemberKind> {
        match kind {
            RefKind::FieldAccess { spaces, .. } => Some(MemberKind { mode: MemberMode::Value, spaces: *spaces }),
            RefKind::MethodCall { .. } => Some(MemberKind::CALLABLE),
            _ => None,
        }
    }

    /// May a use asking `other` reference a target of this ask? The same
    /// rule as `admits_decl`, read from the use's side; a use that is no
    /// member access is not this rule's to refuse.
    pub fn admits_ref(self, other: Option<MemberKind>, spaces: &MemberSpaces) -> bool {
        other.is_none_or(|o| spaces.of_ask(o).intersects(spaces.of_ask(self)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SymKind {
    Variable,
    Sub,
    Method,
    Package,
    Class,
    Module,
    Field,
    /// A named enum value (C/C++ `enum Color { RED }`) — leaks into the
    /// enclosing scope like C allows, but is neither an assignable
    /// `Variable` nor a class `Field`: it's a compile-time constant scoped
    /// to its enum. Distinct kind so hover/outline/completion can label it
    /// `enumerator` instead of collapsing into the variable catch-all.
    Enumerator,
    HashKeyDef,
    /// Named handler registered on a class via string-dispatch (e.g. Mojo
    /// events, Dancer routes, Catalyst actions). Not a Perl method — it
    /// can't be called as `$self->name()`. It's dispatched through named
    /// methods (`->emit`, `->get`, `->forward`) whose first string arg
    /// selects which Handler to run. Multiple Handlers with the same
    /// `(owner, name)` stack, they don't override.
    Handler,
    /// Plugin-controlled scope (mojo app, Minion instance, mojo-events
    /// emitter). Surfaces in the document outline and workspace symbol
    /// search as a navigable entry. Outline entity — not backed by a
    /// Perl symbol, so most queries (gd/gr/rename) don't hit it.
    Namespace,
}

/// Where a declaration is in view: from `from` on, except strictly inside
/// `shadowed` (the rest of the declaring statement, past the declaration),
/// where a use reads the binding the declaration shadows. The declaration's
/// own facts sit on it, so they stay its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InView {
    pub from: Point,
    pub shadowed: (Point, Point),
}

impl InView {
    /// In view from `from` on, nothing shadowed.
    pub fn from(from: Point) -> Self {
        InView { from, shadowed: (from, from) }
    }

    pub fn at(&self, at: Point) -> bool {
        self.from <= at && !(self.shadowed.0 < at && at < self.shadowed.1)
    }
}

/// The owners the syntax names for a lexical's key group, one per role.
/// A returned parameter carries both: its keys are the callable's input
/// and the sub's result, one hash.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeysOf {
    /// The input slot a parameter binds.
    pub input: Option<HashKeyOwner>,
    /// The sub that returns the lexical.
    pub returned: Option<HashKeyOwner>,
}

impl KeysOf {
    /// The roles in order: what arrives, then what leaves.
    pub fn owners(&self) -> impl Iterator<Item = &HashKeyOwner> {
        self.input.iter().chain(self.returned.iter())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SymbolDetail {
    Variable {
        sigil: char,
        decl_kind: DeclKind,
        /// What the declaration's `=` writes, as the builder saw it.
        #[serde(default)]
        initializer: Initializer,
        /// The owners the syntax gives this lexical's keys, by role: a
        /// parameter's are the callable's input, a returned lexical's the
        /// sub's, a returned parameter's both. They hold whatever values
        /// reach the lexical (`FileAnalysis::key_owner`).
        #[serde(default)]
        keys_of: Option<Box<KeysOf>>,
    },
    Sub {
        params: Vec<ParamInfo>,
        is_method: bool,
        /// Pre-rendered markdown from POD or comments preceding this sub.
        doc: Option<String>,
        /// The return type is plugin-internal plumbing — use it for
        /// chain resolution but don't render it in completion details,
        /// hover return-type lines, or inlay hints. Lets framework
        /// plugins thread proxy classes (Mojo helper namespaces, DBIC
        /// result wrappers, etc.) without leaking "returns:
        /// _Helper::users::create" at every call site. Plugin-declared,
        /// no core heuristic on the type name.
        #[serde(default)]
        opaque_return: bool,
        /// This Sub symbol is a `use constant` declaration, not an ordinary
        /// sub. Set by `register_constant_symbol`. Consumers (semantic tokens)
        /// ask the symbol whether it's a constant rather than re-deriving from
        /// a name set (rule #10).
        #[serde(default)]
        is_constant: bool,
        /// `my sub helper { … }` — scoped to its enclosing block, not
        /// callable by name from anywhere else. Document symbols show
        /// it (it's real in-file structure); workspace-symbol search
        /// does not (it's not a workspace-addressable entity).
        #[serde(default)]
        lexical: bool,
        /// Every value this sub returns is a hash literal, or a lexical
        /// only hash literals write: the keys of what it returns are its
        /// own (`[Sub S]`), stated so a caller in another file answers
        /// without the sub's bag. A cache of the walk's answer, never a
        /// different one (`FileAnalysis::sub_returned_keys_owner`).
        #[serde(default)]
        returns_own_keys: bool,
        /// The callable whose body a call to this name runs, where the
        /// declaration only gives it another name.
        #[serde(default)]
        installs: Option<Box<Installs>>,
        /// The prototype the declaration states (`&@` for `sub first(&@)`,
        /// `$$` for `:prototype($$)`), without its parentheses.
        #[serde(default)]
        prototype: Option<Box<str>>,
    },
    Class {
        parent: Option<String>,
        roles: Vec<String>,
        fields: Vec<FieldDetail>,
    },
    Field {
        sigil: char,
        attributes: Vec<String>,
    },
    HashKeyDef {
        owner: HashKeyOwner,
        is_dynamic: bool,
    },
    /// String-dispatched handler detail. `owner` ties the handler to a
    /// class (so two classes can each register a handler named "ready"
    /// without collision). `dispatchers` is the set of method names that
    /// select this handler by string — e.g. `["emit", "subscribe"]` for
    /// Mojo events, `["forward"]` for Catalyst actions. `params` is the
    /// handler's sub signature, consumed by signature help at call
    /// sites and by hover to describe the handler shape.
    ///
    /// The plugin's choice of LSP kind rides `Symbol.presentation` —
    /// handlers share internal machinery (the ref target index, stacking
    /// semantics, cross-file resolution) but aren't all "events": Mojo
    /// events are, but routes are methods, config keys are fields, etc.
    Handler {
        owner: HandlerOwner,
        dispatchers: Box<[String]>,
        params: Vec<ParamInfo>,
        /// The input of the named callable it runs (`add_task(mail =>
        /// \&mail)`): a dispatch's keys are that callable's. An anonymous
        /// callback has none; its keys are the handler's own.
        #[serde(default)]
        runs: Option<Box<HashKeyOwner>>,
        /// The rest of the handler's identity, read off a value at query
        /// time: a dispatch reaches it only by naming the same qualifier.
        /// Boxed: every symbol carries a `SymbolDetail`.
        #[serde(default)]
        qualifier: Option<Box<HandlerQualifier>>,
    },
    /// Package, Module, or other kinds needing no extra data.
    None,
}

/// The value a declaration writes, as far as its spelling already states
/// the value's type (`docs/adr/inlay-hints.md`). Minted by the walk of the
/// declaring `=`; a reader never re-derives it from the source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Initializer {
    /// No initializer, or one whose type the spelling does not state.
    #[default]
    Opaque,
    /// A literal (`{…}`, `[…]`, `sub {…}`, `qr//`, `\@x`, a string, a
    /// number, `undef`, a list, or an operator or ternary over literals): its
    /// type is what it looks like.
    Literal,
    /// A call whose invocant names a class (`Foo->new(…)`, `__PACKAGE__->m`):
    /// a value of exactly that class is what the spelling says.
    NamedClassCall(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeclKind {
    My,
    Our,
    State,
    Field,
    Param,
    ForVar,
    /// No declaration: an undeclared variable is the package global Perl
    /// creates on first mention (`$x = 1` in `main` is `$main::x`). The
    /// builder mints the symbol at the first use in the file.
    Implicit,
    /// A global the file only names through a qualified spelling
    /// (`%Foswiki::cfg`) or that Perl forces into `main` (`%ENV`, `$_`):
    /// the identity its uses bind to, but neither a declaration nor this
    /// file's own global, so it is no definition and no outline entry.
    Mention,
    /// `use vars`: `strict` takes the name wherever its package is written,
    /// in every file of it, unlike `our`, whose alias ends with its block.
    PackageWide,
}

impl DeclKind {
    /// A package global with a lexical alias (`our`) or none at all
    /// (`Implicit`): reachable as `$Pkg::name`, and a bare use reaches it
    /// only from its own package.
    pub fn is_package_global(self) -> bool {
        matches!(self, DeclKind::Our | DeclKind::PackageWide | DeclKind::Implicit)
    }

    /// A variable in a package's symbol table, however this file names it
    /// (`our`, an undeclared use, a qualified or forced-`main` spelling):
    /// any file can write it, so no one file holds all of its writes.
    pub fn is_package_variable(self) -> bool {
        self.is_package_global() || matches!(self, DeclKind::Mention)
    }

    /// The keyword the declaration was spelled with, as outline and
    /// completion show it.
    pub fn label(self) -> &'static str {
        match self {
            DeclKind::My => "my",
            DeclKind::Our => "our",
            DeclKind::PackageWide => "use vars",
            DeclKind::State => "state",
            DeclKind::Field => "field",
            DeclKind::Param => "param",
            DeclKind::ForVar => "for",
            DeclKind::Implicit | DeclKind::Mention => "global",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamInfo {
    pub name: String,
    pub default: Option<String>,
    /// How a call's arguments reach this parameter. Minted by the
    /// extractor from the signature's own syntax (rule #11): a consumer asks
    /// the mode, never the name's sigil.
    pub pass: ParamPass,
    /// The name a call passes it by (`f(name => …)`, `f(name: …)`), minted
    /// where the signature says it can be named; `None` for a parameter
    /// only a place reaches.
    #[serde(default)]
    pub key: Option<String>,
    /// Whether this param is the implicit receiver of the call, supplied
    /// by the caller via `$obj->method(...)` rather than written in the
    /// argument list. Whoever constructs the ParamInfo states it; the
    /// core never infers it from the name.
    #[serde(default)]
    pub invocant: Invocant,
    /// Where the parameter is BOUND: its signature token, or the `my (…) =
    /// @_` / `my $x = shift` declaration that unpacks it. Minted where the
    /// extractor reads that token (rule #11), so every parameter-anchored
    /// fact lands here and the declaration's own write marker leaves it
    /// standing. `None` for a synthesized parameter (a generated writer's
    /// value, a plugin-declared signature) — nothing in the source binds it.
    #[serde(default, with = "point_opt_serde")]
    pub binding_site: Option<Point>,
}

/// Whether a parameter is its callable's receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Invocant {
    #[default]
    No,
    /// The callable says so: a `method`, a pack's receiver, a plugin's
    /// signature, a name that says invocant.
    Stated,
    /// A named sub's first parameter that only the package says is its
    /// invocant: a call says what it passes, and every other reader takes
    /// it as one (`FileAnalysis::params_of`, `Question::ReadsAsMethod`).
    Guessed,
}

impl ParamInfo {
    /// The receiver a callable holds in `name` with no parameter written for
    /// it (Perl's `method` has its `$self`).
    pub fn supplied_receiver(name: &str) -> Self {
        ParamInfo { name: name.into(), default: None, pass: ParamPass::Positional, key: None, invocant: Invocant::Stated, binding_site: None }
    }

    /// Whether this is the receiver of a callable that does not write it.
    pub fn is_supplied(&self) -> bool {
        self.is_invocant() && self.binding_site.is_none()
    }

    /// Whether the name as written already says it holds a `container`.
    pub fn name_states(&self, container: super::BareContainer) -> bool {
        crate::model::conventions::name_states(&self.name, container)
    }

    /// Whether the callable states this param is its receiver. A guessed
    /// head is not: a call binds it by what it passes, and a reader with
    /// no call settles it first (`FileAnalysis::params_of`).
    pub fn is_invocant(&self) -> bool {
        self.invocant == Invocant::Stated
    }

    /// The name a call may write this parameter's argument under
    /// (`f(name: …)`): its key, where it takes one argument by name. A
    /// collecting parameter (`**kw`) takes the names no parameter does,
    /// so it has no label of its own, and the invocant is never written.
    pub fn label(&self) -> Option<&str> {
        if self.pass.takes_name() && !self.pass.is_rest() && !self.is_invocant() {
            self.key.as_deref()
        } else {
            None
        }
    }
}

/// The parameters a call's arguments go to, in order, each with the place it
/// fills or starts at where it takes any: the receiver is no argument.
pub fn arguments_of<'p>(params: impl IntoIterator<Item = &'p ParamInfo>) -> impl Iterator<Item = (&'p ParamInfo, Option<u32>)> {
    let mut next = 0;
    params.into_iter().filter(|p| !p.is_invocant()).map(move |p| {
        let place = p.pass.takes_position().then_some(next);
        next += (place.is_some() && !p.pass.is_rest()) as u32;
        (p, place)
    })
}

/// Where a dispatch call writes the arguments its handler receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HandlerRegion {
    /// The elements of the array literal at this span
    /// (`enqueue(mail => [to => 'x'])`).
    Elements(Span),
    /// The call's arguments after the one at this span
    /// (`emit(ready => to => 'x')`).
    After(Span),
}

/// Where the keys of the hash literal a call writes as its `place`-th
/// argument sit in the callee: in the parameter that argument binds, where
/// it takes one value by place, else among the callee's names (a
/// constructor taking a hashref of them).
pub fn slot_at_place(params: &[ParamInfo], receiver: Option<ReceiverParam>, place: u32) -> InputSlot {
    match written_params(params, receiver).nth(place as usize) {
        Some((j, p)) if matches!(p.pass, ParamPass::Positional | ParamPass::Either) => InputSlot::At(j as u16),
        _ => InputSlot::Named,
    }
}

/// Where a call's argument sits among the values the call passes: how
/// many come before it and after it, a hash's pairs counting as two (any
/// even number keeps the parity), a call as one, and `None` past an
/// argument of unknown length (an array, `map`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ArgPlace {
    pub from_start: Option<u32>,
    pub from_end: Option<u32>,
    /// The calls counted as one value on a side that has a count, so a
    /// lint can ask what each really returns (`FileAnalysis::misread_pairs`).
    #[serde(default)]
    pub as_one: Box<[CountedCall]>,
}

impl ArgPlace {
    /// Where the `nth` of the `count` values an argument here passes sits: a
    /// `qw` passes one per word.
    pub fn of_value(&self, nth: u32, count: u32) -> ArgPlace {
        ArgPlace {
            from_start: self.from_start.map(|n| n + nth),
            from_end: self.from_end.map(|n| n + (count - 1 - nth)),
            as_one: self.as_one.clone(),
        }
    }
}

/// Which argument of a call a plugin's slot names, counted as an
/// [`ArgPlace`] counts and with the receiver left out. One key in a
/// manifest: `#{ from_start: 1 }`, `#{ from_end: 0 }`, `#{ any: true }`,
/// `#{ names_after: 1 }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotPlace {
    /// The argument with this many values before it.
    FromStart(u32),
    /// The argument with this many values after it.
    FromEnd(u32),
    /// Every argument: the callee takes the value wherever it is written
    /// (a route verb's action sits before or after its name and defaults).
    Any(bool),
    /// The names a callable takes after this many values, for a callable
    /// no source declares (Moo installs `has`, which takes an attribute's
    /// name and then its options).
    NamesAfter(u32),
}

/// The callable a declaration gives another name to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Installs {
    /// The sub a typeglob assignment hands the name (`*Pkg::f = \&g`, `*f =
    /// sub {…}`), where this file declares it. Read it through
    /// `FileAnalysis::body_of`.
    Here(SymbolId),
    /// A member any file may declare. Read it through
    /// `FileAnalysis::method_run_by`.
    Member(MemberRun),
}

/// The member `name` of the first class in `of` that has one (php's
/// `use T { m as go; }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRun {
    pub name: String,
    pub of: Vec<String>,
}

impl SlotPlace {
    /// Whether the place is one argument, rather than any or every one of
    /// several.
    pub fn names_one(&self) -> bool {
        matches!(self, SlotPlace::FromStart(_) | SlotPlace::FromEnd(_))
    }

    /// Whether the argument at `arg` is the one this place names.
    pub fn admits(&self, arg: &ArgPlace) -> bool {
        match *self {
            SlotPlace::FromStart(n) => arg.from_start == Some(n),
            SlotPlace::FromEnd(n) => arg.from_end == Some(n),
            SlotPlace::Any(any) => any,
            SlotPlace::NamesAfter(n) => arg.from_start.is_some_and(|k| k >= n),
        }
    }

    /// Whether what the calls `arg` counted as one value really give
    /// (`ArgPlace::as_read`) can move it into or out of this place.
    pub fn reads_counted_calls(&self, arg: &ArgPlace) -> bool {
        match self {
            SlotPlace::FromStart(_) | SlotPlace::NamesAfter(_) => arg.as_one.iter().any(|c| c.before),
            SlotPlace::FromEnd(_) => arg.as_one.iter().any(|c| !c.before),
            SlotPlace::Any(_) => false,
        }
    }
}

/// The methods of `class` whose argument at `place` is a hash keyed by the
/// receiver's columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnKeyedVerbs {
    pub class: String,
    pub place: SlotPlace,
    pub verbs: Vec<String>,
}

/// A class whose objects are there for what they keep in one slot: a
/// resultset for its rows. Its columns are that thing's, and it is shown
/// with it (`ResultSet<Artist>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Container {
    pub class: String,
    /// The slot.
    pub holds: String,
}

/// An argument call an [`ArgPlace`] counted as one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CountedCall {
    /// The call's expression.
    pub span: Span,
    /// Before the argument (its `from_start` counted it), else after it.
    pub before: bool,
    /// Written as a key's value (`k => f()`), so a pair whoever is called.
    pub after_arrow: bool,
}

impl ArgPlace {
    /// Whether a call whose callee's names begin at value `names_at`
    /// passes this argument as a key: a key from there on, every other
    /// value; counted back from the end when what comes before has no
    /// known length, since the pairs run to the end.
    /// This place with each call it counted as one counted at the values
    /// `values` says it gives: one more or fewer for an exact count, no
    /// count from that side past an even or unknown one.
    pub fn as_read(&self, mut values: impl FnMut(Span) -> crate::model::file_analysis::ListValues) -> ArgPlace {
        use crate::model::file_analysis::ListValues;
        let (mut from_start, mut from_end) = (self.from_start, self.from_end);
        for c in self.as_one.iter() {
            let side = if c.before { &mut from_start } else { &mut from_end };
            if side.is_none() {
                continue;
            }
            *side = match values(c.span) {
                ListValues::Exactly(n) => side.map(|s| s + n - 1),
                ListValues::Even | ListValues::Any => None,
            };
        }
        ArgPlace { from_start, from_end, as_one: Box::default() }
    }

    /// Whether the calls counted as one move this argument by an even number
    /// of values, so a key stays one: a hash's pairs give no fixed count, but
    /// two of them never part a key from its value.
    pub fn keeps_pairs(&self, mut values: impl FnMut(Span) -> crate::model::file_analysis::ListValues) -> bool {
        use crate::model::file_analysis::ListValues;
        let from_start = self.from_start.is_some();
        let moved = self.as_one.iter().filter(|c| c.before == from_start).try_fold(0, |moved, c| match values(c.span) {
            ListValues::Exactly(n) => Some(moved + n + 1),
            ListValues::Even => Some(moved + 1),
            ListValues::Any => None,
        });
        moved.is_some_and(|moved| moved % 2 == 0)
    }

    pub fn is_key(&self, names_at: u32) -> bool {
        match (self.from_start, self.from_end) {
            (Some(s), _) => s >= names_at && (s - names_at) % 2 == 0,
            (None, Some(e)) => e % 2 == 1,
            (None, None) => false,
        }
    }
}

/// The value at which a callable's names begin among a call's written
/// arguments: the first parameter a call may reach by name or that
/// collects the rest (`my ($x, %o) = @_` → 1); `Some(None)` when every
/// stated parameter is reached by place, so the callable takes no names;
/// `None` when it states no parameters (it reads `@_` itself).
pub fn names_start(params: &[ParamInfo], receiver: Option<ReceiverParam>) -> Option<Option<usize>> {
    let written: Vec<&ParamInfo> = written_params(params, receiver).map(|(_, p)| p).collect();
    if written.is_empty() {
        return None;
    }
    Some(written.iter().position(|p| p.pass != ParamPass::Positional))
}

/// How a call passes one argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Passed<'a> {
    /// By place, with this many passed by place before it.
    Place(usize),
    /// By name.
    Name(&'a str),
    /// By a name still to be written, beside the ones the call has used.
    NewName { used: Vec<&'a str> },
}

/// Which of `params` an argument fills, a rest parameter taking what no
/// other does; `None` for one argument too many, or a name nothing takes.
/// `params` are the ones the call writes arguments for: a receiver the call
/// supplies is not among them.
pub fn parameter_filled(params: &[ParamInfo], passed: &Passed<'_>) -> Option<usize> {
    let rest = |takes: fn(ParamPass) -> bool| params.iter().position(|p| p.pass.is_rest() && takes(p.pass));
    match passed {
        Passed::Place(n) => {
            let placed = |p: &ParamInfo| p.pass.takes_position() && !p.pass.is_rest();
            let own = params.iter().enumerate().filter(|(_, p)| placed(p)).nth(*n).map(|(i, _)| i);
            own.or_else(|| rest(ParamPass::takes_position))
        }
        Passed::Name(name) => {
            let own = params.iter().position(|p| p.label() == Some(*name));
            own.or_else(|| rest(ParamPass::takes_name))
        }
        Passed::NewName { used } => {
            let open = |p: &ParamInfo| p.pass == ParamPass::Named && p.label().is_none_or(|l| !used.contains(&l));
            rest(ParamPass::takes_name).or_else(|| params.iter().position(open))
        }
    }
}

/// The parameters a call's written arguments fill, with their index in
/// the whole list: every one but the receiver's. `receiver` is the
/// language's rule when the call has a receiver (a member call), `None`
/// when it has none — a declared receiver is set aside either way, since
/// whoever calls it supplies it.
pub(super) fn written_params(params: &[ParamInfo], receiver: Option<ReceiverParam>) -> impl Iterator<Item = (usize, &ParamInfo)> {
    let first_is_receiver =
        receiver == Some(ReceiverParam::First) && !params.iter().any(ParamInfo::is_invocant);
    params.iter().enumerate().filter(move |(j, p)| !p.is_invocant() && !(first_is_receiver && *j == 0))
}

/// How a call's arguments bind to a parameter: by place, by name, or as
/// the rest of one kind or both. A parameter list is a positional sequence
/// plus a keyed carrier, and the mode says which of the two a parameter sits
/// in (`Either` sits in both). See `docs/adr/named-arguments.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ParamPass {
    /// Bound by place only: Perl's `$x` in a signature or an `@_` unpack.
    #[default]
    Positional,
    /// Bound by place or by name: a PHP parameter, a plain Python one.
    Either,
    /// Bound by name only: Perl's `:$name`, Python's after a bare `*`.
    Named,
    /// Collects the positional arguments left over: `@rest`, `*args`.
    RestPositional,
    /// Collects the named arguments left over: `%opts`, `**kwargs`.
    RestNamed,
    /// Collects every argument left over, both kinds: PHP's `...$args`.
    Rest,
}

impl ParamPass {
    /// Whether the parameter collects what the other parameters leave.
    pub fn is_rest(self) -> bool {
        matches!(self, ParamPass::RestPositional | ParamPass::RestNamed | ParamPass::Rest)
    }

    /// Whether a positional argument can land here.
    pub fn takes_position(self) -> bool {
        matches!(self, ParamPass::Positional | ParamPass::Either | ParamPass::RestPositional | ParamPass::Rest)
    }

    /// Whether a named argument can land here.
    pub fn takes_name(self) -> bool {
        matches!(self, ParamPass::Either | ParamPass::Named | ParamPass::RestNamed | ParamPass::Rest)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldDetail {
    pub name: String,
    pub sigil: char,
    pub attributes: Vec<String>,
}

// ---- Ref ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ref {
    pub kind: RefKind,
    pub span: Span,
    pub scope: ScopeId,
    pub target_name: String,
    pub access: AccessKind,
    /// Where this ref's resolution landed — the ONE home for every
    /// resolution outcome, whatever the kind (`RefKind` stays pure
    /// written shape). `None` means honestly unresolved: no name-only
    /// fallback (that re-introduces the `->new` over-collect).
    /// Populated by the post-passes (`resolve_variable_refs`,
    /// `group_lexical_hash_keys`, the PostFold method stamp,
    /// `build_indices` sym linking, enrichment re-links) via the
    /// `bind_*`/`link_*` mutators; read via the projection accessors
    /// (`resolved_symbol`, `method_target`, `resolved_package`,
    /// `hash_key_owner`, `handler_owner`) so consumers never match the
    /// binding shape against the kind themselves.
    #[serde(default)]
    pub binding: Option<RefBinding>,
    /// Provenance for a call whose name was constant-folded from a variable
    /// (`my $m = 'process'; $self->$m()`): the source string literal's
    /// content span. The call-site token (`$m`) is a non-rewritable variable
    /// read, so rename can't rewrite it — it follows this edge to rewrite the
    /// literal `'process'` instead (rule #9). `None` for non-folded refs.
    #[serde(default)]
    pub folded_from: Option<Span>,
    /// Written argument count at a call site (`FunctionCall` / `MethodCall`):
    /// the args as spelled, receiver excluded. A structural count the pack
    /// mints from the argument list; interpretation ("which overload fits")
    /// lives downstream (`ParamArity::fit`, overload ranking, arity-
    /// discriminated return typing). `None` when unminted (Perl refs, non-call
    /// kinds).
    #[serde(default)]
    pub arg_count: Option<usize>,
    /// The statement this ref's site is evaluated before though it follows
    /// it in the source — the site is in a statement modifier's head
    /// (`$x = f($x) if defined $x`). Minted by the builder from the one
    /// table that says so (`docs/adr/flow-narrowing.md` §Evaluation order);
    /// read through `read_point`. Boxed: few refs carry one.
    #[serde(default)]
    pub evaluated_before: Option<Box<Span>>,
}

pub use crate::model::conventions::{name_match_key, split_qualified};

impl Ref {
    /// Where a read at this ref asks: its site, less the statement the site
    /// is evaluated before. Every consumer typing a value at a ref asks
    /// this, never `span.start`.
    pub fn read_point(&self) -> crate::model::witnesses::ReadPoint {
        self.read_point_at(self.span.start)
    }

    /// A read at `at`, a point inside this ref's site, which shares the
    /// site's order fact.
    pub fn read_point_at(&self, at: Point) -> crate::model::witnesses::ReadPoint {
        crate::model::witnesses::ReadPoint { at, skips: self.evaluated_before.as_deref().copied() }
    }

    /// The receiver view of a member access (`MethodCall` / `FieldAccess`);
    /// `None` for every other kind.
    pub fn member_site(&self) -> Option<MemberSite<'_>> {
        match &self.kind {
            RefKind::MethodCall { invocant, invocant_span, method_name_span, member_op, .. } => {
                Some(MemberSite {
                    invocant,
                    invocant_span: *invocant_span,
                    name_span: *method_name_span,
                    member_op: member_op.as_ref(),
                })
            }
            RefKind::FieldAccess { invocant, invocant_span, member_name_span, member_op, .. } => {
                Some(MemberSite {
                    invocant,
                    invocant_span: *invocant_span,
                    name_span: *member_name_span,
                    member_op: member_op.as_ref(),
                })
            }
            _ => None,
        }
    }

    /// The place a member value access denotes, where a narrowing gives it
    /// a value.
    pub fn access_place(&self) -> Option<&Place> {
        match &self.kind {
            RefKind::FieldAccess { place, .. } => place.as_deref(),
            _ => None,
        }
    }

    /// The unqualified callable name for a `FunctionCall` ref. A
    /// fully-qualified call (`Foo::Bar::baz(...)`) keeps the whole path in
    /// `target_name` (the qualified-name hash-key binding logic and rename
    /// rely on it), while symbols are keyed by their bare name (`baz`)
    /// inside their package. Resolution sites that match a call against a
    /// `Sub` symbol pair this bare tail with the ref's `resolved_package`
    /// (= the qualifier) so `Foo::baz()` lands on `sub baz` in package
    /// `Foo`.
    pub fn unqualified_target_name(&self, names: &NameSpellings) -> &str {
        split_qualified(&self.target_name, names).1
    }

    /// Whether this ref's token can be a macro use: a call left unexpanded,
    /// a bare read (an erased expansion re-mints as one), or a type-position
    /// name. The macro delegation lane applies only to these.
    #[cfg(feature = "pack-langs")]
    pub fn can_spell_macro_use(&self) -> bool {
        matches!(self.kind, RefKind::FunctionCall { .. } | RefKind::Variable | RefKind::PackageRef)
    }

    /// The name key this ref is retrievable under in the relational ref
    /// index (`docs/adr/relational-ref-index.md`). One function serves both
    /// sides: rows are keyed by `match_key(ref)`, queries probe
    /// `match_key`-shaped spellings of the target name — so retrieval can
    /// never miss a ref any matcher arm could match (arms compare either the
    /// exact `target_name` or its unqualified tail; equal full names have
    /// equal tails). Sigil variables keep their sigil on the tail because
    /// variable symbols key with it (`$x`, not `x`).
    pub fn match_key(&self, names: &NameSpellings) -> String {
        name_match_key(&self.target_name, names)
    }

    /// For a fully-qualified variable read (`$Foo::Bar::x`, `@Pkg::arr`,
    /// `%Pkg::h`) return `(package, sigil+basename)`: see
    /// `split_qualified_var`. `None` for unqualified reads (those resolve
    /// lexically via the `Symbol` binding).
    pub fn qualified_var_target<'a>(&'a self, names: &'a NameSpellings) -> Option<(&'a str, String)> {
        crate::model::conventions::split_qualified_var(&self.target_name, names)
    }
}

/// Projection accessors + binding mutators — the only vocabulary consumers
/// use to read/write a ref's resolution outcome. Each accessor answers one
/// question and returns `None` for kinds that don't carry that flavor, so
/// call sites never match `RefBinding` against `RefKind` themselves.
impl Ref {
    /// The declaring symbol this ref resolved to, whatever flavor carried
    /// it (lexical `Symbol`, a linked `HashKeyDef`, a linked `Handler`).
    /// Method dispatch is NOT projected here — its symbol rides
    /// `method_target()` with the frozen invocant class.
    pub fn resolved_symbol(&self) -> Option<SymbolId> {
        match self.binding.as_ref()? {
            RefBinding::Symbol(sym) => Some(*sym),
            RefBinding::HashKey { sym, .. } | RefBinding::Handler { sym, .. } => *sym,
            RefBinding::Function { .. }
            | RefBinding::Method(_)
            | RefBinding::Receiver(_)
            | RefBinding::CallArgKey { .. }
            | RefBinding::ValueKey { .. }
            | RefBinding::HeldFunction { .. }
            | RefBinding::ClassArg { .. }
            | RefBinding::CurrentPackage => None,
        }
    }

    /// The sub a free call runs, where that is not the one its name is left
    /// with.
    pub fn held_sub(&self) -> Option<SymbolId> {
        match self.binding.as_ref()? {
            RefBinding::HeldFunction { sub, .. } => Some(*sub),
            _ => None,
        }
    }

    /// The site names its target without spelling it (`__PACKAGE__` for
    /// the package it is written in): references list it, rename leaves it.
    pub fn spells_no_name(&self) -> bool {
        matches!(self.binding, Some(RefBinding::CurrentPackage))
    }

    /// The method whose receiver a spelled-receiver ref (`$this`) reads.
    pub fn receiver_method(&self) -> Option<SymbolId> {
        match self.binding.as_ref()? {
            RefBinding::Receiver(method) => Some(*method),
            _ => None,
        }
    }

    /// The call a `ClassArg` is an argument of, and the classes whose method
    /// takes a class there.
    pub fn class_arg(&self) -> Option<(crate::model::witnesses::RefIdx, &[String])> {
        match self.binding.as_ref()? {
            RefBinding::ClassArg { call, of } => Some((*call, of)),
            _ => None,
        }
    }

    /// The call whose arguments a deferred-owner `HashKeyAccess` sits in.
    pub fn arg_key_call(&self) -> Option<crate::model::witnesses::RefIdx> {
        match self.binding.as_ref()? {
            RefBinding::CallArgKey { call, .. } => Some(*call),
            _ => None,
        }
    }

    /// The expression a deferred-owner `HashKeyAccess` reads its key off,
    /// and the key that holds its value, where one does.
    pub fn value_key_of(&self) -> Option<(Span, Option<crate::model::witnesses::RefIdx>)> {
        match self.binding.as_ref()? {
            RefBinding::ValueKey { of, held_by } => Some((*of, *held_by)),
            _ => None,
        }
    }

    /// Where a flat key candidate sits among its call's values; `None`
    /// for a key whose place the build settled.
    pub fn arg_key_arg(&self) -> Option<&ArgPlace> {
        match self.binding.as_ref()? {
            RefBinding::CallArgKey { arg, .. } => arg.as_ref(),
            _ => None,
        }
    }

    /// The written argument whose hash literal a call's key sits in;
    /// `None` for a key passed by name.
    pub fn arg_key_place(&self) -> Option<u32> {
        match self.binding.as_ref()? {
            RefBinding::CallArgKey { place, .. } => *place,
            _ => None,
        }
    }

    /// The frozen dispatch target of a member access whose receiver is
    /// one class. `None` for a union, a classless receiver, or an
    /// unstamped ref — `FileAnalysis::receiver_classes` reads those.
    pub fn method_target(&self) -> Option<&MethodTarget> {
        self.frozen_receiver()?.single()
    }

    /// The stamp's whole receiver answer; `None` when never stamped.
    pub fn frozen_receiver(&self) -> Option<&FrozenReceiver> {
        match self.binding.as_ref()? {
            RefBinding::Method(f) => Some(f),
            _ => None,
        }
    }

    /// The package pin of a `FunctionCall` ref.
    /// The name table a free name's reference is looked up in: a call's,
    /// and an imported function's, the function table; a constant read's
    /// the constant table. `None` for a ref that names no free name.
    pub fn free_name_table(&self) -> Option<super::NameTable> {
        match self.kind {
            RefKind::FunctionCall | RefKind::ImportedName | RefKind::Bareword => Some(super::NameTable::Function),
            RefKind::Constant => Some(super::NameTable::Constant),
            _ => None,
        }
    }

    /// Whether the call runs one of Perl's own functions, which no sub of the
    /// name declares and nothing renames.
    pub fn runs_builtin(&self) -> bool {
        self.resolved_package() == Some(crate::model::conventions::PERL_CORE)
    }

    pub fn resolved_package(&self) -> Option<&str> {
        match self.binding.as_ref()? {
            RefBinding::Function { package } | RefBinding::HeldFunction { package, .. } => Some(package),
            _ => None,
        }
    }

    /// The resolved owner of a `HashKeyAccess` ref.
    pub fn hash_key_owner(&self) -> Option<&HashKeyOwner> {
        match self.binding.as_ref()? {
            RefBinding::HashKey { owner, .. } => Some(owner),
            _ => None,
        }
    }

    /// The resolved owner of a `DispatchCall` ref.
    pub fn handler_owner(&self) -> Option<&HandlerOwner> {
        match self.binding.as_ref()? {
            RefBinding::Handler { owner, .. } => Some(owner),
            _ => None,
        }
    }

    /// What this dispatch names (`HandlerKey`), when its owner resolved.
    pub fn handler_key(&self) -> Option<HandlerKey<'_>> {
        let qualifier = match &self.kind {
            RefKind::DispatchCall { qualifier, .. } => qualifier.as_deref(),
            _ => None,
        };
        Some(HandlerKey { owner: self.handler_owner()?, name: &self.target_name, qualifier })
    }

    /// A ref that never wins a same-span cursor tie: it rides ANOTHER
    /// ref's token and surfaces through projections (goto-def's union,
    /// the handler side's hierarchy), never as the cursor's identity. The
    /// one case today is a class-named rail's use (`event(new X)`), a
    /// companion of the class token's own ref — the stacked-refs fork in
    /// `docs/open-forks.md` is where a second case would reopen the shape. A
    /// `ClassArg` yields too: a token something else is known of is no class.
    pub fn is_cursor_companion(&self, pack: &PackFacts) -> bool {
        self.constructs() || matches!(self.kind, RefKind::ClassArg) || self.handler_owner().is_some_and(|o| o.names_are_classes(pack))
    }

    /// A construction site's call of the constructor (`RefKind::MethodCall`'s
    /// `constructs`).
    pub fn constructs(&self) -> bool {
        matches!(self.kind, RefKind::MethodCall { constructs: true, .. })
    }

    /// The member a member-site ref asks its class for: the one its token
    /// names, or — at a construction, whose token spells the class — the
    /// class's constructor.
    pub fn member_key(&self, names: &NameSpellings) -> MemberKey<'_> {
        if self.constructs() {
            MemberKey::Constructor
        } else {
            MemberKey::Named(self.unqualified_target_name(names))
        }
    }

    /// Whether matching this ref against a target consults only the frozen
    /// build-time verdict on the ref itself. `false` means the matcher's
    /// fallback arm re-derives the verdict at query time through this FILE's
    /// witness bag (`resolve_receiver` on an unstamped method
    /// call / `deferred_hash_key_owner` on an unowned or variable-owned
    /// key), so a bag-stripped `refs_present` view could silently drop the
    /// site — the caller upgrades that file to `whole_present` instead.
    /// Over-approximates on purpose: a `false` that would never have
    /// matched costs one whole decode, never a wrong answer.
    pub fn match_verdict_baked(&self) -> bool {
        match &self.kind {
            RefKind::MethodCall { .. } | RefKind::FieldAccess { .. } => self.method_target().is_some(),
            RefKind::HashKeyAccess { .. } => matches!(
                self.hash_key_owner(),
                Some(o) if !matches!(o, HashKeyOwner::Variable { .. })
            ),
            RefKind::ClassArg => false,
            _ => true,
        }
    }

    pub fn bind_symbol(&mut self, sym: SymbolId) {
        self.binding = Some(RefBinding::Symbol(sym));
    }

    pub fn bind_function_package(&mut self, package: String) {
        self.binding = Some(RefBinding::Function { package });
    }

    pub fn bind_held_sub(&mut self, package: String, sub: SymbolId) {
        self.binding = Some(RefBinding::HeldFunction { package, sub });
    }

    /// Stamp (or re-stamp) a `HashKeyAccess` owner. Drops any previously
    /// linked `HashKeyDef` — a new owner invalidates the old link; the
    /// linker (`build_indices` / enrichment) re-fills `sym` against it.
    pub fn bind_hash_key_owner(&mut self, owner: HashKeyOwner) {
        self.binding = Some(RefBinding::HashKey { owner, sym: None });
    }

    /// Fill the linked symbol on an owner-resolved `HashKey`/`Handler`
    /// binding. A no-op without a resolved owner — the linkers only find
    /// defs through one, so there is nothing to attach it to.
    pub fn link_owned_symbol(&mut self, sym_id: SymbolId) {
        if let Some(RefBinding::HashKey { sym, .. } | RefBinding::Handler { sym, .. }) =
            self.binding.as_mut()
        {
            *sym = Some(sym_id);
        }
    }
}

/// One ref's projection into the relational ref index
/// (`docs/adr/relational-ref-index.md`) — pure data, no storage types.
/// Minted post-fold (the qual columns carry the baked verdicts), consumed
/// by `module_cache::shred_derived_rows`. Kind/qual discriminants are the row
/// format's contract: changing them means bumping `REF_ROWS_VERSION`.
#[derive(Debug, Clone)]
pub struct RefRowSeed {
    /// Retrieval key — `Ref::match_key()`.
    pub key: String,
    pub kind: u8,
    pub qual_kind: u8,
    pub qual: Option<String>,
}

impl Ref {
    pub fn row_seed(&self, names: &NameSpellings) -> RefRowSeed {
        let kind = match &self.kind {
            RefKind::Variable => 0,
            RefKind::FunctionCall => 1,
            RefKind::MethodCall { .. } => 2,
            RefKind::PackageRef => 3,
            RefKind::HashKeyAccess { .. } => 4,
            RefKind::ContainerAccess => 5,
            RefKind::DispatchCall { .. } => 6,
            RefKind::FieldAccess { .. } => 7,
            RefKind::ImportedName => 8,
            RefKind::Constant => 9,
            RefKind::Bareword => 10,
            RefKind::ClassArg => 11,
        };
        let (qual_kind, qual): (u8, Option<String>) = match &self.kind {
            RefKind::FunctionCall | RefKind::ImportedName | RefKind::Constant | RefKind::Bareword => {
                (1, self.resolved_package().map(str::to_string))
            }
            RefKind::MethodCall { .. } | RefKind::FieldAccess { .. } => (
                2,
                self.method_target().map(|t| t.invocant_class().to_string()),
            ),
            RefKind::DispatchCall { dispatcher, .. } => (3, Some(dispatcher.clone())),
            RefKind::HashKeyAccess { .. } => match self.hash_key_owner() {
                Some(HashKeyOwner::Class(c)) => (4, Some(c.clone())),
                Some(HashKeyOwner::Sub { name, .. }) => (5, Some(name.clone())),
                Some(HashKeyOwner::Input { name, .. }) => (6, Some(name.to_string())),
                _ => (0, None),
            },
            _ => (0, None),
        };
        RefRowSeed {
            key: self.match_key(names),
            kind,
            qual_kind,
            qual,
        }
    }
}

/// One file's whole relational shred: its refs and symbols, and the names
/// its gated emissions could add (`held`, their own candidate rows).
#[derive(Debug, Clone, Default)]
pub struct RowSeeds {
    pub refs: Vec<RefRowSeed>,
    pub syms: Vec<SymRowSeed>,
    pub held: Vec<String>,
    /// Its calls, by the name each writes.
    pub calls: std::collections::BTreeMap<String, Vec<CallSite>>,
}

/// One symbol's projection into the relational store — the enumeration
/// surface: workspace/symbol answers from these rows, declaration-only
/// files become backward-walk candidates through them, and a future
/// register-from-store warm start reads name + kind + the linkage flag.
/// Full `Symbol` detail (SymbolDetail, deref stacks, attributes, full
/// span) stays blob-only and rehydrates. Kind/flag discriminants are
/// row-format contract: changing them bumps `REF_ROWS_VERSION`.
#[derive(Debug, Clone)]
pub struct SymRowSeed {
    pub name: String,
    /// What a REFERENCE to the symbol is keyed by (`name_match_key` under
    /// the analysis's own spellings) — computed where the spellings are in
    /// hand, so the store never re-derives it.
    pub key: String,
    pub kind: u8,
    /// `selection_span` — the landing site workspace/symbol reports.
    pub span: Span,
    pub container: Option<String>,
    /// bit 0: linkage-visible (the `is_linkage_visible` scope-kind gate,
    /// baked at shred time so the registration feed never needs scopes).
    /// bit 1: hidden-in-outline; bit 2: lexical sub — what
    /// a symbol search leaves out, baked so its rows filter as a resident
    /// copy does.
    /// bit 3: exported — the name is in this file's `@EXPORT` / `@EXPORT_OK`
    /// surface (`exports_name`), baked so the unused-exports query selects the
    /// export set straight from the rows, no blob rehydrate.
    /// bit 4: bodiless — `SymbolFlags::BODILESS`, so the rows-backed
    /// workspace/symbol prefers a definition as the resident sweep does.
    pub flags: u8,
}

impl SymRowSeed {
    pub const FLAG_LINKAGE_VISIBLE: u8 = 1;
    pub const FLAG_HIDDEN_IN_OUTLINE: u8 = 1 << 1;
    pub const FLAG_LEXICAL_SUB: u8 = 1 << 2;
    pub const FLAG_EXPORTED: u8 = 1 << 3;
    pub const FLAG_BODILESS: u8 = 1 << 4;
}

/// Inverse of `sym_kind_code` — rehydrating a row's kind for consumers
/// (workspace/symbol) that project it back into LSP kinds.
pub fn sym_kind_from_code(code: u8) -> Option<SymKind> {
    Some(match code {
        0 => SymKind::Variable,
        1 => SymKind::Sub,
        2 => SymKind::Method,
        3 => SymKind::Package,
        4 => SymKind::Class,
        5 => SymKind::Module,
        6 => SymKind::Field,
        7 => SymKind::Enumerator,
        8 => SymKind::HashKeyDef,
        9 => SymKind::Handler,
        10 => SymKind::Namespace,
        _ => return None,
    })
}

/// Stable row-format discriminant for `SymKind` (explicit, not `as u8` —
/// enum reordering must not silently re-key persisted rows).
pub fn sym_kind_code(k: &SymKind) -> u8 {
    match k {
        SymKind::Variable => 0,
        SymKind::Sub => 1,
        SymKind::Method => 2,
        SymKind::Package => 3,
        SymKind::Class => 4,
        SymKind::Module => 5,
        SymKind::Field => 6,
        SymKind::Enumerator => 7,
        SymKind::HashKeyDef => 8,
        SymKind::Handler => 9,
        SymKind::Namespace => 10,
    }
}

/// What a reader takes as a receiver's classes: which freezes answer it,
/// and whether the enclosing-class guess counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiverPolicy {
    /// The frozen dispatch edge: a single-class freeze answers however it
    /// was stamped, so a call that resolved at build stays matched (the
    /// NAV unification the references matcher and hover read).
    Edge,
    /// Navigation wanting the answer its own view resolves: only a freeze
    /// stamped under that view answers. A conventional invocant
    /// (`$self`) whose value says nothing of its class dispatches on the
    /// enclosing class.
    Navigate,
    /// `Navigate` without the enclosing-class guess: a diagnostic must not
    /// warn about a class the code never named.
    Stated,
}

/// Where a receiver's classes came from — what lets one frozen answer
/// serve every `ReceiverPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReceiverSource {
    /// The receiver's value (or a qualified method token) names them.
    Stated,
    /// A sub's receiver whose value says nothing of its class
    /// (`Value::leaves_class_unsaid`), dispatched on the enclosing class.
    /// `ReceiverPolicy::Stated` reads this as empty.
    EnclosingClass,
}

/// What a receiver resolution could see. Answers differ by view — an
/// index reaches classes a file alone cannot, and a scoped lookup ranks
/// and gates providers by the asker's own visibility — so a freeze answers
/// only a reader holding the view it was stamped under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReceiverView {
    /// No index: this file alone.
    Local,
    /// The whole index, unscoped.
    Index,
    /// The index through one asker's `ScopedLookup`.
    Scoped,
}

impl ReceiverView {
    pub fn of(module_index: Option<&dyn CrossFileLookup>) -> Self {
        match module_index {
            None => ReceiverView::Local,
            Some(idx) if idx.is_scoped() => ReceiverView::Scoped,
            Some(_) => ReceiverView::Index,
        }
    }
}

/// One arm per class the receiver may be. `One` is the dispatch edge
/// `Ref::method_target` projects; a union's arms are only ever read as a
/// set, so they never pose as one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReceiverArms {
    None,
    One(MethodTarget),
    /// Two or more arms.
    Union(Vec<MethodTarget>),
    /// The arms of an open receiver (`X | …`): possibilities, never the
    /// one dispatch edge. Kept at the END for bincode variant stability.
    Open(Vec<MethodTarget>),
}

/// A member access's receiver frozen on the ref by the extractor, which
/// minted the ref and knows its class (a synthesized member access, such as
/// a macro body's `->field` frozen from the field declaration). Every other
/// receiver is resolved where it is read, through the resolution session's
/// receiver memo (`FileAnalysis::resolve_receiver_shared`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrozenReceiver {
    pub arms: ReceiverArms,
    pub source: ReceiverSource,
    /// What the stamp could see — see `answers_for`.
    pub view: ReceiverView,
}

impl FrozenReceiver {
    pub fn from_arms(arms: Vec<MethodTarget>, source: ReceiverSource, view: ReceiverView) -> Self {
        Self::from_receiver_arms(arms, false, source, view)
    }

    /// [`Self::from_arms`] for a receiver that may be `open` (`X | …`).
    pub fn from_receiver_arms(arms: Vec<MethodTarget>, open: bool, source: ReceiverSource, view: ReceiverView) -> Self {
        let mut arms = arms;
        let arms = match arms.len() {
            0 => ReceiverArms::None,
            _ if open => ReceiverArms::Open(arms),
            1 => ReceiverArms::One(arms.pop().expect("one arm")),
            _ => ReceiverArms::Union(arms),
        };
        FrozenReceiver { arms, source, view }
    }

    /// The dispatch edge when the receiver is one class.
    pub fn single(&self) -> Option<&MethodTarget> {
        match &self.arms {
            ReceiverArms::One(t) => Some(t),
            ReceiverArms::None | ReceiverArms::Union(_) | ReceiverArms::Open(_) => None,
        }
    }

    /// Whether the receiver may also be a value nothing names.
    pub fn is_open(&self) -> bool {
        matches!(self.arms, ReceiverArms::Open(_))
    }

    pub fn targets(&self) -> &[MethodTarget] {
        match &self.arms {
            ReceiverArms::None => &[],
            ReceiverArms::One(t) => std::slice::from_ref(t),
            ReceiverArms::Union(ts) | ReceiverArms::Open(ts) => ts,
        }
    }

    /// Does this freeze answer a reader holding `view` under `policy`? One
    /// stamped under the reader's own view is the answer it would resolve.
    /// Under any other view only `Edge`'s single-class dispatch edge
    /// answers: a call that resolved stays resolved.
    pub fn answers_for(&self, view: ReceiverView, policy: ReceiverPolicy) -> bool {
        self.view == view || (policy == ReceiverPolicy::Edge && matches!(self.arms, ReceiverArms::One(_)))
    }
}

/// One in-memory analysis copy's identity, for sessional memos keyed on
/// "this copy" rather than on its file: enrichment clones an analysis and
/// enriches the clone, and two copies of one file answer differently.
/// Minted fresh on construction AND on clone; never serialized.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct AnalysisInstance(u64);

impl AnalysisInstance {
    pub fn id(&self) -> u64 {
        self.0
    }
}

impl Default for AnalysisInstance {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        AnalysisInstance(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl Clone for AnalysisInstance {
    /// A clone is another copy, so it gets its own identity.
    fn clone(&self) -> Self {
        AnalysisInstance::default()
    }
}

/// Build-time-resolved dispatch target for a `MethodCall` ref.
/// `invocant_class` is the class the invocant resolved to at build time
/// (frozen); it drives the inheritance rename-chain match in `refs_to`,
/// replacing the query-time `resolve_receiver` re-derivation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MethodTarget {
    /// Method found on a local symbol in this file (via the ancestor walk).
    Local { sym_id: SymbolId, invocant_class: String },
    /// Method found cross-file (real method in the invocant's module, an
    /// inherited ancestor, or a plugin bridge). The defining symbol lives
    /// in another file; the LSP adapter resolves location via ModuleIndex.
    CrossFile { invocant_class: String },
}

impl MethodTarget {
    /// The invocant class this target resolved against (drives the
    /// rename-chain match in `refs_to`).
    pub fn invocant_class(&self) -> &str {
        match self {
            MethodTarget::Local { invocant_class, .. }
            | MethodTarget::CrossFile { invocant_class } => invocant_class,
        }
    }
}

/// A ref's resolution outcome — one variant per resolution flavor, fusing
/// the components that resolve together (owner + linked symbol) so they can
/// never drift apart. Which flavor a ref carries follows from its `RefKind`
/// (a `MethodCall` binds `Method`, a `HashKeyAccess` binds `HashKey`, …);
/// consumers read through the `Ref` projection accessors rather than
/// matching this enum against the kind themselves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RefBinding {
    /// Lexically/package-resolved declaring symbol (variable and label
    /// reads, `our`-globals, pack local refs).
    Symbol(SymbolId),
    /// `FunctionCall` package pin: the package whose `sub` this call
    /// targets — computed at build time by walking the
    /// enclosing-package-then-imports graph (`Builder::resolve_call_package`;
    /// packs pin qualified calls and implicit-`this` sibling calls the same
    /// way). Unpinned calls carry no binding: class/package-scoped queries
    /// treat them as no-match rather than cross-linking same-named subs.
    Function { package: String },
    /// `MethodCall` dispatch target, stamped by the build pipeline's
    /// PostFold invocant fill: the fill already has the invocant class in
    /// hand, so it resolves the method on that class once and freezes the
    /// edge here. `refs_to` / `find_definition` / hover all read this
    /// stored edge instead of re-deriving the invocant class at query
    /// time, so they can never disagree (the NAV unification — a call
    /// that resolved at build time stays matched regardless of query-time
    /// inference flakiness).
    Method(FrozenReceiver),
    /// `HashKeyAccess` resolution: which hash this key belongs to, plus
    /// the linked `HashKeyDef` symbol once `build_indices` / enrichment
    /// finds one for `(target_name, owner)`.
    HashKey { owner: HashKeyOwner, sym: Option<SymbolId> },
    /// `DispatchCall` resolution: the receiver the string-dispatch resolved
    /// against, plus the linked `Handler` symbol (first stacked def —
    /// `refs_to_symbol` walks all stacked defs separately).
    Handler { owner: HandlerOwner, sym: Option<SymbolId> },
    /// A spelled receiver (`$this`): the object the method `SymbolId` runs
    /// on, the root `Binding::Receiver` names. It declares no symbol of its
    /// own, so it projects through `receiver_method`, never
    /// `resolved_symbol`. Kept at the END for bincode variant-index
    /// stability.
    Receiver(SymbolId),
    /// `HashKeyAccess` among the arguments of the `MethodCall` at `call`,
    /// whose owner needs other files (the receiver's class lives elsewhere,
    /// or didn't type at build). The owner is decided from that call at
    /// query time (`FileAnalysis::deferred_hash_key_owner`); the projection
    /// accessors read it as unowned. Kept at the END for bincode
    /// variant-index stability.
    CallArgKey {
        call: crate::model::witnesses::RefIdx,
        /// The written argument the key's hash literal is
        /// (`f($x, {key => 1})` → 1); `None` for a key the call passes
        /// by name.
        #[serde(default)]
        place: Option<u32>,
        /// Where a flat candidate sits among the values the call passes,
        /// where the build could not tell where the callee's names begin
        /// (`$o->m("msg", got => 1)`: `got` is 1 from the start). Whether it
        /// is a key is the callee's to say (`FileAnalysis::passed_key_call`).
        #[serde(default)]
        arg: Option<ArgPlace>,
    },
    /// `HashKeyAccess` on the value of an expression that is no variable
    /// (`$obj->conf->{host}`, `($c ? $a : $b)->{host}`,
    /// `$n->{next}{job}`): `of` is that expression, and the owner is whose
    /// keys its value carries, decided at query time
    /// (`FileAnalysis::deferred_hash_key_owner`). `held_by` is the ref of
    /// the key that holds the value, where one does. Kept at the END for
    /// bincode variant-index stability.
    ValueKey { of: Span, held_by: Option<crate::model::witnesses::RefIdx> },
    /// `PackageRef` written as `__PACKAGE__`: it names the package it is
    /// written in without spelling it. Goto-def and references reach the
    /// package; rename leaves the token (`SiteRewrite::Skip`). Kept at the
    /// END for bincode variant-index stability.
    CurrentPackage,
    /// `Function`, where the name holds `sub` at this use and another sub
    /// once the file has run (`x(); *x = sub {…}`). Kept at the END for
    /// bincode variant-index stability.
    HeldFunction { package: String, sub: SymbolId },
    /// A `ClassArg`: the `MethodCall` whose argument it is, and the classes
    /// whose method takes a class there. Kept at the END for bincode
    /// variant-index stability.
    ClassArg { call: crate::model::witnesses::RefIdx, of: Box<[String]> },
}

/// What kind of entity is being renamed — determines single-file vs cross-file scope.
#[derive(Debug)]
pub enum RenameKind {
    Variable,
    /// A sub defined in (or imported from) a specific package.
    /// `package == None` means a top-level/script sub with no
    /// package context; otherwise package-scoped so cross-file
    /// walks don't rename same-named subs in unrelated packages.
    Function { name: String, package: Option<String> },
    /// A free constant filed under its namespace (`None`: the global
    /// one), as a function is under its package.
    Constant { name: String, package: Option<String> },
    Package(String),
    /// A member with its owning class. Cross-file walks use `class`
    /// to avoid unioning unrelated classes that share a member name
    /// (e.g. `Foo::run` vs `Bar::run`, mojo-helper leaves vs route
    /// targets); `member` is the family the cursor's own syntax or
    /// declaration states (`None` where neither told).
    Method { name: String, class: String, member: Option<MemberKind> },
    HashKey(String),
    /// Rename a `Handler` by (owner, name, qualifier) — touches the
    /// handler symbol's name + every `DispatchCall` ref targeting it.
    Handler { owner: HandlerOwner, name: String, qualifier: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RefKind {
    Variable,
    /// Bare `foo()` or `Pkg::foo()` call. The build-time package pin
    /// lives in `Ref::binding` (`RefBinding::Function`).
    FunctionCall,
    /// Method call site `$obj->m(...)` / `Class->m(...)` /
    /// `chain()->m(...)`. **Invocant class is NOT cached on the
    /// variant** — it's resolved on demand via
    /// `FileAnalysis::receiver_classes(ref, module_index, policy)`,
    /// which dispatches by invocant shape (variable / chain receiver /
    /// function-call receiver / bareword / `__PACKAGE__` / `shift` /
    /// `$_[0]`) and queries the witness bag. This is intentional:
    /// a cached field would silently miss invocants that get typed
    /// only by post-build cross-file enrichment, and chain hops
    /// can't be cached without invalidation. The bag-routed helper
    /// composes through cross-file enrichment automatically.
    ///
    /// Build-time chain typing still runs in the builder — it
    /// publishes Variable witnesses + chain-receiver `Expression`
    /// edge witnesses; the helper reads those at query time.
    MethodCall {
        invocant: crate::model::conventions::Invocant,
        /// Span of the invocant node: `resolve_receiver` reads the
        /// receiver's value at it.
        invocant_span: Option<Span>,
        /// Span of just the method name (for rename — r.span covers the whole expression).
        method_name_span: Span,
        /// The member operator a pack wrote (`.`/`->`) + its token span, `Some`
        /// ONLY when the IMMEDIATE receiver is a simple variable (op-DX applies
        /// — its `deref_stack` decides the expected operator). `None` for Perl
        /// (one operator) and wrapper/chain receivers.
        member_op: Option<(MemberOp, Span)>,
        /// The member was NAMED BY A STRING (`[$obj, 'method']`, a class-array
        /// callable): a rename/reference target when it resolves, never an
        /// unresolved-member finding when it does not — a two-element array
        /// holding an object and a string is data until dispatch proves it a
        /// callable (PHPUnit providers, key/value pairs).
        #[serde(default)]
        named_by_string: bool,
        /// The site constructs an instance of the invocant's class (php's
        /// `new Foo(…)`): it calls the constructor, but its token spells
        /// the class, so `target_name` is the class identity (the class
        /// reference's key) and the member is asked by role
        /// (`MemberKey::Constructor`). A reference to the constructor that
        /// rename never rewrites, and a cursor companion of the class's own
        /// reference.
        #[serde(default)]
        constructs: bool,
    },
    PackageRef,
    /// Key access `$h{k}` / `$obj->{k}`. Which hash owns the key (and the
    /// linked `HashKeyDef`) lives in `Ref::binding` (`RefBinding::HashKey`).
    HashKeyAccess {
        var_text: String,
        /// The access dies on an undef receiver instead of vivifying it,
        /// under the `autovivification` hints in force here.
        #[serde(default)]
        dies_on_undef: bool,
        /// A key a literal assigned to the variable spells (`$h = { k => 1 }`):
        /// it becomes the new value's key where the write lands, and nothing
        /// is reached through the variable, so it is no dereference.
        #[serde(default)]
        literal: bool,
    },
    /// The container variable in `$hash{key}`, `@arr[0]`, etc.
    ContainerAccess,
    /// Call site that dispatches to a `Handler` symbol by string name,
    /// e.g. `$emitter->emit('ready', ...)`. `dispatcher` is the method
    /// name chosen on the receiver (`"emit"`, `"subscribe"`, etc.);
    /// `target_name` on the enclosing `Ref` is the handler name (the
    /// string literal first-arg). The resolved receiver lives in
    /// `Ref::binding` (`RefBinding::Handler`) — stamped at build time
    /// when the receiver type is known, otherwise re-linked by
    /// enrichment later.
    DispatchCall {
        dispatcher: String,
        /// Where the call writes the arguments its handler receives, when
        /// the dispatcher's plugin says.
        #[serde(default)]
        args: Option<HandlerRegion>,
        /// The qualifier the dispatch names beside the handler's name
        /// (`alerts` in `url_for('alerts#list')`); only a handler whose
        /// `HandlerQualifier` reads the same answers it.
        #[serde(default)]
        qualifier: Option<Box<str>>,
    },
    /// A member VALUE on a receiver — `$this->prop`, `obj->field`, a
    /// `$this->prop = …` write. The syntax told the extractor the token
    /// names a stored value, not a callable, so the ref says so instead
    /// of carrying a call ref plus a shape tag (rule #11). Resolves over
    /// the class's value members only (`Field` / class-content
    /// `Variable`), never a method: a value read of a name only a method
    /// carries is an undeclared property. A language whose member read IS
    /// a call (Perl's `$o->m`) never mints one. Receiver fields mirror
    /// `MethodCall`'s so the invocant ladder serves both through
    /// `Ref::member_site`. Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    FieldAccess {
        invocant: crate::model::conventions::Invocant,
        invocant_span: Option<Span>,
        /// The member token alone (`r.span` may cover the whole access).
        member_name_span: Span,
        member_op: Option<(MemberOp, Span)>,
        /// The place the access denotes (`$this->x` → the method's object →
        /// `x`), where a narrowing gives that place a value; elsewhere the
        /// place answers nothing and is not kept.
        place: Option<Box<Place>>,
        /// The member namespaces the site was tagged with
        /// (`@space.<name>`); `None` reads where a value read does.
        spaces: Option<SpaceAsk>,
    },
    /// A name an import binds from another module (python's `from m import
    /// Foo`), or an export list hands on from one: a reference to the def the
    /// name resolves to, pinned through
    /// `Ref::binding` as a call to it is, so goto-def, references and
    /// rename reach the import line. It calls nothing: no call hierarchy,
    /// fan-out, arity or unresolved-call lane reads it, and it never runs a
    /// class's constructor. Kept at the END for bincode variant-index
    /// stability.
    ImportedName,
    /// A name read as a free constant (php's `LIMIT`, `\Lib\LIMIT`, a
    /// `use const` row's leaf): a reference to the constant its language's
    /// constant table names there (`FileAnalysis::free_name_identities`),
    /// pinned through `Ref::binding` as a call is to its function. It
    /// calls nothing and is no variable: no call lane reads it, and no
    /// variable declaration answers it. Kept at the END for bincode
    /// variant-index stability.
    Constant,
    /// A bare word in value position (`throw_io;`, `MAX_RETRIES`,
    /// `Pkg::NAME`, `STDERR`), with no call syntax, pinned through
    /// `Ref::binding` as `throw_io()` would be. Whether it calls anything
    /// is resolution's answer: a word that calls nothing is a filehandle,
    /// a class name or a string. A reader that wants calls asks
    /// `FileAnalysis::resolved_kind`, which reads a calling word as the
    /// `FunctionCall` it is; one that matches `FunctionCall` on the raw
    /// kind never sees a word. Kept at the END for bincode variant-index
    /// stability.
    Bareword,
    /// A string a method call passes where some class's method of that name
    /// takes a class (`$schema->load('Shop::Row')`), bound to its call and
    /// those classes (`RefBinding::ClassArg`). Whether the receiver is of one
    /// of them, so that the string names a class, is resolution's answer:
    /// `FileAnalysis::resolved_kind` reads it as the `PackageRef` it then is.
    /// Kept at the END for bincode variant-index stability.
    ClassArg,
}

/// The receiver half of a member access, whatever the member's kind — the
/// one view the invocant ladder, op-DX and the rename token gate read, so
/// a `FieldAccess` and a `MethodCall` on the same receiver resolve it the
/// same way.
#[derive(Debug, Clone, Copy)]
pub struct MemberSite<'a> {
    pub invocant: &'a crate::model::conventions::Invocant,
    pub invocant_span: Option<Span>,
    /// The member token: the method name or the field name.
    pub name_span: Span,
    pub member_op: Option<&'a (MemberOp, Span)>,
}

/// A receiver at the cursor, where the member access may have no `Ref` yet
/// (a half-typed call): how it is written, and where. Asked through
/// `FileAnalysis::written_receiver_type`, the ladder a `Ref`'s receiver
/// takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenReceiver {
    /// `Name` for a variable or a bareword, `Expr` for any other expression:
    /// the text of an expression names nothing.
    pub invocant: crate::model::conventions::Invocant,
    /// Where it is written, and so where it is read: the cursor past it may
    /// read another value (`shift->`).
    pub span: Span,
}

impl WrittenReceiver {
    /// The variable or bareword `text`, read from the text alone, at `start`.
    pub fn name(text: &str, start: Point) -> Self {
        let end = Point::new(start.row, start.column + text.len());
        WrittenReceiver { invocant: crate::model::conventions::Invocant::assume_canonical(text), span: Span { start, end } }
    }
}

/// Where a receiver is read from: what its member access states of it.
pub(super) struct ReceiverSite<'a> {
    pub invocant: &'a crate::model::conventions::Invocant,
    pub span: Option<Span>,
    pub scope: ScopeId,
    pub read_point: crate::model::witnesses::ReadPoint,
    /// The member asked for, unqualified: what a plugin's token matches its
    /// class by.
    pub member: &'a str,
    /// The calls its reader stands in, where it stands in some.
    pub entered: Option<&'a crate::model::witnesses::EnteredBy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessKind {
    Read,
    Write,
    Declaration,
    /// A write that lands only while the place holds nothing (php `??=`):
    /// it initialises the place, never overwrites it. Kept at the END for
    /// bincode variant-index stability.
    WriteIfUnset,
    /// A class named to ask whether a value is of it (`$x->isa('Foo')`,
    /// `ref $x eq 'Foo'`): perl never loads the class, and a name nothing
    /// declares fails the test without a word.
    Test,
    /// A name in a comment: no code runs it, and none breaks without it.
    Mention,
}

impl AccessKind {
    /// Whether the access writes the place, whatever the condition.
    pub fn is_write(self) -> bool {
        matches!(self, AccessKind::Write | AccessKind::WriteIfUnset)
    }
}

