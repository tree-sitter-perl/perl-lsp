//! Plugin namespaces, bridges, receiver-gated dispatch, and
//! deref/guard site records.

use super::*;

// ---- Handler owner ----

/// Plugin-chosen LSP display kind for a `Handler`. Handlers all share
/// the same internal mechanism (string-dispatched, stacked, cross-file),
/// but they aren't all the same thing *semantically* — routes are
/// method-ish, events are event-ish, config keys are field-ish. The
/// plugin decides what icon the editor shows.
///
/// Expand this enum when a plugin has a concept that doesn't fit any
/// existing variant; every variant maps to a corresponding LSP
/// `SymbolKind` / `CompletionItemKind` via thin translation in
/// `symbols.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HandlerDisplay {
    Event,
    Method,
    Function,
    Field,
    Property,
    Constant,
    /// Plugin-synthesized callable on the framework's app instance.
    /// Renders with LSP kind FUNCTION.
    Helper,
    /// Framework-declared URL pattern. Same LSP kind as Helper/Task.
    Route,
    /// A controller action referenced from a routing declaration —
    /// e.g. the `Users#list` target of Mojolicious' `->to('Users#list')`
    /// (Mojo's own docs call this an "action") or Catalyst's
    /// `->forward('/users/list')`. Distinct from `Route` because no
    /// request-handling body lives at this source site: it's a
    /// cross-reference to a method that lives elsewhere.
    Action,
    /// Job-queue / worker task (Minion etc.). Helper-kin for the LSP
    /// kind.
    Task,
}

impl Default for HandlerDisplay {
    fn default() -> Self { Self::Event }
}

/// The part of a handler's name the build cannot know: the `key` mark the
/// plugin `plugin` laid on the value at `at`, read at query time
/// (`docs/adr/brands.md`). A Mojolicious route action `list` declared by
/// `$alerts->get('/')->to('#list')` under `$alerts = $r->any('/a')->to('alerts#')`
/// is `alerts#list`: the controller is the `controller` mark its own
/// `->to(...)` value carries, which may ride in from another file. `sep`
/// joins the qualifier to the name for display, as the plugin spells it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HandlerQualifier {
    pub plugin: String,
    pub at: Span,
    pub key: String,
    pub sep: String,
}

/// What a dispatch site names: the handler's owner, its name, and the
/// qualifier written beside the name. Every handler lookup asks
/// `FileAnalysis::handler_answers` with one, so none can match on the name
/// and owner alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandlerKey<'a> {
    pub owner: &'a HandlerOwner,
    pub name: &'a str,
    pub qualifier: Option<&'a str>,
}

impl FileAnalysis {
    /// The qualifier a handler declared with `q` answers to, read off the
    /// marked value at query time.
    pub fn handler_qualifier(&self, q: &HandlerQualifier, module_index: Option<&dyn CrossFileLookup>) -> Option<String> {
        self.mark_at(q.at, &q.plugin, &q.key, module_index)
    }

    /// Is `sym`, declared in this file, the handler `key` reaches? A
    /// qualified handler answers only a dispatch naming the qualifier its
    /// value reads; an unqualified one only a dispatch naming none.
    pub fn handler_answers(&self, sym: &Symbol, key: HandlerKey<'_>, module_index: Option<&dyn CrossFileLookup>) -> bool {
        if sym.name != key.name {
            return false;
        }
        let SymbolDetail::Handler { owner, qualifier, .. } = &sym.detail else { return false };
        owner == key.owner
            && match (qualifier, key.qualifier) {
                (None, None) => true,
                (Some(q), Some(named)) => self.handler_qualifier(q, module_index).as_deref() == Some(named),
                _ => false,
            }
    }
}

/// A handler a walk over a class's handlers visits: the symbol, the
/// qualifier its value reads (`HandlerQualifier`), and where it lives.
#[derive(Debug, Clone, Copy)]
pub struct HandlerSeen<'a> {
    pub sym: &'a Symbol,
    pub qualifier: Option<&'a str>,
    pub provenance: &'a str,
}

impl HandlerSeen<'_> {
    /// The name a dispatch spells to reach it.
    pub fn spelled(&self) -> String {
        match (&self.sym.detail, self.qualifier) {
            (SymbolDetail::Handler { qualifier: Some(q), .. }, Some(read)) => format!("{read}{}{}", q.sep, self.sym.name),
            _ => self.sym.name.clone(),
        }
    }

    /// Does a dispatch naming `key` (owner aside) reach it?
    pub fn named_by(&self, name: &str, qualifier: Option<&str>) -> bool {
        let declared = matches!(&self.sym.detail, SymbolDetail::Handler { qualifier: Some(_), .. });
        self.sym.name == name && declared == qualifier.is_some() && self.qualifier == qualifier
    }
}

/// `FileAnalysis::handler_answers` for `sym`, read from `copy` (any
/// residency of `cached`): a qualifier is read off the marked value, so a
/// qualified handler a qualified dispatch names is asked of the whole file.
pub fn handler_answers_in(
    idx: &dyn CrossFileLookup,
    cached: &std::sync::Arc<CachedModule>,
    copy: &FileAnalysis,
    sym: &Symbol,
    key: HandlerKey<'_>,
) -> bool {
    if sym.name != key.name {
        return false;
    }
    if key.qualifier.is_some() && matches!(&sym.detail, SymbolDetail::Handler { qualifier: Some(_), .. }) {
        return idx.whole_present(cached).handler_answers(sym, key, Some(idx));
    }
    copy.handler_answers(sym, key, Some(idx))
}

/// Owner of a `Handler` symbol. Distinct from `HashKeyOwner` because
/// hash keys and dispatch handlers are different concepts even though
/// both happen to be keyed by a name under a class. Keeping them split
/// prevents overload creep — each stays free to evolve on its own axis.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HandlerOwner {
    /// Handler is registered on a specific class (typical for Mojo
    /// events, Moose roles, DBIC relationships, etc.).
    Class(String),
    /// A flat, receiver-less namespace — one rail per kind of string-named
    /// framework entity (WordPress hooks, Laravel route names, view names,
    /// config keys …), declared by the overlay capture's suffix
    /// (`@def.handler.named.route` / `@ref.dispatch.named.route`). No
    /// receiver types the dispatch — name + owner equality is the entire
    /// match, so receiver-gated machinery (dispatch-verb manifests,
    /// invocant matching) skips these; the rail keeps a route name and a
    /// same-spelled view name apart. Every flat namespace is NAMED by its
    /// overlay: an unnamed "global" one would claim the whole program for
    /// what is one framework's hook space. What the rail's names ARE
    /// (`RailNames`) is the rail document's declaration, asked through
    /// `names_are`, never a second variant.
    Rail(String),
    /// The class of the value at `at` — the receiver of the call that
    /// registered or dispatched the handler (`$app->minion->on(...)`).
    /// The build names the expression; its class is read with the index in
    /// hand where the file is read (`FileAnalysis::settle_receiver_owners`),
    /// so a receiver typed by another file owns its handlers. Settled, it is
    /// the same owner as `Class` of that class; unsettled it names no class
    /// and is equal only to itself.
    Receiver(Box<ReceiverOwner>),
}

/// A [`HandlerOwner::Receiver`]: boxed, so a ref binding holding an owner
/// stays the width of a class name.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiverOwner {
    pub at: Span,
    #[serde(default)]
    pub class: Option<String>,
}

/// What an owner IS for matching: a settled receiver is its class.
#[derive(PartialEq, Eq, PartialOrd, Ord, Hash)]
enum OwnerIdentity<'a> {
    Class(&'a str),
    Rail(&'a str),
    Unsettled(Span),
}

impl HandlerOwner {
    fn identity(&self) -> OwnerIdentity<'_> {
        match self {
            HandlerOwner::Class(c) => OwnerIdentity::Class(c),
            HandlerOwner::Rail(r) => OwnerIdentity::Rail(r),
            HandlerOwner::Receiver(r) => match &r.class {
                Some(c) => OwnerIdentity::Class(c),
                None => OwnerIdentity::Unsettled(r.at),
            },
        }
    }

    /// The class owning the handler, where one does: a class owner, or a
    /// receiver whose class is settled.
    pub fn class(&self) -> Option<&str> {
        match self.identity() {
            OwnerIdentity::Class(c) => Some(c),
            _ => None,
        }
    }

    /// The class-graph node the handler is filed under: its class, or its
    /// rail's own node. `None` while its receiver is unsettled.
    pub fn node(&self) -> Option<std::borrow::Cow<'_, str>> {
        match self.identity() {
            OwnerIdentity::Class(c) => Some(c.into()),
            OwnerIdentity::Rail(r) => Some(rail_node(r).into()),
            OwnerIdentity::Unsettled(_) => None,
        }
    }

    /// The receiver expression this owner waits on, if it is one.
    pub fn receiver_at(&self) -> Option<Span> {
        match self {
            HandlerOwner::Receiver(r) => Some(r.at),
            _ => None,
        }
    }

    /// Settle a receiver owner to the class its expression has (`None`
    /// unsettles it). Re-settling overwrites, so a view applied under a
    /// new index never keeps an older answer.
    pub fn settle(&mut self, class_of: &impl Fn(Span) -> Option<String>) {
        if let HandlerOwner::Receiver(r) = self {
            r.class = class_of(r.at);
        }
    }
}

impl From<Home> for HandlerOwner {
    fn from(home: Home) -> Self {
        match home {
            Home::Class(c) => HandlerOwner::Class(c),
            Home::Rail(r) => HandlerOwner::Rail(r),
        }
    }
}

impl PartialEq for HandlerOwner {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for HandlerOwner {}

impl std::hash::Hash for HandlerOwner {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.identity().hash(state)
    }
}

impl PartialOrd for HandlerOwner {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HandlerOwner {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.identity().cmp(&other.identity())
    }
}

/// What a rail's names denote — the rail document's `names_are`
/// declaration, carried as `PackFacts::class_named_rails` and read through
/// `HandlerOwner::names_are`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailNames {
    /// The name is a string the framework matches verbatim (a route name,
    /// a view, a config key, a hook): renameable, the edit rewriting
    /// inside the quotes at every site.
    Strings,
    /// The name is a CLASS identity (Laravel's event bus: an emission
    /// `event(new X)` and a listener's `handle(X $e)` meet on `X`). Spans
    /// sit on the emission and handler TOKENS, never on the name itself,
    /// so the rail is navigable but never renameable — the class rename
    /// owns the name — and its use ref is a companion of the class
    /// token's own ref at the same span.
    Classes,
}

impl HandlerOwner {
    /// What this owner's names denote, under the rail declarations `pack`
    /// carries. A class-owned handler's name is an event string; a rail
    /// nobody declared denotes strings — the common and conservative case.
    pub fn names_are(&self, pack: &PackFacts) -> RailNames {
        match self {
            HandlerOwner::Class(_) | HandlerOwner::Receiver(_) => RailNames::Strings,
            HandlerOwner::Rail(rail) => {
                if pack.class_named_rails.iter().any(|r| r == rail) {
                    RailNames::Classes
                } else {
                    RailNames::Strings
                }
            }
        }
    }

    /// The rail's names are class identities — see `RailNames::Classes`.
    pub fn names_are_classes(&self, pack: &PackFacts) -> bool {
        self.names_are(pack) == RailNames::Classes
    }
}

// ---- Plugin namespace ----

/// A plugin-controlled scope: the plugin says "I own a namespace — here's
/// its bridges (how Perl-space expressions find it) and its entities",
/// rather than masquerading entities as Methods on a hijacked Perl class.
///
/// Why this exists:
///   * Helpers aren't methods on `Mojolicious::Controller`. They're
///     callables on the app instance, reached THROUGH a controller.
///   * Two apps in one workspace become two `PluginNamespace`s with
///     the same `Class("Mojolicious::Controller")` bridge. Their
///     entities don't collide at the class level — they're owned by
///     the namespace, not the class.
///   * Cross-file lookup is one primitive
///     (`ModuleIndex::for_each_entity_bridged_to(class, ...)`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginNamespace {
    /// Plugin-generated unique identifier. E.g.
    /// `"mojo-app:/abs/path/to/MyApp.pm"` or
    /// `"minion:$minion@MyApp.pm:5"`. Plugin decides how to
    /// disambiguate multiple instances in a single workspace.
    pub id: String,
    /// Which plugin registered this namespace — the Namespace::Framework
    /// `id` that gets stamped on emitted entities.
    pub plugin_id: String,
    /// Plugin-defined kind tag. `"app"`, `"minion"`, `"emitter"`, …
    /// Used by display/completion to tell users what sort of thing
    /// a namespace member is.
    pub kind: String,
    /// Symbols that belong to this namespace. Cross-references into
    /// the same FileAnalysis's `symbols` table — plugins still emit
    /// Methods / Handlers normally; the namespace indexes them.
    pub entities: Vec<SymbolId>,
    /// How Perl-space expressions reach this namespace's entities.
    pub bridges: Vec<Home>,
    /// Span where the plugin declared the namespace (typically the
    /// registration call — `$app->plugin('Minion', ...)` etc.).
    pub decl_span: Span,
}

/// Where a plugin puts what it declares: on a class, or on a rail. The one
/// spelling a plugin has for an owner, whatever it owns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Home {
    /// A class, by its full name: its subclasses inherit what lives there.
    Class(String),
    /// A rail, by the name every plugin shares (see [`Rail`]).
    Rail(String),
}

impl Home {
    /// The name the class graph and every by-class index hold it under.
    pub fn node(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Home::Class(c) => c.into(),
            Home::Rail(r) => rail_node(r).into(),
        }
    }
}

/// A place that is no class, which the classes in `reached_from` look in
/// after their own ancestors: a Mojo app's helpers answer from the app and
/// from every controller, and live on neither. Two plugins that name one rail
/// share it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rail {
    pub name: String,
    pub reached_from: Vec<String>,
}

/// The node a rail is in the class graph. The space keeps it apart from
/// every class, and it is shown to a person as it stands.
pub fn rail_node(name: &str) -> String {
    format!("{name}{RAIL_MARK}")
}

const RAIL_MARK: &str = " rail";

/// Whether a node of the class graph is a rail's (`rail_node`).
pub fn is_rail_node(node: &str) -> bool {
    node.ends_with(RAIL_MARK)
}

/// The bridge key a handler owned by an unsettled receiver files under: no
/// class is known until the file is read with the index, so a by-class
/// lookup visits these files too and asks their view. Not a Perl package.
pub const RECEIVER_OWNED: &str = "<receiver-owned>";

/// Every class this file's entities are reachable from: each namespace
/// bridge, the owner of each Handler, and the rail each Method on one is on.
/// Living there IS being bridged to it: one stored fact, read as both. A handler
/// whose owner waits on its receiver bridges `RECEIVER_OWNED`.
pub(crate) fn bridge_classes<'a>(
    symbols: impl Iterator<Item = &'a Symbol>,
    namespaces: &'a [PluginNamespace],
) -> impl Iterator<Item = std::borrow::Cow<'a, str>> {
    let bridged = namespaces.iter().flat_map(|ns| ns.bridges.iter().map(Home::node));
    let housed = symbols.filter_map(|s| {
        housing_node(s).or_else(|| s.detail.owning_handler()?.receiver_at().map(|_| RECEIVER_OWNED.into()))
    });
    bridged.chain(housed)
}

/// The entities this file makes visible from `class`, each once: the
/// entities of namespaces bridged to it, and what lives there (`housing_node`).
pub(crate) fn for_each_entity_bridged_to<'a>(
    symbols: &'a SymbolTable,
    namespaces: &'a [PluginNamespace],
    class: &str,
    mut visit: impl FnMut(&'a Symbol) -> std::ops::ControlFlow<()>,
) -> std::ops::ControlFlow<()> {
    let mut seen: HashSet<SymbolId> = HashSet::new();
    for ns in namespaces {
        if !ns.bridges.iter().any(|b| b.node() == class) { continue; }
        for id in &ns.entities {
            let Some(sym) = symbols.get(id.0 as usize) else { continue };
            if seen.insert(*id) { visit(sym)?; }
        }
    }
    for sym in symbols.housed_on(class) {
        if seen.insert(sym.id) {
            visit(sym)?;
        }
    }
    std::ops::ControlFlow::Continue(())
}

/// The scope every other scope of the file nests in.
pub fn outermost_scope(scopes: &[Scope], from: ScopeId) -> ScopeId {
    let mut cur = from;
    while let Some(p) = scopes[cur.0 as usize].parent {
        cur = p;
    }
    cur
}

/// What an undeclared `name` used in `from` within `package` binds to, and
/// the scope that binding lives in: a package variable in the outermost
/// scope, except the argument array, which is each callable's own.
pub fn unbound_variable(scopes: &[Scope], name: &str, package: &str, from: ScopeId) -> (Binding, ScopeId) {
    if crate::model::conventions::is_argument_array(name) {
        if let Some(callable) = callable_reach(scopes, from)
            .last()
            .filter(|&s| matches!(scopes[s.0 as usize].kind, ScopeKind::Sub { .. } | ScopeKind::Method { .. }))
        {
            return (Binding::Arguments(callable), callable);
        }
    }
    let package = if crate::model::conventions::is_special_variable(name) { "main" } else { package };
    (Binding::Package(package.to_string(), name.to_string()), outermost_scope(scopes, from))
}

/// Key a variable fact to the place its name binds to. `bind` answers a
/// name used at a point in a scope with its binding and the scope that
/// binding lives in. A fact made in a block nested inside that scope holds
/// only until the block ends, so its span becomes the region from the fact
/// to the block's end (`docs/adr/flow-narrowing.md` §Variables are
/// bindings). A read the fact names (an edge or projection base) binds
/// where it is read: the expression it is attached to, else the end of its
/// scope.
pub fn bind_variable_witness(
    w: &mut crate::model::witnesses::Witness,
    scopes: &[Scope],
    bind: impl Fn(&str, tree_sitter::Point, ScopeId) -> (Binding, ScopeId),
) {
    use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
    let read_at = |scope: ScopeId| match &w.attachment {
        WitnessAttachment::Expr(span) => span.start,
        _ => scopes[scope.0 as usize].span.end,
    };
    let read = match &w.payload {
        WitnessPayload::Edge(WitnessAttachment::Variable { name, scope })
        | WitnessPayload::Projected { base: WitnessAttachment::Variable { name, scope }, .. } => {
            Some(bind(name, read_at(*scope), *scope).0)
        }
        _ => None,
    };
    if let Some(binding) = read {
        if let WitnessPayload::Edge(t) | WitnessPayload::Projected { base: t, .. } = &mut w.payload {
            *t = WitnessAttachment::Place(Box::new(Place::variable(binding)));
        }
    }
    // A use of a variable is kept beside the place it binds.
    let (name, scope, used) = match &w.attachment {
        WitnessAttachment::Variable { name, scope } => (name, scope, false),
        WitnessAttachment::Uses(of) => match &**of {
            WitnessAttachment::Variable { name, scope } => (name, scope, true),
            _ => return,
        },
        _ => return,
    };
    let (binding, home) = bind(name, w.span.start, *scope);
    if *scope != home {
        let end = scopes[scope.0 as usize].span.end;
        if w.span.start == w.span.end || w.span.end > end {
            w.span.end = end;
        }
    }
    let place = WitnessAttachment::Place(Box::new(Place::variable(binding)));
    w.attachment = match used {
        true => WitnessAttachment::Uses(Box::new(place)),
        false => place,
    };
}

/// The containment chain `[start, parent, …, file]` over a bare
/// `&[Scope]` slice: what a scope is INSIDE (its class, its callable, its
/// package), never what it can see. It is plain ids and lists no names;
/// a name lookup takes `lookup_chain`, which states the scoping rules.
/// Every caller outside this file is allowlisted with its reason
/// (`layering_tests::raw_scope_climbs_are_containment_only`). A scope has
/// one parent and no cycles, so this is a linked-list climb, not a graph
/// walk — the graph deliberately does not model it
/// (`docs/adr/graph-walking.md`).
pub fn scope_chain_of(scopes: &[Scope], start: ScopeId) -> Vec<ScopeId> {
    let mut chain = Vec::new();
    let mut current = Some(start);
    while let Some(id) = current {
        chain.push(id);
        current = scopes[id.0 as usize].parent;
    }
    chain
}

/// Where a name used in a scope is looked up, innermost first: the scope
/// chain minus the scopes whose own rule says a use written there cannot
/// see their names. THE value every name lookup walks — a variable read,
/// a bare class spelling (`UseMap`'s scope step), in-scope completion,
/// Perl's binders — so a language's scoping rule is stated once, as an
/// arm of `lookup_chain`, and inherited by all of them. It is the only
/// way to list the names a scope binds for lookup (`bindings`);
/// `scope_chain_of` is the containment climb and lists none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupChain(Vec<ScopeId>);

impl LookupChain {
    /// The scopes a name is looked up in, innermost first.
    pub fn scopes(&self) -> impl Iterator<Item = ScopeId> + '_ {
        self.0.iter().copied()
    }

    /// Every symbol a scope on the chain binds, innermost scope first and
    /// in declaration order within one. A key — of a hash, or an
    /// instance's slot (`self.x = …`) — is reached through its container
    /// and binds no name, and a mention declares nothing.
    pub fn bindings(self, symbols: &SymbolTable) -> impl Iterator<Item = &Symbol> {
        self.0
            .into_iter()
            .flat_map(move |scope| symbols.declared_directly_in(scope))
            .filter(|s| s.kind != SymKind::HashKeyDef && !s.is_mention())
    }
}

/// `from` and the scopes around it, out to and including the nearest
/// callable: where code written in `from` can stand without leaving the
/// callable it runs in. THE callable boundary. Ownership reads it (a
/// declaration joins the class whose own scope is on it — a method's
/// declarations are its locals) and so does `lookup_chain`'s direct arm.
pub fn callable_reach(scopes: &[Scope], from: ScopeId) -> impl Iterator<Item = ScopeId> + '_ {
    let mut next = Some(from);
    std::iter::from_fn(move || {
        let id = next?;
        let scope = &scopes[id.0 as usize];
        next = match scope.kind.is_callable() {
            true => None,
            false => scope.parent,
        };
        Some(id)
    })
}

/// The `LookupChain` from `from`. Every block stays on it: a Perl or C++
/// block binds its own locals.
///
/// Arms:
/// - `Scope::direct` (`@scope.direct`): in force only for code written
///   directly in the scope, so only the innermost direct scope within
///   `from`'s `callable_reach` is on the chain. From a method of a Python
///   class, or a class nested in it, the class body is not.
/// - a closed body (`Scope::closed`): a VARIABLE's walk ends at a body
///   that sees no variable around it, unless it captures the name
///   (`variable_lookup_chain`). Names that are not variables (subs,
///   classes) walk past it.
pub fn lookup_chain(scopes: &[Scope], from: ScopeId) -> LookupChain {
    let direct = callable_reach(scopes, from).find(|&id| scopes[id.0 as usize].direct);
    let mut chain = scope_chain_of(scopes, from);
    chain.retain(|&id| !scopes[id.0 as usize].direct || Some(id) == direct);
    LookupChain(chain)
}

/// Where a use of the variable `name` in `from` looks it up: `lookup_chain`,
/// ended by a closed body that does not capture `name`.
pub fn variable_lookup_chain(scopes: &[Scope], from: ScopeId, name: &str) -> LookupChain {
    lookup_chain_through(scopes, from, name, |scope, capture| match capture {
        None if scope.closed => Pass::Shut,
        _ => Pass::Through,
    })
}

/// Where a write of the variable `name` in `from` finds the variable it
/// writes: no further than its own callable, unless the callable captures
/// `name` by reference. A write binds in its own callable even where a read
/// would see past it (a Python or R closure reads the variables around it,
/// and assigning one makes a local; so does assigning a name php's
/// `use ($x)` took by value).
///
/// TODO(write-capture-declarations): R's `<<-` is a capture for writes;
/// nothing states it yet, so such a write binds a local.
pub fn write_lookup_chain(scopes: &[Scope], from: ScopeId, name: &str) -> LookupChain {
    lookup_chain_through(scopes, from, name, |scope, capture| match capture {
        Some(c) if c.by == CaptureBy::Reference => Pass::Through,
        _ if scope.kind.is_callable() => Pass::Shut,
        _ => Pass::Through,
    })
}

/// What a scope on a lookup chain does to the walk.
enum Pass {
    Through,
    Shut,
}

/// `lookup_chain` for the variable `name`, ended at the first scope `pass`
/// shuts. A capture from the module takes the walk past every callable
/// around the capturing scope.
fn lookup_chain_through(scopes: &[Scope], from: ScopeId, name: &str, pass: impl Fn(&Scope, Option<&Capture>) -> Pass) -> LookupChain {
    let direct = callable_reach(scopes, from).find(|&id| scopes[id.0 as usize].direct);
    let all = scope_chain_of(scopes, from);
    let mut chain = Vec::with_capacity(all.len());
    let mut i = 0;
    while i < all.len() {
        let scope = &scopes[all[i].0 as usize];
        let capture = scope.captures.iter().find(|c| c.name == name);
        chain.push(all[i]);
        if let Pass::Shut = pass(scope, capture) {
            break;
        }
        i += 1;
        if capture.is_some_and(|c| c.from == CaptureFrom::Module) {
            // The module is what no callable encloses.
            if let Some(last) = all.iter().rposition(|&s| scopes[s.0 as usize].kind.is_callable()) {
                i = i.max(last + 1);
            }
        }
    }
    chain.retain(|&id| !scopes[id.0 as usize].direct || Some(id) == direct);
    LookupChain(chain)
}

/// One declaration a variable use may name, as `variable_use` weighs it
/// (`Symbol::variable_decl`).
#[derive(Debug, Clone, Copy)]
pub struct VariableDecl<'a, I> {
    pub id: I,
    /// Where a use sees it.
    pub view: InView,
    /// The package an `our` is visible from.
    pub gate: Option<&'a str>,
    /// Declared for its whole scope, wherever it is written (a variable an
    /// assignment declares, `SymbolFlags::SCOPE_WIDE`).
    pub scope_wide: bool,
}

impl<I> VariableDecl<'_, I> {
    /// Whether a use at `at` sees it: in view there, or scope-wide.
    pub fn in_force(&self, at: Point) -> bool {
        self.scope_wide || self.view.at(at)
    }
}

/// What a variable use names. THE binding rule, for every language: each
/// binder mints from it (Perl's `resolve_variable_refs`, a pack's skeleton
/// conversion) and `FileAnalysis::variable_binding` answers from it, so a
/// by-name ask and a bound ref agree on identity by construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariableUse {
    /// A declaration the lookup chain reaches.
    Declared(SymbolId),
    /// The package global the name reaches: a qualified spelling names its
    /// package, a special variable lives in `main`, any other undeclared
    /// name in the package the use is written in.
    Global { package: String, name: String },
    /// An `our` of another package is in lexical view: the name is
    /// declared, so it is no implicit global, but the use can't reach it.
    GatedOur,
}

/// Resolve the variable use `name` written at `at`: along `chain`, the
/// nearest scope holding a declaration in force there that the use can
/// reach (`SymbolTable::variable_in_force`).
pub fn variable_use(
    name: &str,
    at: Point,
    chain: LookupChain,
    use_package: Option<&str>,
    names: &NameSpellings,
    symbols: &SymbolTable,
    fields: FieldsSeen,
) -> VariableUse {
    // The qualifier names the package directly, so the lexical chain is
    // irrelevant and a `my` of the same name is never the answer.
    if let Some((package, name)) = crate::model::conventions::split_qualified_var(name, names) {
        return VariableUse::Global { package: package.to_string(), name };
    }
    let mut gated_our = false;
    for scope in chain.scopes() {
        match symbols.variable_in_force(name, scope, at, use_package.unwrap_or("main"), fields) {
            ScopeHolds::Declared(id) => return VariableUse::Declared(id),
            ScopeHolds::Gated => gated_our = true,
            ScopeHolds::Nothing => {}
        }
    }
    if gated_our {
        return VariableUse::GatedOur;
    }
    // Perl forces the special variables into `main` from every package.
    let package = if crate::model::conventions::is_special_variable(name) {
        "main"
    } else {
        use_package.unwrap_or("main")
    };
    VariableUse::Global { package: package.to_string(), name: name.to_string() }
}

/// Three-way outcome of resolving a [`ReceiverGated`] value against a
/// concrete receiver class. Splitting "doesn't apply" from "can't tell"
/// is load-bearing: `DoesNotApply` is a settled negative (the receiver
/// typed, it just isn't a descendant of the gate), while `ReceiverUntyped`
/// is a *typing gap* — the receiver couldn't be pinned to any class, so
/// applicability is unknown. The opt-in `unresolved-dispatch` diagnostic
/// fires only on the latter; treating the two alike would either bury real
/// gaps or spew noise on every unrelated receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateResult<U> {
    /// Receiver `isa` the gate class — here is the inner value.
    Applies(U),
    /// Receiver typed to a concrete class that is NOT a descendant of the
    /// gate. Settled negative; never diagnosed.
    DoesNotApply,
    /// Receiver class is unknown (`None` / unresolved). A genuine typing
    /// gap — the only state the diagnostic surfaces.
    ReceiverUntyped,
}

/// A value whose inner payload can be read ONLY through a cross-file isa
/// check against a receiver class. The enforcement is structural, not a
/// convention: `inner` is private with no `pub` field, no `Deref`, no
/// `into_inner` — the sole reader is [`resolve_for`](Self::resolve_for),
/// which gates on the receiver. A consumer therefore *cannot* observe
/// gated content without first asking "does this receiver qualify?", so a
/// future caller that forgets the isa filter is a compile error, not a
/// silent drift (rule #10: the type carries the rule, the consumer can't
/// re-decide it).
///
/// `gate` is a single `ClassName` today; widening it to a set later is a
/// change to `resolve_for`'s internals, not to call sites — they already
/// only ever see `Applies`/`DoesNotApply`/`ReceiverUntyped`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiverGated<T> {
    /// The receiver must `isa` this class for `inner` to be readable.
    gate: String,
    /// Gated payload. PRIVATE by design — see the type's doc.
    inner: T,
}

impl<T> ReceiverGated<T> {
    /// Mint a gated value. The only constructor — pairs the payload with
    /// the class the receiver must descend from to read it.
    pub fn new(gate: impl Into<String>, inner: T) -> Self {
        Self { gate: gate.into(), inner }
    }

    /// The gate class, exposed for diagnostics/observability. Reading the
    /// gate is harmless — it's the *inner payload* that's protected.
    pub fn gate(&self) -> &str {
        &self.gate
    }

    /// The one reader. `receiver_class` is the concrete class of the
    /// dispatch receiver as the bag resolved it (cross-file aware); `None`
    /// or an unresolved name yields `ReceiverUntyped`. Otherwise the inner
    /// value is handed back iff the receiver `isa` the gate, walking the
    /// single `class_isa` seam (local `PackageFacts::parents` ∪ cross-file
    /// `above_cached`).
    pub fn resolve_for(
        &self,
        receiver_class: Option<&str>,
        local: &dyn LocalParents,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> GateResult<&T> {
        match receiver_class {
            None => GateResult::ReceiverUntyped,
            Some(recv) if recv.is_empty() => GateResult::ReceiverUntyped,
            Some(recv) => {
                if class_isa(recv, &self.gate, local, module_index) {
                    GateResult::Applies(&self.inner)
                } else {
                    GateResult::DoesNotApply
                }
            }
        }
    }
}

// ---- Hash key owner (for scope graph) ----

/// Held inline by every ref binding, witness attachment and key symbol, so
/// its width is theirs: the input variants keep their names as `Box<str>`
/// and a handler's owner behind a `Box` to stay within the widest of the
/// others (`row_types_keep_their_size`).
#[derive(Debug, Clone, PartialEq, PartialOrd, Ord, Eq, Hash, Serialize, Deserialize)]
pub enum HashKeyOwner {
    Class(String),
    /// A plugin-owned COLUMN namespace bridged to a class (DBIC /
    /// `Class::Accessor`): a named field addressable in query-condition args
    /// (`$rs->search({ col => … })`) and via its accessor (`$row->col`), but
    /// NOT a literal hash slot of the object — `$row->{col}` is undef in DBIC
    /// (columns live behind `_column_data`). Deliberately distinct from
    /// `Class` (real instance hash keys: Moo `InternalKey` slots, bless keys),
    /// so a generic `$obj->{key}` deref (a `Class` lookup) never reaches a
    /// column. Rule #8: plugin-synthesized content lives in its own namespace,
    /// not masquerading as the class's own keys.
    Bridged { class: String },
    Variable { name: String, def_scope: ScopeId },
    /// Hash keys from a sub's return value: `sub get_config { return { host => 1 } }`.
    /// `package` is the enclosing Perl package at the sub's declaration site
    /// (or `None` for top-level script subs where no `package` statement is
    /// in scope). Without this, two different packages each defining
    /// `sub get_config { ... host ... }` would collide at query time.
    Sub { package: Option<String>, name: String },
    /// Keys a callable takes as its input: the names its callers write
    /// (`connect(timeout => 30)`, `Foo->new(size => 1)`, `f(b: 2)`) and the
    /// parameters that answer to them (a `has` / `:param` / Class::Tiny
    /// constructor key). Kept apart from `Sub`, the keys a callable returns,
    /// so a call's keys never reach its return value's (`named-arguments.md`).
    Input { package: Option<Box<str>>, name: Box<str>, slot: InputSlot },
    /// The input of a callable no name reaches — an anonymous sub, a
    /// closure, a lambda: its calls reach it through the value that holds
    /// it, so it is the declaration's own and file-local, like `Variable`.
    AnonInput { callable: SymbolId, slot: InputSlot },
    /// The input of a string-dispatched handler (a Minion task, a Mojo
    /// event): what its dispatch calls pass (`enqueue(mail => [to => …])`,
    /// `emit(ready => to => …)`), answered by the parameters of the
    /// callback it was registered with. Its own namespace, apart from any
    /// method of the owner class of the same name.
    Handler {
        owner: Box<HandlerOwner>,
        name: Box<str>,
        #[serde(default)]
        slot: InputSlot,
    },
    /// The keys of the hash stored under `key` in `holder`'s hashes
    /// (`{ options => { wrap => 1 } }`'s `wrap`, `$h->{options}{note}`):
    /// one level down, so a level never shares the keys of the one that
    /// holds it. Every value stored there carries them.
    Held { holder: Box<HashKeyOwner>, key: Box<str> },
}

/// Where in a callable's input a key sits.
#[derive(Debug, Clone, Copy, Default, PartialEq, PartialOrd, Ord, Eq, Hash, Serialize, Deserialize)]
pub enum InputSlot {
    /// Among the callable's named arguments.
    #[default]
    Named,
    /// In the hash the argument bound to parameter `n` holds
    /// (`sub f ($job, $o) { $o->{timeout} }`, `f($job, {timeout => 1})`).
    /// `n` counts the callable's whole parameter list, its invocant too,
    /// so the declaration and every way of calling it agree.
    At(u16),
}

impl HashKeyOwner {
    /// The keys of what this owner's hashes hold under `key`.
    pub fn held(&self, key: &str) -> Self {
        HashKeyOwner::Held { holder: Box::new(self.clone()), key: key.into() }
    }

    /// The owner whose hashes hold this level, however deep: where its keys
    /// are declared and who can reach them.
    pub fn root(&self) -> &HashKeyOwner {
        let mut root = self;
        while let HashKeyOwner::Held { holder, .. } = root {
            root = holder;
        }
        root
    }

    /// The same callable's keys at `slot`; an owner that is no
    /// callable's input stays as it is.
    pub fn with_slot(self, slot: InputSlot) -> Self {
        match self {
            HashKeyOwner::Input { package, name, .. } => HashKeyOwner::Input { package, name, slot },
            HashKeyOwner::AnonInput { callable, .. } => HashKeyOwner::AnonInput { callable, slot },
            HashKeyOwner::Handler { owner, name, .. } => HashKeyOwner::Handler { owner, name, slot },
            other => other,
        }
    }

    /// Where among its callable's input this owner's keys sit.
    pub fn input_slot(&self) -> Option<InputSlot> {
        match self {
            HashKeyOwner::Input { slot, .. } | HashKeyOwner::AnonInput { slot, .. } | HashKeyOwner::Handler { slot, .. } => Some(*slot),
            _ => None,
        }
    }

    /// A callable's named-argument keys: what `f(key => …)` passes.
    pub fn named_input(package: Option<String>, name: impl Into<String>) -> Self {
        HashKeyOwner::Input {
            package: package.map(String::into_boxed_str),
            name: name.into().into_boxed_str(),
            slot: InputSlot::Named,
        }
    }

    /// The named input of the callable `sym`: under its package, or, for
    /// a callable no package holds, the namespace its declaration sits in
    /// — a module's function is that module's, not every module's.
    pub fn input_of(sym: &Symbol, namespaces: &Nested<NamespaceRange>) -> Self {
        if let SymbolDetail::Handler { owner, .. } = &sym.detail {
            return HashKeyOwner::Handler { owner: Box::new(owner.clone()), name: sym.name.as_str().into(), slot: InputSlot::Named };
        }
        if sym.flags.contains(SymbolFlags::ANONYMOUS) {
            return HashKeyOwner::AnonInput { callable: sym.id, slot: InputSlot::Named };
        }
        let package = sym.package.clone().or_else(|| {
            namespaces.at(sym.selection_span.start)
                .map(|r| r.namespace.clone())
                .filter(|n| !n.is_empty())
        });
        Self::named_input(package, sym.name.clone())
    }

    /// The class whose constructor takes this key, for a constructor's
    /// named input.
    pub fn constructor_class(&self) -> Option<&str> {
        match self {
            HashKeyOwner::Input { package: Some(c), name, .. }
                if crate::model::conventions::is_constructor_name(name) => Some(c),
            _ => None,
        }
    }

    /// The name a person knows the owner by: the callable, class or
    /// variable whose keys these are.
    pub fn display_name(&self) -> String {
        match self {
            HashKeyOwner::Class(c) | HashKeyOwner::Bridged { class: c } => c.clone(),
            HashKeyOwner::Variable { name, .. } | HashKeyOwner::Sub { name, .. } => name.clone(),
            HashKeyOwner::Input { name, .. } | HashKeyOwner::Handler { name, .. } => name.to_string(),
            HashKeyOwner::AnonInput { .. } => "an anonymous sub".to_string(),
            HashKeyOwner::Held { holder, key } => format!("{}{{{}}}", holder.display_name(), key),
        }
    }

    /// Directional match: would a lookup with `lookup` owner reach a
    /// def with `self` owner? Strict equality, plus the broadening
    /// rule that a `Class(C)` lookup picks up `Sub{Some(C), _}` and
    /// `Input{Some(C), _}` defs, and a level held under one key reaches the
    /// level its holder's broadening reaches.
    ///
    /// Why: bless-inside-a-sub registers HashKeyDefs as `Sub{C,
    /// sub_name}` (the constructor sub). `has` does the same. But
    /// `$obj->{key}` deref refs and `complete_hash_keys_for_owner`
    /// callers carry `Class(C)` — that's the "any key for objects of
    /// C" lookup. The asymmetry keeps strict `Sub{C, M}` lookups
    /// from accidentally finding keys registered to a *different*
    /// method on the same class.
    pub fn found_by(&self, lookup: &HashKeyOwner) -> bool {
        self == lookup || self.wider().as_ref() == Some(lookup)
    }

    /// The one other lookup that finds this owner's keys (`found_by`): the
    /// class's, for a key one of its callables declares.
    pub fn wider(&self) -> Option<HashKeyOwner> {
        match self {
            HashKeyOwner::Sub { package: Some(class), .. } => Some(HashKeyOwner::Class(class.clone())),
            HashKeyOwner::Input { package: Some(class), .. } => Some(HashKeyOwner::Class(class.to_string())),
            HashKeyOwner::Held { holder, key } => Some(HashKeyOwner::Held { holder: Box::new(holder.wider()?), key: key.clone() }),
            _ => None,
        }
    }
}


/// One `$var->{key} = …` write observed at walk time. The mutation-
/// extension pass (`witnesses::emit_mutation_extension_witnesses`)
/// turns these into deltas a read of the variable folds into its
/// structural shape (docs/adr/structural-shapes.md); whether the write ran
/// is the CFG's, which joins past every construct holding it
/// (`Builder::assemble_joins`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyWrite {
    pub var_text: String,
    pub key: WriteKey,
    /// The hops below `key` a nested write lands through, outward:
    /// `$v->{a}{b}{c} = …` is `key: a`, `path: [b, c]`.
    #[serde(default)]
    pub path: Vec<WriteKey>,
    pub scope: ScopeId,
    /// Where the write lands, past the read of its target and ahead of the
    /// value it stores (`Builder::record_key_write_through`): its temporal
    /// anchor and per-var ordering.
    pub span: Span,
    /// What types the value written: the right-hand side, or the arms a
    /// second name of the place may have stored
    /// (`Builder::lay_second_name_write`). `None`: the write stores nothing
    /// a type names.
    pub rhs: Option<crate::model::witnesses::WrittenValue>,
    /// The write leaves the key holding the value it stores, so a value no
    /// type names leaves the key untyped instead of keeping what it held:
    /// an assignment, or `delete`/`undef`/`local`, which store none. False
    /// for a write that changes the value it finds (`$h{k}++`, `\$h{k}`).
    #[serde(default)]
    pub replaces: bool,
    /// The call that writes through an alias of the place
    /// (`KeyExtension::written_by`); `None` for a write the source states.
    #[serde(default)]
    pub written_by: Option<crate::model::witnesses::WitnessAttachment>,
}

/// What a `KeyWrite` lands on.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WriteKey {
    /// Static hash key — extends/retypes the named entry on a
    /// `HashWithKeys` shape.
    Hash(String),
    /// Static array index (direct arrow write, `$v->[N] = …`) —
    /// retypes the slot / appends at `len` on a `Sequence` tuple.
    Index(i32),
    /// Slice or escape — membership unknowable; switches a
    /// `HashWithKeys` shape open.
    Unknown,
    /// A hash key the write computes (`$v->{$k} = …`): the container is a
    /// hash, which key it writes is unknowable.
    AnyKey,
    /// An index the write computes (`$v->[$i] = …`): the container is an
    /// array, which slot it writes is unknowable.
    AnyIndex,
    /// A value added at the end (`push @a, v`, `$a[] = v`, `xs.append(v)`).
    Append,
    /// The first slot taken off (`shift @a`).
    Shift,
    /// The last slot taken off (`pop @a`).
    Pop,
    /// A key or index the write computes where the subscript does not say
    /// which kind of container it writes (`$a[$k] = v`, `xs[i] = v`): a
    /// computed key on a map, a computed index on a list.
    AnyEntry,
    /// A value added at the front (`unshift @a, v`, `array_unshift($a, v)`).
    Prepend,
    /// The values of a list added at the end (`xs.extend(ys)`).
    Extend,
    /// A value added at a position past the front, or values taken out at
    /// one (`splice`, `xs.insert(i, v)`): how many it holds is unknown. The
    /// positions before the number held stay as they are: the one written
    /// (`xs.insert(1, v)`), 0 where the write computes it.
    Insert(u32),
    /// Every entry taken out (`xs.clear()`, `d.clear()`).
    Clear,
    /// The keys of a map merged in, a later key replacing an earlier one
    /// (`d.update(e)`).
    Merge,
    /// The same values in another order (`sort($a)`, `xs.sort()`).
    Reorder,
    /// A key given a value only where it has none (`d.setdefault(k, v)`).
    Default(String),
    /// The place itself, last on a path: it becomes what a use of it as a
    /// reference admits (`ProjectionStep::Admits`). A read through a level
    /// vivifies it (`exists $h{n}{m}` leaves `n` a hash): a container of
    /// the kind stays as it is, undef or nothing there becomes an empty one.
    Admits(crate::model::witnesses::UseNeeds),
    /// The place itself, last on a path, taken out of the container above
    /// it (`delete $h{k}`, `unset($a['k'])`, `del d['k']`): a static key
    /// leaves the shape, a computed one leaves every key hoped for, a list
    /// slot leaves a list of unknown length. A removal makes no level: where
    /// the container is not there, nothing changes.
    Remove,
}

impl WriteKey {
    /// Whether the places at `a` and `b` below one variable share nothing:
    /// they part at a key or a slot both name.
    pub fn apart(a: &[WriteKey], b: &[WriteKey]) -> bool {
        a.iter().zip(b).find(|(x, y)| x != y).is_some_and(|parted| match parted {
            (WriteKey::Hash(_), WriteKey::Hash(_)) => true,
            // `-1` may be any slot.
            (WriteKey::Index(x), WriteKey::Index(y)) => *x >= 0 && *y >= 0,
            _ => false,
        })
    }
}

impl KeyWrite {
    /// The write hands the value on rather than writing a part of it.
    pub fn escapes(&self) -> bool {
        self.key == WriteKey::Unknown && self.path.is_empty()
    }
}

/// The variables a write hands on whole, so that code nothing here follows
/// may write them.
pub fn handed_on<'a>(writes: impl IntoIterator<Item = (&'a KeyWrite, &'a Binding)>) -> std::collections::HashSet<SymbolId> {
    writes.into_iter().filter(|(w, _)| w.escapes() && w.rhs.is_none()).filter_map(|(_, b)| b.lexical()).collect()
}

impl WriteKey {
    /// A hop the write names exactly — the path below it is still known.
    pub fn is_static(&self) -> bool {
        matches!(self, WriteKey::Hash(_) | WriteKey::Index(_))
    }

    /// The step from a container to the part a write at this key reaches:
    /// a key the write does not name reaches any of its kind's slots.
    pub fn step(&self) -> super::PathStep {
        use super::{PathStep, Slot, Slots};
        match self {
            WriteKey::Hash(k) | WriteKey::Default(k) => PathStep::Hash(Slots::One(Slot::Const(k.clone()))),
            WriteKey::Index(i) => PathStep::Array(Slots::One(Slot::Const(i64::from(*i)))),
            WriteKey::AnyKey | WriteKey::Merge => PathStep::Hash(Slots::All),
            WriteKey::AnyIndex
            | WriteKey::Append
            | WriteKey::Shift
            | WriteKey::Pop
            | WriteKey::Prepend
            | WriteKey::Extend
            | WriteKey::Insert(_)
            | WriteKey::Reorder => PathStep::Array(Slots::All),
            // Whatever the value refers to, its kind unsaid.
            WriteKey::Unknown | WriteKey::AnyEntry | WriteKey::Clear | WriteKey::Admits(_) | WriteKey::Remove => PathStep::Deref,
        }
    }

    /// Whether a write through `hops` takes its place out of its container.
    pub fn removes(hops: &[WriteKey]) -> bool {
        hops.last() == Some(&WriteKey::Remove)
    }
}

/// The readable half of a dispatch candidate — everything needed to
/// synthesize a `DispatchCall` ref / handler link ONCE the receiver passes
/// the gate. Carried as the inner payload of a [`ReceiverGated`], so the
/// only way to reach these fields is `resolve_for(receiver_class, …)`:
/// no consumer can mistake an unfiltered candidate for a confirmed
/// dispatch. The gate class (`target_class`) lives on the wrapper.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchCandidate {
    /// The handler name (task / event) — the dispatch's first meaningful arg.
    pub name: String,
    /// Span of the name argument (the future `DispatchCall` ref span).
    pub span: Span,
    /// The verb (`enqueue`), kept for the `DispatchCall.dispatcher`.
    pub dispatcher: String,
    /// Whose handlers the name is looked up among.
    pub owner: HandlerOwner,
    /// The receiver expression's span, whose `Expr` witness the build
    /// recorded: the gate reads its classes with the asker's index.
    #[serde(default)]
    pub receiver: Option<Span>,
    /// Whole-call span of the dispatch call (`node_to_span` of the
    /// `method_call_expression`). Matches the native MethodCall ref's `span`,
    /// so the resolver can find that ref and resolve the receiver class with
    /// the index when the candidate names no `receiver`.
    pub call_span: Span,
    /// The qualifier the call names beside `name` (`HandlerKey::qualifier`).
    #[serde(default)]
    pub qualifier: Option<String>,
}

/// A build-time dispatch candidate gated on its receiver type: a call to a
/// plugin-declared dispatch verb (`$x->enqueue('T')`), recorded before we
/// know whether the receiver actually `isa` the verb's target class. The
/// gate (`target_class`) lives on the `ReceiverGated` wrapper; resolution
/// is cross-file and happens at QUERY time in `resolve.rs`
/// (`refs_to`) and dispatch goto-def — never eagerly materialized, so
/// candidates in non-open workspace/dependency files surface the same as
/// open ones. See `docs/adr/receiver-gated-dispatch.md`.
pub type ProvisionalDispatch = ReceiverGated<DispatchCandidate>;

impl ProvisionalDispatch {
    /// Receiver-locator accessors. These three fields are gate *input*, not
    /// gated *content*: the host needs the call site to resolve the receiver
    /// class that the gate then checks (chicken-and-egg otherwise). Only the
    /// handler-link payload (`name`, `owner`) stays behind
    /// `resolve_for`. Defined ON the type so the type author — not an outside
    /// consumer — draws the input/content line.
    pub(super) fn receiver(&self) -> Option<Span> {
        self.inner.receiver
    }
    pub(super) fn call_span(&self) -> Span {
        self.inner.call_span
    }
    pub(super) fn dispatcher(&self) -> &str {
        &self.inner.dispatcher
    }
}

/// A plugin PATTERN emission (`on_match` output) deferred at build because
/// its class trigger couldn't be confirmed against the file's
/// LOCAL-only ancestry (rule #1: the builder is index-free, so
/// `transitive_parents` sees only in-file parents). The idiomatic case is a
/// DBIC result class whose `isa DBIx::Class` route runs through an
/// intermediate base in another file (`Artist → BaseResult → DBIx::Class::
/// Core`), so the syntactically-matched `has_many`/`add_columns` synthesis
/// never fires.
///
/// The build records the already-computed emission (tree-free,
/// file-analysis-native — the `on_match` result translated in
/// `pattern_dispatch`, which speaks `EmitAction`) plus the trigger's tests.
/// The gate is a [`Question`] (`GatedEmission::question`), decided in
/// exactly two places, both through `FileAnalysis::gate_verdicts`: an open
/// document's enrichment, and the index's view seam
/// (`ModuleIndex::gated_view`), which hands every reader of a closed file
/// the copy with its firing emissions applied. The applied content sits
/// above the symbol/ref baselines, so a file whose ancestry resolves late
/// converges to one built with it known. The producer feeds index every
/// emission ungated, as candidates (`FileAnalysis::gated_candidates`):
/// the reverse index and Surface by name, the row store in its own `held`
/// presence table, never in the base `refs`/`syms` rows every view shows.
/// See `docs/adr/receiver-gated-dispatch.md` (Phase 2) and
/// `docs/prompt-enrichment-inheritance-residual.md`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatedEmission {
    /// The plugin trigger the build could not confirm locally; `None` when
    /// it fired at build.
    pub trigger: Option<TriggerGate>,
    /// The match's `#receiver-isa?` predicate: its emissions hold until the
    /// receiver's value isa the class.
    pub receiver_isa: Option<ReceiverIsa>,
    /// The package at the match site: the gated symbols' package, and what
    /// the trigger gate asks its ancestry of.
    pub package: String,
    /// Match-site point; the re-fired symbols/refs attach to the scope here.
    #[serde(with = "PointDef")]
    pub scope_point: Point,
    /// The plugin id — namespace-tags the re-fired symbols (`Framework{id}`).
    pub plugin_id: String,
    /// Symbols the pattern's `on_match` produced (columns, relationship
    /// accessors, event handlers, …).
    pub symbols: Vec<GatedSymbol>,
    /// Refs the pattern produced (dispatch-call / method-call / hash-key
    /// access sites) so cross-file references reach the re-fired symbols.
    pub refs: Vec<GatedRef>,
    /// Warnings the pattern gave; shown while the gate holds
    /// (`FileAnalysis::plugin_findings`).
    pub diagnostics: Vec<PluginDiagnostic>,
    /// The match, for the plugin's checks that are on this pattern; asked
    /// about while the gate holds.
    pub check_sites: Vec<CheckSite>,
}

/// A plugin's class triggers, asked cross-file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerGate {
    /// Any of these holding cross-file re-fires the emission — trigger
    /// semantics are OR across a plugin's triggers, and only the ones that
    /// ask about a class can newly-fire cross-file (`UsesModule` / `Always`
    /// are settled locally at build).
    pub tests: Vec<AncestorTest>,
    /// The match's receiver expression, where the pattern names one
    /// (`PatternSpec::receiver`). Its class is read when the gate is decided,
    /// with the index in hand, and the gate is asked of that class too.
    #[serde(default)]
    pub receiver: Option<Span>,
}

impl TriggerGate {
    /// What the trigger waits on, asked of `class`.
    pub fn question_of(&self, class: &str) -> Question {
        Question::Descends { class: class.to_string(), tests: self.tests.clone() }
    }
}

/// "The value at `at` isa `class`", read with the asker's index. An untyped
/// receiver holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiverIsa {
    pub at: Span,
    pub class: String,
}

/// How one [`GatedEmission`] was decided against an index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateVerdict {
    Held,
    Fires,
}

impl GateVerdict {
    pub fn fires(&self) -> bool {
        matches!(self, GateVerdict::Fires)
    }
}

/// What a reader's copy of a file is applied under: each gated emission's
/// verdict, and the class each receiver owner (`receiver_owners`) settles
/// to. `receivers` is `None` for a reader that reads no handler owner (a
/// type query): its copy leaves them unsettled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewVerdicts {
    pub gates: Vec<GateVerdict>,
    pub receivers: Option<Vec<Option<String>>>,
}

impl ViewVerdicts {
    /// Whether the copy differs from the file as built: a gate fires, or a
    /// receiver owner names a class.
    pub fn changes_anything(&self) -> bool {
        self.gates.iter().any(GateVerdict::fires) || self.receivers.iter().flatten().any(Option::is_some)
    }

    /// Whether a copy applied under `self` answers a reader asking under
    /// `asked`: the same gates, and, when the reader reads handler owners,
    /// the same settled owners. A copy with its owners settled differs
    /// from an unsettled one only in what an unsettled reader never reads,
    /// so it serves both.
    pub fn covers(&self, asked: &ViewVerdicts) -> bool {
        self.gates == asked.gates && asked.receivers.as_ref().is_none_or(|r| self.receivers.as_ref() == Some(r))
    }
}

impl HashKeyOwner {
    /// The handler owner inside a handler's input key, if this is one.
    pub fn owning_handler(&self) -> Option<&HandlerOwner> {
        match self {
            HashKeyOwner::Handler { owner, .. } => Some(owner),
            _ => None,
        }
    }

    pub(super) fn owning_handler_mut(&mut self) -> Option<&mut HandlerOwner> {
        match self {
            HashKeyOwner::Handler { owner, .. } => Some(owner),
            _ => None,
        }
    }
}

impl SymbolDetail {
    /// The sub of this file whose body the name runs, where a typeglob hands
    /// it one.
    pub fn installed_here(&self) -> Option<SymbolId> {
        match self {
            SymbolDetail::Sub { installs: Some(installs), .. } => match **installs {
                Installs::Here(sub) => Some(sub),
                Installs::Member(_) => None,
            },
            _ => None,
        }
    }

    /// The handler owner this symbol carries: a handler's own, or that of
    /// a handler input key it defines.
    pub fn owning_handler(&self) -> Option<&HandlerOwner> {
        match self {
            SymbolDetail::Handler { owner, .. } => Some(owner),
            SymbolDetail::HashKeyDef { owner, .. } => owner.owning_handler(),
            _ => None,
        }
    }

    pub(super) fn owning_handler_mut(&mut self) -> Option<&mut HandlerOwner> {
        match self {
            SymbolDetail::Handler { owner, .. } => Some(owner),
            SymbolDetail::HashKeyDef { owner, .. } => owner.owning_handler_mut(),
            _ => None,
        }
    }
}

impl RefBinding {
    /// The handler owner this binding names: a dispatch's, or that of a
    /// handler input key it reads.
    pub fn owning_handler(&self) -> Option<&HandlerOwner> {
        match self {
            RefBinding::Handler { owner, .. } => Some(owner),
            RefBinding::HashKey { owner, .. } => owner.owning_handler(),
            _ => None,
        }
    }

    pub(super) fn owning_handler_mut(&mut self) -> Option<&mut HandlerOwner> {
        match self {
            RefBinding::Handler { owner, .. } => Some(owner),
            RefBinding::HashKey { owner, .. } => owner.owning_handler_mut(),
            _ => None,
        }
    }
}

/// Every receiver expression a handler owner among `symbols`, `refs` and
/// the gated emissions waits on, sorted and once each: what
/// `PluginFacts::receiver_owners` records.
pub fn receiver_owner_sites<'a>(
    symbols: impl IntoIterator<Item = &'a SymbolDetail>,
    refs: impl IntoIterator<Item = &'a Option<RefBinding>>,
    gated: &'a [GatedEmission],
) -> Vec<Span> {
    let gated_symbols = gated.iter().flat_map(|em| em.symbols.iter().map(|s| &s.detail));
    let gated_refs = gated.iter().flat_map(|em| em.refs.iter().map(|r| &r.binding));
    let mut out: Vec<Span> = symbols
        .into_iter()
        .chain(gated_symbols)
        .filter_map(|d| d.owning_handler()?.receiver_at())
        .chain(refs.into_iter().chain(gated_refs).filter_map(|b| b.as_ref()?.owning_handler()?.receiver_at()))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

impl FileAnalysis {
    /// Settle every receiver owner in this file's symbols and refs to the
    /// class `receivers` gives its expression (aligned with
    /// `PluginFacts::receiver_owners`). Overwrites, so applying a later
    /// answer to a copy that holds an earlier one is exact.
    pub(super) fn settle_receiver_owners(&mut self, receivers: &[Option<String>]) {
        if self.plugin.receiver_owners.is_empty() {
            return;
        }
        let sites = &self.plugin.receiver_owners;
        let class_of = |at: Span| {
            let i = sites.iter().position(|s| *s == at)?;
            receivers.get(i).cloned().flatten()
        };
        self.symbols.edit_each(|sym| {
            if let Some(owner) = sym.detail.owning_handler_mut() {
                owner.settle(&class_of);
            }
        });
        for mut r in self.refs.every_mut() {
            if let Some(owner) = r.binding().as_mut().and_then(RefBinding::owning_handler_mut) {
                owner.settle(&class_of);
            }
        }
    }
}

/// One symbol inside a [`GatedEmission`] — the file-analysis-native
/// projection of a symbol-emitting `EmitAction` (`Method` / `HashKeyDef` /
/// `Handler` / `Symbol`). The `SymbolId` is minted at apply time (it must
/// equal the symbol's positional index — `FileAnalysis::symbol` indexes by
/// it), so it is deliberately absent here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatedSymbol {
    pub name: String,
    pub kind: SymKind,
    pub span: Span,
    pub selection_span: Span,
    pub detail: SymbolDetail,
    /// Presentation policy carried from the emitting action, stamped
    /// onto the minted `Symbol` at apply time.
    #[serde(default)]
    pub presentation: Presentation,
    /// When its site installs it (`SymbolTable::settle_declarations`).
    #[serde(default)]
    pub installed: SymbolFlags,
    /// The node it is on (`EmitAction::Method.owner`); when `None` the
    /// symbol is keyed under the emission's match-site package.
    pub home: Option<String>,
    /// What a call answers → a `Symbol(sid) → Code` Plugin-priority bag
    /// witness pushed at apply (plus a `Member{package,name}` mirror for
    /// class-scoped methods, so cross-file return-type queries reach it).
    pub return_type: Option<crate::model::witnesses::Code>,
}

/// One ref inside a [`GatedEmission`]. Scope is resolved at apply from the
/// emission's `scope_point`; `binding` carries the plugin-declared owner —
/// its linked symbol is left for the enrichment re-index to fill
/// (HashKeyAccess → HashKeyDef) the same way build does.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatedRef {
    pub kind: RefKind,
    pub span: Span,
    pub target_name: String,
    pub access: AccessKind,
    #[serde(default)]
    pub binding: Option<RefBinding>,
    /// A plugin method-call ref's declared class: the call is looked up on
    /// it, as the build's fold does for a ref it applies directly.
    #[serde(default)]
    pub declared_class: Option<String>,
}

/// What a set of [`GatedEmission`]s adds to a file, minted file-native
/// (`FileAnalysis::gated_candidates`). Not stored: a view applies it, a
/// producer feed indexes it.
#[derive(Debug, Default)]
pub struct GatedMint {
    pub symbols: Vec<Symbol>,
    pub refs: Vec<Ref>,
    pub witnesses: Vec<crate::model::witnesses::Witness>,
}

/// A confirmed dispatch — a gated candidate whose receiver isa-resolved at
/// query time. The projection `refs_to` / goto-def consume to match a
/// `Handler` target `(owner, name)` at `span`.
#[derive(Debug, Clone)]
pub struct AppliedDispatch {
    pub name: String,
    pub span: Span,
    pub owner: HandlerOwner,
    pub qualifier: Option<String>,
}

impl AppliedDispatch {
    pub fn key(&self) -> HandlerKey<'_> {
        HandlerKey { owner: &self.owner, name: &self.name, qualifier: self.qualifier.as_deref() }
    }
}

/// A dispatch candidate whose receiver couldn't be typed — a typing gap the
/// opt-in diagnostic surfaces. Never `DoesNotApply` (that's a settled
/// negative).
#[derive(Debug, Clone)]
pub struct UntypedDispatch {
    pub call_span: Span,
    pub dispatcher: String,
    pub gate: String,
}

/// The dereference form at a `DerefSite` — what the receiver is being used
/// as, which decides both the diagnostic wording and (for D6) the rep the
/// access demands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DerefForm {
    /// `$x->method(...)` — carries the method name.
    Method(String),
    /// `$x->{key}` hash dereference.
    HashKey,
    /// `$x->[i]` array dereference.
    ArrayIndex,
    /// `$x->(...)` code-ref call.
    Call,
}

impl DerefForm {
    /// The container rep this form requires of its receiver, if any. A method
    /// call requires nothing structural (any object/value can receive one).
    pub fn demands_rep(&self) -> Option<crate::model::witnesses::RefRep> {
        use crate::model::witnesses::RefRep;
        match self {
            DerefForm::HashKey => Some(RefRep::Hash),
            DerefForm::ArrayIndex => Some(RefRep::Array),
            DerefForm::Call => Some(RefRep::Code),
            DerefForm::Method(_) => None,
        }
    }

    /// Whether the form dies on an undef receiver whatever the lexical
    /// hints say. Every receiver here is a variable or a part of one, and
    /// an element access through one autovivifies it (`my $x; $x->{a}`
    /// leaves `$x = {}`) unless `no autovivification` says otherwise; a
    /// call has nothing to call.
    pub fn dies_on_undef(&self) -> bool {
        match self {
            DerefForm::HashKey | DerefForm::ArrayIndex => false,
            DerefForm::Call | DerefForm::Method(_) => true,
        }
    }

    /// Human phrase for diagnostics ("a hash deref", …).
    pub fn access_phrase(&self) -> &'static str {
        match self {
            DerefForm::HashKey => "a `->{...}` hash deref",
            DerefForm::ArrayIndex => "a `->[...]` array deref",
            DerefForm::Call => "a `->(...)` call",
            DerefForm::Method(_) => "a method call",
        }
    }
}

/// What the lints say of a deref: decided by the model on the site, so an
/// adapter renders it and reads no type
/// ([`super::FileAnalysis::deref_verdict`]).
#[derive(Debug, Clone, PartialEq)]
pub struct DerefVerdict {
    /// The receiver is, or may be, undef where that dies; `None` where it is
    /// defined, where nothing is known of it, or where undef is taken.
    pub undef: Option<UndefAtDeref>,
    /// What the use makes of the receiver's defined arms.
    pub takes: UseVerdict,
}

/// How a receiver comes to be undef at a deref that dies on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndefAtDeref {
    /// It is undef on every path here.
    Is,
    /// It is undef on some path here.
    MayBe,
    /// It was read where nothing proved a value present.
    Unproven(HopedRead),
}

/// What a deref makes of the receiver it reaches, arm by arm.
#[derive(Debug, Clone, PartialEq)]
pub enum UseVerdict {
    /// Every arm takes the use, or the value is open and nothing is claimed.
    Takes,
    /// These arms die on it; others go on.
    MayDie(Vec<InferredType>),
    /// Every arm dies on it: these are the arms.
    Dies(Vec<InferredType>),
    /// No value reaches the use: an earlier use or guard left none.
    NeverRuns,
}

/// The read that leaves a value only hoped for (`Hopefully<T>`): an index
/// the list may not reach, or a key the shape may lack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HopedRead {
    Index,
    Key,
}

/// A scalar-receiver dereference paired with the receiver's narrowed type
/// at the use point — see `FileAnalysis::deref_receiver_sites`.
#[derive(Debug, Clone)]
pub struct DerefSite {
    /// The diagnostic range (the dereferencing ref's span).
    pub span: Span,
    /// Receiver spelling (`$x`).
    pub receiver: String,
    pub subject: Place,
    /// Where the deref reads its receiver.
    pub point: crate::model::witnesses::ReadPoint,
    /// Receiver type at the use point, with narrowing applied: its top
    /// (`Reads::Top`), all a verdict's decision reads. The model's alone: a
    /// reader above asks `FileAnalysis::deref_verdict`.
    pub(in crate::model) receiver_ty: InferredType,
    pub form: DerefForm,
    /// An undef receiver dies here (D1/D2 fire) rather than vivifying.
    pub dies_on_undef: bool,
}

/// A builder-recorded deref receiver for the forms that carry no typed
/// ref of their own (`$x->[i]`, `$x->()`, `$x->{a}{k}`) — the analog of
/// the method-call and hash-deref refs `deref_receiver_sites` reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArrowDerefSite {
    /// The receiver as written: a variable's canonical name, or a part of
    /// one's spelling, for the rendered message.
    pub receiver: String,
    /// The receiver's place: the variable's binding, or a part of it.
    pub place: Box<Place>,
    pub span: Span,
    pub form: DerefForm,
    /// An undef receiver dies here rather than vivifying, decided where
    /// the hints in force are known.
    #[serde(default)]
    pub dies_on_undef: bool,
    /// As `Ref::evaluated_before`.
    #[serde(default)]
    pub evaluated_before: Option<Box<Span>>,
}

impl ArrowDerefSite {
    /// As `Ref::read_point`.
    pub fn read_point(&self) -> crate::model::witnesses::ReadPoint {
        crate::model::witnesses::ReadPoint { at: self.span.start, skips: self.evaluated_before.as_deref().copied() }
    }
}

/// What a recorded guard tests about its subject — the build-time
/// recognition (`builder/narrowing.rs`) projected to a query-time fact so
/// the redundant/contradictory-guard diagnostics (D3/D4) can compare it
/// against the subject's prior type without re-walking the tree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum GuardPredicate {
    /// `isa`/`DOES`/`ref…eq` proving a concrete type.
    IsType(crate::model::witnesses::BagType, ClassTest),
    /// `defined`/`blessed` — asserts the subject is not undef.
    Defined,
}

/// Which objects a guard naming a class passes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ClassTest {
    /// `isa`/`DOES`: those of the class or of one below it.
    InstanceOf,
    /// `ref…eq`/`blessed…eq`: those blessed into the class itself.
    Exactly,
}

/// A guard condition recorded at build time for the redundancy diagnostics
/// (D3/D4). The narrowing engine already recognizes these; this captures
/// the subject + predicate + the point where the guard reads the subject.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuardSite {
    pub subject: Place,
    /// The subject as written, for the rendered message.
    pub spelling: String,
    pub scope: ScopeId,
    pub predicate: GuardPredicate,
    /// Whether the predicate holds where the guard EXPRESSION is true (`!`
    /// flips it) — lets D3/D4 resolve always-true vs always-false.
    pub asserts_when_true: bool,
    /// Diagnostic range: the guard literal (the predicate plus the `!`s
    /// applied directly to it), not the whole condition around it.
    pub span: Span,
    /// Where the guard reads its subject: before what it proves holds.
    #[serde(with = "PointDef")]
    pub read_at: Point,
    /// For a guard on a statement (`STMT if G`, `G or STMT`), what the
    /// statement runs: the call it makes (the value an assignment stores),
    /// else the statement. The guard decides the rest of the block only where
    /// that does not come back, which the effect lane says at query time.
    /// `None` for a block's own guard.
    #[serde(default)]
    pub exit: Option<Span>,
}

/// A D3/D4 verdict on a recorded guard, ready for `symbols.rs` to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardVerdict {
    /// The condition is always true given the subject's prior type (D3).
    AlwaysTrue,
    /// The condition is always false (D4).
    AlwaysFalse,
}

/// A class test naming a class nothing declares, and the declared classes
/// whose names are nearly it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MisspelledClass {
    /// The class name in the test.
    pub span: Span,
    pub name: String,
    pub near: Vec<String>,
}

/// A resolved redundant/contradictory-guard finding — the **neutral** facts
/// the render layer turns into a message, never the English itself. The model
/// is the driver-neutral IR (`language_driver.rs`): every language's D3/D4
/// diagnostics read the same verdict, and the user-facing phrasing ("this
/// guard is redundant" vs a language's own wording) is a render-time concern
/// that belongs at the edge, not baked into the analysis.
#[derive(Debug, Clone)]
pub struct GuardRedundancy {
    pub span: Span,
    pub verdict: GuardVerdict,
    /// Subject's source spelling (`$x`), for the rendered message.
    pub subject: String,
    /// The predicate the guard tested — the renderer names the concrete type
    /// (`IsType`) or definedness (`Defined`) as the message needs.
    pub predicate: GuardPredicate,
    /// Whether the subject's prior type satisfies `predicate`. Under a
    /// negation (`!defined $x`) this is the opposite of the verdict, so the
    /// message states the subject's fact from this and the guard's from
    /// `verdict`.
    pub satisfied: bool,
}

/// A read of a hash key that the base's CLOSED structural shape does not
/// define — the unknown-hash-key finding, in neutral facts for the render
/// layer. Produced by `FileAnalysis::closed_shape_key_typos` (variable base)
/// and `projected_key_typos` (expression base).
#[derive(Debug, Clone)]
pub struct KeyTypoSite {
    /// Diagnostic range (the keyed read).
    pub span: Span,
    /// The key as spelled at the read site.
    pub key: String,
    /// Every key the closed shape defines, untruncated — eliding long lists
    /// is the renderer's call.
    pub known_keys: Vec<String>,
    /// The base's source spelling (`$config`, `%config`) when the base is a
    /// variable; `None` for the expression-base spelling (`cfg()->{k}`).
    pub spelling: Option<String>,
}


impl FileAnalysis {
    /// Every class this file's entities are reachable from, deduped
    /// (see [`bridge_classes`]), the owners its gated emissions' handlers
    /// would have included as candidates.
    pub fn bridge_classes(&self) -> Vec<String> {
        let gated = self.gated_candidates();
        let mut out: Vec<String> = bridge_classes(self.symbols.every(), &self.plugin.namespaces)
            .chain(bridge_classes(gated.symbols.iter(), &[]))
            .map(|c| c.into_owned())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The entities this file makes visible from `class`, each once
    /// (see [`for_each_entity_bridged_to`]).
    pub fn for_each_entity_bridged_to<'a>(
        &'a self,
        class: &str,
        visit: impl FnMut(&'a Symbol) -> std::ops::ControlFlow<()>,
    ) -> std::ops::ControlFlow<()> {
        for_each_entity_bridged_to(&self.symbols, &self.plugin.namespaces, class, visit)
    }

    /// Does any plugin namespace in this file bridge to `class`? Reads only
    /// the namespaces, which a stripped copy keeps.
    pub fn namespaces_bridge_to(&self, class: &str) -> bool {
        self.plugin.namespaces.iter().any(|ns| ns.bridges.iter().any(|b| b.node() == class))
    }

    /// Does a namespace of this file, which is there once the file is loaded,
    /// bridge a Sub/Method named `name` onto `class`? One that lives on a
    /// rail itself (`housing_node`) needs no loading.
    pub fn bridges_callable(&self, class: &str, name: &str) -> bool {
        self.plugin
            .namespaces
            .iter()
            .filter(|ns| ns.bridges.iter().any(|b| b.node() == class))
            .flat_map(|ns| &ns.entities)
            .filter_map(|id| self.symbols.get(id.0 as usize))
            .any(|s| matches!(s.kind, SymKind::Sub | SymKind::Method) && s.name == name)
    }
}
