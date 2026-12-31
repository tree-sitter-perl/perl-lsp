//! The symbol table: every symbol this file declares, together with the
//! indices derived from them, their eviction axis, and their enrichment
//! baseline.
//!
//! Symbols and their indices are one axis, so they live in one owner: an
//! `evict()` that forgot an index, or a rebuild that missed one, is not
//! expressible from outside. `FileAnalysis` holds exactly one of these and
//! delegates its symbol-shaped queries to it.

use super::*;
use std::sync::OnceLock;

/// Every symbol in one file, plus the derived lookups over them.
///
/// Serialized fields are the symbols themselves and the enrichment
/// baseline; the two indices are `serde(skip)` and rebuilt after load, and
/// the eviction flag is `serde(skip)` so a rehydrated table is
/// symbols-present (an empty `symbols` on an evicted table means "on
/// disk", never "no symbols" — see `docs/adr/relational-ref-index.md`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SymbolTable {
    symbols: Vec<Symbol>,

    /// Enrichment baseline: `enrich_imported_types_with_keys` re-derives
    /// synthetic symbols (imported hash keys, gated emissions) on every
    /// run, so it truncates back to this length first and stays idempotent.
    #[serde(default)]
    base_count: usize,

    /// Whether a callable declared again replaces the one before
    /// (`settle_declarations`); overloads where not. From then on the table
    /// settles a name itself whenever a declaration of it comes or goes.
    #[serde(default)]
    last_wins: bool,

    #[serde(skip, default)]
    evicted: bool,

    /// Names this table's content, as `WitnessBag::generation` names the
    /// bag's: every `&mut` access draws a fresh value, so an answer memo
    /// keyed by it cannot serve a table that changed under it. 0 is a
    /// table no mutation has named yet, never shared.
    #[serde(skip, default)]
    generation: u64,

    #[serde(skip, default)]
    by_name: HashMap<String, Named>,

    #[serde(skip, default)]
    by_scope: HashMap<ScopeId, Vec<SymbolId>>,

    /// Every symbol by where its name is written.
    #[serde(skip, default)]
    by_place: Vec<SymbolId>,

    /// What is reached from each class or rail by living there (`housing_node`).
    #[serde(skip, default)]
    housed: HashMap<String, Vec<SymbolId>>,

    /// The hash keys each owner declares, under every owner that finds them
    /// (`HashKeyOwner::found_by`).
    #[serde(skip, default)]
    keys: HashMap<HashKeyOwner, Vec<SymbolId>>,

    /// The constructors, by their class.
    #[serde(skip, default)]
    constructors: Vec<SymbolId>,

    /// The types by their name's last segment, and the bodies the callables
    /// and the packages span: worked out when first asked.
    #[serde(skip, default)]
    leaves: OnceLock<HashMap<String, Vec<SymbolId>>>,
    #[serde(skip, default)]
    callables: OnceLock<Nested<(Span, SymbolId)>>,
    #[serde(skip, default)]
    packages: OnceLock<Nested<(Span, SymbolId)>>,
    /// The symbols by the place each one's name is written.
    #[serde(skip, default)]
    tokens: OnceLock<Nesting>,
    /// The inline namespaces by the one each is written in.
    #[serde(skip, default)]
    inline_namespaces: OnceLock<HashMap<String, Vec<SymbolId>>>,
}

/// The symbols under one name, in the orders its readers ask for. Each
/// order ends in the id, so what ties stays as declared.
#[derive(Debug, Clone, Default)]
struct Named {
    /// By what the name is looked up as.
    declared: Vec<(NamedAs, SymbolId)>,
    /// By that, then by its home (`home`).
    filed: Vec<(NamedAs, SymbolId)>,
    /// The variables and fields: by scope, then the package an `our` waits
    /// for, then by place (`InForce`). So the last one before a use is
    /// found without reading the ones before it, or another package's.
    variables: Vec<SymbolId>,
    /// The package variables among them, by scope and place alone.
    ours: Vec<SymbolId>,
}

/// What a name is looked up as. A file that declares one name many ways
/// (`use constant` on a thousand lines, `new` in a thousand packages) is
/// read only where the ask looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum NamedAs {
    Type,
    Callable,
    /// A callable that may hold the name instead (`SymbolFlags::ALTERNATE`).
    Alternate,
    /// A callable a later declaration replaced.
    Replaced,
    Key,
    /// A key its class owns, filed by that class beside its `Key` entry.
    Slot,
    Variable,
    /// A variable whose keys have an owner, filed by its scope beside its
    /// `Variable` entry.
    Keyed,
    Other,
}

const EVERY: [NamedAs; 7] = [
    NamedAs::Type,
    NamedAs::Callable,
    NamedAs::Alternate,
    NamedAs::Replaced,
    NamedAs::Key,
    NamedAs::Variable,
    NamedAs::Other,
];

/// The callables under a name, the one that answers for it first.
const CALLABLES: [NamedAs; 3] = [NamedAs::Callable, NamedAs::Alternate, NamedAs::Replaced];

/// How far behind the declaration that answers for its name a callable
/// stands.
fn behind(as_a: NamedAs) -> u8 {
    match as_a {
        NamedAs::Alternate => 1,
        NamedAs::Replaced => 2,
        _ => 0,
    }
}

fn named_as(s: &Symbol) -> NamedAs {
    match s.kind {
        SymKind::Package | SymKind::Class => NamedAs::Type,
        SymKind::Sub | SymKind::Method if s.flags.contains(SymbolFlags::REPLACED) => NamedAs::Replaced,
        SymKind::Sub | SymKind::Method if s.flags.contains(SymbolFlags::ALTERNATE) => NamedAs::Alternate,
        SymKind::Sub | SymKind::Method => NamedAs::Callable,
        SymKind::HashKeyDef => NamedAs::Key,
        SymKind::Variable => NamedAs::Variable,
        SymKind::Module | SymKind::Field | SymKind::Enumerator | SymKind::Handler | SymKind::Namespace => NamedAs::Other,
    }
}

/// The class-graph node a symbol is reached from by where it lives: a
/// handler's owner, or the rail a method is on. A method of a class is found
/// as any method of that class is.
pub(super) fn housing_node(s: &Symbol) -> Option<std::borrow::Cow<'_, str>> {
    match &s.detail {
        SymbolDetail::Handler { owner, .. } => owner.node(),
        SymbolDetail::Sub { .. } => s.package.as_deref().filter(|p| is_rail_node(p)).map(Into::into),
        _ => None,
    }
}

fn key_owner(s: &Symbol) -> Option<&HashKeyOwner> {
    match &s.detail {
        SymbolDetail::HashKeyDef { owner, .. } => Some(owner),
        _ => None,
    }
}

/// The class a key is an instance slot of.
fn slot_class(s: &Symbol) -> Option<&str> {
    match key_owner(s)? {
        HashKeyOwner::Class(c) => Some(c),
        _ => None,
    }
}

/// Where a name is at home, for what it is looked up as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Home<'a> {
    Package(Option<&'a str>),
    Class(Option<&'a str>),
    Scope(u32),
}

fn home(as_a: NamedAs, s: &Symbol) -> Home<'_> {
    match as_a {
        NamedAs::Slot => Home::Class(slot_class(s)),
        NamedAs::Keyed => Home::Scope(s.scope.0),
        _ => Home::Package(s.package.as_deref()),
    }
}

/// Whether the keys of the hash this variable holds have an owner.
fn is_keyed(s: &Symbol) -> bool {
    matches!(s.detail, SymbolDetail::Variable { keys_of: Some(_), .. })
}

fn is_package_variable(s: &Symbol) -> bool {
    matches!(&s.detail, SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_variable())
}

/// The package whose code alone sees a package variable by its bare name;
/// one declared outside every package is seen by all.
fn gate(s: &Symbol) -> Option<&str> {
    s.package.as_deref().filter(|_| is_package_variable(s))
}

/// A declaration of a callable's name, as `settle_declarations` orders it.
#[derive(Debug)]
struct Declaration {
    id: SymbolId,
    at: Span,
    rank: InstalledAt,
    /// Whether some path through the code around it declares nothing.
    sometimes: bool,
    /// The body whose run installs it; none for the file's own.
    within: Option<ScopeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum InstalledAt {
    /// Only where nothing else is: a role's `requires`, an AutoLoader stub,
    /// a `sub NAME;` with no body.
    Never,
    CompileTime,
    RunTime,
}

impl Declaration {
    fn of(s: &Symbol, scopes: &[Scope]) -> Option<Self> {
        let named = matches!(s.kind, SymKind::Sub | SymKind::Method)
            && !s.flags.contains(SymbolFlags::ANONYMOUS)
            && !matches!(s.detail, SymbolDetail::Sub { lexical: true, .. });
        if !named {
            return None;
        }
        let rank = if s.flags.intersects(SymbolFlags::CONTRACT | SymbolFlags::FALLBACK | SymbolFlags::BODILESS) {
            InstalledAt::Never
        } else if s.flags.contains(SymbolFlags::INSTALLED_AT_RUN_TIME) {
            InstalledAt::RunTime
        } else {
            InstalledAt::CompileTime
        };
        let within = (rank == InstalledAt::RunTime)
            .then(|| super::callable_reach(scopes, s.scope).last().filter(|id| scopes[id.0 as usize].kind.is_callable()))
            .flatten();
        Some(Declaration { id: s.id, at: s.span, rank, sometimes: s.flags.contains(SymbolFlags::ON_SOME_PATHS), within })
    }

    /// Whether `earlier` never answers for the name once this one is made.
    fn replaces(&self, earlier: &Declaration) -> bool {
        self.at != earlier.at
            && (earlier.rank == InstalledAt::Never
                || (!self.sometimes && (self.within.is_none() || self.within == earlier.within)))
    }
}

/// What a callable's name holds where the file's own code uses it
/// (`NameHistory::held_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameHolds {
    /// Whatever the name is left with: nothing certain is installed after.
    Last,
    /// This declaration, which a later one takes the name from.
    Then(SymbolId),
    /// Which of several is not certain.
    AnyOf,
    /// None of this file's yet; this is the first to come.
    Before(SymbolId),
}

/// One name's declarations in the order they install it.
#[derive(Debug)]
pub struct NameHistory {
    installs: Vec<Declaration>,
    /// For each install, the first from it on that the file's own code makes.
    own_from: Vec<Option<usize>>,
    /// Whether a sub's body installs one, whenever it is called.
    some_in_a_call: bool,
}

impl NameHistory {
    fn of(mut installs: Vec<Declaration>) -> Self {
        installs.sort_by_key(|d| (d.rank, d.at.start, d.id));
        let mut own_from = vec![None; installs.len()];
        let mut next = None;
        for (i, d) in installs.iter().enumerate().rev() {
            if d.within.is_none() && d.rank != InstalledAt::Never {
                next = Some(i);
            }
            own_from[i] = next;
        }
        let some_in_a_call = installs.iter().any(|d| d.within.is_some());
        NameHistory { installs, own_from, some_in_a_call }
    }

    /// What the name holds for a use the file's own code makes at `at`,
    /// `compiling` where that is as it is compiled (a `BEGIN`). A sub's body
    /// runs whenever it is called, so a use in one is not this one's to ask:
    /// it reaches what the name is left with.
    pub fn held_at(&self, at: Point, compiling: bool) -> NameHolds {
        let used = (if compiling { InstalledAt::CompileTime } else { InstalledAt::RunTime }, at);
        // An assignment reads its value first, so one written around the use
        // is later than it.
        let by_then = self.installs.partition_point(|d| (d.rank, d.at.end) <= used);
        let Some(next) = self.own_from.get(by_then).copied().flatten() else { return NameHolds::Last };
        if self.some_in_a_call {
            return NameHolds::AnyOf;
        }
        let mut holds: Option<&Declaration> = None;
        for d in self.installs[..by_then].iter().rev() {
            match holds {
                // What one declaration mints under one name stands together.
                Some(h) if h.at != d.at => break,
                _ => holds = Some(d),
            }
        }
        match holds {
            // What it left standing where it did not run may be held too.
            Some(d) if d.sometimes => NameHolds::AnyOf,
            Some(d) => NameHolds::Then(d.id),
            None => NameHolds::Before(self.installs[next].id),
        }
    }
}

/// How each of one name's declarations stands once all are made.
fn standing(mut found: Vec<Declaration>) -> Vec<(SymbolId, SymbolFlags)> {
    found.sort_by_key(|d| (d.rank, d.at.start, d.id));
    let held = |i: usize| !found[i + 1..].iter().any(|later| later.replaces(&found[i]));
    let Some(first) = (0..found.len()).find(|&i| held(i)) else { return Vec::new() };
    let stands = |i: usize| match held(i) {
        false => SymbolFlags::REPLACED,
        true if found[i].at != found[first].at => SymbolFlags::ALTERNATE,
        true => SymbolFlags::empty(),
    };
    (0..found.len()).map(|i| (found[i].id, stands(i))).collect()
}

/// What the index files a symbol under that `SymbolTable::edit` may move.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FiledUnder {
    named_as: NamedAs,
    at: Point,
    place: InForce,
    gate: Option<String>,
    housed_on: Option<String>,
    key_of: Option<HashKeyOwner>,
    constructs: bool,
    keyed: bool,
}

impl FiledUnder {
    fn of(s: &Symbol) -> Self {
        FiledUnder {
            named_as: named_as(s),
            at: s.selection_span.start,
            place: in_force(s),
            gate: gate(s).map(str::to_string),
            housed_on: housing_node(s).map(|n| n.into_owned()),
            key_of: key_owner(s).cloned(),
            constructs: s.is_constructor(),
            keyed: is_keyed(s),
        }
    }
}

/// What of a filed symbol may still change. Its name, kind, package and
/// scope are fixed: they say which index entries are its own.
pub struct SymbolFacts<'a> {
    pub name: &'a str,
    pub kind: SymKind,
    pub package: Option<&'a str>,
    pub scope: ScopeId,
    pub span: &'a mut Span,
    pub selection_span: &'a mut Span,
    pub detail: &'a mut SymbolDetail,
    pub flags: &'a mut SymbolFlags,
    pub attributes: &'a mut Vec<String>,
    pub presentation: &'a mut Presentation,
    pub declared_with: &'a mut Option<SymbolId>,
    pub in_force: &'a mut Option<Point>,
}

fn facts(s: &mut Symbol) -> SymbolFacts<'_> {
    SymbolFacts {
        name: &s.name,
        kind: s.kind,
        package: s.package.as_deref(),
        scope: s.scope,
        span: &mut s.span,
        selection_span: &mut s.selection_span,
        detail: &mut s.detail,
        flags: &mut s.flags,
        attributes: &mut s.attributes,
        presentation: &mut s.presentation,
        declared_with: &mut s.declared_with,
        in_force: &mut s.in_force,
    }
}

/// Where a variable's declaration sits among its scope's (`Named::variables`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum InForce {
    Field,
    From(Point),
    Throughout(Point),
}

fn in_force(s: &Symbol) -> InForce {
    if s.kind == SymKind::Field {
        InForce::Field
    } else if s.flags.contains(SymbolFlags::SCOPE_WIDE) {
        InForce::Throughout(s.selection_span.start)
    } else {
        InForce::From(s.selection_span.start)
    }
}

/// Files `item` where `key` ranks it.
fn file_by<T: Copy, K: Ord>(items: &mut Vec<T>, item: T, key: impl Fn(T) -> K) {
    let mine = key(item);
    // A table is filled in source order, so the end is where most go.
    let at = match items.last() {
        Some(&last) if key(last) > mine => items.partition_point(|&i| key(i) < mine),
        _ => items.len(),
    };
    items.insert(at, item);
}

/// The run of `items`, sorted by `key`, that `key` ranks equal to `of`.
fn run_of<T: Copy, K: Ord>(items: &[T], of: K, key: impl Fn(T) -> K) -> &[T] {
    let from = items.partition_point(|&i| key(i) < of);
    let len = items[from..].partition_point(|&i| key(i) == of);
    &items[from..from + len]
}

/// How a use sees the fields of the scopes around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldsSeen {
    /// Where they are declared, as a lexical is.
    AsDeclared,
    /// Anywhere in their class.
    Throughout,
}

/// What one scope holds for a variable use (`SymbolTable::variable_in_force`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeHolds {
    Declared(SymbolId),
    /// Only an `our` of another package is in force.
    Gated,
    Nothing,
}

/// The symbols one name is declared as, in the order the file declares
/// them, a callable another declaration answers for after the rest
/// (`SymbolTable::settle_declarations`): the index's runs, read in step.
#[derive(Clone)]
pub struct FoundSymbols<'a> {
    symbols: &'a [Symbol],
    runs: [&'a [(NamedAs, SymbolId)]; EVERY.len()],
    reads: Reads,
}

impl<'a> Iterator for FoundSymbols<'a> {
    type Item = &'a Symbol;

    fn next(&mut self) -> Option<&'a Symbol> {
        let first = self.runs.iter_mut().filter(|r| !r.is_empty()).min_by_key(|r| (behind(r[0].0), r[0].1))?;
        let id = first[0].1;
        *first = &first[1..];
        self.reads.one();
        Some(&self.symbols[id.0 as usize])
    }
}

impl SymbolTable {
    /// A table with nothing in it, for a query no file stands behind.
    pub fn empty() -> &'static SymbolTable {
        static EMPTY: std::sync::LazyLock<SymbolTable> = std::sync::LazyLock::new(SymbolTable::default);
        &EMPTY
    }

    /// The symbols added since the table held `seen`: what an index kept
    /// beside it has still to read.
    pub fn since(&self, seen: usize) -> Rows<'_, Symbol> {
        Rows::of(&self.symbols[seen..])
    }

    /// The variable each of `sites` declares: the first of its name whose
    /// declaration covers the site.
    pub fn variables_covering(&self, sites: Vec<(String, Point)>) -> Vec<SymbolId> {
        let mut wanted: HashMap<String, std::collections::BTreeSet<Point>> = HashMap::new();
        for (name, at) in sites {
            wanted.entry(name).or_default().insert(at);
        }
        let mut out = Vec::new();
        for s in self.every().filter(|s| s.kind == SymKind::Variable) {
            let Some(sites) = wanted.get_mut(&s.name) else { continue };
            let covered: Vec<Point> = sites.range(s.span.start..=s.span.end).copied().collect();
            for at in &covered {
                sites.remove(at);
            }
            if !covered.is_empty() {
                out.push(s.id);
            }
        }
        out
    }

    /// The first symbol each of `tokens` declares.
    pub fn declared_by(&self, tokens: impl Iterator<Item = Span>) -> Vec<SymbolId> {
        let mut wanted: HashSet<Span> = tokens.collect();
        self.every().filter(|s| wanted.remove(&s.selection_span)).map(|s| s.id).collect()
    }

    fn touched(&mut self) {
        self.generation = crate::model::witnesses::next_generation();
        self.leaves = OnceLock::new();
        self.callables = OnceLock::new();
        self.packages = OnceLock::new();
        self.tokens = OnceLock::new();
        self.inline_namespaces = OnceLock::new();
    }

    /// The content's generation (`touched`).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Change what is known of a filed symbol, and refile it where that
    /// moved it.
    pub fn edit<R>(&mut self, id: SymbolId, change: impl FnOnce(SymbolFacts<'_>) -> R) -> R {
        self.touched();
        let i = id.0 as usize;
        let was = FiledUnder::of(&self.symbols[i]);
        let out = change(facts(&mut self.symbols[i]));
        if was != FiledUnder::of(&self.symbols[i]) {
            self.unfile(id, &was);
            self.file(id);
        }
        out
    }

    /// `edit` over every symbol, in order.
    pub fn edit_each(&mut self, mut change: impl FnMut(SymbolFacts<'_>)) {
        self.touched();
        let mut moved = false;
        for s in &mut self.symbols {
            let was = FiledUnder::of(s);
            change(facts(s));
            moved |= was != FiledUnder::of(s);
        }
        if moved {
            self.rebuild_indices();
        }
    }

    /// Every symbol in order: for a pass that reads the file once. A reader
    /// after one name asks `named`, `named_in` or `variable_in_force`.
    /// `layering_tests::whole_table_reads_are_listed` lists the callers.
    pub fn every(&self) -> Rows<'_, Symbol> {
        Rows::of(&self.symbols)
    }

    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<&Symbol> {
        self.symbols.get(i)
    }

    /// Settle which declaration of each callable's name answers for it, by
    /// Perl's rule: the last to install the name holds it. What the compiler
    /// installs comes first, in source order, then what the file installs as
    /// it runs. One that may not run, or runs only when the sub around it is
    /// called, replaces nothing certain: it stands beside the declaration it
    /// may take over from (`SymbolFlags::ALTERNATE`). What one declaration
    /// mints under one name (a `has`'s getter and writer) stands together.
    ///
    /// A language whose same-named callables are overloads never asks.
    pub fn settle_declarations(&mut self, scopes: &[Scope]) {
        self.touched();
        self.last_wins = true;
        let mut names: HashMap<(Option<&str>, &str), Vec<Declaration>> = HashMap::new();
        for s in self.every() {
            if let Some(d) = Declaration::of(s, scopes) {
                names.entry((s.package.as_deref(), s.name.as_str())).or_default().push(d);
            }
        }
        let standing: Vec<_> = names.into_values().flat_map(standing).collect();
        self.stand(standing);
    }

    /// `settle_declarations` for one name, after a declaration of it came
    /// or went.
    fn settle_name(&mut self, name: &str, package: Option<&str>, scopes: &[Scope]) {
        self.touched();
        let found = self.callables_in(name, package).filter_map(|s| Declaration::of(s, scopes)).collect();
        self.stand(standing(found));
    }

    fn stand(&mut self, standing: Vec<(SymbolId, SymbolFlags)>) {
        self.touched();
        const STANDS: SymbolFlags = SymbolFlags::REPLACED.union(SymbolFlags::ALTERNATE);
        for (id, now) in standing {
            if self.symbols[id.0 as usize].flags & STANDS != now {
                self.edit(id, |s| *s.flags = (*s.flags - STANDS) | now);
            }
        }
    }

    /// The names a later declaration may take from the sub that holds them,
    /// each by its package, with what they hold in turn. `replaces` says of
    /// a lone declaration whether it takes the name from another file's.
    pub fn histories(&self, scopes: &[Scope], replaces: impl Fn(SymbolId) -> bool) -> HashMap<(String, String), NameHistory> {
        let mut names: HashMap<(String, String), Vec<Declaration>> = HashMap::new();
        for s in self.every() {
            if s.flags.stands_behind() || replaces(s.id) || self.callables_in(&s.name, s.package.as_deref()).nth(1).is_some() {
                if let Some(d) = Declaration::of(s, scopes) {
                    let package = s.package.clone().unwrap_or_else(|| "main".to_string());
                    names.entry((package, s.name.clone())).or_default().push(d);
                }
            }
        }
        names.into_iter().map(|(name, found)| (name, NameHistory::of(found))).collect()
    }

    /// Each callable that may hold a name another answers for, after the one
    /// that answers.
    pub fn alternates(&self) -> Vec<(SymbolId, SymbolId)> {
        self.every()
            .filter(|s| s.flags.contains(SymbolFlags::ALTERNATE))
            .filter_map(|s| Some((self.callables_in(&s.name, s.package.as_deref()).next()?.id, s.id)))
            .collect()
    }

    /// Append a symbol and index it. `scopes` are the file's: in a settled
    /// table a callable takes its place among its name's declarations here.
    pub fn push(&mut self, s: Symbol, scopes: &[Scope]) {
        self.touched();
        let declared = (self.last_wins && Declaration::of(&s, scopes).is_some()).then(|| (s.name.clone(), s.package.clone()));
        self.symbols.push(s);
        self.index(self.symbols.len() - 1);
        if let Some((name, package)) = declared {
            self.settle_name(&name, package.as_deref(), scopes);
        }
    }

    fn index(&mut self, i: usize) {
        let s = &self.symbols[i];
        let id = SymbolId(i as u32);
        self.by_scope.entry(s.scope).or_default().push(id);
        if !self.by_name.contains_key(&s.name) {
            self.by_name.insert(s.name.clone(), Named::default());
        }
        self.file(id);
    }

    /// File `id` in the orders an edit may move it in.
    fn file(&mut self, id: SymbolId) {
        let symbols = &self.symbols;
        let sym = |id: SymbolId| &symbols[id.0 as usize];
        let s = sym(id);
        file_by(&mut self.by_place, id, |id| (sym(id).selection_span.start, id));
        let Some(named) = self.by_name.get_mut(&s.name) else { return };
        file_by(&mut named.declared, (named_as(s), id), |filed| filed);
        file_by(&mut named.filed, (named_as(s), id), |(a, id)| (a, home(a, sym(id)), id));
        if let Some(class) = housing_node(s) {
            if !self.housed.contains_key(&*class) {
                self.housed.insert(class.to_string(), Vec::new());
            }
            if let Some(housed) = self.housed.get_mut(&*class) {
                file_by(housed, id, |id| id);
            }
        }
        if let Some(owner) = key_owner(s) {
            for owner in std::iter::once(owner.clone()).chain(owner.wider()) {
                file_by(self.keys.entry(owner).or_default(), id, |id| id);
            }
        }
        if slot_class(s).is_some() {
            file_by(&mut named.filed, (NamedAs::Slot, id), |(a, id)| (a, home(a, sym(id)), id));
        }
        if s.is_constructor() {
            file_by(&mut self.constructors, id, |id| (sym(id).package.as_deref(), behind(named_as(sym(id))), id));
        }
        if is_keyed(s) {
            file_by(&mut named.filed, (NamedAs::Keyed, id), |(a, id)| (a, home(a, sym(id)), id));
        }
        if matches!(s.kind, SymKind::Variable | SymKind::Field) {
            file_by(&mut named.variables, id, |id| (sym(id).scope.0, gate(sym(id)), in_force(sym(id)), id));
            if gate(s).is_some() {
                file_by(&mut named.ours, id, |id| (sym(id).scope.0, in_force(sym(id)), id));
            }
        }
    }

    /// Take `id` out of the orders `file` put it in when it was filed under
    /// `was`.
    fn unfile(&mut self, id: SymbolId, was: &FiledUnder) {
        fn take<T: Copy + PartialEq>(items: &mut Vec<T>, item: T, before: impl Fn(T) -> bool) {
            let at = items.partition_point(|&i| i != item && before(i));
            if items.get(at) == Some(&item) {
                items.remove(at);
            }
        }
        let symbols = &self.symbols;
        let sym = |id: SymbolId| &symbols[id.0 as usize];
        let s = sym(id);
        take(&mut self.by_place, id, |i| (sym(i).selection_span.start, i) < (was.at, id));
        let Some(named) = self.by_name.get_mut(&s.name) else { return };
        take(&mut named.declared, (was.named_as, id), |filed| filed < (was.named_as, id));
        take(&mut named.filed, (was.named_as, id), |(a, i)| (a, home(a, sym(i)), i) < (was.named_as, home(was.named_as, s), id));
        if let Some(housed) = was.housed_on.as_deref().and_then(|class| self.housed.get_mut(class)) {
            take(housed, id, |i| i < id);
        }
        for owner in was.key_of.iter().flat_map(|owner| std::iter::once(owner.clone()).chain(owner.wider())) {
            if let Some(keys) = self.keys.get_mut(&owner) {
                take(keys, id, |i| i < id);
            }
        }
        if was.constructs {
            // Its neighbours are sorted by where they stand now, `id` by
            // where it stood.
            take(&mut self.constructors, id, |i| {
                (sym(i).package.as_deref(), behind(named_as(sym(i))), i) < (s.package.as_deref(), behind(was.named_as), id)
            });
        }
        if let Some(HashKeyOwner::Class(class)) = &was.key_of {
            take(&mut named.filed, (NamedAs::Slot, id), |(a, i)| {
                (a, home(a, sym(i)), i) < (NamedAs::Slot, Home::Class(Some(class)), id)
            });
        }
        let scope = s.scope.0;
        if was.keyed {
            take(&mut named.filed, (NamedAs::Keyed, id), |(a, i)| {
                (a, home(a, sym(i)), i) < (NamedAs::Keyed, Home::Scope(scope), id)
            });
        }
        take(&mut named.variables, id, |i| {
            (sym(i).scope.0, gate(sym(i)), in_force(sym(i)), i) < (scope, was.gate.as_deref(), was.place, id)
        });
        take(&mut named.ours, id, |i| (sym(i).scope.0, in_force(sym(i)), i) < (scope, was.place, id));
    }

    fn found<'s>(&'s self, ids: &'s [SymbolId]) -> Found<'s, Symbol, SymbolId> {
        Found::of(&self.symbols, ids, |id| id.0 as usize)
    }

    /// The symbols `of` picks from what is filed under `name`.
    fn look_up(&self, name: &str, of: impl FnOnce(&Named) -> [&[(NamedAs, SymbolId)]; EVERY.len()]) -> FoundSymbols<'_> {
        FoundSymbols { symbols: &self.symbols, runs: self.by_name.get(name).map_or([&[]; EVERY.len()], of), reads: Reads::of(Symbol::READ) }
    }

    fn filed_as(&self, name: &str, as_a: NamedAs) -> FoundSymbols<'_> {
        self.look_up(name, |n| [run_of(&n.declared, as_a, |(a, _)| a), &[], &[], &[], &[], &[], &[]])
    }

    fn run_in<'n>(&self, named: &'n Named, as_a: NamedAs, at_home: Home<'_>) -> &'n [(NamedAs, SymbolId)] {
        run_of(&named.filed, (as_a, at_home), |(a, id)| (a, home(a, &self[id.0 as usize])))
    }

    fn filed_in(&self, name: &str, as_a: NamedAs, at_home: Home<'_>) -> FoundSymbols<'_> {
        self.look_up(name, |n| [self.run_in(n, as_a, at_home), &[], &[], &[], &[], &[], &[]])
    }

    /// Whether anything is declared under `name`.
    pub fn declares(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    /// The symbols declared under `name`, in every package and scope. A
    /// reader that knows more of what it wants asks one of the lookups
    /// below: one name can be declared once per line.
    pub fn named(&self, name: &str) -> FoundSymbols<'_> {
        self.look_up(name, |n| EVERY.map(|a| run_of(&n.declared, a, |(a, _)| a)))
    }

    /// Everything `package` declares under `name`.
    pub fn named_in(&self, name: &str, package: Option<&str>) -> FoundSymbols<'_> {
        self.look_up(name, |n| EVERY.map(|a| self.run_in(n, a, Home::Package(package))))
    }

    /// The packages and classes declared as `name`.
    pub fn types_named(&self, name: &str) -> FoundSymbols<'_> {
        self.filed_as(name, NamedAs::Type)
    }

    /// The subs and methods declared as `name`, in every package.
    pub fn callables_named(&self, name: &str) -> FoundSymbols<'_> {
        self.look_up(name, |n| {
            let [held, others, replaced] = CALLABLES.map(|a| run_of(&n.declared, a, |(a, _)| a));
            [held, others, replaced, &[], &[], &[], &[]]
        })
    }

    /// The subs and methods `package` declares as `name`.
    pub fn callables_in(&self, name: &str, package: Option<&str>) -> FoundSymbols<'_> {
        self.look_up(name, |n| {
            let [held, others, replaced] = CALLABLES.map(|a| self.run_in(n, a, Home::Package(package)));
            [held, others, replaced, &[], &[], &[], &[]]
        })
    }

    /// The hash keys `package` declares as `name`.
    pub fn keys_in(&self, name: &str, package: Option<&str>) -> FoundSymbols<'_> {
        self.filed_in(name, NamedAs::Key, Home::Package(package))
    }

    /// The hash keys declared as `name`, whoever owns them.
    pub fn keys_named(&self, name: &str) -> FoundSymbols<'_> {
        self.filed_as(name, NamedAs::Key)
    }

    /// The keys `class` owns as `name`.
    pub fn slots_of(&self, name: &str, class: &str) -> FoundSymbols<'_> {
        self.filed_in(name, NamedAs::Slot, Home::Class(Some(class)))
    }

    /// The variables `scope` declares as `name` whose keys have an owner.
    pub fn keyed_in(&self, name: &str, scope: ScopeId) -> FoundSymbols<'_> {
        self.filed_in(name, NamedAs::Keyed, Home::Scope(scope.0))
    }

    /// The subs and methods `package::name` may be: one with no package is
    /// `main`'s.
    pub fn qualified_callables(&self, name: &str, package: &str) -> FoundSymbols<'_> {
        self.qualified(name, &CALLABLES, package)
    }

    /// The variables the package global `package::name` may be, likewise.
    pub fn globals(&self, name: &str, package: &str) -> FoundSymbols<'_> {
        self.qualified(name, &[NamedAs::Variable], package)
    }

    fn qualified(&self, name: &str, as_any: &[NamedAs], package: &str) -> FoundSymbols<'_> {
        self.look_up(name, |n| {
            let mut runs: [&[(NamedAs, SymbolId)]; EVERY.len()] = [&[]; EVERY.len()];
            let homes = std::iter::once(Some(package)).chain((package == "main").then_some(None));
            let asked = homes.flat_map(|p| as_any.iter().map(move |&a| (a, Home::Package(p))));
            for (run, (as_a, at_home)) in runs.iter_mut().zip(asked) {
                *run = self.run_in(n, as_a, at_home);
            }
            runs
        })
    }

    /// The symbols whose name is written at `at`.
    pub fn declared_at(&self, at: Point) -> Found<'_, Symbol, SymbolId> {
        self.found(run_of(&self.by_place, at, |id| self[id.0 as usize].selection_span.start))
    }

    /// The symbols whose name is written on line `row`.
    pub fn declared_on(&self, row: usize) -> Found<'_, Symbol, SymbolId> {
        self.found(run_of(&self.by_place, row, |id| self[id.0 as usize].selection_span.start.row))
    }

    /// The symbols whose name's token holds `point`, innermost first
    /// (`Nesting::around`).
    pub fn written_around(&self, point: Point) -> impl Iterator<Item = &Symbol> + '_ {
        let token = |i: u32| self.symbols[i as usize].selection_span;
        let tokens = self.tokens.get_or_init(|| Nesting::of(self.symbols.len(), token));
        let mut reads = Reads::of(Symbol::READ);
        tokens.around(point, token).map(move |i| {
            reads.one();
            &self.symbols[i as usize]
        })
    }

    /// The handlers `class` owns, or what is on a rail, by its node.
    pub fn housed_on(&self, class: &str) -> Found<'_, Symbol, SymbolId> {
        self.found(self.housed.get(class).map_or(&[], |v| v.as_slice()))
    }

    /// The hash keys a lookup of `owner`'s finds (`HashKeyOwner::found_by`).
    pub fn keys_of(&self, owner: &HashKeyOwner) -> Found<'_, Symbol, SymbolId> {
        self.found(self.keys.get(owner).map_or(&[], |v| v.as_slice()))
    }

    /// The constructors filed under `class`.
    pub fn constructors_in(&self, class: Option<&str>) -> Found<'_, Symbol, SymbolId> {
        self.found(run_of(&self.constructors, class, |id| self[id.0 as usize].package.as_deref()))
    }

    /// The packages, classes and modules whose name ends in the segment `leaf`.
    /// `names` is the file's own.
    pub fn types_with_leaf(&self, leaf: &str, names: &NameSpellings) -> Found<'_, Symbol, SymbolId> {
        let leaves = self.leaves.get_or_init(|| {
            let mut leaves: HashMap<String, Vec<SymbolId>> = HashMap::new();
            for s in self.every().filter(|s| matches!(s.kind, SymKind::Package | SymKind::Class | SymKind::Module)) {
                leaves.entry(name_match_key(&s.name, names)).or_default().push(s.id);
            }
            leaves
        });
        self.found(leaves.get(leaf).map_or(&[], |v| v.as_slice()))
    }

    /// The inline namespaces written directly in the namespace `parent`.
    pub fn inline_namespaces_in(&self, parent: &str) -> Found<'_, Symbol, SymbolId> {
        let inline = self.inline_namespaces.get_or_init(|| {
            let mut inline: HashMap<String, Vec<SymbolId>> = HashMap::new();
            for s in self.every().filter(|s| s.kind == SymKind::Package && s.flags.contains(SymbolFlags::INLINE)) {
                if let Some(parent) = &s.package {
                    inline.entry(parent.clone()).or_default().push(s.id);
                }
            }
            inline
        });
        self.found(inline.get(parent).map_or(&[], |v| v.as_slice()))
    }

    /// The namespaces an inline namespace named `name` is written in.
    pub fn inline_parents_of(&self, name: &str) -> impl Iterator<Item = &str> {
        self.types_named(name)
            .filter(|s| s.kind == SymKind::Package && s.flags.contains(SymbolFlags::INLINE))
            .filter_map(|s| s.package.as_deref())
    }

    /// The bodies of the symbols `is` holds of, nested; of two over the
    /// same text the first declared is the inner.
    fn bodies(&self, is: impl Fn(SymKind) -> bool) -> Nested<(Span, SymbolId)> {
        self.every().rev().filter(|s| is(s.kind)).map(|s| (s.span, s.id)).collect::<Vec<_>>().into()
    }

    /// The innermost callable whose span holds `point`.
    pub fn callable_spanning(&self, point: Point) -> Option<&Symbol> {
        let callables = self.callables.get_or_init(|| self.bodies(|k| matches!(k, SymKind::Sub | SymKind::Method)));
        callables.at(point).map(|&(_, id)| &self[id.0 as usize])
    }

    /// The packages whose span holds `point`, innermost first.
    pub fn packages_spanning(&self, point: Point) -> impl Iterator<Item = &Symbol> + '_ {
        let packages = self.packages.get_or_init(|| self.bodies(|k| k == SymKind::Package));
        packages.around(point).map(|&(_, id)| &self[id.0 as usize])
    }

    /// The variables and fields `scope` declares under `name` that wait for
    /// the package `of`, by place.
    fn variables_in(&self, name: &str, scope: ScopeId, of: Option<&str>) -> &[SymbolId] {
        let key = |id: SymbolId| {
            let s = &self[id.0 as usize];
            (s.scope.0, gate(s))
        };
        self.by_name.get(name).map_or(&[], |n| run_of(&n.variables, (scope.0, of), key))
    }

    /// Of the variables `scope` declares under `name`, the one a use at
    /// `at` in `package` names: the latest of those in force there that it
    /// can reach (`VariableDecl`), the earliest of equals.
    pub fn variable_in_force(&self, name: &str, scope: ScopeId, at: Point, package: &str, fields: FieldsSeen) -> ScopeHolds {
        let sym = |id: SymbolId| &self[id.0 as usize];
        let mut read = 0;
        let mut latest = |ids: &[SymbolId]| {
            let mut best: Option<VariableDecl<'_, SymbolId>> = None;
            for &id in ids.iter().rev() {
                read += 1;
                let Some(d) = sym(id).variable_decl() else { continue };
                if best.as_ref().is_some_and(|b| d.view.from < b.view.from) {
                    break;
                }
                if d.in_force(at) {
                    best = Some(d);
                }
            }
            best
        };
        type Decl<'a> = Option<VariableDecl<'a, SymbolId>>;
        fn later<'a>(a: Decl<'a>, b: Decl<'a>) -> Decl<'a> {
            match (&a, &b) {
                (Some(x), Some(y)) if (y.view.from, x.id) > (x.view.from, y.id) => b,
                _ => a.or(b),
            }
        }
        let lexical = self.variables_in(name, scope, None);
        let fields_end = lexical.partition_point(|&id| in_force(sym(id)) <= InForce::Field);
        let (mut placed, mut wide) = (None, None);
        for ids in [&lexical[fields_end..], self.variables_in(name, scope, Some(package))] {
            let placed_end = ids.partition_point(|&id| in_force(sym(id)) <= InForce::From(at));
            let wide_start = ids.partition_point(|&id| in_force(sym(id)) < InForce::Throughout(Point::default()));
            placed = later(placed, latest(&ids[..placed_end]));
            wide = later(wide, latest(&ids[wide_start..]));
        }
        let mut found = match (placed, wide) {
            (Some(p), Some(w)) if w.view.from > p.view.from => Some(w.id),
            (p, w) => p.or(w).map(|d| d.id),
        };
        let members = &lexical[..fields_end];
        match fields {
            FieldsSeen::Throughout => found = found.or(members.first().copied()),
            FieldsSeen::AsDeclared if !members.is_empty() => {
                let field = latest(members);
                found = match (found, field) {
                    (Some(v), Some(f)) if f.view.from > sym(v).selection_span.start => Some(f.id),
                    (v, f) => v.or(f.map(|d| d.id)),
                };
            }
            FieldsSeen::AsDeclared => {}
        }
        // Nothing of the use's own is in force, so an `our` that is belongs
        // to another package, and the first to come into force tells.
        let gated = found.is_none()
            && self.by_name.get(name).is_some_and(|n| {
                run_of(&n.ours, scope.0, |id| sym(id).scope.0).iter().any(|&id| {
                    read += 1;
                    sym(id).variable_decl().is_some_and(|d| d.in_force(at))
                })
            });
        count_read::<Symbol>(read);
        match found {
            Some(id) => ScopeHolds::Declared(id),
            None if gated => ScopeHolds::Gated,
            None => ScopeHolds::Nothing,
        }
    }

    /// The declaration of `name` in `scope`, seen from `package`, whose
    /// statement `at` opens: a fact stated at a declaration's keyword comes
    /// before the name it is about.
    pub fn variable_opened_at(&self, name: &str, scope: ScopeId, at: Point, package: &str) -> Option<SymbolId> {
        let sym = |id: SymbolId| &self[id.0 as usize];
        [None, Some(package)].into_iter().find_map(|of| {
            let ids = self.variables_in(name, scope, of);
            let (fields, rest) = ids.split_at(ids.partition_point(|&id| in_force(sym(id)) <= InForce::Field));
            let next = rest.partition_point(|&id| in_force(sym(id)) <= InForce::From(at));
            let next_field = fields.partition_point(|&id| sym(id).selection_span.start <= at);
            [rest.get(next..), fields.get(next_field..)].into_iter().flatten().find_map(|ids| {
                let s = self.found(ids).next()?;
                (s.variable_decl().is_some() && s.in_view().at(at)).then_some(s.id)
            })
        })
    }

    /// The declaration of `name` in `scope` that a fact stated in `scope`
    /// at `at` is about: the last in view there, else the first, wherever
    /// in the scope the fact sits. Nothing where the fact sits in the rest
    /// of the declaring statement, which reads what the declaration
    /// shadows. A package variable is no scope's, nor a free constant.
    pub fn fact_of_declaration(&self, name: &str, scope: ScopeId, at: Point) -> ScopeHolds {
        let ids = self.variables_in(name, scope, None);
        let sym = |id: SymbolId| &self[id.0 as usize];
        let declares = |s: &Symbol| !s.is_free_constant() && !is_package_variable(s);
        let mut read = 0;
        let mut shadowed = false;
        let fields_end = ids.partition_point(|&id| in_force(sym(id)) <= InForce::Field);
        // The declaration a fact at its keyword is about opens before its
        // name, so the first one past `at` is asked too.
        let placed_end = (ids.partition_point(|&id| in_force(sym(id)) <= InForce::From(at)) + 1).min(ids.len());
        let wide_start = ids.partition_point(|&id| in_force(sym(id)) < InForce::Throughout(Point::default()));
        let wide_end = ids.partition_point(|&id| in_force(sym(id)) <= InForce::Throughout(at));
        let hits = [0..fields_end, fields_end..placed_end.min(wide_start), wide_start..wide_end].map(|group| {
            ids[group].iter().rev().copied().find(|&id| {
                read += 1;
                let view = sym(id).in_view();
                let seen = view.at(at);
                if !declares(sym(id)) {
                    return false;
                }
                shadowed |= !seen && view.from <= at;
                seen
            })
        });
        let answer = match hits.into_iter().flatten().max() {
            Some(id) => ScopeHolds::Declared(id),
            None if shadowed => ScopeHolds::Nothing,
            None => [0..fields_end, fields_end..wide_start, wide_start..ids.len()]
                .into_iter()
                .filter_map(|group| {
                    ids[group].iter().copied().find(|&id| {
                        read += 1;
                        declares(sym(id))
                    })
                })
                .min()
                .map_or(ScopeHolds::Nothing, ScopeHolds::Declared),
        };
        count_read::<Symbol>(read);
        answer
    }

    /// The variables and fields `scope` declares under `name`, whatever a
    /// use can see of them: an `our`'s package after the rest.
    pub fn variables_named_in(&self, name: &str, scope: ScopeId) -> Found<'_, Symbol, SymbolId> {
        self.found(self.by_name.get(name).map_or(&[], |n| run_of(&n.variables, scope.0, |id| self[id.0 as usize].scope.0)))
    }

    /// Every name a variable or field is declared under, in no order.
    pub fn variable_names(&self) -> impl Iterator<Item = &str> + '_ {
        self.by_name.iter().filter(|(_, n)| !n.variables.is_empty()).map(|(name, _)| name.as_str())
    }

    /// A variable `scope` declares that binds a use of `name`, wherever in
    /// the scope each is.
    pub fn first_variable(&self, name: &str, scope: ScopeId) -> Option<SymbolId> {
        self.variables_named_in(name, scope).find(|s| s.variable_decl().is_some()).map(|s| s.id)
    }

    /// The symbols declared directly in `scope`: what the scope DECLARES,
    /// for the outline and a class's members. Not a lookup — a name use sees
    /// a scope's bindings only through `LookupChain`.
    pub fn declared_directly_in(&self, scope: ScopeId) -> Found<'_, Symbol, SymbolId> {
        self.found(self.by_scope.get(&scope).map_or(&[], |v| v.as_slice()))
    }

    /// Every symbol's relational row seed, in symbol order. The two
    /// analysis-level predicates are injected because they read tables
    /// this one doesn't own — linkage visibility needs the declaring
    /// scope's kind, exportedness the `@EXPORT`/`@EXPORT_OK` surface.
    pub fn row_seeds(
        &self,
        names: &NameSpellings,
        linkage_visible: impl Fn(&Symbol) -> bool,
        exported: impl Fn(&str) -> bool,
    ) -> Vec<SymRowSeed> {
        self.symbols
            .iter()
            .map(|s| {
                let mut flags = 0u8;
                if linkage_visible(s) {
                    flags |= SymRowSeed::FLAG_LINKAGE_VISIBLE;
                }
                if s.hidden_in_outline() {
                    flags |= SymRowSeed::FLAG_HIDDEN_IN_OUTLINE;
                }
                if matches!(&s.detail, SymbolDetail::Sub { lexical: true, .. }) {
                    flags |= SymRowSeed::FLAG_LEXICAL_SUB;
                }
                if exported(&s.name) {
                    flags |= SymRowSeed::FLAG_EXPORTED;
                }
                if s.flags.contains(SymbolFlags::BODILESS) {
                    flags |= SymRowSeed::FLAG_BODILESS;
                }
                SymRowSeed {
                    name: s.name.clone(),
                    key: name_match_key(&s.name, names),
                    kind: sym_kind_code(&s.kind),
                    span: s.selection_span,
                    container: s.package.clone(),
                    flags,
                }
            })
            .collect()
    }

    /// Seal the enrichment baseline at the current length.
    pub fn seal_baseline(&mut self) {
        self.touched();
        self.base_count = self.symbols.len();
    }

    /// Drop everything enrichment appended, restoring the build-time prefix.
    pub fn truncate_to_baseline(&mut self, scopes: &[Scope]) {
        self.touched();
        if self.symbols.len() > self.base_count {
            let dropped = self.symbols.split_off(self.base_count);
            self.rebuild_indices();
            // What a dropped callable stood in front of answers again.
            let last_wins = self.last_wins;
            for s in dropped.iter().filter(|s| last_wins && Declaration::of(s, scopes).is_some()) {
                self.settle_name(&s.name, s.package.as_deref(), scopes);
            }
        }
    }

    /// Rebuild the name and scope lookups from the current symbols.
    pub fn rebuild_indices(&mut self) {
        self.touched();
        self.by_name.clear();
        self.by_scope.clear();
        self.by_place.clear();
        self.housed.clear();
        self.keys.clear();
        self.constructors.clear();
        for i in 0..self.symbols.len() {
            self.index(i);
        }
    }

    /// Strip the resident symbols and every index over them — the symbols
    /// eviction axis. Lossless: the on-disk analysis keeps the full vec,
    /// enumeration (workspace/symbol) answers from the `syms` rows, and
    /// detail reads rehydrate through `whole_present`. Idempotent.
    pub fn evict(&mut self) {
        self.touched();
        self.symbols = Vec::new();
        self.by_name = HashMap::new();
        self.by_scope = HashMap::new();
        self.by_place = Vec::new();
        self.housed = HashMap::new();
        self.keys = HashMap::new();
        self.constructors = Vec::new();
        self.evicted = true;
    }

    /// True when `evict` stripped this copy.
    pub fn is_evicted(&self) -> bool {
        self.evicted
    }

    /// Add this table's footprint to a heap probe: the symbols bucket (vec
    /// + deep name/package/attribute strings) and the table's share of the
    /// rebuilt indices bucket. See [`HeapBreakdown`].
    pub fn heap_add(&self, h: &mut HeapBreakdown) {
        h.symbols += self.symbols.capacity() * std::mem::size_of::<Symbol>()
            + self
                .symbols
                .iter()
                .map(|s| {
                    s.name.capacity()
                        + s.package.as_ref().map_or(0, |p| p.capacity())
                        + s.attributes.capacity() * std::mem::size_of::<String>()
                        + s.attributes
                            .iter()
                            .map(|a| a.capacity() + std::mem::size_of::<String>())
                            .sum::<usize>()
                        + s.deref_stack.capacity() * std::mem::size_of::<DerefStep>()
                })
                .sum::<usize>();

        let mut b = mcap(&self.by_name) + mcap(&self.by_scope) + mcap(&self.housed)
            + mcap(&self.keys)
            + (self.by_place.capacity() + self.constructors.capacity()) * std::mem::size_of::<SymbolId>()
            + [&self.callables, &self.packages].into_iter().filter_map(|n| n.get()).map(Nested::heap_bytes).sum::<usize>();
        for (k, v) in &self.by_name {
            b += k.capacity() + (v.variables.capacity() + v.ours.capacity()) * std::mem::size_of::<SymbolId>()
                + (v.declared.capacity() + v.filed.capacity()) * std::mem::size_of::<(NamedAs, SymbolId)>();
        }
        for (k, v) in self.housed.iter().chain(self.leaves.get().into_iter().flatten()).chain(self.inline_namespaces.get().into_iter().flatten()) {
            b += k.capacity() + v.capacity() * std::mem::size_of::<SymbolId>();
        }
        for v in self.keys.values() {
            b += v.capacity() * std::mem::size_of::<SymbolId>();
        }
        for v in self.by_scope.values() {
            b += v.capacity() * std::mem::size_of::<SymbolId>();
        }
        h.rebuilt_indices += b;
    }
}

impl std::ops::Index<usize> for SymbolTable {
    type Output = Symbol;

    fn index(&self, i: usize) -> &Symbol {
        &self.symbols[i]
    }
}

/// Tests walk a table as a plain list; shipped code says `every`.
#[cfg(test)]
impl SymbolTable {
    pub fn iter(&self) -> Rows<'_, Symbol> {
        self.every()
    }
}

#[cfg(test)]
impl<'a> IntoIterator for &'a SymbolTable {
    type Item = &'a Symbol;
    type IntoIter = Rows<'a, Symbol>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl From<Vec<Symbol>> for SymbolTable {
    fn from(symbols: Vec<Symbol>) -> Self {
        let mut table = SymbolTable { symbols, ..Default::default() };
        table.rebuild_indices();
        table
    }
}

impl FileAnalysis {
    /// Adopt build-time symbols minted after assembly (the driver's path
    /// rails, a pack's instance slots): ids assigned in order, indexed, and
    /// sealed into the enrichment baseline — facts of the build, not
    /// enrichment.
    pub fn adopt_path_symbols(&mut self, symbols: Vec<Symbol>) {
        if symbols.is_empty() {
            return;
        }
        for mut s in symbols {
            s.id = SymbolId(self.symbols.len() as u32);
            self.symbols.push(s, &self.scopes);
        }
        self.symbols.seal_baseline();
        self.seal_witness_baseline();
    }

    /// Every symbol this file declares. Empty on an evicted copy — see
    /// `symbols_are_evicted`.
    pub fn symbols(&self) -> &SymbolTable {
        &self.symbols
    }

    /// The other symbols `sym`'s declaration token minted.
    pub fn declared_together<'s>(&'s self, sym: &'s Symbol) -> impl Iterator<Item = &'s Symbol> + 's {
        declared_together(self.symbols(), sym)
    }

    /// The symbol whose body a call to `sym` runs: the sub a typeglob hands
    /// its name, else `sym` itself.
    pub fn body_of<'s>(&'s self, sym: &'s Symbol) -> &'s Symbol {
        match sym.detail {
            SymbolDetail::Sub { installs: Some(Installs::Here(sub)), .. } => self.symbol(sub),
            _ => sym,
        }
    }

    /// What `sym` stands for as a value: a key declared with a variable or
    /// field (a parameter a call may pass by name) is that one's; any other
    /// symbol is its own.
    pub fn value_declared_with<'s>(&'s self, sym: &'s Symbol) -> &'s Symbol {
        if sym.kind != SymKind::HashKeyDef {
            return sym;
        }
        self.declared_together(sym)
            .filter(|t| matches!(t.kind, SymKind::Variable | SymKind::Field))
            .min_by_key(|t| t.id)
            .unwrap_or(sym)
    }

    /// The post-build stamping passes: change what is known of each symbol.
    // Its callers are the pack lane's attribute/access-region stamps,
    // compiled behind the pack language features; a Perl-only build has no
    // mutator outside `model/`.
    pub fn edit_symbols(&mut self, change: impl FnMut(SymbolFacts<'_>)) {
        self.symbols.edit_each(change);
    }

    /// Project every symbol into its relational row seed
    /// (`docs/adr/relational-ref-index.md`) — the shredder's input, twin
    /// of `ref_row_seeds`. Exportedness reads the SAME `export`/`export_ok`
    /// surface the Surface projection does (`exports_name` →
    /// `export_lookup`), so "exported" never drifts between the two.
    pub fn sym_row_seeds(&self) -> Vec<SymRowSeed> {
        self.symbols
            .row_seeds(&self.pack.names, |s| self.is_linkage_visible(s), |n| self.exports_name(n))
    }
}
