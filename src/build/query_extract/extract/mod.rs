//! The generic extraction driver: capture events, the wrapper-chain
//! peel, and `extract()` — knows no language specifics.
//!
//! `extract()` owns the event order, the scope stack and the routing; what
//! each capture family DOES lives in its own file (`Family`). A family
//! handler sees one event at a time through the shared `ExtractState`.
//! `docs/adr/capture-vocabulary.md`.

use super::*;
use crate::model::file_analysis::{Scope, ScopeId, ScopeKind};
use std::collections::HashMap;
use std::rc::Rc;

mod commands;
mod defs;
mod docs;
mod flow;
mod imports;
mod links;
mod members;
mod narrowing;
mod refs;
mod scopes;

/// One capture, as a fact on the node it tags: the node's site, its span,
/// and what the match said there.
struct Event<'s> {
    /// The head of the tagged node's same-range chain: every capture on a
    /// range is on one site.
    site: crate::cst::NodeId,
    start: Point,
    end: Point,
    cap: Capture,
    /// Borrowed from the source where the source writes it: captures nest (every
    /// entry of a literal tags the literal), so a copy each is quadratic.
    text: std::borrow::Cow<'s, str>,
    /// Query match id — name captures join their parent def through it.
    match_id: usize,
    /// What flattening read off the live node that the text cannot carry.
    payload: Option<Box<Payload>>,
}

enum Payload {
    /// A `@nested.target`'s declarator chain, peeled: its deref stack,
    /// on the def it mints.
    Deref(Vec<crate::model::file_analysis::DerefStep>),
    /// A `@member.recv`'s invocant: a written name, or an expression.
    Recv(crate::model::conventions::Invocant),
    /// A spelled reference's qualifier: the scopes the `spelled` walk
    /// passed on the way to its token (`a::b` for `a::b::f`).
    Qualifier(String),
    /// A `@ctl.gate`'s statement: the node the `gate` walk ends at.
    Runs(crate::cst::NodeId),
    /// The name an anchored def is declared under, as its pattern's
    /// `#set! def.name` writes it.
    Named(String),
    /// An `@import.file`'s path, as far as the source fixes it.
    Spelled(crate::model::file_analysis::StringPattern),
    /// The kinds of value a `@narrow.kind` test holds of.
    Kinds(crate::solver::graph::KindTest),
}

/// A capture before it is placed: the live node it tags, and the event.
type Flattened<'t> = (tree_sitter::Node<'t>, Event<'t>);

impl<'s> Event<'s> {
    fn at(node: tree_sitter::Node<'s>, cap: Capture, text: impl Into<std::borrow::Cow<'s, str>>, match_id: usize) -> Flattened<'s> {
        let event = Event {
            site: crate::cst::NodeId::default(),
            start: node.start_position(),
            end: node.end_position(),
            cap,
            text: text.into(),
            match_id,
            payload: None,
        };
        (node, event)
    }

    fn span(&self) -> Span {
        Span { start: self.start, end: self.end }
    }
}

/// Attach `payload` to a flattened capture.
fn with(f: Flattened<'_>, payload: Payload) -> Flattened<'_> {
    let (node, mut e) = f;
    e.payload = Some(Box::new(payload));
    (node, e)
}

/// The captures as facts on the syntax tree. Each sits on its node's
/// site, so the captures of a node are its facts, those inside it are its
/// subtree's id interval, and those holding it are up its `parent` chain.
/// The one list beside the tree is match → captures: a match spans nodes.
/// A handler asks "the `@x` of my match" or "what else is tagged on this
/// node" instead of keeping a join table of its own.
struct Adorned<'a, 't> {
    tree: &'a crate::cst::Structure<'t>,
    tags: crate::cst::NodeFacts<Event<'t>>,
    /// Tag positions grouped by match id (`match_start[m]..match_start[m+1]`
    /// in `by_match`), each group in walk order.
    by_match: Vec<u32>,
    match_start: Vec<u32>,
}

impl<'a, 't> Adorned<'a, 't> {
    fn new(tree: &'a crate::cst::Structure<'t>, tags: crate::cst::NodeFacts<Event<'t>>, match_count: usize) -> Self {
        let events = tags.all();
        let mut match_start = vec![0u32; match_count + 2];
        for e in events {
            match_start[e.match_id + 1] += 1;
        }
        for m in 1..match_start.len() {
            match_start[m] += match_start[m - 1];
        }
        let mut fill = match_start.clone();
        let mut by_match = vec![0u32; events.len()];
        for (ix, e) in events.iter().enumerate() {
            by_match[fill[e.match_id] as usize] = ix as u32;
            fill[e.match_id] += 1;
        }
        Adorned { tree, tags, by_match, match_start }
    }

    /// Every capture, in walk order: sites in preorder.
    fn events(&self) -> &[Event<'t>] {
        self.tags.all()
    }

    /// The indices of every capture of match `mid`, in walk order.
    fn of_match_ixs(&self, mid: usize) -> impl Iterator<Item = usize> + '_ {
        let (lo, hi) = (self.match_start[mid] as usize, self.match_start[mid + 1] as usize);
        self.by_match[lo..hi].iter().map(|&ix| ix as usize)
    }

    /// Every capture of match `mid`, in walk order.
    fn of_match(&self, mid: usize) -> impl Iterator<Item = &Event<'t>> + '_ {
        self.of_match_ixs(mid).map(|ix| &self.events()[ix])
    }

    /// Match `mid`'s `cap` capture: the first, where a quantified capture
    /// repeats.
    fn in_match(&self, mid: usize, cap: Capture) -> Option<&Event<'t>> {
        self.in_match_ix(mid, cap).map(|ix| &self.events()[ix])
    }

    /// Match `mid`'s declared type and the extent its capture states.
    fn annot_in_match(&self, mid: usize) -> Option<(&Event<'t>, crate::model::witnesses::Extent, Collects)> {
        self.of_match_ixs(mid).find_map(|ix| match self.events()[ix].cap {
            Capture::TypeAnnot(extent, collects) => Some((&self.events()[ix], extent, collects)),
            _ => None,
        })
    }

    fn in_match_ix(&self, mid: usize, cap: Capture) -> Option<usize> {
        self.of_match_ixs(mid).find(|&ix| self.events()[ix].cap == cap)
    }

    /// Every match's captures, matches in id order.
    fn by_match(&self) -> impl Iterator<Item = &Event<'t>> + '_ {
        self.by_match.iter().map(|&ix| &self.events()[ix as usize])
    }

    /// The captures on `e`'s node (and every node sharing its range).
    fn on(&self, e: &Event) -> impl Iterator<Item = &Event<'t>> + '_ {
        self.on_ixs(e).map(|ix| &self.events()[ix])
    }

    fn on_ixs(&self, e: &Event) -> std::ops::Range<usize> {
        self.tags.on(e.site)
    }

    /// The indices of the captures holding `e`'s node: on it, and on each
    /// node above it.
    fn around(&self, e: &Event) -> impl Iterator<Item = usize> + '_ {
        let up = self.tree.node(e.site).enclosing_sites();
        self.on_ixs(e).chain(up.flat_map(|n| self.tags.on(n.id())))
    }

    /// The captures in `list`'s subtree that are its own: a list of the
    /// same tag nested in it (a call in an argument, a callback's
    /// parameters) holds its own items, so its subtree is skipped. An item
    /// whose own match states its list belongs to that list wherever it
    /// sits: a construction tagged a list on its own node (php's `new A(new
    /// B)`) is an item of the list around it, not of itself.
    fn list_items<'e>(&'e self, list: &'e Event) -> impl Iterator<Item = &'e Event<'t>> + 'e {
        let mut nested_end = 0;
        self.within(list).filter_map(move |ix| {
            let t = &self.events()[ix];
            if t.cap != list.cap {
                if let Some(own) = self.in_match(t.match_id, list.cap) {
                    return (own.site == list.site).then_some(t);
                }
            }
            if ix < nested_end {
                return None;
            }
            if t.cap == list.cap && t.site != list.site {
                nested_end = self.within(t).end;
                return None;
            }
            Some(t)
        })
    }

    /// The indices of the captures on `e`'s node and inside it, in
    /// preorder.
    fn within(&self, e: &Event) -> std::ops::Range<usize> {
        self.within_site(e.site)
    }

    /// As [`Self::within`], for a node.
    fn within_site(&self, site: crate::cst::NodeId) -> std::ops::Range<usize> {
        self.tags.positions(self.tree.node(site).subtree())
    }

    fn start_byte(&self, e: &Event) -> usize {
        self.tree.node(e.site).start_byte()
    }

    fn end_byte(&self, e: &Event) -> usize {
        self.tree.node(e.site).end_byte()
    }

    /// The receiver `e` tags, as its reference carries it.
    fn receiver(&self, e: &Event, invocant: crate::model::conventions::Invocant, expr: ExprId) -> SkelReceiver {
        SkelReceiver { span: e.span(), invocant, expr, bytes: self.start_byte(e)..self.end_byte(e) }
    }

    /// The width of `e`'s node, in bytes: of two nodes holding a third,
    /// the narrower is the inner.
    fn width(&self, e: &Event) -> usize {
        self.end_byte(e) - self.start_byte(e)
    }
}

/// What the walk minted on an event's node, for a later capture — of any
/// match — that names the same node to ask, instead of re-deriving it.
#[derive(Default)]
struct Minted {
    /// On every event of a def's name, set by the def before the walk is in
    /// it: a ref there is the declaration, not a use.
    declares: bool,
    /// As `declares`, for a def of a variable: a read there denotes that
    /// variable (what a write lands on, what a capture takes). On any other
    /// name it is the declaration, though a local of the def's own body may
    /// share it.
    names_variable: bool,
    /// The identity a class def filed itself under.
    class: Option<Box<str>>,
    /// A member read: what a place written here projects, so a write
    /// lands where the read looks.
    projects: Option<Box<MemberRead>>,
    /// On a def node: the `symbols` row it pushed, while that row is kept
    /// (`ExtractState::retain_symbols`).
    def_row: Option<usize>,
    /// On a def node: the event of the token that names it.
    def_name: Option<usize>,
    /// On a documentation comment, what it says; on the name token of the
    /// def it documents, the same.
    doc: Option<Rc<Doc>>,
    /// The name token of a def whose row is kept: a type reference on it
    /// is the declaration.
    names_symbol: bool,
    /// The name token of a kept `@def.assigned`: a read on it is the write.
    assigned: bool,
    /// The scope this event opened.
    opens: Option<ScopeId>,
    /// The `refs` row minted on this event.
    ref_row: Option<usize>,
    /// On a read's name token: the `var_reads` row it names.
    var_read: Option<usize>,
    /// On the first event of a node: the id the rows naming it share
    /// (`expr_on`).
    expr: Option<ExprId>,
    /// The name token of a `@def.assigned` that writes a variable an
    /// earlier def declares: a value flowing in replaces the one it held.
    reassigns: bool,
}

/// The id of `e`'s node, minted the first time a row names it.
fn expr_on(ad: &Adorned, minted: &mut [Minted], out: &mut SkeletonAnalysis, e: &Event) -> ExprId {
    let first = ad.on_ixs(e).start;
    *minted[first].expr.get_or_insert_with(|| out.mint_expr())
}

/// A member read (`@expr.member`): the receiver it reads through, the
/// member's name, and the token that names it.
struct MemberRead {
    receiver: Span,
    member: String,
    /// The event of the token that names the member.
    token: usize,
    /// Its `member_reads` row.
    row: usize,
    /// The namespaces the member may live in (`@space.*` on its token).
    spaces: crate::model::file_analysis::SpaceAsk,
}

/// Which family file handles a capture. Exhaustive, so a new `Capture`
/// variant does not compile until it has a home.
#[derive(Clone, Copy)]
enum Family {
    Scopes,
    Defs,
    Refs,
    Members,
    Flow,
    Narrowing,
    Commands,
    Docs,
    Imports,
    /// Read while flattening; a link never becomes an event.
    Links,
}

fn family(cap: Capture) -> Family {
    use Capture as C;
    match cap {
        C::Scope(_) | C::ClosureCapture(..) | C::Context(_) | C::Parent | C::ParentSuper | C::ParentMixin | C::ParentClass => Family::Scopes,
        C::Def { .. }
        | C::DefPair
        | C::DefGlobal
        | C::Qualifier
        | C::OolDef
        | C::NestedTarget
        | C::RetType
        | C::EndsNever
        | C::TypeNullable
        | C::SymAttr
        | C::SpecPrimary
        | C::NsInline
        | C::DocOf
        | C::DocParam(_)
        | C::DocVar
        | C::DocWritten
        | C::Alias(_)
        | C::MacroAlias(_)
        | C::Tmpl(_)
        | C::Mark(_)
        | C::Tag(_)
        | C::Space { .. } => Family::Defs,
        C::Ref(_) | C::RefSpelled | C::Asked(_) | C::AskedMethod => Family::Refs,
        C::Member(_) | C::MemberOp(_) | C::Arity(_) => Family::Members,
        C::Flow(FlowCap::Block) => Family::Narrowing,
        C::Flow(_)
        | C::Expr(_)
        | C::Obs(_)
        | C::Domain(_)
        | C::Shape(_)
        | C::Drill(_)
        | C::Edit(_)
        | C::TypeAnnot(..)
        | C::AnonAggMember
        | C::Receiver
        | C::NamedReceiver(_) => Family::Flow,
        C::Narrow(_) | C::Ctl(_) | C::Move(_) | C::Unevaluated | C::ParamRegion => {
            Family::Narrowing
        }
        C::Doc => Family::Docs,
        C::Cmd(_) => Family::Commands,
        C::Import(_) => Family::Imports,
        C::LinkFrom(_) | C::Link(_) | C::Deref(_) | C::DerefLeaf(_) => Family::Links,
    }
}

/// Everything the family handlers share: the output under construction,
/// the scope stack in force at the current event, and each family's
/// per-match joins.
struct ExtractState<'p, 't> {
    pack: &'p LangPack,
    /// The document says which parameters are the caller's own variables
    /// (`@arity.by_ref`).
    by_reference: bool,
    adorned: &'p Adorned<'p, 't>,
    out: SkeletonAnalysis,
    /// (end_byte, ScopeId) — real Scope rows are minted as we go so the
    /// resulting FileAnalysis carries a genuine lexical tree.
    scope_stack: Vec<(usize, ScopeId)>,
    /// (registered_at_depth, kind, value) — a context set inside a scope
    /// pops with it (Python class blocks); one set at file depth is sticky
    /// (Perl's flat `package Foo;`).
    context_stack: Vec<(usize, ContextKind, String)>,
    /// Per event, what the walk minted on it so far.
    minted: Vec<Minted>,
    /// The innermost scope and sticky context at the current event.
    cur_scope: ScopeId,
    package: Option<String>,
    scopes: scopes::State,
    flow: flow::State,
    narrowing: narrowing::State,
    /// Each declared return, with the `symbols` row it is of.
    returns: Vec<(usize, Declared, Point)>,
    /// What the documentation of a callable or a class says, by the scope it
    /// opens.
    docs: HashMap<ScopeId, Rc<Doc>>,
    /// The members comments declare, until every written one is in.
    documented: Vec<docs::Documented>,
    /// What comments say of the classes above the ones they document.
    #[cfg(any(test, feature = "php"))]
    above: Vec<docs::Above>,
    /// The classes whose documentation declares type parameters, by body.
    #[cfg(any(test, feature = "php"))]
    generic: HashMap<ScopeId, String>,
    /// Each documented constructor, by its `symbols` row.
    #[cfg(any(test, feature = "php"))]
    constructors: Vec<(usize, Rc<Doc>)>,
    /// Each callable whose documentation, written there, says what it passes
    /// to a callback, by its `symbols` row.
    #[cfg(any(test, feature = "php"))]
    hands_on: Vec<(usize, Rc<Doc>, Span)>,
    commands: commands::State,
    /// The module the file IS, when its language names it by path and the
    /// driver had one: its dotted name is the section every declaration
    /// without a namespace of its own joins.
    file_module: Option<&'p FileModule>,
}

pub use crate::model::file_analysis::FileModule;

impl ExtractState<'_, '_> {
    /// The section of the namespace lane in force at `at`, as written so
    /// far. Every section that holds `at` is in by then — a section opens
    /// at or before the code it covers, and a statement form is cut short
    /// only where its successor starts.
    fn namespace_at(&self, at: Point) -> Option<&str> {
        self.out.namespace_ranges.at(at)
            .map(|r| r.namespace.as_str())
            .filter(|ns| !ns.is_empty())
    }

    /// The scope a class member declared at the current event belongs to:
    /// the innermost scope that is not a callable's body.
    fn member_scope(&self) -> ScopeId {
        self.scope_stack
            .iter()
            .rev()
            .map(|&(_, id)| id)
            .find(|id| !matches!(self.out.scopes[id.0 as usize].kind, ScopeKind::Sub { .. }))
            .unwrap_or(self.cur_scope)
    }

    /// The identity a class named `leaf`, declared in `from` at `at`, is
    /// filed under. Under a use-map it is the leaf joined to its home
    /// (`scopes::home_of`) — the class it is written in, else the
    /// namespace in force — so every spelling of the class resolves to the
    /// key it is filed under. Otherwise the spelling is the identity.
    /// The scope a def at the current event binds in: the innermost one,
    /// or for a def written in a header (a parameter), the def scope the
    /// header belongs to.
    /// The class a def minted on `e`'s node names, as its def filed it.
    fn class_on(&self, e: &Event) -> Option<&str> {
        self.adorned.on_ixs(e).find_map(|ix| self.minted[ix].class.as_deref())
    }

    /// Drop the `symbols` rows `keep` marks false, keeping each def node's
    /// link to its row.
    fn retain_symbols(&mut self, keep: &[bool]) {
        let mut kept = 0;
        let moved: Vec<Option<usize>> = keep
            .iter()
            .map(|&k| {
                k.then(|| {
                    kept += 1;
                    kept - 1
                })
            })
            .collect();
        for m in &mut self.minted {
            m.def_row = m.def_row.and_then(|row| moved[row]);
        }
        let mut it = keep.iter();
        self.out.symbols.retain(|_| *it.next().unwrap());
    }

    /// The documentation in force at the current event: the innermost
    /// documented callable's or class's around it.
    fn doc_around(&self) -> Option<&Rc<Doc>> {
        self.scope_stack.iter().rev().find_map(|(_, id)| self.docs.get(id))
    }

    fn bind_scope(&self) -> ScopeId {
        self.scopes.headed.get(&self.cur_scope).copied().unwrap_or(self.cur_scope)
    }

    /// The scope a def of `kind`, declared at the current event, binds in. A data member belongs to its class body even
    /// where it is written inside a callable (php's constructor-promoted
    /// property).
    fn def_scope(&self, kind: DefCap) -> ScopeId {
        match kind {
            DefCap::Field | DefCap::Slot => self.member_scope(),
            DefCap::Sub
            | DefCap::Method
            | DefCap::Anon
            | DefCap::Class
            | DefCap::Package
            | DefCap::Var
            | DefCap::Local
            | DefCap::Input
            | DefCap::Assigned
            | DefCap::Passed
            | DefCap::Constant
            | DefCap::Enumerator
            | DefCap::Label
            | DefCap::Macro
            | DefCap::Reexport
            | DefCap::Union
            | DefCap::UnionField => self.bind_scope(),
        }
    }

    fn class_identity(&self, leaf: &str, from: ScopeId, at: Point) -> String {
        match self.pack.names.use_map_sep() {
            Some(sep) => crate::model::conventions::join_qualified(scopes::home_of(self, from, at).unwrap_or(""), leaf, sep),
            None => leaf.to_string(),
        }
    }
}

/// A written type's site: every class spelling resolves through the rows
/// that reach it and the namespace in force there. Read once every row, section and class
/// is in.
struct TypeSite<'a> {
    out: &'a SkeletonAnalysis,
    names: &'a crate::model::file_analysis::NameSpellings,
    at: Point,
    /// The class an object of which decides what its type parameters are.
    #[cfg(any(test, feature = "php"))]
    on: Option<&'a str>,
    /// The callable whose declaration writes it.
    #[cfg(any(test, feature = "php"))]
    of: Option<&'a Callable<'a>>,
}

/// A callable, as its own documentation names its parameters.
#[cfg(any(test, feature = "php"))]
struct Callable<'a> {
    doc: &'a Doc,
    /// The type parameters a call of it decides.
    picks: &'a [String],
    params: &'a [SkelParam],
    pack: &'a LangPack,
    /// The type parameters being picked: one is read off a callback's return
    /// once, and what that callback is passed is read without it.
    picking: &'a [String],
}

impl WrittenAt for TypeSite<'_> {
    fn resolve(&self, t: StatedType) -> StatedType {
        let out = self.out;
        match crate::model::file_analysis::UseMap::at(&out.use_rows, &out.namespace_ranges, &out.scopes, self.names, self.at, &out.symbols) {
            Some(map) => t.map_class_names(&mut |c| map.resolve(c).identity(map.sep)),
            None => t,
        }
    }

    #[cfg(any(test, feature = "php"))]
    fn relative(&self, rel: RelativeClass, home: &str) -> Option<String> {
        self.out.relative_class(rel, home)
    }

    #[cfg(any(test, feature = "php"))]
    fn picks(&self, name: &str) -> Vec<crate::model::witnesses::ReturnExpr> {
        let mut out = Vec::new();
        let Some(of) = self.of.filter(|of| of.picks.iter().any(|t| t == name)) else {
            out.extend(self.of_the_object(name));
            return out;
        };
        let picking = Picking { site: self, of, name };
        for (param, ty) in &of.doc.params {
            if let Some(given) = self.given(param) {
                ty.picks(name, given, &picking, &mut out);
            }
        }
        out
    }

    #[cfg(any(test, feature = "php"))]
    fn on_an_object(&self) -> bool {
        self.on.is_some()
    }

    #[cfg(any(test, feature = "php"))]
    fn given(&self, name: &str) -> Option<crate::model::witnesses::ReturnExpr> {
        let of = self.of?;
        super::skeleton::given(of.params, &(of.pack.shape_name)(name))
    }
}

/// A callable's type parameter `name`, being picked at `site`.
#[cfg(any(test, feature = "php"))]
struct Picking<'a> {
    site: &'a TypeSite<'a>,
    of: &'a Callable<'a>,
    name: &'a str,
}

#[cfg(any(test, feature = "php"))]
impl super::written::PickedAt for Picking<'_> {
    fn class(&self, named: &WrittenType) -> Option<String> {
        let read = Written::of(named.clone(), || self.site.on.map(str::to_string)).returned(self.site, self.of.pack)?;
        match read {
            StatedReturn::Type(t) | StatedReturn::Receiver(t) | StatedReturn::Called(t) => t.bare_class().map(str::to_string),
            _ => None,
        }
    }

    fn handed(&self, takes: &[WrittenType]) -> Option<Vec<crate::model::witnesses::ReturnExpr>> {
        let Callable { doc, picks, params, pack, picking } = *self.of;
        if picking.iter().any(|p| p == self.name) {
            return None;
        }
        let picking: Vec<String> = picking.iter().cloned().chain([self.name.to_string()]).collect();
        let of = Callable { doc, picks, params, pack, picking: &picking };
        let site = TypeSite { of: Some(&of), ..*self.site };
        let home = self.site.on;
        let read = |t: &WrittenType| Written::of(t.clone(), || home.map(str::to_string)).returned(&site, pack);
        Some(takes.iter().map(|t| read(t).unwrap_or_else(|| StatedReturn::Type(StatedType::unknown())).of_the_call()).collect())
    }
}

#[cfg(any(test, feature = "php"))]
impl TypeSite<'_> {
    /// What the object asked is given for its class's type parameter `name`.
    fn of_the_object(&self, name: &str) -> Option<crate::model::witnesses::ReturnExpr> {
        use crate::model::witnesses::{ParametricOp, ReturnExpr};
        let class = self.on?;
        let index = self.out.params_of(class)?.iter().position(|p| p == name)? as u32;
        let of = Box::new(ReturnExpr::As { class: class.to_string(), of: Box::new(ReturnExpr::Receiver) });
        Some(ReturnExpr::Operator(ParametricOp::ParamOf { index, of }))
    }
}

/// A written type and, where a word in it needs one, the class body it is
/// written in, which only the walk knows.
#[derive(Clone)]
struct Written {
    ty: WrittenType,
    home: Option<String>,
}

/// What a declaration states of the one thing it declares, in the code
/// (`under`, which the language holds it to) and in its documentation.
#[derive(Clone, Default)]
struct Declared {
    under: Option<Written>,
    says: Option<Written>,
    /// The documentation `says` is in.
    #[cfg(any(test, feature = "php"))]
    doc: Option<Rc<Doc>>,
}

impl Declared {
    /// What the callable `row`, declaring it at `at`, returns.
    fn returned(self, out: &SkeletonAnalysis, pack: &LangPack, row: usize, at: Point) -> Option<StatedReturn> {
        #[cfg(any(test, feature = "php"))]
        let of = self.doc.as_deref().map(|doc| Callable {
            doc,
            picks: &doc.templates,
            params: out.symbols[row].params.as_deref().unwrap_or_default(),
            pack,
            picking: &[],
        });
        #[cfg(not(any(test, feature = "php")))]
        let _ = row;
        let site = TypeSite {
            out,
            names: &pack.names,
            at,
            #[cfg(any(test, feature = "php"))]
            on: out.symbols[row].package.as_deref(),
            #[cfg(any(test, feature = "php"))]
            of: of.as_ref(),
        };
        let read = |w: Option<Written>| w?.returned(&site, pack);
        StatedReturn::refined(read(self.says), read(self.under))
    }
}

#[cfg(any(test, feature = "php"))]
impl Declared {
    /// What a member of `class` declaring it holds, where the object it is
    /// read on decides that.
    fn on_the_object(&self, out: &SkeletonAnalysis, pack: &LangPack, class: &str, at: Point) -> Option<crate::model::witnesses::ReturnExpr> {
        let site = TypeSite { out, names: &pack.names, at, on: Some(class), of: None };
        let read = |w: &Option<Written>| w.clone()?.returned(&site, pack);
        let says = read(&self.says)?;
        let gives = StatedReturn::refined(Some(says), read(&self.under))?.of_the_call();
        gives.sees_as().then_some(gives)
    }
}

impl Written {
    /// The type `ty`, written where `home` is the class body.
    fn of(ty: WrittenType, home: impl FnOnce() -> Option<String>) -> Written {
        let home = ty.is_relative().then(home).flatten();
        Written { ty, home }
    }

    fn read(pack: &LangPack, text: &str, home: impl FnOnce() -> Option<String>) -> Option<Written> {
        Some(Written::of((pack.annot_type)(text)?, home))
    }

    /// What a callable declaring it at `site` returns.
    fn returned(self, site: &TypeSite, pack: &LangPack) -> Option<StatedReturn> {
        self.ty.at(self.home.as_deref(), site, &pack.lattice)
    }

    /// The value of a name declared with it at `at`.
    fn value(self, out: &SkeletonAnalysis, pack: &LangPack, at: Point) -> Option<StatedType> {
        let site = TypeSite {
            out,
            names: &pack.names,
            at,
            #[cfg(any(test, feature = "php"))]
            on: None,
            #[cfg(any(test, feature = "php"))]
            of: None,
        };
        self.returned(&site, pack)?.at_the_site(&pack.lattice)
    }
}

/// Run the document over `root`. Links and `@deref` marks are recorded
/// first, because a level inside a definition is matched after the
/// definition, so every link must be in before any capture reads them;
/// every other capture comes back with its match id.
#[allow(clippy::type_complexity)]
fn record_matches<'t>(
    compiled: &CompiledPack,
    syntax: &crate::cst::SyntaxForest<'t>,
    root: tree_sitter::Node<'t>,
    source: &[u8],
) -> (links::Links<'t>, Vec<(tree_sitter::Node<'t>, Capture, usize, usize)>) {
    let mut links = links::Links::default();
    let mut captured = Vec::new();
    let mut tags = super::vocab::Tags::default();
    let mut match_counter = 0usize;
    let cap_of = |c: &tree_sitter::QueryCapture| compiled.captures[c.index as usize];
    crate::build::query_run::each_match(&compiled.query, root, source, crate::build::query_run::From::Tree, |m| {
        if !crate::build::query_predicates::admits(&compiled.query, m, || syntax) {
            return;
        }
        match_counter += 1;
        tags.ask(match_counter, m, &compiled.tag_asks[m.pattern_index]);
        let from = m.captures().iter().find_map(|c| match cap_of(c) {
            Some(Capture::LinkFrom(walk)) => Some((walk, c.node)),
            _ => None,
        });
        for c in m.captures() {
            match cap_of(c) {
                None | Some(Capture::LinkFrom(_)) => {}
                Some(Capture::Link(rel)) => {
                    if let Some((walk, from)) = from {
                        links.record(walk, from, rel, c.node);
                    }
                }
                Some(Capture::Tag(tag)) => tags.say(c.node, tag),
                Some(Capture::Deref(level)) => links.mark_level(c.node, level),
                Some(Capture::DerefLeaf(def)) => links.mark_leaf(c.node, def),
                // A wildcard also matches the grammar's extras (a comment),
                // which are never code: no capture lands on one but the
                // `@doc` that names a comment for what it says.
                Some(cap) if c.node.is_extra() && cap != Capture::Doc => {}
                Some(cap) => captured.push((c.node, cap, match_counter, m.pattern_index)),
            }
        }
    });
    let refused = tags.refused();
    captured.retain(|(_, _, match_id, _)| !refused.contains(match_id));
    (links, captured)
}

/// The `deref` walk over a tree the extractor never saw (a macro body
/// reparsed on its own): the pack's document runs over the tree once, and
/// each declarator is peeled by the same walk extraction uses, so a field
/// reads the same however it was written.
pub struct DeclaratorPeel<'t>(links::Links<'t>);

impl<'t> DeclaratorPeel<'t> {
    pub fn of_tree(tree: &'t Tree, source: &[u8], pack: &LangPack) -> Self {
        match cached_query(&tree.language(), pack) {
            Ok(compiled) => {
                let syntax = crate::cst::SyntaxForest::new(tree.root_node());
                DeclaratorPeel(record_matches(compiled, &syntax, tree.root_node(), source).0)
            }
            Err(_) => DeclaratorPeel(links::Links::default()),
        }
    }

    /// The declarator's deref stack; empty when the chain reaches no leaf.
    pub fn stack(&self, declarator: tree_sitter::Node<'t>, source: &[u8]) -> Vec<crate::model::file_analysis::DerefStep> {
        self.0.peel_declarator(declarator, source).map(|p| p.stack).unwrap_or_default()
    }
}

/// `extract_in` for a file that is no module of its own.
#[cfg(test)]
pub fn extract(tree: &Tree, source: &[u8], pack: &LangPack) -> Result<SkeletonAnalysis, String> {
    extract_in(tree, source, pack, None)
}

/// Run the pack's document over a parsed file. `file_module` is the module
/// the file is, for a language that names modules by path; its classes
/// join that namespace.
pub fn extract_in(
    tree: &Tree,
    source: &[u8],
    pack: &LangPack,
    file_module: Option<&FileModule>,
) -> Result<SkeletonAnalysis, String> {
    let language = tree.language();
    let compiled = cached_query(&language, pack)?;

    let root = tree.root_node();
    let mut out = SkeletonAnalysis::for_pack(pack);
    out.source = String::from_utf8_lossy(source).into();
    out.unreadable = crate::cst::unreadable_spans(root);
    out.ignores = crate::build::ignore_comments::ignore_comments(root, source, pack.comments_source);
    out.scopes.push(Scope {
        id: ScopeId(0),
        parent: None,
        kind: ScopeKind::File,
        span: Span { start: root.start_position(), end: root.end_position() },
        package: None,
        owner: None,
        implicit_receiver: false,
        runs_on: None,
        closed: false,
        in_place: false,
        captures: Vec::new(),
        direct: false,
        hints: Vec::new(),
    });

    // ---- flatten matches into captures on the tree ----
    // The extractor reads the tree for every capture, so it is built
    // up front.
    let syntax = crate::cst::SyntaxForest::new(root);
    let (links, captured) = record_matches(compiled, &syntax, root, source);
    // A capture whose meaning needs its LIVE node (a declarator to peel, an
    // argument list to count) is read here, where the node is in hand;
    // everything else becomes an event carrying its text.
    let mut flat: Vec<Flattened<'_>> = Vec::new();
    let match_count = captured.last().map_or(0, |&(_, _, mid, _)| mid);
    let spelled: std::collections::HashSet<usize> =
        captured.iter().filter(|&&(_, cap, _, _)| cap == Capture::RefSpelled).map(|&(_, _, mid, _)| mid).collect();
    for (node, cap, match_id, pattern) in captured {
        match cap {
            Capture::Ref(_) if spelled.contains(&match_id) => {
                flat.push(refs::flatten_spelled(node, cap, &links, pack, source, match_id))
            }
            Capture::OolDef => defs::flatten_ool_def(node, &links, source, match_id, &mut flat),
            Capture::NestedTarget => defs::flatten_nested(node, &links, source, match_id, &mut flat),
            Capture::Member(cap @ (MemberCap::Recv | MemberCap::RecvName)) => {
                flat.push(members::flatten_recv(node, cap, source, match_id))
            }
            Capture::Qualifier => flat.push(Event::at(node, cap, links.qualifier_text(node, source), match_id)),
            Capture::Import(ImportCap::File) => {
                let path = crate::build::path_spelling::path_spelled(node, source, pack.paths_source);
                flat.push(with(Event::at(node, cap, "", match_id), Payload::Spelled(path)))
            }
            Capture::Ctl(CtlCap::Gate) => {
                let event = Event::at(node, cap, "", match_id);
                flat.push(match syntax.main().lift(links.gate_statement(node)) {
                    Some(statement) => with(event, Payload::Runs(statement.site().id())),
                    None => event,
                })
            }
            // A def the language writes for the code (python's generated
            // `__init__`) is named by its pattern, at the token that
            // writes it.
            Capture::Def { part: DefPart::Anchor, .. } => {
                let event = Event::at(node, cap, node.utf8_text(source).unwrap_or(""), match_id);
                flat.push(match setting(&compiled.query, pattern, SettingKey::DefName) {
                    Some(n) => with(event, Payload::Named(n.to_string())),
                    None => event,
                })
            }
            // The class is the pattern's word, not the node's.
            Capture::Expr(ExprCap::ReturnClass) => {
                let class = setting(&compiled.query, pattern, SettingKey::ReturnClass).unwrap_or_default().to_string();
                flat.push(Event::at(node, cap, class, match_id))
            }
            Capture::Narrow(NarrowCap::Kind | NarrowCap::Is) => {
                use crate::solver::graph::{KindTest, Kinds};
                let kinds = |key| setting(&compiled.query, pattern, key).map(|s| s.split_whitespace().filter_map(Kinds::named).collect::<Kinds>());
                let passes = kinds(SettingKey::NarrowPasses).unwrap_or(Kinds::all());
                let surely = kinds(SettingKey::NarrowSurely).unwrap_or(passes);
                flat.push(with(Event::at(node, cap, "", match_id), Payload::Kinds(KindTest { passes, surely, held: true })))
            }
            Capture::ParentClass => {
                let class = setting(&compiled.query, pattern, SettingKey::ParentClass).unwrap_or_default().to_string();
                flat.push(Event::at(node, cap, class, match_id))
            }
            _ => flat.push(Event::at(node, cap, node.utf8_text(source).unwrap_or(""), match_id)),
        }
    }
    // Each capture sits on its node's site, sites in preorder. Within a
    // site a `@scope` on the SAME node as a `@def` (a function_definition
    // carries its own body scope) must open AFTER the def is recorded, so
    // the symbol attributes to its ENCLOSING scope, not its own body —
    // hence scope ranks last. A header holds no def of its own node, and a
    // token can be the whole of one (`-> T`), so it opens first. A context
    // a token opens is in force for every other capture on it (a def the
    // class name writes is the class's), so it opens first too. Otherwise
    // captures keep their match order.
    let tie_rank = |e: &Event| match e.cap {
        Capture::Scope(ScopeCap::Header) | Capture::Context(_) => 0,
        Capture::Scope(_) => 2,
        _ => 1,
    };
    let tree = syntax.main();
    let mut placed: Vec<(crate::cst::NodeId, Event<'_>)> = flat
        .into_iter()
        .map(|(node, mut e)| {
            e.site = tree.lift(node).expect("a capture is a node of the parse it matched").site().id();
            (e.site, e)
        })
        .collect();
    placed.sort_by_key(|(site, e)| (site.index(), tie_rank(e)));
    let adorned = Adorned::new(tree, crate::cst::NodeFacts::new(tree.len(), placed), match_count);

    let mut st = ExtractState {
        pack,
        by_reference: compiled.captures.contains(&Some(Capture::Arity(ArityCap::ByRef))),
        adorned: &adorned,
        out,
        scope_stack: vec![(root.end_byte(), ScopeId(0))],
        context_stack: Vec::new(),
        minted: std::iter::repeat_with(Minted::default).take(adorned.events().len()).collect(),
        cur_scope: ScopeId(0),
        package: None,
        scopes: Default::default(),
        flow: Default::default(),
        narrowing: Default::default(),
        returns: Vec::new(),
        docs: HashMap::new(),
        documented: Vec::new(),
        #[cfg(any(test, feature = "php"))]
        above: Vec::new(),
        #[cfg(any(test, feature = "php"))]
        generic: HashMap::new(),
        #[cfg(any(test, feature = "php"))]
        constructors: Vec::new(),
        #[cfg(any(test, feature = "php"))]
        hands_on: Vec::new(),
        commands: Default::default(),
        file_module,
    };
    // A module named by its path is one section, the whole file.
    if let (Some(m), Some(sep)) = (file_module, pack.names.use_map_sep()) {
        let ns = m.identity(sep);
        let file = st.out.scopes[0].span;
        scopes::open_section(&mut st, &ns, file, crate::model::file_analysis::SectionKind::Statement);
    }

    // ---- one walk in document order: scope stack and sticky contexts;
    // everything else a handler needs, it looks up ----
    for (ix, e) in adorned.events().iter().enumerate() {
        let at = adorned.start_byte(e);
        while st.scope_stack.len() > 1 && st.scope_stack.last().is_some_and(|&(end, _)| at >= end) {
            st.scope_stack.pop();
            while st.context_stack.last().is_some_and(|&(d, ..)| d > st.scope_stack.len()) {
                st.context_stack.pop();
            }
        }
        st.cur_scope = st.scope_stack.last().unwrap().1;
        st.package = st.context_stack.last().map(|(.., p)| p.clone());
        match family(e.cap) {
            Family::Scopes => scopes::handle(&mut st, ix, e),
            Family::Defs => defs::handle(&mut st, ix, e),
            Family::Refs => refs::handle(&mut st, ix, e),
            // Read through the match (`@member.recv`, `@member.op`) or the
            // node (`@member.op.<which>`, `@arity.spread`) they tag.
            Family::Members => {}
            Family::Flow => flow::handle(&mut st, ix, e),
            Family::Narrowing => narrowing::handle(&mut st, e),
            Family::Commands => commands::handle(&mut st, e),
            Family::Docs => docs::handle(&mut st, ix, e),
            Family::Imports => imports::handle(&mut st, e),
            Family::Links => {}
        }
    }

    // ---- post-passes, in the order their rows and witnesses land ----
    defs::join_template_params(&mut st);
    flow::emit_shapes(&mut st);
    imports::finish(&mut st);
    imports::bind_reach(&mut st);
    // A parent may be written above the import that names it, so it
    // resolves once every row is in.
    scopes::resolve_parents(&mut st);
    docs::finish(&mut st);
    members::finish(&mut st);
    // A return type likewise, over the callable's parameters.
    defs::resolve_returns(&mut st);
    #[cfg(any(test, feature = "php"))]
    docs::construct(&mut st);
    #[cfg(any(test, feature = "php"))]
    docs::hand_on(&mut st);
    defs::dedup(&mut st);
    // Reads the deduped defs; the flow lane reads the writes it finds.
    defs::unify_assigned(&mut st);
    commands::finish(&mut st);
    defs::emit_type_aliases(&mut st);
    // Reads the symbol table after dedup and the command defs.
    flow::finish(&mut st);
    st.out.class_scopes = scopes::class_scope_rows(&st);
    members::closures(&mut st);
    // The narrowing cutoff reads the flow edges.
    narrowing::finish(&mut st);
    // Reads each ref's row, so no pass after it may.
    refs::drop_declarations(&mut st);
    dump_for_equivalence(source, &language, file_module, &st.out);
    Ok(st.out)
}

/// `PERL_LSP_SKEL_DUMP_DIR=<dir>`: write every extraction's
/// `SkeletonAnalysis` to `<dir>/<hash of input>`, so two builds of the
/// extractor diff over every source any test feeds it.
fn dump_for_equivalence(source: &[u8], language: &tree_sitter::Language, file_module: Option<&FileModule>, out: &SkeletonAnalysis) {
    use std::hash::{Hash, Hasher};
    static DIR: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let Some(dir) = DIR.get_or_init(|| crate::util::settings::Instrument::SkeletonDumpDir.path()) else {
        return;
    };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (source, language.name(), file_module.map(|m| (&m.segments, m.is_package))).hash(&mut h);
    let _ = std::fs::write(dir.join(format!("{:016x}", h.finish())), format!("{out:#?}"));
}

// The canonical template-spelling rule lives in the Model layer
// (`file_analysis.rs`) so the `ParametricType::Instance` peel shares it;
// re-exported here because the pack `shape_name`s are its Build-side home.
pub use crate::model::file_analysis::canonical_template_spelling;

/// The `TypeName(alias) → …` payload for an underlying type spelling, resolving
/// it through the pack's `annot_type`: a class-shaped leaf edges into the alias
/// graph (`Edge(TypeName(cn))`), a primitive is a leaf, an
/// unrecognized spelling (`unsigned short` — has a space) is `ClassName(text)`
/// so hover shows it verbatim. Shared by typedef, file-local `#define`, and
/// gathered-external `#define` alias emission.
pub(crate) fn type_alias_payload(
    underlying: &str,
    annot_type: fn(&str) -> Option<WrittenType>,
) -> crate::model::witnesses::WitnessPayload {
    use crate::model::witnesses::WitnessPayload;
    match annot_type(underlying).and_then(WrittenType::stated) {
        Some(t) => WitnessPayload::declared(t),
        None => StatedType::class(underlying).into(),
    }
}

/// Is `body` a bare TYPE spelling (a macro that aliases a type), rather than a
/// value/expression? Accepts identifier/keyword words possibly `::`-qualified
/// and space-separated (`U16`, `unsigned short`, `std::string`, `struct op`);
/// rejects numeric literals (`100`), operators, and punctuation (`1 << 3`,
/// `(x)`, `&y`). Cheap first-token gate: a type spelling never starts with a
/// digit or a symbol, and contains only word/`:`/space bytes.
pub(crate) fn looks_like_type_spelling(body: &str) -> bool {
    let b = body.trim();
    if b.is_empty() {
        return false;
    }
    if !b.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') {
        return false;
    }
    b.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':' || c == ' ')
}
