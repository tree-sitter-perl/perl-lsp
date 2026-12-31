//! The skeleton data model: symbol/ref rows and `SkeletonAnalysis`,
//! including its projection into `FileAnalysis`.

use crate::model::file_analysis::{SymbolFlags, SymbolTable};
use super::*;

/// The skeleton's symbol row. Its kind is the `@def.<kind>` that minted it.
#[derive(Debug, Clone)]
pub struct SkelSymbol {
    pub kind: DefCap,
    pub name: String,
    pub start: Point,
    pub end: Point,
    pub name_start: Point,
    pub name_end: Point,
    /// Sticky `@context.package` value in force at the def site.
    pub package: Option<String>,
    pub scope: crate::model::file_analysis::ScopeId,
    /// The declaration as written around its name token (`@def.<kind>.spelled`:
    /// php's `$x` around the member name `x`), listed in place of the name.
    pub spelled: Option<String>,
    /// The documentation the document attaches to the def's name token
    /// (`@doc.of`), as the pack's `doc_text` reads it.
    pub doc: Option<String>,
    /// The name token a `@def.pair` def is declared at: the defs carrying
    /// one id are one declaration (`Symbol::declared_with`), whichever
    /// match declared each, so a token can declare more than one node's
    /// worth of captures holds. A token's id, not a position in
    /// `symbols`, so it survives every dedup.
    pub pair: Option<usize>,
    /// Declared return (`@rettype`), for methods/functions — drives
    /// method-return resolution + chaining through Member. A type, or one
    /// relative to the call (php's `static`, the receiver's class).
    pub return_type: Option<crate::model::witnesses::StatedReturn>,
    /// Pointer/reference declarator stack, unravelled by the `deref` walk
    /// from a `@nested.target` capture (empty otherwise). Flows to `Symbol.deref_stack`.
    pub deref_stack: Vec<crate::model::file_analysis::DerefStep>,
    /// Structural markers carried onto `Symbol.attributes`: "anonymous" when
    /// the name came from the pack's `default_name` (not addressable by name —
    /// completion skips it). The kind's own marker (`DefCap::marker`) is
    /// stamped in `into_file_analysis`.
    pub attributes: Vec<String>,
    /// Declared parameter arity for a callable, counted structurally from the
    /// def's parameter list (`@arity.sig`). `None` for non-callables and defs
    /// whose parameter list the query didn't capture. Flows to `Symbol.arity`.
    pub arity: Option<crate::model::file_analysis::ParamArity>,
    /// The parameters of that same list, in order, each with how a call
    /// reaches it. `None` where the arity is.
    pub params: Option<Vec<SkelParam>>,
    /// The `package` is the owner the syntax states, not the lexical/sticky
    /// context: an explicit `::` qualifier on an out-of-line def (`Ret
    /// Class::m(){}`), authoritative EVEN when the class body lives in
    /// another file (a header), or the class whose own scope the def is
    /// declared in. `reanchor_truncated_containers` must not re-attribute
    /// it — a class spelled other than its identity (`Hook<R (*)(A...)>`)
    /// is no container it can locate. Not serialized — a driver-internal
    /// marker.
    pub owner_stated: bool,
    /// Declaration facts a capture minted rather than an attribute token
    /// (a receiver parameter). Or-ed onto the flags the kind and the
    /// attributes give.
    pub flags: SymbolFlags,
    /// The member namespace a `@space.<name>` on the name token states.
    pub member_space: Option<crate::model::file_analysis::NamespaceId>,
    /// The member the def only gives another name to (`@def.<kind>.of`),
    /// with the class it is named on, as written and where.
    pub gives_name_to: Option<(String, Option<(String, Point)>)>,
    /// The declaration says a call never comes back (`@ends.never` on the
    /// name token).
    pub never_returns: bool,
    /// The body scope a callable's def opens on its own node (`@scope.sub`
    /// beside `@def.sub` / `@def.method`): the scope this def owns.
    pub body: Option<crate::model::file_analysis::ScopeId>,
    /// The first scope a class's def opens inside its own node: the body
    /// of a struct a typedef names after it.
    pub inner: Option<crate::model::file_analysis::ScopeId>,
    /// The enum an enumerator is written in: the nearest class def around
    /// it.
    pub enum_of: Option<String>,
}

/// One parameter of a callable's list.
#[derive(Debug, Clone)]
pub struct SkelParam {
    pub info: crate::model::file_analysis::ParamInfo,
    /// The variable it binds, as a read in the body names it.
    pub binds: String,
    /// The default value written for it.
    pub default: Option<Span>,
    /// It is the caller's own variable (`@arity.by_ref`).
    pub by_reference: bool,
    /// What its documentation says it holds past the call.
    pub leaves: Option<crate::model::witnesses::StatedReturn>,
}

impl SkelSymbol {
    /// A callable that stands beside this one under a name no call spells,
    /// giving what a caller asks of it by that name.
    pub fn beside(&self, name: String, at: Span, gives: Option<crate::model::witnesses::StatedReturn>) -> SkelSymbol {
        let declared = if gives.is_some() { SymbolFlags::DECLARED_RETURN } else { SymbolFlags::empty() };
        SkelSymbol {
            name,
            start: at.start,
            end: at.end,
            name_start: at.start,
            name_end: at.end,
            return_type: gives,
            attributes: Vec::new(),
            arity: None,
            params: None,
            flags: SymbolFlags::UNSPELLED | SymbolFlags::ANONYMOUS | declared | (self.flags & SymbolFlags::STATIC),
            doc: None,
            pair: None,
            never_returns: false,
            gives_name_to: None,
            body: None,
            ..self.clone()
        }
    }
}

impl crate::model::file_analysis::ScopeClasses for Vec<SkelSymbol> {
    fn declares_in(&self, scope: crate::model::file_analysis::ScopeId, identity: &str) -> bool {
        self.iter().any(|s| s.scope == scope && matches!(s.kind, DefCap::Class | DefCap::Package) && s.name == identity)
    }
}

/// The receiver of a member access.
#[derive(Debug, Clone)]
pub struct SkelReceiver {
    pub span: crate::model::file_analysis::Span,
    /// Minted by the extractor, which saw whether the receiver is a written
    /// name or an expression.
    pub invocant: crate::model::conventions::Invocant,
    /// The receiver's node, which `PackPlaces` roots.
    pub expr: ExprId,
    /// Where `SkeletonAnalysis::source` writes it. The text itself is not
    /// here: receivers nest, one inside the next.
    pub bytes: std::ops::Range<usize>,
}

#[derive(Debug, Clone)]
pub struct SkelRef {
    pub kind: RefCap,
    pub name: String,
    pub start: Point,
    pub end: Point,
    pub scope: crate::model::file_analysis::ScopeId,
    /// For a member access (`recv.field`), its receiver.
    /// `into_file_analysis` puts it on a `RefKind::MethodCall`/`FieldAccess`,
    /// whose invocant types query-time via `expr_type_whole(span)`. `None`
    /// for plain calls / var refs.
    pub receiver: Option<SkelReceiver>,
    /// The written member operator (`.`/`->`) + its span, mapped from the
    /// `@member.op.<which>` capture on the operator token, `Some` only when the
    /// IMMEDIATE receiver is a simple variable. Rides onto the MethodCall ref
    /// so operator-correctness is a ref query, not a separate walk.
    pub member_op: Option<(crate::model::file_analysis::MemberOp, crate::model::file_analysis::Span)>,
    /// Written argument count at a call ref (`call`/`member.call`),
    /// counted from the argument list the same match captured. Flows to
    /// `Ref.arg_count`; `None` for non-call refs.
    pub arg_count: Option<usize>,
    /// A member call that constructs (`new Foo(…)`): its token spells the
    /// class, not the member it calls.
    pub constructs: bool,
    /// The member namespaces `@space.<name>` captures on the member token
    /// state.
    pub spaces: Option<crate::model::file_analysis::SpaceAsk>,
    /// The scopes a spelled reference is qualified by (`a::b` in
    /// `a::b::f(...)`), as the `spelled` walk read them off its levels;
    /// `None` for a reference written unqualified.
    pub qualifier: Option<String>,
    /// The whole written spelling's span where `@ref.spelled` names one
    /// (`\Lib\X` around `X`): the node a read of the name is the value of.
    pub spelled: Option<Span>,
    /// A write where an assignment writes the member this token names
    /// (a `@flow.place` its read projects), one that only fills an empty
    /// member where the write is a `@flow.init`.
    pub access: crate::model::file_analysis::AccessKind,
    /// The arguments a call passes by name (`@arity.label`), each its name
    /// and token: keys of the callee's named input, bound to this call.
    pub arg_keys: Vec<(String, Span)>,
}

/// One argument a call writes: where it is, what it unpacks into where it is
/// a collection (`@arity.spread`), and the name it is passed by
/// (`@arity.label`).
#[derive(Debug, Clone)]
pub struct WrittenArg {
    pub span: Span,
    /// The node of the value passed, inside the name it may be passed by.
    pub value: ExprId,
    /// Where it is a variable the call may write, the span the value the call
    /// leaves in it stands at: from the argument to the call's end, which is
    /// no expression's own.
    pub comes_back: Option<Span>,
    /// The value is a callable written there.
    pub callback: bool,
    pub spread: Option<crate::model::witnesses::Unpacked>,
    pub label: Option<String>,
}

/// One `@expr.call` site.
#[derive(Debug, Clone)]
pub struct CallSite {
    pub span: Span,
    /// The call's node.
    pub expr: ExprId,
    /// The callee token's node, which is a variable read too where the
    /// language has one name table for functions and variables.
    pub callee_expr: Option<ExprId>,
    /// The callee as written: a member's name, a free call's name as its
    /// match spells it (`@ref.spelled`, a qualified `\Lib\f`).
    pub callee: String,
    /// Where the callee's token starts: the site its name resolves at.
    pub callee_at: tree_sitter::Point,
    /// A member call's receiver expression; `None` for a free call.
    pub receiver: Option<Span>,
    /// The receiver's node, which a `@receiver.*` token on it names a
    /// class by.
    pub receiver_expr: Option<ExprId>,
    /// The scope the call is written in, which says whether a bare callee
    /// may be a member of the body's class.
    pub scope: crate::model::file_analysis::ScopeId,
    /// The written arguments in order, each with whether it spreads
    /// (`@arity.spread`); `None` when the call's match captured no argument
    /// list.
    pub args: Option<Vec<WrittenArg>>,
    pub calls: Calls,
}

/// What a call site calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Calls {
    /// The function or member its callee token names.
    Named,
    /// The constructor of its receiver's class (`@expr.construct`).
    Constructor,
    /// A member run on the calling method's own receiver, the receiver
    /// token naming only the class its lookup starts at (`@member.forward`).
    Forward,
    /// The callable the expression here holds (`@expr.callee`: `$f()`,
    /// `($o->cb)()`), or on a receiver the method it holds the name of
    /// (`$o->$m()`); the site has no callee token.
    Held(Span),
}

/// A receiver token that names a class (`@receiver.*`). The class is
/// resolved in `into_file_analysis`, where the use-map and the callables'
/// owners are in hand.
#[derive(Debug, Clone)]
pub struct ReceiverSite {
    pub span: Span,
    pub expr: ExprId,
    pub scope: crate::model::file_analysis::ScopeId,
    pub names: super::vocab::ReceiverCap,
    /// The token as written: the spelling a `Class` receiver resolves.
    pub text: String,
    /// The token refers to the object its method runs on (`$this`, `this`),
    /// not only to a class: its match captures it `@ref.receiver` too.
    pub object: bool,
}

/// A node an access reads, writes or asks about, minted once per node
/// where the extractor holds it: the rows that name one node carry one id,
/// so assembly links a read to its receiver, a write to its place and a
/// guard to its subject without the tree and without comparing spans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExprId(pub u32);

impl ExprId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Default)]
pub struct SkeletonAnalysis {
    /// How many `ExprId`s are minted: every id is below it.
    pub exprs: u32,
    /// The text extraction read, which a byte range here points into.
    pub source: std::sync::Arc<str>,
    pub symbols: Vec<SkelSymbol>,
    pub refs: Vec<SkelRef>,
    pub imports: Vec<String>,
    /// The files it runs by path (`@import.file`).
    pub file_loads: Vec<crate::model::file_analysis::FileLoad>,
    /// `#include`/`import` path tokens with spans: (raw path text, path-token
    /// span). Goto-def on the token resolves the header; the span is what the
    /// bare `imports` list drops. Carried onto `FileAnalysis.pack.include_directives`.
    pub import_sites: Vec<(String, crate::model::file_analysis::Span)>,
    /// A use-map language's `use` rows. Carried onto
    /// `FileAnalysis.pack.use_rows`.
    pub use_rows: Vec<crate::model::file_analysis::UseRow>,
    /// The modules whose every name this one binds, as written. Carried onto
    /// `FileAnalysis::reexport_modules`.
    pub reexport_modules: Vec<String>,
    /// A use-map language's namespace sections. Carried onto
    /// `FileAnalysis.namespace_ranges`.
    pub namespace_ranges: crate::model::file_analysis::Nested<crate::model::file_analysis::NamespaceRange>,
    /// The text the parser could not read. Carried onto
    /// `FileAnalysis.unreadable`.
    pub unreadable: Vec<crate::model::file_analysis::Span>,
    /// The file's ignore comments. Carried onto `FileAnalysis.ignores`.
    pub ignores: Vec<crate::model::file_analysis::IgnoreComment>,
    pub scope_count: usize,
    pub scopes: crate::model::file_analysis::Nested<crate::model::file_analysis::Scope>,
    pub witnesses: Vec<crate::model::witnesses::Witness>,
    /// Inheritance edges, as written: the `@parent` captures.
    pub parents: Vec<SkelParent>,
    /// (specialization, primary) family edges — a `@spec.primary` capture in
    /// a class-def match whose name is a template spelling. Rides onto
    /// `FileAnalysis.pack.specializes`; the graph's `Specializes` edge derives from
    /// it (member resolution never traverses it — a spec REPLACES wholesale).
    pub specializations: Vec<(String, String)>,
    /// (owner class, param name, param position) triples from
    /// `@tmpl.owner`/`@tmpl.param` — one per template parameter, joined per
    /// match — or a class's documentation (`@template`). Sorted by position into `FileAnalysis.pack.template_params`
    /// (declaration order is the `ParamOf` index axis).
    pub template_params: Vec<(String, String, usize)>,
    /// A data member's declared type, keyed by its (name, scope), for the
    /// slot's value edge: a type that mentions its class's template
    /// parameters substitutes the receiver's arguments.
    pub field_types: Vec<(String, crate::model::file_analysis::ScopeId, StatedType)>,
    /// What a data member documented over them holds, by the object it is
    /// read on; keyed as `field_types`.
    pub field_gives: Vec<(String, crate::model::file_analysis::ScopeId, crate::model::witnesses::ReturnExpr)>,
    /// The type a call's argument must be of, by the name and scope of the
    /// parameter it fills, where the language refuses any other.
    pub taken_types: Vec<(String, crate::model::file_analysis::ScopeId, StatedType)>,
    /// A data member's, enumerator's or free constant's declaration facts
    /// (its annotation, its initializer, its enum), each with the scope, token and name
    /// that declare it, until `into_file_analysis` lowers it to the place of
    /// the symbol that token declares — so two declarations of one member
    /// (`#if` arms, one struct name defined in two function bodies) keep
    /// their own facts, and a constant's never meet a variable of its name.
    pub decl_facts: Vec<(crate::model::file_analysis::ScopeId, Point, String, crate::model::witnesses::Witness)>,
    /// Variable reads (`@expr.read.var`). Each resolves to the nearest
    /// visible Variable declaration by lexical scope walk → local goto-def +
    /// hover. Resolution runs in `into_file_analysis`.
    pub var_reads: Vec<VarRead>,
    /// Writes to a part of a variable (a subscript write, an append, an
    /// escape), by the variable's name and the scope it is read in: each a
    /// delta on the place the variable is, once bindings are known. Each
    /// with the token that names the variable: the write lands past the value
    /// it stores, and what the value holds is not around the write.
    pub key_writes: Vec<(Span, crate::model::file_analysis::KeyWrite)>,
    /// Writes of a variable a def the write can see already declares (a
    /// `@def.assigned` that is not its name's first): (name, scope, name
    /// token span). Each resolves like a read and is minted as a write.
    pub var_writes: Vec<(String, crate::model::file_analysis::ScopeId, crate::model::file_analysis::Span)>,
    /// References to what their scope declares, wherever in it: (name, scope,
    /// span). A `goto LABEL` (`@ref.label`, C allows a forward one), and a
    /// parameter a callable's documentation names above it. The scope-chain
    /// walk has no declared-before constraint.
    pub unordered_refs: Vec<(String, crate::model::file_analysis::ScopeId, crate::model::file_analysis::Span)>,
    /// Member-access field uses recovered from inside `#define` macro bodies:
    /// `(field name, span)`. A macro body is one opaque `preproc_arg` token, so
    /// a `->op_next` buried in a def has no query capture. `into_file_analysis`
    /// resolves each against THIS file's field symbols and — when the name maps
    /// to a UNIQUE declaring class — mints a class-frozen `MethodCall` ref, so
    /// references on the field include the in-body use (rule #7). The receiver
    /// is a macro parameter with no type, hence the class is frozen from the
    /// field decl rather than inferred from the (untypeable) invocant.
    pub macro_body_member_reads: Vec<(String, crate::model::file_analysis::Span)>,
    /// The pack's language id (`LangPack::id`), stamped on the assembly.
    pub language: &'static str,
    /// The language's name spellings (`LangPack::names`), baked onto
    /// `PackFacts::names`.
    pub names: crate::model::file_analysis::NameSpellings,
    /// Where the language's bare function or constant finds its name.
    pub free_names: super::FreeNameLookup,
    /// Value-flow edges minted from `@flow` captures (`source → target`,
    /// extraction). Lowered to type witnesses here; carried onto the FA as the
    /// provenance tier.
    pub flow_edges: Vec<crate::model::file_analysis::FlowEdge>,
    /// `std::move` sites, rooted into `MoveSite`s in `into_file_analysis`.
    /// A read of the moved part after the call and before it is reset is a
    /// use-after-move bug (`FileAnalysis::use_after_move_reads`).
    pub moved_from: Vec<MoveCall>,
    /// Control-flow construct spans (`if`/`while`/`for`/`switch`/ternary/preproc
    /// conditionals). The use-after-move check reads these to decide whether a
    /// move is straight-line in its enclosing scope (`use_after_move_reads`).
    pub control_regions: Vec<crate::model::file_analysis::Span>,
    /// Parameter-list spans (`@param.region`). The use-after-move check reads
    /// these to tell a moved parameter from a moved local (`use_after_move_reads`).
    pub param_regions: Vec<crate::model::file_analysis::Span>,
    /// Domain-typing sites: a `@domain.slot` field access compared/assigned
    /// against a `@domain.value` token. Raw (value's enum resolves cross-file
    /// at query time); folds onto `Member{owner, name, Holds}` for the int-used-as-enum
    /// domain (`op_type` → `opcode`).
    pub domain_sites: Vec<crate::model::file_analysis::DomainSite>,
    /// Function-like macros the driver typed from their bodies (the expansion
    /// flip's payoff: a left-unexpanded macro call is a `call_expression`, so
    /// the macro IS a package-global sub the sub-return path types). Resolved to
    /// final `SymbolId`s in `into_file_analysis`: the macro's `Symbol` gets its
    /// return witness, and each call site an `Expr → Edge(Symbol)` so the call
    /// reflects the body's type. `docs/adr/macro-handling.md`.
    pub macro_returns: Vec<(String, MacroReturnHint)>,
    /// Per-call-site argument spans for function-like macro calls, keyed by
    /// the call-expression span (original coords). Lets a `Param(n)` macro's
    /// call site edge `Expr(call) → Edge(Expr(arg_n))` so the parametric
    /// return chases the argument's own value witness. Populated by the
    /// driver's macro lane (it holds the tree); empty for languages with no
    /// macro model.
    pub macro_call_arg_spans: Vec<(Span, Vec<Span>)>,
    /// Call sites (`@expr.call`). The call's VALUE is an `Invoke` of the
    /// callee on its arguments, minted in `into_file_analysis` against the
    /// symbol table: a `Class` callee is a functional cast / constructor (→
    /// an instance of that class), a callable (sub / function-like macro)
    /// flows its return, and a name this file doesn't define is looked up
    /// across files at query time (no name-case guess —
    /// `docs/adr/macro-handling.md`).
    pub call_sites: Vec<CallSite>,
    /// The callables written as values: each one's node and `symbols` row.
    pub closures: Vec<(ExprId, usize)>,
    /// Receiver tokens that name a class (`@receiver.*`).
    pub receiver_sites: Vec<ReceiverSite>,
    /// `return EXPR;` sites (`@expr.return.value`): (enclosing scope, the
    /// returned expression's span). Purely structural — this tier doesn't
    /// know what a `return` MEANS for any given language; the interpretation
    /// (join to the owning callable, chain it when the callable declares no
    /// return) is `into_file_analysis`'s.
    pub return_sites: Vec<(crate::model::file_analysis::ScopeId, Span)>,
    /// Sites that make the nearest callable return a class whatever its
    /// `return_sites` say (`@expr.return.class`, a `yield`): (enclosing
    /// scope, the site's span, the class's identity).
    pub class_returns: Vec<(crate::model::file_analysis::ScopeId, Span, String)>,
    /// Receiver parameters (`@receiver`, python's `self`): (enclosing scope,
    /// the parameter's name token). `into_file_analysis` types each as its
    /// method's class, once the scopes know their callables. An undeclared
    /// receiver (`this`) is a `receiver_sites` entry.
    pub receivers: Vec<(crate::model::file_analysis::ScopeId, Span, ExprId)>,
    /// Writes through a receiver (`obj.x = …`, `@def.slot`), undecided: a
    /// slot each, if `declare_slots` finds its owner and no declaration of
    /// the name there.
    pub slot_writes: Vec<SlotWrite>,
    /// Writes to a member (an `@flow.place` a member read projects),
    /// undecided: which member each writes is the receiver's type's, settled by
    /// `settle_member_writes`.
    pub member_writes: Vec<MemberWrite>,
    /// Member reads (`@expr.member`): the whole access, its receiver and the
    /// member. A receiver that is itself a member read, down to a variable,
    /// makes the access a place (`PackPlaces`).
    pub member_reads: Vec<MemberRead>,
    /// Places an access writes (`obj.x = …`, `obj.x.clear()`, `head_ = …`),
    /// value or not: what ends a narrowing or a move of that place.
    pub place_writes: Vec<PlaceWrite>,
    /// Guard narrowings whose subject is a member read: rooted, cut off and
    /// attached to their place in `into_file_analysis`.
    pub place_narrowings: Vec<PlaceNarrowing>,
    /// Facts about a variable that hold over a region (a guard's
    /// narrowing, a use's observation), uncut: once the assembled analysis
    /// binds them, each ends at the first rebind of its binding.
    pub variable_regions: Vec<crate::model::file_analysis::VariableRegion>,
    /// The document's control structure, which the assembled analysis
    /// joins each branch's writes through (`FileAnalysis::assemble_joins`).
    pub control: crate::model::file_analysis::ControlView,
    /// What each test proves about the constructs it decides, for the joins
    /// past them.
    pub guards: Vec<GuardRecord>,
    /// Per branch, the end of the statements it runs among: how far past
    /// it a test's join can hold.
    pub control_bounds: std::collections::HashMap<crate::model::file_analysis::Span, tree_sitter::Point>,
    /// Every scope a class declared in this file opened as its own, by the
    /// class's identity, in the order opened: a slot of the class is filed
    /// in its first, and code written directly in one is the class's.
    pub class_scopes: Vec<(String, crate::model::file_analysis::ScopeId)>,
}

/// A write through a receiver (`obj.x = …`): the slot it would declare
/// (no owner yet) and the receiver whose type names the owner.
#[derive(Debug, Clone)]
pub struct SlotWrite {
    pub symbol: SkelSymbol,
    pub receiver: String,
}

/// An assignment to a member through a receiver (`obj.x = v`): the
/// receiver expression, the member's name, and the value written.
#[derive(Debug, Clone)]
pub struct MemberWrite {
    pub receiver: crate::model::file_analysis::Span,
    pub member: String,
    /// The namespaces the written member may live in (`@space.*` on its
    /// token), resolved like a read of it.
    pub spaces: crate::model::file_analysis::SpaceAsk,
    pub value: crate::model::file_analysis::Span,
    /// The access written, one of `place_writes`: two patterns stating one
    /// write name one place.
    pub place: ExprId,
}

/// A written place: the written token, where the write lands, and the
/// token's node, whose read denotes the place.
#[derive(Debug, Clone, Copy)]
pub struct PlaceWrite {
    pub token: crate::model::file_analysis::Span,
    pub lands: tree_sitter::Point,
    pub expr: ExprId,
}

/// A member read (`recv.x`, `recv->x`): the whole access, the receiver
/// expression, the member's name, the member token its ref sits on, and
/// whether an access writes the place it denotes (one of `place_writes`).
#[derive(Debug, Clone)]
pub struct MemberRead {
    pub span: crate::model::file_analysis::Span,
    pub expr: ExprId,
    pub receiver: crate::model::file_analysis::Span,
    pub receiver_expr: ExprId,
    pub member: String,
    pub token: crate::model::file_analysis::Span,
    pub written: bool,
}

/// A variable read: its name, the scope it is read in, the whole value
/// expression (php's `$x`, which a member read names as its receiver) and
/// the name token its reference sits on (`x`). Where the document names no
/// separate token the two are one span.
#[derive(Debug, Clone)]
pub struct VarRead {
    pub name: String,
    pub scope: crate::model::file_analysis::ScopeId,
    pub span: crate::model::file_analysis::Span,
    pub token: crate::model::file_analysis::Span,
    /// The value expression's node.
    pub expr: ExprId,
    /// The token is one an assignment writes (the name token of a
    /// `@def.assigned`): the read denotes the place written, and the
    /// token's reference is the write's.
    pub written: bool,
    /// The keys a call passes the value by name, where the read is the
    /// callee of a call (php's `$g(a: 1)`): keys of the callable it holds.
    pub arg_keys: Vec<(String, crate::model::file_analysis::Span)>,
}

impl VarRead {
    /// A read whose token is its whole value.
    pub fn token(name: String, scope: crate::model::file_analysis::ScopeId, span: crate::model::file_analysis::Span, expr: ExprId) -> Self {
        VarRead { name, scope, span, token: span, expr, written: false, arg_keys: Vec::new() }
    }
}

/// A `std::move(x)` call: the subject as written and its node, the call,
/// and the scope it runs in.
#[derive(Debug, Clone)]
pub struct MoveCall {
    pub spelling: String,
    pub subject: ExprId,
    pub call: crate::model::file_analysis::Span,
    pub scope: crate::model::file_analysis::ScopeId,
}

/// A guard narrowing a member read (`isinstance(self.x, T)`): the subject,
/// what it holds over the arm, and the arm the guard enters.
#[derive(Debug, Clone)]
pub struct PlaceNarrowing {
    pub subject: ExprId,
    pub refined: crate::model::witnesses::WitnessPayload,
    pub region: crate::model::file_analysis::Span,
    /// What of the condition runs after the test, before the arm.
    pub since: crate::model::file_analysis::Span,
}

/// One thing a test proves of its subject about the construct it decides
/// (`of`), before the subject is a place: assembly roots a member subject
/// from its token, and binds a variable by its name in the test's scope.
#[derive(Debug, Clone)]
pub struct GuardRecord {
    pub subject: crate::model::file_analysis::Span,
    /// The subject's node, which roots a member subject's place.
    pub subject_expr: ExprId,
    /// The name the subject reads, unless it is surely a member.
    pub variable: Option<String>,
    pub scope: crate::model::file_analysis::ScopeId,
    pub of: crate::model::file_analysis::Span,
    /// What of the condition runs after the test.
    pub since: crate::model::file_analysis::Span,
    pub fact: GuardFact,
}

#[derive(Debug, Clone)]
pub enum GuardFact {
    /// The test is one whose construct's joins may narrow its subject.
    Seed,
    /// What it proves where no arm of the construct runs.
    Untaken(crate::model::witnesses::WitnessPayload),
    /// An arm it narrows its subject over.
    Narrowed(crate::model::file_analysis::Span),
}

/// What a function-like macro's return resolves to (`SkeletonAnalysis::
/// macro_returns`). `Delegate` reuses the existing see-through target
/// (`MacroDef::delegate`) as a value edge (F's return = G's return);
/// `Concrete` is a body-classified param-independent type.
#[derive(Debug, Clone)]
pub enum MacroReturnHint {
    Delegate(String),
    Concrete(StatedType),
    /// The body is (or reduces to, under paren/cast wrappers) the macro's
    /// `n`-th parameter — an identity/projection macro (`#define ID(x) (x)`,
    /// `#define SEL2(a,b) (b)`). The return is the call's `n`-th argument's
    /// type; the Symbol carries `ReturnExpr::Arg(n)` and each call site chases
    /// the argument's own `Expr` witness. `docs/adr/macro-handling.md`.
    Param(u32),
}

/// Locate a brace-delimited body: from byte `from`, the matching close of the
/// first top-level `{`, skipping line/block comments and string/char/raw-string
/// literals so their braces never miscount. Returns `(open, close)` byte
/// offsets, or `None` when a `;` or EOF is reached before any `{` (a forward
/// declaration — no body). The single trustworthy container-extent primitive
/// for the re-anchor pass, run on ORIGINAL source (balanced braces).
fn brace_body_extent(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    let n = bytes.len();
    let mut i = from;
    let mut depth = 0i32;
    let mut open: Option<usize> = None;
    while i < n {
        match bytes[i] {
            b'/' if i + 1 < n && bytes[i + 1] == b'/' => {
                i += 2;
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            // Raw string `R"delim( ... )delim"` — a `R` immediately before the
            // quote, not part of a longer identifier. Its body is verbatim, so
            // braces inside must not count.
            b'"' if i > from
                && bytes[i - 1] == b'R'
                && !bytes.get(i.wrapping_sub(2)).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') =>
            {
                let dstart = i + 1;
                let mut j = dstart;
                while j < n && bytes[j] != b'(' && bytes[j] != b'"' {
                    j += 1;
                }
                if j < n && bytes[j] == b'(' {
                    let delim = &bytes[dstart..j];
                    let mut k = j + 1;
                    i = n;
                    while k < n {
                        if bytes[k] == b')'
                            && bytes[k + 1..].starts_with(delim)
                            && bytes.get(k + 1 + delim.len()) == Some(&b'"')
                        {
                            i = k + 2 + delim.len();
                            break;
                        }
                        k += 1;
                    }
                } else {
                    i = j; // malformed; resume scan
                }
            }
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < n {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == quote {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'{' => {
                if open.is_none() {
                    open = Some(i);
                }
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return open.map(|o| (o, i));
                }
                i += 1;
            }
            b';' if open.is_none() => return None,
            _ => i += 1,
        }
    }
    None
}

/// `child` inherits from `parent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkelParent {
    pub child: String,
    pub parent: String,
    pub edge: ParentEdge,
}

/// What the document says of an inheritance edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentEdge {
    /// `@parent`: looked in where it is written among the others.
    Base,
    /// `@parent.super`: a base the parent keyword names.
    Super,
    /// `@parent.mixin`: its members are the class's own unless the class
    /// writes them, so it is looked in before every base.
    Mixin,
    /// A class its members are looked for in last, which it is no object of
    /// (php's `@mixin`).
    #[cfg(any(test, feature = "php"))]
    Forward,
}

impl SkeletonAnalysis {
    /// The class `rel` names written in `class`: the class itself, or the
    /// one its `@parent.super` edge names.
    pub fn relative_class(&self, rel: super::vocab::RelativeClass, class: &str) -> Option<String> {
        match rel {
            super::vocab::RelativeClass::Enclosing | super::vocab::RelativeClass::Called => Some(class.to_string()),
            #[cfg(feature = "php")]
            super::vocab::RelativeClass::Object => Some(class.to_string()),
            super::vocab::RelativeClass::Super => self
                .parents
                .iter()
                .find(|p| p.edge == ParentEdge::Super && p.child == class)
                .map(|p| p.parent.clone()),
        }
    }

    /// The classes whose members stand in `class` as its own
    /// (`@parent.mixin`), in the order they are looked in.
    pub fn mixins_of(&self, class: &str) -> Vec<String> {
        self.parents.iter().filter(|p| p.edge == ParentEdge::Mixin && p.child == class).map(|p| p.parent.clone()).collect()
    }

    /// An empty skeleton of `pack`'s language: what extraction fills, and
    /// what a file that never reached extraction assembles from.
    pub fn for_pack(pack: &super::LangPack) -> Self {
        // The analysis is stamped with the pack's language here, so its
        // conventions are registered here too: every reader of the stamp
        // finds them. Perl's are declared, never registered.
        if pack.id != crate::model::conventions::PERL_LANGUAGE {
            crate::model::conventions::register_conventions(pack.id, || pack.conventions());
        }
        SkeletonAnalysis { language: pack.id, names: pack.names.clone(), free_names: pack.free_names, ..Default::default() }
    }

    /// The type parameters `class` declares, in order; `None` where it has none.
    #[cfg(any(test, feature = "php"))]
    pub fn params_of(&self, class: &str) -> Option<Vec<String>> {
        let params: Vec<String> = self.template_params.iter().filter(|(c, ..)| c == class).map(|(_, p, _)| p.clone()).collect();
        (!params.is_empty()).then_some(params)
    }

    /// A fresh node id, for a node no row has named yet.
    pub fn mint_expr(&mut self) -> ExprId {
        self.exprs += 1;
        ExprId(self.exprs - 1)
    }

    /// Re-anchor members that lost their enclosing container to a tree-sitter
    /// misparse — the re-anchor invariant (`docs/adr/config-superposition-declarations.md`).
    /// When a deep misparse truncates a `class_specifier`/`namespace` node
    /// (json.hpp's `basic_json`: a `#if` in ctor-initializer position closes
    /// the class ~4400 lines early), every member after the truncation becomes
    /// a sibling in the enclosing scope and loses its `package`. This recovers
    /// them positionally.
    ///
    /// MUST run on ORIGINAL-coordinate symbols (post-`remap_spans`): the C++
    /// macro-expansion transform unbalances braces (measured on json.hpp's
    /// `basic_json`: transformed 682/710 vs original 646/646), so only the
    /// ORIGINAL source's braces locate a container's true extent.
    ///
    /// Anti-fabrication: a container is only "computable" when its name span in
    /// the source spells its own name (macro-synthesized namespaces like
    /// `nlohmann`, whose span covers `NLOHMANN_JSON_NAMESPACE_BEGIN`, are
    /// excluded) and it has a real brace body. Re-anchoring is UPGRADE-ONLY —
    /// a symbol moves to the innermost container that textually encloses it
    /// only when its current package is None, an ancestor of that container, or
    /// a non-computable (macro/external) scope. A `::`-qualifier attribution
    /// (out-of-line def) names a container that does NOT enclose the symbol, so
    /// it is left untouched. No membership is invented: every target is a real
    /// declared container whose braces enclose the member.
    pub fn reanchor_truncated_containers(&mut self, source: &str) {
        let bytes = source.as_bytes();
        // Point → byte: tree-sitter columns ARE byte offsets within the line.
        let mut line_start = Vec::with_capacity(bytes.len() / 32 + 1);
        line_start.push(0usize);
        for (i, b) in bytes.iter().enumerate() {
            if *b == b'\n' {
                line_start.push(i + 1);
            }
        }
        let pt = |p: Point| -> usize {
            line_start.get(p.row).copied().unwrap_or(bytes.len()) + p.column
        };

        // Computable containers: a declared class/union/namespace whose name
        // span in the source spells its name AND that opens a brace body.
        struct Container {
            name: String,
            open: usize,
            close: usize,
        }
        let mut containers: Vec<Container> = Vec::new();
        for s in &self.symbols {
            if !matches!(s.kind, DefCap::Class | DefCap::Union | DefCap::Package) {
                continue;
            }
            let (ns, ne) = (pt(s.name_start), pt(s.name_end));
            if source.get(ns..ne) != Some(s.name.as_str()) {
                continue; // macro-synthesized or shaped name: not textually locatable
            }
            if let Some((open, close)) = brace_body_extent(bytes, ne) {
                containers.push(Container { name: s.name.clone(), open, close });
            }
        }
        if containers.is_empty() {
            return;
        }

        for s in self.symbols.iter_mut() {
            // A stated owner is authoritative: a `::` qualifier's class may
            // live in a header not present here, and a class's own scope names
            // its class however it is spelled, so neither is a truncation
            // fall-through to recover.
            if s.owner_stated {
                continue;
            }
            let sb = pt(s.start);
            // innermost = the smallest container range strictly enclosing sb.
            let Some(t0) = containers
                .iter()
                .filter(|c| c.open < sb && sb < c.close)
                .min_by_key(|c| c.close - c.open)
            else {
                continue;
            };
            let upgrade = match &s.package {
                None => true,
                Some(p) if *p == t0.name => false,
                Some(p) => {
                    // A `::`-qualifier names a computable container that does
                    // NOT enclose this symbol (out-of-line def) — leave it. A
                    // non-computable scope (macro namespace) or an enclosing
                    // ancestor container is a truncation fall-through — upgrade.
                    let p_computable_here =
                        containers.iter().any(|c| c.name == *p && c.open < sb && sb < c.close);
                    let p_is_container = containers.iter().any(|c| c.name == *p);
                    !p_is_container || p_computable_here
                }
            };
            if upgrade {
                s.package = Some(t0.name.clone());
            }
        }
    }

    /// Assemble a REAL `FileAnalysis` — production model, production
    /// indices, production reducer registry behind every query — from
    /// nothing but capture events. The existence proof that the engine
    /// is language-agnostic above this seam.
    pub fn into_file_analysis(self) -> crate::model::file_analysis::FileAnalysis {
        self.into_file_analysis_with(|_, _| Default::default())
    }

    /// `into_file_analysis` with a per-ref fact stamped over the FINAL refs
    /// before the indices are built, so the index build sees it once.
    pub fn into_file_analysis_with(
        mut self,
        stamp_delegates: impl FnOnce(
            &[crate::model::file_analysis::Ref],
            &crate::model::file_analysis::NameSpellings,
        ) -> crate::model::file_analysis::RefDelegates,
    ) -> crate::model::file_analysis::FileAnalysis {
        use crate::model::file_analysis::{
            FileAnalysis, FileAnalysisParts, SymKind, Symbol, SymbolId,
        };
        let names = self.names.clone();
        let free_name_lookup = self.free_names;
        let slot_writes = std::mem::take(&mut self.slot_writes);
        let member_writes = std::mem::take(&mut self.member_writes);
        let class_scopes = std::mem::take(&mut self.class_scopes);
        let mut bag = crate::model::witnesses::WitnessBag::of_source(self.source.as_bytes());
        for w in std::mem::take(&mut self.witnesses) {
            bag.push(w);
        }
        let left = self.declare_left();
        let mut symbols: Vec<Symbol> = self
            .symbols
            .iter()
            .enumerate()
            .map(|(i, s)| skel_symbol(i, s))
            .collect();
        {
            let mut pairs: std::collections::HashMap<usize, Vec<usize>> = Default::default();
            for (i, s) in self.symbols.iter().enumerate() {
                if let Some(id) = s.pair {
                    pairs.entry(id).or_default().push(i);
                }
            }
            // Every def one token declares links to the next, round.
            for at in pairs.values().filter(|at| at.len() > 1) {
                for (k, &i) in at.iter().enumerate() {
                    symbols[i].declared_with = Some(SymbolId(at[(k + 1) % at.len()] as u32));
                }
            }
        }
        // Tag a typedef-struct's members with its name. `typedef struct
        // {...} T;` names the type AFTER its body, so @context.class can't
        // reach the members (already walked). For each class, members
        // directly in its body scope that are still UNTAGGED inherit the
        // class name. Idempotent for normal classes (members already tagged
        // via @context.class are skipped).
        let class_bodies: Vec<(crate::model::file_analysis::ScopeId, String)> = symbols
            .iter()
            .zip(&self.symbols)
            .filter(|(c, _)| matches!(c.kind, SymKind::Class))
            .filter_map(|(c, skel)| Some((skel.inner?, c.name.clone())))
            .collect();
        for (body, cname) in class_bodies {
            for s in &mut symbols {
                if s.package.is_none() && s.scope == body {
                    s.package = Some(cname.clone());
                }
            }
        }

        // Enum members carry their parent enum as BOTH container (package)
        // and type: `enum Color { RED }` → RED's package + type is `Color`,
        // so hover renders `RED: Color` the same `name: type` way a struct
        // field does. The enum is the class def the enumerator is written in
        // (`SkelSymbol::enum_of`), not its scope: C enumerators leak into
        // the enclosing scope, so they stay there — the query mints no
        // @scope for the enum body — and a bare `x = RED` still resolves.
        {
            use crate::model::witnesses::{Witness, WitnessAttachment as WA, WitnessSource};
            for idx in 0..symbols.len() {
                if self.symbols[idx].kind != DefCap::Enumerator {
                    continue;
                }
                let esp = symbols[idx].span;
                let Some(enum_name) = self.symbols[idx].enum_of.clone() else { continue };
                // The enum is the tightest container, tighter than any
                // enclosing namespace the sticky context may have tagged.
                symbols[idx].package = Some(enum_name.clone());
                // Its type is its declaration's fact, lowered with the
                // others onto the enumerator's own place: never the
                // binding a name spelled like it reaches.
                let s = &symbols[idx];
                self.decl_facts.push((s.scope, s.selection_span.start, s.name.clone(), Witness {
                    attachment: WA::Variable { name: s.name.clone(), scope: s.scope },
                    source: WitnessSource::Builder("enumerator".into()),
                    payload: StatedType::class(enum_name).into(),
                    span: esp,
                }));
            }
        }

        // A function whose owning package is a CLASS is a method. Covers
        // template members, which tree-sitter parses as a plain
        // `declaration` (identifier, not field_identifier) so they classify
        // as Sub — but a sub owned by a class is a method, by definition.
        let class_names: std::collections::HashSet<String> = symbols
            .iter()
            .filter(|s| matches!(s.kind, SymKind::Class))
            .map(|s| s.name.clone())
            .collect();
        // A closure written in a class is a value, never one of its methods.
        for (s, skel) in symbols.iter_mut().zip(&self.symbols) {
            if matches!(s.kind, SymKind::Sub)
                && skel.kind != DefCap::Anon
                && s.package.as_deref().is_some_and(|p| class_names.contains(p))
            {
                s.kind = SymKind::Method;
            }
        }
        // A callable's body scope names the callable (`Scope::owner`): the
        // def that opened it on its own node, the first where two did. A
        // shape that declares on another node keeps no owner.
        for (s, skel) in symbols.iter().zip(&self.symbols).rev() {
            if let (SymKind::Sub | SymKind::Method, Some(body)) = (&s.kind, skel.body) {
                self.scopes.edit(body.0 as usize, |b| b.owner = Some(s.id));
            }
        }
        // A parameter's key is a key of the named input of the callable
        // whose scope it binds in; a key a class body declares (a
        // dataclass field) is one of its class's constructor's.
        for (i, s) in self.symbols.iter().enumerate() {
            if s.kind != DefCap::Input {
                continue;
            }
            let callable = self.scopes.get(s.scope.0 as usize).and_then(|sc| sc.owner).map(|id| &symbols[id.0 as usize]);
            let callable = callable.or_else(|| {
                let class = symbols[i].package.as_deref()?;
                symbols.iter().find(|c| {
                    c.kind == SymKind::Method
                        && c.package.as_deref() == Some(class)
                        && c.flags.contains(crate::model::file_analysis::SymbolFlags::CONSTRUCTOR)
                })
            });
            if let Some(callable) = callable {
                symbols[i].detail = crate::model::file_analysis::SymbolDetail::HashKeyDef {
                    owner: crate::model::file_analysis::HashKeyOwner::input_of(callable, &self.namespace_ranges),
                    is_dynamic: false,
                };
            }
        }
        // The class each scope's code is written in. A class body's own
        // scope names it (a constant's value and a property's default are
        // written there); past one, it is the class whose method the scope
        // is the body of, or sits inside:
        // the nearest callable that declares one names it, in-class and
        // out-of-line alike (a `void Buf<T>::reserve(…)` body is lexically at
        // file scope, and only the method symbol carries `Buf`), so a closure
        // in a method reads the method's, and a free function's body has
        // none: a lambda (no owner) is transparent. A body that elides its
        // receiver is a method body of its own, so one whose declaration
        // minted no callable (a local class's member function) names no
        // class rather than the method around it. Scopes are pushed in id
        // order, so a parent's answer is in hand before its children's.
        let mut symbols = SymbolTable::from(symbols);
        let class_around: Vec<Option<String>> = {
            let body_of: std::collections::HashMap<crate::model::file_analysis::ScopeId, &str> =
                class_scopes.iter().map(|(class, id)| (*id, class.as_str())).collect();
            let mut out: Vec<Option<String>> = Vec::with_capacity(self.scopes.len());
            for sc in &self.scopes {
                // A closure is transparent too: it runs on the object of
                // the method it is written in.
                let named_owner = sc.owner.filter(|sid| self.symbols.get(sid.0 as usize).is_some_and(|k| k.kind != DefCap::Anon));
                let owner = named_owner.and_then(|sid| symbols.get(sid.0 as usize));
                let class = match (body_of.get(&sc.id), owner) {
                    (Some(class), _) => Some(class.to_string()),
                    (None, Some(owner)) => owner.package.clone().filter(|_| matches!(owner.kind, SymKind::Method)),
                    (None, None) if sc.implicit_receiver => None,
                    (None, None) => sc.parent.and_then(|p| out.get(p.0 as usize).cloned().flatten()),
                };
                out.push(class);
            }
            out
        };
        // A receiver parameter holds the object the call is made on, an
        // object of its method's class where no call says (the method-class
        // table's answer for the scope it binds in: a header parameter binds
        // in the body), flagged and typed from its binding on. Late-bound as
        // php's `$this` and Perl's `$self` are, so an inherited method sees
        // the subclass and a fluent one hands its receiver back.
        let mut receiver_witnesses: Vec<crate::model::witnesses::Witness> = Vec::new();
        {
            use crate::model::witnesses::{Witness, WitnessAttachment as WA, WitnessSource};
            for id in symbols.declared_by(self.receivers.iter().map(|(_, span, _)| *span)) {
                symbols.edit(id, |s| *s.flags |= crate::model::file_analysis::SymbolFlags::RECEIVER);
                let sym = &symbols[id.0 as usize];
                let span = sym.selection_span;
                let Some(class) = class_around.get(sym.scope.0 as usize).cloned().flatten() else { continue };
                receiver_witnesses.push(Witness {
                    attachment: WA::Variable { name: sym.name.clone(), scope: sym.scope },
                    source: WitnessSource::Builder("receiver".into()),
                    payload: crate::model::witnesses::StatedReturn::Receiver(StatedType::class(class)).value(),
                    span: Span { start: span.start, end: span.start },
                });
            }
        }
        // Implicit receiver: where the document says a body elides it, a bare
        // name is a member of that body's method class.
        let elided_class: Vec<Option<String>> = {
            let mut out: Vec<Option<String>> = Vec::with_capacity(self.scopes.len());
            for (i, sc) in self.scopes.iter().enumerate() {
                let class = if sc.implicit_receiver {
                    class_around[i].clone()
                } else {
                    sc.parent.and_then(|p| out.get(p.0 as usize).cloned().flatten())
                };
                out.push(class);
            }
            out
        };
        // The method whose call runs each body: the nearest enclosing
        // method body's, a closure inside one included.
        let owning_method: Vec<Option<SymbolId>> = {
            let mut out: Vec<Option<SymbolId>> = Vec::with_capacity(self.scopes.len());
            for sc in &self.scopes {
                let method = sc
                    .owner
                    .filter(|sid| symbols.get(sid.0 as usize).is_some_and(|s| matches!(s.kind, SymKind::Method)))
                    .or_else(|| sc.parent.and_then(|p| out.get(p.0 as usize).copied().flatten()));
                out.push(method);
            }
            out
        };
        // The method whose OBJECT each body runs on (`Scope::runs_on`): what
        // every site that refers to the object reads (a spelled receiver's
        // ref, value and place; a bare instance member). A class-level
        // method runs on none, and nor does a closure inside one; the sites
        // that name its class (`self::`, `static::`, a static member) read
        // `class_around`.
        //
        // TODO(cpp-out-of-line-static): `static` is on the in-class
        // declaration only, and nothing pairs a declaration with its
        // out-of-line definition (possibly in another file), so the body of
        // `int W::make() { … }` still runs on an object here.
        let object_of: Vec<Option<SymbolId>> = owning_method
            .iter()
            .map(|m| m.filter(|sid| !symbols[sid.0 as usize].flags.contains(SymbolFlags::STATIC)))
            .collect();
        self.scopes.edit_each(|sc| sc.runs_on = object_of.get(sc.id.0 as usize).copied().flatten());
        // The object a body elides, the root of every bare member name in
        // it: its own method's (a lambda is transparent), where that method
        // runs on one.
        let elided_receiver: Vec<Option<SymbolId>> = {
            let mut out: Vec<Option<SymbolId>> = Vec::with_capacity(self.scopes.len());
            for (i, sc) in self.scopes.iter().enumerate() {
                let method = if sc.implicit_receiver {
                    sc.owner.filter(|&sid| object_of[i] == Some(sid))
                } else {
                    sc.parent.and_then(|p| out.get(p.0 as usize).copied().flatten())
                };
                out.push(method);
            }
            out
        };
        // What a use-map call names a function by, and a constant read a
        // constant (`FreeCall`); the earliest declaration of a name wins, as
        // in `callee_sid`.
        let mut free_names: FreeNames = Default::default();
        // The defs that only give another callable a name, with which one.
        let mut renames: Vec<(SymbolId, crate::model::file_analysis::Installs)> = Vec::new();
        {
            use crate::model::file_analysis::NameTable;
            for s in symbols.every() {
                let table = match s.kind {
                    SymKind::Sub => NameTable::Function,
                    _ if s.is_free_constant() => NameTable::Constant,
                    _ => continue,
                };
                free_names.entry((table, s.package.as_deref().unwrap_or(""), s.name.as_str())).or_insert(s.id);
            }
        }
        // A free name under a use-map, from its table, its spelling as
        // written and the token it is written at: the names it may denote and
        // the identity a class of that spelling has there. A call's `Invoke`
        // and its reference (an imported name's too) each ask it of their
        // own capture.
        let free_name = |table, written: &str, at: Span| {
            let map = crate::model::file_analysis::UseMap::at(&self.use_rows, &self.namespace_ranges, &self.scopes, &names, at.start, &symbols)?;
            let named = FreeCall::named(&map, table, free_name_lookup, &self.use_rows, written, at, &free_names);
            Some((named, map.resolve(written).identity(map.sep)))
        };
        let free_call = |written: &str, at: Span| free_name(crate::model::file_analysis::NameTable::Function, written, at);
        // Per-class template parameter lists (declaration order) — the
        // `ParamOf` index axis. Built here so the writeback below can route
        // param-mentioning member returns through the deferred shape; rides
        // onto `FileAnalysis.pack.template_params` after construction.
        let template_params: std::collections::HashMap<String, Vec<String>> = {
            let mut map: std::collections::HashMap<String, Vec<String>> = Default::default();
            for (owner, param, _) in &self.template_params {
                let v = map.entry(owner.clone()).or_default();
                if !v.contains(param) {
                    v.push(param.clone());
                }
            }
            map
        };
        // The binders' one rule (`variable_use`); a use it finds no
        // declaration for is unresolved.
        let resolve_var = |name: &String, chain: crate::model::file_analysis::LookupChain, span: &Span| {
            match crate::model::file_analysis::variable_use(name, span.start, chain, None, &names, &symbols, crate::model::file_analysis::FieldsSeen::AsDeclared) {
                crate::model::file_analysis::VariableUse::Declared(id) => Some(id),
                crate::model::file_analysis::VariableUse::Global { .. } | crate::model::file_analysis::VariableUse::GatedOur => None,
            }
        };
        // The class each `@receiver.*` token names, by its node: its value's
        // class where no call says otherwise.
        let mut receiver_class: Vec<Option<String>> = vec![None; self.exprs as usize];
        // Of those, the receivers whose token can be nothing but that class.
        let mut names_class = vec![false; self.exprs as usize];
        // The callables whose `return`s say what they give: a body that yields
        // gives its generator, whatever it returns.
        let returning: std::collections::HashSet<SymbolId> = {
            let owner = |scope: &crate::model::file_analysis::ScopeId| owning_callable(&self.scopes, *scope);
            let yields: std::collections::HashSet<SymbolId> = self.class_returns.iter().filter_map(|(scope, ..)| owner(scope)).collect();
            self.return_sites.iter().filter_map(|(scope, _)| owner(scope)).filter(|sid| !yields.contains(sid)).collect()
        };
        let mut filled: std::collections::HashSet<SymbolId> = Default::default();
        // Writeback-lite: route method returns through Member so
        // `box.getInner().` chains, inherited returns, and cross-file all
        // resolve via the SAME chase Perl uses — no bypass. Declared
        // returns need no fixpoint (the type is in the syntax); only the
        // edge-minting half of the fold's writeback is needed here.
        {
            use crate::model::witnesses::{Witness, WitnessAttachment as WA, WitnessPayload as WP, WitnessSource};
            let mk = |att: WA, pay: WP, span: Span| Witness {
                attachment: att,
                source: WitnessSource::Builder("member_writeback".into()),
                payload: pay,
                span,
            };
            for (i, sym) in symbols.every().enumerate() {
                if !matches!(sym.kind, SymKind::Method | SymKind::Sub) {
                    continue;
                }
                // A declaration that says a call never comes back says
                // nothing of how it leaves, so both ways are open.
                if self.symbols[i].never_returns {
                    use crate::model::witnesses::{Effect, Ends};
                    let never = WP::Effect(Effect::Declared(Ends::UNWINDS | Ends::EXITS));
                    let stated = |att: WA| Witness {
                        attachment: att,
                        source: WitnessSource::Builder("declared_ends".into()),
                        payload: never.clone(),
                        span: sym.selection_span,
                    };
                    bag.push(stated(WA::SymbolEffects(sym.id)));
                    if let (SymKind::Method, Some(class)) = (sym.kind, &sym.package) {
                        bag.push(mk(WA::effects_of(class.clone(), sym.name.clone()), WP::Edge(WA::SymbolEffects(sym.id)), sym.span));
                    }
                }
                if let Some(ret) = &self.symbols[i].return_type {
                    // A return that MENTIONS the owning class's template
                    // params publishes the deferred receiver-substituting
                    // shape (`ParamOf`, lazy); a concrete
                    // class-shaped return edges into the alias graph (it may
                    // be a typedef) instead of committing the spelling;
                    // primitives are leaves. `TypeName` resolves the typedef
                    // or falls back to the same `ClassName`, so struct
                    // returns are unchanged and aliased returns chase.
                    // (edges-not-values)
                    let class_params = sym
                        .package
                        .as_deref()
                        .and_then(|p| template_params.get(p));
                    let pay = ret.clone().declared(class_params.map_or(&[], Vec::as_slice), returning.contains(&sym.id).then_some(WA::SymbolReturnArm(sym.id)));
                    if matches!(pay, WP::ReturnExpr(crate::model::witnesses::ReturnExpr::Filled { .. })) {
                        filled.insert(sym.id);
                    }
                    bag.push(mk(WA::Symbol(sym.id), pay, sym.span));
                }
                if matches!(sym.kind, SymKind::Method) {
                    if let Some(class) = &sym.package {
                        bag.push(mk(
                            WA::returns_of(class.clone(), sym.name.clone()),
                            WP::Edge(WA::Symbol(sym.id)),
                            sym.span,
                        ));
                    }
                }
            }
            // A data member's VALUE rides its own `Holds` member, which a
            // member read's `ValueHop` chases (`docs/adr/member-kinds.md`): an
            // edge to the declaration's `Variable`, or, for a type that
            // mentions the class's template parameters, the deferred shape
            // that substitutes the receiver's arguments (`item_: T` read on a
            // `Box<int>` is `int`).
            let field_types: std::collections::HashMap<(&str, crate::model::file_analysis::ScopeId), &StatedType> =
                self.field_types.iter().map(|(n, sc, t)| ((n.as_str(), *sc), t)).collect();
            let field_gives: std::collections::HashMap<_, _> = self.field_gives.iter().map(|(n, sc, re)| ((n.as_str(), *sc), re)).collect();
            // The place a member's facts bind to: the declaring symbol's,
            // or its twin's when one token declared both (python's class
            // body), the same choice a read of the name binds.
            let place_of = |sym: &Symbol| {
                let id = crate::model::file_analysis::declared_together(&symbols, sym)
                    .filter(|t| t.scope == sym.scope && t.kind != SymKind::HashKeyDef && sym.kind != SymKind::HashKeyDef)
                    .fold(sym.id, |at, t| at.min(t.id));
                WA::Place(Box::new(crate::model::file_analysis::Place::variable(
                    crate::model::file_analysis::Binding::Lexical(id),
                )))
            };
            let member_spaces = crate::model::conventions::member_spaces_for(self.language);
            // By name too: a macro's expansion declares several members at
            // the one call-site token.
            type DeclSite<'a> = (crate::model::file_analysis::ScopeId, Point, &'a str);
            let declaring: std::collections::HashMap<DeclSite, &Symbol> = symbols
                .every()
                .filter(|s| {
                    matches!(s.kind, SymKind::Field | SymKind::Enumerator)
                        || s.is_free_constant()
                })
                .map(|s| ((s.scope, s.selection_span.start, s.name.as_str()), s))
                .collect();
            // A member's, enumerator's or constant's declaration facts are
            // its declaring symbol's place's.
            for (scope, token, name, mut w) in std::mem::take(&mut self.decl_facts) {
                if let Some(sym) = declaring.get(&(scope, token, name.as_str())) {
                    w.attachment = place_of(sym);
                }
                bag.push(w);
            }
            for sym in symbols.every().filter(|s| matches!(s.kind, SymKind::Field)) {
                let Some(class) = &sym.package else { continue };
                let deferred = field_types
                    .get(&(sym.name.as_str(), sym.scope))
                    .zip(template_params.get(class))
                    .and_then(|(t, ps)| crate::model::witnesses::ReturnExpr::over_params(t, ps))
                    .or_else(|| field_gives.get(&(sym.name.as_str(), sym.scope)).map(|re| (*re).clone()));
                let pay = match deferred {
                    Some(re) => WP::ReturnExpr(re),
                    None => WP::Edge(place_of(sym)),
                };
                // Class-wide, like the declaration's own type witness: a
                // method reads a member declared below it.
                let span = self.scopes.get(sym.scope.0 as usize).map_or(sym.span, |sc| sc.span);
                let space = member_spaces.of_decl(sym.kind, sym.member_space);
                bag.push(mk(WA::holds_of(class.clone(), space, sym.name.clone()), pay, span));
            }
            for w in receiver_witnesses.drain(..) {
                bag.push(w);
            }
            // Each parameter by the scope of its callable's body, and the ones
            // of each callable written as a value, by the callable.
            let mut entered: Vec<(crate::model::file_analysis::ScopeId, EnteredBy)> = Vec::new();
            let mut entered_of: std::collections::HashMap<SymbolId, std::ops::Range<usize>> = Default::default();
            for (sym, skel) in symbols.every().zip(&self.symbols) {
                // A callable written as a value (a closure, a lambda) is the
                // value: a call through whatever holds it reaches the callable.
                if skel.kind == DefCap::Anon {
                    let at = Span { start: skel.start, end: skel.end };
                    bag.push(mk(
                        WA::Expr(at),
                        StatedType::callable(bag.held_sub(sym.id)).into(),
                        at,
                    ));
                }
                // A parameter holds what the call that entered its callable
                // passes it, and the callable a call enters is the one its
                // scope names.
                let (Some(params), Some(scope)) = (&skel.params, skel.body) else { continue };
                if self.scopes[scope.0 as usize].owner != Some(sym.id) {
                    continue;
                }
                let of = entered.len();
                entered.extend(parameters(sym.id, params).into_iter().map(|p| (scope, p)));
                if skel.kind == DefCap::Anon {
                    entered_of.insert(sym.id, of..entered.len());
                }
            }
            // A by-reference parameter leaves its caller what it holds at
            // each way out of the body, which the call runs as it runs the
            // callable itself.
            for &Left { says, of, param } in &left {
                let skel = &self.symbols[of];
                let params = skel.params.as_deref().unwrap_or_default();
                if params[param].leaves.is_some() {
                    continue;
                }
                let at = Span { start: skel.name_start, end: skel.name_end };
                let written = skel.body.filter(|b| self.scopes[b.0 as usize].owner == Some(SymbolId(of as u32))).and_then(|body| {
                    let end = self.scopes[body.0 as usize].span.end;
                    self.control.bodies.iter().find(|b| b.span.end == end && b.readable)?;
                    let name = &params[param].binds;
                    let chain = crate::model::file_analysis::variable_lookup_chain(&self.scopes, body, name);
                    Some((body, end, resolve_var(name, chain, &Span { start: end, end })?))
                });
                // One with no body to read says only that it may be written.
                let Some((body, end, var)) = written else {
                    bag.push(mk(WA::Symbol(says), StatedType::unknown().into(), at));
                    continue;
                };
                entered.extend(parameters(says, params).into_iter().map(|p| (body, p)));
                let place = Box::new(crate::model::file_analysis::Place::variable(crate::model::file_analysis::Binding::Lexical(var)));
                let join = WA::Join { place: place.clone(), of: self.scopes[body.0 as usize].span, role: crate::model::witnesses::JoinRole::Left };
                let returns = self.control.returns.iter().map(|r| r.end).filter(|&at| {
                    self.scopes.at(at).and_then(|s| owning_callable(&self.scopes, s.id)) == Some(SymbolId(of as u32))
                });
                for out in returns.chain([end]) {
                    bag.push(mk(join.clone(), WP::Edge(WA::Place(place.clone())), Span { start: out, end: out }));
                }
                bag.push(mk(WA::Symbol(says), WP::Edge(join), at));
            }
            // A class VIEWED AS A CALLABLE (a functional cast / constructor,
            // `Widget(x)`) produces an instance of itself. Its `Symbol` answers
            // `ClassName(name)` so a call site edging to it materializes the
            // instance — the ctor's value is the class's identity, asked of the
            // resolved class rather than guessed from the callee's name case.
            for sym in symbols.every() {
                if matches!(sym.kind, SymKind::Class) {
                    bag.push(mk(
                        WA::Symbol(sym.id),
                        StatedType::exactly(sym.name.clone()).into(),
                        sym.span,
                    ));
                }
            }
            // Function-like macro typing: the macro's `Symbol` carries its
            // body's implied return (delegation → an Edge to the callee's own
            // return, else the classified concrete type), so a left-unexpanded
            // call `F(args)` types through the sub-return path.
            let sub_sid: std::collections::HashMap<&str, SymbolId> = symbols
                .every()
                .filter(|s| matches!(s.kind, SymKind::Sub))
                .map(|s| (s.name.as_str(), s.id))
                .collect();
            use crate::build::query_extract::MacroReturnHint;
            let hint_of: std::collections::HashMap<&str, &MacroReturnHint> =
                self.macro_returns.iter().map(|(n, h)| (n.as_str(), h)).collect();
            for (name, hint) in &self.macro_returns {
                let Some(&sid) = sub_sid.get(name.as_str()) else { continue };
                let span = symbols[sid.0 as usize].span;
                let pay = match hint {
                    MacroReturnHint::Delegate(g) => {
                        sub_sid.get(g.as_str()).map(|&gsid| WP::Edge(WA::Symbol(gsid)))
                    }
                    MacroReturnHint::Concrete(t) => Some(t.clone().into()),
                    // The parametric identity/projection return is a deferred
                    // `Arg(n)`; a call site substitutes it by chasing its own
                    // argument below (`Arg` alone answers `None` at a bare sym
                    // probe, exactly like `Receiver`).
                    MacroReturnHint::Param(n) => {
                        Some(WP::ReturnExpr(crate::model::witnesses::ReturnExpr::Arg(*n)))
                    }
                };
                if let Some(pay) = pay {
                    bag.push(mk(WA::Symbol(sid), pay, span));
                }
            }
            // Call-site value resolution: a call's value is an `Invoke` of
            // its callee on its arguments. A callee this file defines — a
            // `Class` (functional cast / constructor → the class instance), a
            // sub, or a function-like macro — is resolved here, and its
            // Symbol answers `ClassName` for a class and its return for a
            // callable. Any other name is looked up across files at query
            // time; one nothing defines answers nothing (no name-case guess —
            // an unknown uppercase macro leaves the enclosing `auto x =
            // F(..)` honestly untyped). Where calling a class constructs it
            // (`NameSpellings::class_call`), prefer a `Class` over a
            // like-named callable (the constructor is the stronger claim),
            // and a name looked up across files carries the class identity
            // it spells here, so a class declared under it elsewhere answers
            // too; elsewhere a class is no callee at all. A method is
            // never a free callee: a bare call in a member body reaches it
            // through `member_of`, with the class as its receiver.
            let use_map_at = |site: tree_sitter::Point| {
                crate::model::file_analysis::UseMap::at(&self.use_rows, &self.namespace_ranges, &self.scopes, &self.names, site, &symbols)
            };
            let class_identity_at = |written: &str, site: tree_sitter::Point| {
                let map = use_map_at(site)?;
                Some(map.resolve(written).identity(map.sep))
            };
            // A receiver token that names a class has that class as its
            // value (a late-bound one, the receiver of the call that runs the
            // code); a call on it dispatches on that value like on any
            // receiver's.
            // A def that gives another member a name returns what that one
            // does and ends as it ends. Which mixin has it is the reader's
            // to say; the last is taken unasked, for the class must have it.
            for (i, s) in self.symbols.iter().enumerate() {
                let (Some((name, on)), Some(class)) = (&s.gives_name_to, &s.package) else { continue };
                let of = match on {
                    Some((written, site)) => vec![class_identity_at(written, *site).unwrap_or_else(|| written.clone())],
                    None => self.mixins_of(class),
                };
                let id = SymbolId(i as u32);
                let handed = |att: &dyn Fn(&str) -> WA| {
                    of.iter().rev().fold(None, |after: Option<WP>, c| {
                        let edge = WP::Edge(att(c));
                        Some(match after {
                            None => edge,
                            Some(after) => WP::Where {
                                question: Box::new(crate::model::file_analysis::Question::HasMethod { class: c.clone(), name: name.clone() }),
                                then: Box::new(edge),
                                otherwise: Some(Box::new(after)),
                            },
                        })
                    })
                };
                let facts = [
                    (WA::Symbol(id), handed(&|c| WA::returns_of(c, name.as_str()))),
                    (WA::SymbolEffects(id), handed(&|c| WA::effects_of(c, name.as_str()))),
                    (WA::effects_of(class.as_str(), s.name.as_str()), Some(WP::Edge(WA::SymbolEffects(id)))),
                ];
                for (attachment, payload) in facts {
                    let Some(payload) = payload else { continue };
                    bag.push(Witness {
                        attachment,
                        source: WitnessSource::Builder("other_name".into()),
                        payload,
                        span: Span { start: s.start, end: s.end },
                    });
                }
                let run = crate::model::file_analysis::MemberRun { name: name.clone(), of };
                renames.push((id, crate::model::file_analysis::Installs::Member(run)));
            }
            for r in &self.receiver_sites {
                // A token that refers to the object has a value only where
                // the body runs on one.
                if r.object && object_of.get(r.scope.0 as usize).copied().flatten().is_none() {
                    continue;
                }
                let around = || class_around.get(r.scope.0 as usize).cloned().flatten();
                let relative = |rel| around().and_then(|class| self.relative_class(rel, &class));
                let class = match r.names {
                    super::vocab::ReceiverCap::Enclosing => relative(super::vocab::RelativeClass::Enclosing),
                    super::vocab::ReceiverCap::Called => relative(super::vocab::RelativeClass::Called),
                    super::vocab::ReceiverCap::Super => relative(super::vocab::RelativeClass::Super),
                    super::vocab::ReceiverCap::Class => {
                        Some(class_identity_at(&r.text, r.span.start).unwrap_or_else(|| r.text.clone()))
                    }
                    super::vocab::ReceiverCap::Declared => symbols
                        .declared_at(r.span.start)
                        .find(|s| s.kind == SymKind::Class && s.selection_span == r.span)
                        .map(|s| s.name.clone()),
                    // One class per mixin, each an arm of the value.
                    super::vocab::ReceiverCap::Mixins => {
                        let mixins = around().map(|c| self.mixins_of(&c)).unwrap_or_default();
                        for mixin in mixins {
                            bag.push(Witness {
                                attachment: WA::Expr(r.span),
                                source: WitnessSource::Builder("branch_arm".into()),
                                payload: WP::Edge(WA::TypeName(mixin)),
                                span: r.span,
                            });
                        }
                        None
                    }
                };
                let Some(class) = class else { continue };
                receiver_class[r.expr.index()] = Some(class.clone());
                names_class[r.expr.index()] = !r.object && r.names.is_one_class();
                bag.push(Witness {
                    attachment: WA::Expr(r.span),
                    source: WitnessSource::Builder("receiver_class".into()),
                    payload: r.names.value(class, r.object),
                    span: r.span,
                });
            }
            let calls_construct = self.names.class_call == crate::model::file_analysis::ClassCall::Constructs;
            let callee_sid: std::collections::HashMap<&str, SymbolId> = {
                let mut m: std::collections::HashMap<&str, SymbolId> =
                    std::collections::HashMap::new();
                for s in symbols.every() {
                    match s.kind {
                        SymKind::Class if calls_construct => {
                            m.insert(s.name.as_str(), s.id);
                        }
                        SymKind::Sub => {
                            m.entry(s.name.as_str()).or_insert(s.id);
                        }
                        _ => {}
                    }
                }
                m
            };
            // Per-call-site argument spans (original coords) so a `Param(n)`
            // call resolves to its n-th argument's value witness.
            let call_args: std::collections::HashMap<Span, &Vec<Span>> =
                self.macro_call_arg_spans.iter().map(|(s, a)| (*s, a)).collect();
            // The methods whose receiver place a forwarding call reads, each
            // given its value once.
            let mut forwarded: std::collections::HashSet<SymbolId> = std::collections::HashSet::new();
            let mut closure_at: Vec<Option<SymbolId>> = vec![None; self.exprs as usize];
            for &(expr, row) in &self.closures {
                closure_at[expr.index()] = Some(SymbolId(row as u32));
            }
            // Where one name table holds functions and variables, a callee token
            // is a variable read too (python's `f()`): the call runs what the
            // variable holds, unless a function of the name is declared and
            // the variable is the file's own.
            let mut read_at: Vec<Option<&super::VarRead>> = vec![None; self.exprs as usize];
            for r in self.var_reads.iter().filter(|r| !r.written) {
                read_at[r.expr.index()] = Some(r);
            }
            let held_callee = |callee: ExprId| {
                let r = read_at[callee.index()]?;
                let chain = crate::model::file_analysis::variable_lookup_chain(&self.scopes, r.scope, &r.name);
                let var = resolve_var(&r.name, chain, &r.token)?;
                let of_the_file = symbols[var.0 as usize].scope == crate::model::file_analysis::ScopeId(0);
                (!of_the_file || !callee_sid.contains_key(r.name.as_str())).then_some(r.span)
            };
            // What the call at `site` leaves in each variable it is passed: what
            // its callee says it leaves there, else what the call was given,
            // the value said before it (`ExprReturn`).
            let come_back = |site: &CallSite, callee: &crate::model::witnesses::Callee, receiver: &Option<WA>, args: &Option<Vec<crate::model::witnesses::CallArg>>| {
                let mut said = Vec::new();
                for (place, arg) in site.args.iter().flatten().enumerate() {
                    let Some(at) = arg.comes_back else { continue };
                    let argument = arg.label.clone().unwrap_or_else(|| place.to_string());
                    let left = |name: &str| crate::model::conventions::left_name(Some(name), &argument);
                    let Some(callee) = callee.asking(&names, &left, &crate::model::conventions::left_name(None, &argument), &symbols) else { continue };
                    said.push(mk(WA::Expr(at), WP::Edge(WA::Expr(arg.span)), at));
                    said.push(mk(WA::Expr(at), WP::Invoke { callee, receiver: receiver.clone(), args: args.clone(), demand: None }, at));
                }
                said
            };
            for site in &self.call_sites {
                let (span, name) = (&site.span, &site.callee);
                // Identity/projection macro: the call's value IS its n-th
                // argument. Edge to the argument's own `Expr` witness rather
                // than the param-agnostic Symbol return (edges-not-values).
                if let Some(MacroReturnHint::Param(n)) =
                    site.receiver.is_none().then(|| hint_of.get(name.as_str()).copied()).flatten()
                {
                    if let Some(arg) = call_args.get(span).and_then(|a| a.get(*n as usize)) {
                        bag.push(mk(WA::Expr(*span), WP::Edge(WA::Expr(*arg)), *span));
                        continue;
                    }
                }
                let args: Option<Vec<crate::model::witnesses::CallArg>> = site.args.as_ref().map(|args| {
                    args.iter()
                        .map(|a| match (&a.label, a.spread) {
                            (Some(key), _) => crate::model::witnesses::CallArg::Named { key: key.clone(), value: WA::Expr(a.span) },
                            (None, Some(fills)) => crate::model::witnesses::CallArg::Unpack { value: WA::Expr(a.span), fills },
                            (None, None) => crate::model::witnesses::CallArg::One(WA::Expr(a.span)),
                        })
                        .collect()
                });
                // A call taken as a callable (`f(...)`) is a closure that
                // makes the call: the node's value is the closure, and the
                // call is what it returns.
                let value = match closure_at[site.expr.index()] {
                    None => WA::Expr(*span),
                    Some(closure) => {
                        let given = crate::model::witnesses::Parameter {
                            callable: closure,
                            takes: crate::model::witnesses::Takes::Places { from: 0, beside: Some(Vec::new()) },
                            default: None,
                            handed: None,
                        };
                        for a in site.args.iter().flatten() {
                            bag.push(mk(WA::Expr(a.span), WP::Parameter(Box::new(given.clone())), a.span));
                        }
                        bag.push(mk(WA::Symbol(closure), WP::Edge(WA::SymbolReturnArm(closure)), *span));
                        WA::SymbolReturnArm(closure)
                    }
                };
                let held = match site.calls {
                    Calls::Held(callable) => Some(callable),
                    Calls::Named if site.receiver.is_none() => site.callee_expr.and_then(held_callee),
                    Calls::Named | Calls::Constructor | Calls::Forward => None,
                };
                if let Some(callable) = held {
                    let callable = WA::Expr(callable);
                    let (callee, receiver) = match site.receiver {
                        Some(on) => (crate::model::witnesses::Callee::Held { method: callable, writer: None }, Some(WA::Expr(on))),
                        None => (crate::model::witnesses::Callee::Value(callable), None),
                    };
                    bag.push(mk(value, WP::Invoke { callee, receiver, args, demand: None }, *span));
                    continue;
                }
                // A forwarding call (`@member.forward`) looks its method up
                // from the class its token names and runs it on the calling
                // method's own receiver: the object the call running that
                // method was made on, its class where no call says.
                let forward = site
                    .receiver_expr
                    .filter(|_| site.calls == Calls::Forward)
                    .and_then(|recv| receiver_class[recv.index()].clone())
                    .zip(owning_method.get(site.scope.0 as usize).copied().flatten())
                    .and_then(|(class, m)| Some((class, m, symbols[m.0 as usize].package.clone()?)));
                if let Some((class, m, receiver_of)) = forward {
                    use crate::model::file_analysis::{Binding, Place};
                    let place = WA::Place(Box::new(Place::variable(Binding::Receiver(m))));
                    if forwarded.insert(m) {
                        bag.push(Witness {
                            attachment: place.clone(),
                            source: WitnessSource::Builder("receiver_place".into()),
                            payload: crate::model::witnesses::StatedReturn::Receiver(StatedType::class(receiver_of)).value(),
                            span: symbols[m.0 as usize].span,
                        });
                    }
                    let callee = crate::model::witnesses::Callee::Method {
                        name: name.clone(),
                        lookup: crate::model::witnesses::Lookup::Named(class),
                        constructs: false,
                        beside: false,
                    };
                    for w in come_back(site, &callee, &Some(place.clone()), &args) {
                        bag.push(w);
                    }
                    bag.push(mk(value, WP::Invoke { callee, receiver: Some(place), args, demand: None }, *span));
                    continue;
                }
                // A member call dispatches on its receiver's type at query
                // time; a free call's callee is the file's own definition
                // when it has one.
                let (callee, receiver) = match site.receiver {
                    Some(recv) => {
                        let lookup = crate::model::witnesses::Lookup::Receiver;
                        let callee = match site.calls {
                            Calls::Constructor => crate::model::witnesses::Callee::Construct { lookup },
                            Calls::Named | Calls::Forward | Calls::Held(_) => crate::model::witnesses::Callee::Method { name: name.clone(), lookup, constructs: false, beside: false },
                        };
                        (callee, Some(WA::Expr(recv)))
                    }
                    None => match free_call(name, Span { start: site.callee_at, end: site.callee_at }) {
                        Some((named, identity)) => {
                            // under a use-map a class is filed under the
                            // identity its spelling names at the call
                            let sep = names.use_map_sep().unwrap_or_default();
                            let local = named
                                .local
                                .map(|(_, sid)| sid)
                                .or_else(|| callee_sid.get(identity.as_str()).copied());
                            (
                                crate::model::witnesses::Callee::Function {
                                    name: named.callee().identity(sep),
                                    local,
                                    member_of: elided_class.get(site.scope.0 as usize).and_then(|c| c.as_deref().map(Into::into)),
                                    constructs: calls_construct.then(|| identity.clone()),
                                    fallback: named.fallback().map(|q| q.identity(sep).into()),
                                    beside: false,
                                },
                                None,
                            )
                        }
                        None => (
                            crate::model::witnesses::Callee::Function {
                                name: name.clone(),
                                local: callee_sid.get(name.as_str()).copied(),
                                member_of: elided_class.get(site.scope.0 as usize).and_then(|c| c.as_deref().map(Into::into)),
                                constructs: calls_construct.then(|| name.clone()),
                                fallback: None,
                                beside: false,
                            },
                            None,
                        ),
                    },
                };
                // A callback written as an argument is given what the callee
                // says it passes one there.
                for (place, arg) in site.args.iter().flatten().enumerate() {
                    let Some(of) = closure_at[arg.value.index()].filter(|_| arg.callback).and_then(|c| entered_of.get(&c)) else { continue };
                    let argument = arg.label.clone().unwrap_or_else(|| place.to_string());
                    for (nth, (_, (_, _, parameter))) in entered[of.clone()].iter_mut().enumerate() {
                        if !matches!(parameter.takes, crate::model::witnesses::Takes::One { .. }) {
                            continue;
                        }
                        let hands = |name: &str| crate::model::conventions::handed_name(Some(name), &argument, nth);
                        let Some(callee) = callee.asking(&names, &hands, &crate::model::conventions::handed_name(None, &argument, nth), &symbols) else { continue };
                        parameter.handed = Some(Box::new(WP::Invoke { callee, receiver: receiver.clone(), args: args.clone(), demand: None }));
                    }
                }
                for w in come_back(site, &callee, &receiver, &args) {
                    bag.push(w);
                }
                bag.push(mk(value, WP::Invoke { callee, receiver, args, demand: None }, *span));
            }
            for (scope, (binds, at, parameter)) in entered {
                bag.push(Witness {
                    attachment: WA::Variable { name: binds, scope },
                    source: WitnessSource::Builder("parameter".into()),
                    payload: WP::Parameter(Box::new(parameter)),
                    span: Span { start: at, end: at },
                });
            }
        }
        // ---- Local/param vars: a variable READ resolves to the nearest
        // visible Variable declaration by the lookup walk → local
        // goto-def + hover. Declarations are already Variable symbols
        // (`@def.local`/`@def.var`; a python class-body binding's Variable
        // twin); fields are members, reached through a receiver. A variable
        // a write declares is its callable's from the top of the body, so a
        // read above its first write (a loop's) reaches it.
        let mut local_refs: Vec<crate::model::file_analysis::Ref> = Vec::new();
        // The place each name read denotes, by the read's value node (what a
        // member read names as its receiver), with the read's token: the
        // root of the places built on it. A name no declaration in reach
        // claims, in a body that elides its receiver, is a member of that
        // receiver — C++'s lookup order, locals before members.
        let mut var_at: Vec<Option<super::places::VarPlace>> = Vec::new();
        var_at.resize_with(self.exprs as usize, || None);
        // Reads that found no LOCAL decl — a Variable ref is still minted for
        // each (below, once call/member spans are known) so query-time
        // cross-file resolution can chase it by name (a file-scope value like
        // a C enum constant or global is registered in the pack index; the use
        // resolves the same way a bare call does). rule #7: the token gets a
        // ref whether or not the def is local.
        let mut unresolved_reads: Vec<(String, crate::model::file_analysis::ScopeId, Span, &[(String, Span)])> = Vec::new();
        // A read a call calls, by its row in `local_refs`, and the keys the
        // call passes by name: bound to the read once its index is final.
        let mut value_call_keys: Vec<(usize, &[(String, Span)])> = Vec::new();
        for (name, write_scope, write_span) in &self.var_writes {
            local_refs.push(crate::model::file_analysis::Ref {
                kind: crate::model::file_analysis::RefKind::Variable,
                span: *write_span,
                scope: *write_scope,
                target_name: name.clone(),
                access: crate::model::file_analysis::AccessKind::Write,
                binding: resolve_var(
                    name,
                    crate::model::file_analysis::write_lookup_chain(&self.scopes, *write_scope, name),
                    write_span,
                )
                .map(crate::model::file_analysis::RefBinding::Symbol),
                folded_from: None,
                arg_count: None,
                evaluated_before: None,
            });
        }
        for super::VarRead { name, scope: read_scope, span: value_span, token: read_span, expr, written, arg_keys } in &self.var_reads {
            // A written token denotes the place it writes, which the places
            // below need; its ref is the write's.
            let is_write = *written;
            let chain = if is_write {
                crate::model::file_analysis::write_lookup_chain(&self.scopes, *read_scope, name)
            } else {
                crate::model::file_analysis::variable_lookup_chain(&self.scopes, *read_scope, name)
            };
            let resolved = resolve_var(name, chain, read_span);
            use crate::model::file_analysis::{Binding, PathStep, Place};
            let place = match resolved {
                Some(did) => Some(Place::variable(Binding::Lexical(did))),
                None => elided_receiver.get(read_scope.0 as usize).copied().flatten().map(|m| Place {
                    root: Binding::Receiver(m),
                    path: vec![PathStep::Member(name.clone())],
                }),
            };
            if let Some(place) = place {
                var_at[expr.index()] = Some(super::places::VarPlace { place, token: *read_span, at: value_span.start });
            }
            if is_write {
                continue;
            }
            match resolved {
                Some(did) => {
                    if !arg_keys.is_empty() {
                        value_call_keys.push((local_refs.len(), arg_keys));
                    }
                    local_refs.push(crate::model::file_analysis::Ref {
                    kind: crate::model::file_analysis::RefKind::Variable,
                    span: *read_span,
                    scope: *read_scope,
                    target_name: name.clone(),
                    access: crate::model::file_analysis::AccessKind::Read,
                    binding: Some(crate::model::file_analysis::RefBinding::Symbol(did)),
                    folded_from: None,
                    arg_count: None,
                    evaluated_before: None,
                    })
                }
                None => unresolved_reads.push((name.clone(), *read_scope, *read_span, arg_keys)),
            }
        }
        // A receiver parameter in a body that elides its receiver IS that
        // receiver, and a spelled receiver (`this`, `$this`, a token the
        // document states names the enclosing class) is its method's
        // wherever it is written: `this->x` and a bare `x` are one place.
        use crate::model::file_analysis::{Binding, Place};
        let receiver_place = |m, token: Span| super::places::VarPlace {
            place: Place::variable(Binding::Receiver(m)),
            token,
            at: token.start,
        };
        for &(scope, span, expr) in &self.receivers {
            if let Some(m) = elided_receiver.get(scope.0 as usize).copied().flatten() {
                var_at[expr.index()].get_or_insert_with(|| receiver_place(m, span));
            }
        }
        for r in self
            .receiver_sites
            .iter()
            .filter(|r| matches!(r.names, super::vocab::ReceiverCap::Enclosing | super::vocab::ReceiverCap::Called))
        {
            // The object's place for a token that refers to it; a token that
            // names the class roots its members at the call that runs the
            // method, which a class-level method has too.
            let method = if r.object { &object_of } else { &owning_method };
            if let Some(m) = method.get(r.scope.0 as usize).copied().flatten() {
                var_at[r.expr.index()].get_or_insert_with(|| receiver_place(m, r.span));
            }
        }
        // First matching Variable on the lookup chain, NO declared-before
        // constraint.
        for (name, ref_scope, ref_span) in &self.unordered_refs {
            let resolved: Option<SymbolId> = crate::model::file_analysis::lookup_chain(&self.scopes, *ref_scope)
                .scopes()
                .find_map(|sc| symbols.first_variable(name, sc));
            if let Some(did) = resolved {
                local_refs.push(crate::model::file_analysis::Ref {
                    kind: crate::model::file_analysis::RefKind::Variable,
                    span: *ref_span,
                    scope: *ref_scope,
                    target_name: name.clone(),
                    access: crate::model::file_analysis::AccessKind::Read,
                    binding: Some(crate::model::file_analysis::RefBinding::Symbol(did)),
                    folded_from: None,
                    arg_count: None,
                    evaluated_before: None,
                });
            }
        }

        let member_reads = std::mem::take(&mut self.member_reads);
        let places = super::places::PackPlaces::new(var_at, &member_reads);
        let source = std::mem::take(&mut self.source);
        let place_writes = std::mem::take(&mut self.place_writes);
        let move_sites: Vec<crate::model::file_analysis::MoveSite> = std::mem::take(&mut self.moved_from)
            .into_iter()
            .filter_map(|m| {
                let place = places.at(m.subject)?;
                Some(crate::model::file_analysis::MoveSite {
                    reads: places.reads_of(&place),
                    resets: places.writes_to(&place, &place_writes),
                    place,
                    spelling: m.spelling,
                    call: m.call,
                    scope: m.scope,
                })
            })
            .collect();
        // A guard narrows its place over the arm it enters, up to the place's
        // first disturbance there or a rebind of its root.
        let place_narrowings = std::mem::take(&mut self.place_narrowings);
        let narrowed: Vec<_> = place_narrowings
            .into_iter()
            .filter_map(|n| Some((places.at(n.subject).filter(|p| !p.is_variable())?, n)))
            .collect();
        // A receiver carries its place only where a narrowing gives that
        // place a value; anywhere else the place answers nothing, and a box
        // per member ref would be paid for nothing.
        // A member subject's tests join its place past the constructs they
        // decide; a local's wait for the assembled analysis to bind them.
        let guards = std::mem::take(&mut self.guards);
        let guard_places: Vec<Option<crate::model::file_analysis::Place>> = guards
            .iter()
            .map(|g| {
                use crate::model::file_analysis::Binding;
                places
                    .at(g.subject_expr)
                    .filter(|p| !p.is_variable() && !matches!(p.root, Binding::Package(..) | Binding::Arguments(_)))
            })
            .collect();
        let valued: std::collections::HashSet<crate::model::file_analysis::Place> =
            narrowed.iter().map(|(p, _)| p.clone()).chain(guard_places.iter().flatten().cloned()).collect();
        let wanted: std::collections::HashSet<_> = valued.iter().map(|p| p.root.clone()).collect();
        // A write-once member its own class writes through a method's
        // receiver: its state runs through the class's methods
        // (`FileAnalysis::member_states`), and the accesses to it carry its
        // place so a write asks what it holds there.
        let member_stores: Vec<crate::model::file_analysis::MemberStore> = {
            use crate::model::file_analysis::{Binding, PathStep, SymbolFlags};
            let write_once: std::collections::HashSet<(&str, &str)> = symbols
                .every()
                .filter(|s| s.kind == SymKind::Field && s.flags.contains(SymbolFlags::READONLY))
                .filter_map(|s| Some((s.package.as_deref()?, s.name.as_str())))
                .collect();
            let mut stored: Vec<Option<Span>> = vec![None; self.exprs as usize];
            for w in &member_writes {
                stored[w.place.index()] = Some(w.value);
            }
            place_writes
                .iter()
                .filter(|_| !write_once.is_empty())
                .filter_map(|&super::PlaceWrite { token: w, lands: at, expr }| {
                    let place = places.at(expr)?;
                    let (Binding::Receiver(m), [PathStep::Member(name)]) = (&place.root, place.path.as_slice()) else {
                        return None;
                    };
                    let owner = symbols.get(m.0 as usize)?;
                    let class = owner.package.as_deref()?;
                    write_once.contains(&(class, name.as_str())).then(|| crate::model::file_analysis::MemberStore {
                        token: places.member_token(expr).unwrap_or(w),
                        place,
                        at,
                        value: stored[expr.index()],
                    })
                })
                .collect()
        };
        let tracked: std::collections::HashSet<crate::model::file_analysis::Place> =
            member_stores.iter().map(|s| s.place.clone()).collect();
        let disturbances = (!wanted.is_empty()).then(|| places.disturbances(&wanted, &place_writes));
        if let Some(disturbances) = &disturbances {
            use crate::model::file_analysis::Binding;
            use crate::model::witnesses::{Witness, WitnessAttachment as WA, WitnessSource};
            let paths = crate::model::file_analysis::Paths::of(&self.control);
            for (place, n) in narrowed {
                if matches!(place.root, Binding::Package(..) | Binding::Arguments(_)) {
                    continue;
                }
                // A plain assignment to the root is one of `place_writes`; a
                // declaration of the name binds a new variable.
                let disturbed = |over| disturbances.earliest_in(&place, over);
                let attachment = WA::Place(Box::new(place.clone()));
                for held in crate::model::file_analysis::proved_region(place.is_variable(), n.region, &[n.since], &paths, disturbed) {
                    for payload in [n.refined.clone(), n.refined.proof()] {
                        bag.push(Witness {
                            attachment: attachment.clone(),
                            source: WitnessSource::Builder("skeleton-narrow".into()),
                            payload,
                            span: held,
                        });
                    }
                }
            }
        }
        // A member read is the member of its receiver's class, and where a
        // test of its place holds, what the test left: said after, so it
        // speaks first and the member answers where the place says nothing.
        for read in member_reads.iter().filter(|r| !r.written) {
            let Some(place) = places.at(read.expr).filter(|p| valued.contains(p)) else { continue };
            bag.push(crate::model::witnesses::Witness {
                attachment: crate::model::witnesses::WitnessAttachment::Expr(read.span),
                source: crate::model::witnesses::WitnessSource::Builder("skeleton-member".into()),
                payload: crate::model::witnesses::WitnessPayload::Edge(crate::model::witnesses::WitnessAttachment::Place(Box::new(place))),
                span: read.span,
            });
        }
        // A constant read's value is the constant's own binding, the one its
        // declaration's facts land on; a read of a constant another file
        // declares carries the names it may be, for the registry to ask
        // across files (`WitnessPayload::FreeValue`).
        let mut constant_reads: Vec<crate::model::witnesses::Witness> = Vec::new();
        let receiver_of = |recv: &SkelReceiver| {
            match receiver_class[recv.expr.index()].as_ref().filter(|_| names_class[recv.expr.index()]) {
                Some(class) => crate::model::conventions::Invocant::naming_class(&source[recv.bytes.clone()], class.clone()),
                None => places.receiver(recv, &source, &valued),
            }
        };
        let minted: Vec<(crate::model::file_analysis::Ref, &SkelRef)> = self
            .refs
            .iter()
            .filter_map(|r| {
                use crate::model::file_analysis::{RefBinding, RefKind};
                use super::vocab::RefCap;
                let span = Span { start: r.start, end: r.end };
                let mut binding = None;
                // A written member's token is a write: references and
                // highlight tell it from a read.
                let access = r.access;
                let kind = match r.kind {
                    // Under a use-map a call, and an imported name, is pinned
                    // to its function's namespace (`\Lib\f()` → `Lib`).
                    // Elsewhere a qualified call (`fmt::format_to(...)`) is
                    // Perl parity: the whole spelling rides `target_name`,
                    // the qualifier the `Function` binding, and the ref sits
                    // on the bare name token (the rename/highlight unit; also
                    // what claims the `@expr.read.var` at the same start).
                    RefCap::Call | RefCap::Import | RefCap::Constant => {
                        let (kind, table) = match r.kind {
                            RefCap::Import => (RefKind::ImportedName, crate::model::file_analysis::NameTable::Function),
                            RefCap::Constant => (RefKind::Constant, crate::model::file_analysis::NameTable::Constant),
                            _ => (RefKind::FunctionCall, crate::model::file_analysis::NameTable::Function),
                        };
                        let named = free_name(table, &r.name, span);
                        let read = r.access != crate::model::file_analysis::AccessKind::Test;
                        if let (RefKind::Constant, Some((named, _)), true) = (&kind, named.as_ref(), read) {
                            use crate::model::witnesses::{WitnessAttachment as WA, WitnessPayload as WP};
                            let value = r.spelled.unwrap_or(span);
                            let payload = match named.local {
                                Some((_, sid)) => {
                                    let place = crate::model::file_analysis::Place::variable(crate::model::file_analysis::Binding::Lexical(sid));
                                    WP::Edge(WA::Place(Box::new(place)))
                                }
                                None => {
                                    let sep = names.use_map_sep().unwrap_or_default();
                                    WP::FreeValue {
                                        table,
                                        name: named.callee().identity(sep),
                                        fallback: named.fallback().map(|q| q.identity(sep)),
                                    }
                                }
                            };
                            constant_reads.push(crate::model::witnesses::Witness {
                                attachment: WA::Expr(value),
                                source: crate::model::witnesses::WitnessSource::Builder("skeleton".into()),
                                payload,
                                span: value,
                            });
                        }
                        binding = match named {
                            Some((named, _)) => named
                                .pinned()
                                .filter(|f| !f.namespace.is_empty())
                                .map(|f| RefBinding::Function { package: f.namespace.clone() }),
                            None => r.qualifier.clone().map(|package| RefBinding::Function { package }),
                        };
                        kind
                    }
                    // `recv.field` / `recv->field`: a value read. The
                    // invocant types query-time via
                    // `expr_type_whole(invocant_span)`.
                    RefCap::MemberValue => {
                        let recv = r.receiver.as_ref()?;
                        let place = places
                            .access(recv.expr, &valued)
                            .or_else(|| places.access(recv.expr, &tracked))
                            .map(Box::new);
                        let invocant = receiver_of(recv);
                        RefKind::FieldAccess {
                            invocant,
                            invocant_span: Some(recv.span),
                            member_name_span: Span { start: r.start, end: r.end },
                            member_op: r.member_op,
                            place,
                            spaces: r.spaces,
                        }
                    }
                    // `recv.f(…)`: the SAME MethodCall ref core resolves for
                    // Perl `$obj->m`; `find_definition`/`refs_to`/hover all
                    // flow from it.
                    RefCap::MemberCall => {
                        let recv = r.receiver.as_ref()?;
                        let invocant = receiver_of(recv);
                        RefKind::MethodCall {
                            invocant,
                            invocant_span: Some(recv.span),
                            method_name_span: Span { start: r.start, end: r.end },
                            member_op: r.member_op,
                            named_by_string: r.access == crate::model::file_analysis::AccessKind::Test,
                            constructs: r.constructs,
                        }
                    }
                    // A type-position name (`Widget w;`, `struct op* o`, a
                    // base-class clause): the same PackageRef a Perl package
                    // use carries, so type gd/gr ride the Package machinery.
                    RefCap::Type => RefKind::PackageRef,
                    // The object a method runs on, named where its body
                    // spells it: a read of that method's receiver, which
                    // declares nothing and is no variable of the body's. A
                    // body that runs on no object has none to refer to.
                    RefCap::Receiver => {
                        binding = Some(RefBinding::Receiver(object_of.get(r.scope.0 as usize).copied().flatten()?));
                        RefKind::Variable
                    }
                    // A `goto` label resolves through `unordered_refs`; the
                    // remaining kinds stay skeleton-only rows.
                    RefCap::Label
                    | RefCap::Method
                    | RefCap::Var
                    | RefCap::Key => return None,
                };
                Some((crate::model::file_analysis::Ref {
                    kind,
                    span,
                    scope: r.scope,
                    // A construction is keyed by the class it builds where its
                    // receiver token names one (the use-map, the enclosing or
                    // parent class): syntax, known here. A receiver that is a
                    // value (`new $cls`) keeps its token, and a constructor's
                    // references read its class when they are asked.
                    target_name: match r.constructs {
                        true => r
                            .receiver
                            .as_ref()
                            .and_then(|recv| receiver_class[recv.expr.index()].clone())
                            .unwrap_or_else(|| crate::model::conventions::CONSTRUCTED_BY_VALUE.to_string()),
                        false => r.name.clone(),
                    },
                    access,
                    binding,
                    folded_from: None,
                    arg_count: r.arg_count,
                    evaluated_before: None,
                }, r))
            })
            .collect();
        // A call's named arguments follow it, each a key bound to the call
        // (`RefBinding::CallArgKey`): its owner is the callee's named input,
        // read off the call once the callee is in hand.
        let mut refs: Vec<crate::model::file_analysis::Ref> = Vec::with_capacity(minted.len());
        for (call, r) in minted {
            let at = crate::model::witnesses::RefIdx(refs.len() as u32);
            refs.push(call);
            for (name, span) in &r.arg_keys {
                refs.push(crate::model::file_analysis::Ref {
                    kind: crate::model::file_analysis::RefKind::HashKeyAccess { var_text: String::new(), dies_on_undef: false, literal: false },
                    span: *span,
                    scope: r.scope,
                    target_name: name.clone(),
                    access: crate::model::file_analysis::AccessKind::Read,
                    binding: Some(crate::model::file_analysis::RefBinding::CallArgKey { call: at, place: None, arg: None }),
                    folded_from: None,
                    arg_count: None,
                    evaluated_before: None,
                });
            }
        }
        for w in constant_reads {
            bag.push(w);
        }
        // The `(identifier) @expr.read.var` catch-all also fires on a call's
        // function-name (`foo` in `foo()`) and on the name of a def that is
        // itself a variable (`#define LIMIT 3`), neither of which is a bare
        // value read — the first already carries a FunctionCall ref, the
        // second IS the declaration. Don't shadow either with a stray
        // unresolved Variable ref (it would displace the decl from
        // references/highlight). Claims
        // are NAME-keyed (a ref by its unqualified TAIL, so a qualified
        // call's name token still claims the read at its own start): a read
        // spelling a DIFFERENT name at the same start is a different token —
        // the erased-macro re-mint (`ABSL_GUARDED_BY`) must survive the
        // expansion-body ref (`guarded_by`) remapped onto the same call
        // site, or the macro's use vanishes from gr.
        let claimed: std::collections::HashSet<(usize, usize, String)> = refs
            .iter()
            .map(|r| {
                (
                    r.span.start.row,
                    r.span.start.column,
                    r.unqualified_target_name(&names).to_string(),
                )
            })
            .chain(symbols.every().map(|s| {
                (
                    s.selection_span.start.row,
                    s.selection_span.start.column,
                    s.name.clone(),
                )
            }))
            .collect();
        for (name, scope, span, arg_keys) in unresolved_reads {
            if claimed.contains(&(span.start.row, span.start.column, name.clone())) {
                continue;
            }
            if !arg_keys.is_empty() {
                value_call_keys.push((local_refs.len(), arg_keys));
            }
            local_refs.push(crate::model::file_analysis::Ref {
                kind: crate::model::file_analysis::RefKind::Variable,
                span,
                scope,
                target_name: name,
                access: crate::model::file_analysis::AccessKind::Read,
                binding: None,
                folded_from: None,
                arg_count: None,
                evaluated_before: None,
            });
        }
        let base = refs.len();
        refs.extend(local_refs);
        // A value call's named arguments are keys bound to the read it calls,
        // owned by whatever callable the value holds (`callee_of`).
        for (row, keys) in value_call_keys {
            let call = crate::model::witnesses::RefIdx((base + row) as u32);
            let scope = refs[base + row].scope;
            for (name, span) in keys {
                refs.push(crate::model::file_analysis::Ref {
                    kind: crate::model::file_analysis::RefKind::HashKeyAccess { var_text: String::new(), dies_on_undef: false, literal: false },
                    span: *span,
                    scope,
                    target_name: name.clone(),
                    access: crate::model::file_analysis::AccessKind::Read,
                    binding: Some(crate::model::file_analysis::RefBinding::CallArgKey { call, place: None, arg: None }),
                    folded_from: None,
                    arg_count: None,
                    evaluated_before: None,
                });
            }
        }
        // Field/member uses recovered from `#define` bodies (`->op_next`): the
        // receiver is a macro parameter with no type, so resolve the field to
        // its declaring class from THIS file's own field symbols and freeze the
        // class on the ref. Only a name that maps to ONE declaring class is
        // minted — an ambiguous field (same name on two structs) or a
        // cross-file-only field stays silent (documented residual), keeping the
        // over-approximation honest. The frozen `MethodTarget` is exactly what
        // `refs_to`'s member arm reads, so references on the field include the
        // in-body use without needing the invocant to type.
        if !self.macro_body_member_reads.is_empty() {
            // field name → every (declaring class, decl SymbolId). The receiver
            // in a macro body is an untypeable macro parameter, so the class is
            // taken from the field DECL. A name shared by several structs —
            // overwhelmingly a member-block-replicated field (perl5 `op_next` is
            // spliced into every OP struct via `BASEOP`) — is genuinely one
            // logical field; attribute the use to EACH declaring class so a
            // references query on any of them counts it. Per query that is +1
            // (the class-frozen ref matches only that class's target); the
            // over-approximation is only across unrelated same-named fields (a
            // documented, references-tolerant honest over-count, not a wrong
            // "is this a field" — the token IS a field member access).
            let mut field_owners: std::collections::HashMap<
                &str,
                Vec<(&str, crate::model::file_analysis::SymbolId)>,
            > = std::collections::HashMap::new();
            for s in symbols.every() {
                if s.kind == SymKind::Field {
                    if let Some(pkg) = s.package.as_deref() {
                        let v = field_owners.entry(s.name.as_str()).or_default();
                        if !v.iter().any(|(p, _)| *p == pkg) {
                            v.push((pkg, s.id));
                        }
                    }
                }
            }
            let claimed: std::collections::HashSet<(usize, usize)> =
                refs.iter().map(|r| (r.span.start.row, r.span.start.column)).collect();
            for (field, span) in &self.macro_body_member_reads {
                if claimed.contains(&(span.start.row, span.start.column)) {
                    continue;
                }
                let Some(owners) = field_owners.get(field.as_str()) else { continue };
                for (class, sym_id) in owners {
                    // The drill reads a stored member: a value access.
                    refs.push(crate::model::file_analysis::Ref {
                        kind: crate::model::file_analysis::RefKind::FieldAccess {
                            invocant: crate::model::conventions::Invocant::assume_canonical(String::new()),
                            invocant_span: None,
                            member_name_span: *span,
                            member_op: None,
                            place: None,
                            spaces: None,
                        },
                        span: *span,
                        scope: crate::model::file_analysis::ScopeId(0),
                        target_name: field.clone(),
                        access: crate::model::file_analysis::AccessKind::Read,
                        // Local edge (the field decl IS in this file): references
                        // matches on `invocant_class`, and goto-def from the
                        // in-body use lands on `sym_id` — no query-time invocant
                        // typing (the receiver is an untypeable macro parameter).
                        binding: Some(crate::model::file_analysis::RefBinding::Method(
                            crate::model::file_analysis::FrozenReceiver::from_arms(
                                vec![crate::model::file_analysis::MethodTarget::Local {
                                    sym_id: *sym_id,
                                    invocant_class: class.to_string(),
                                }],
                                crate::model::file_analysis::ReceiverSource::Stated,
                                crate::model::file_analysis::ReceiverView::Local,
                            ),
                        )),
                        folded_from: None,
                        arg_count: None,
                        evaluated_before: None,
                    });
                }
            }
        }
        // Implicit receiver (`elided_class`): a bare name in a member body.
        // Its VALUE is the class's member when one answers, looked up at
        // query time across files and up the ancestry: a read projects the
        // class's slot, and a call is an `Invoke` with `member_of` (minted
        // with the call sites above). A field this file declares on the class
        // itself edges straight to its declaration, which keeps a template
        // class's own parameters spelled as themselves.
        //
        // This and the return arms below are pushed before
        // `finalize_post_walk` seals the enrichment baseline; above it, the
        // first enrichment truncates them away.
        //
        // TODO(implicit-receiver-nav): the BINDINGS below read this file's
        // symbols only, so goto-def / references on a bare use of a member
        // declared in a header or a base resolve it as a free name.
        {
            use crate::model::file_analysis::{RefKind, ScopeId};
            use crate::model::witnesses::{Witness, WitnessAttachment as WA, WitnessPayload as WP, WitnessSource};
            let implicit_class = |scope: ScopeId| elided_class.get(scope.0 as usize).and_then(|c| c.as_deref());
            let mut fields: std::collections::HashMap<(&str, &str), (ScopeId, SymbolId)> = Default::default();
            let mut methods: std::collections::HashSet<(&str, &str)> = Default::default();
            for s in symbols.every() {
                let Some(pkg) = s.package.as_deref() else { continue };
                match s.kind {
                    SymKind::Field => {
                        fields.entry((pkg, s.name.as_str())).or_insert((s.scope, s.id));
                    }
                    SymKind::Method => {
                        methods.insert((pkg, s.name.as_str()));
                    }
                    _ => {}
                }
            }
            let mut bare_reads: Vec<(usize, String, Option<(SymbolId, ScopeId)>)> = Vec::new();
            let mut sibling_calls: Vec<(usize, String)> = Vec::new();
            for (i, r) in refs.iter().enumerate() {
                // A read already bound to anything (a local, a spelled
                // receiver) names no member.
                if matches!(r.kind, RefKind::Variable) && r.binding.is_none() {
                    let Some(class) = implicit_class(r.scope) else { continue };
                    let local = fields.get(&(class, r.target_name.as_str())).map(|&(fscope, fsym)| (fsym, fscope));
                    // An instance member is the elided object's; a body
                    // that runs on none reads only its class's own.
                    let instance = local.is_some_and(|(fsym, _)| !symbols[fsym.0 as usize].flags.contains(SymbolFlags::STATIC));
                    if instance && elided_receiver.get(r.scope.0 as usize).copied().flatten().is_none() {
                        continue;
                    }
                    bare_reads.push((i, class.to_string(), local));
                } else if matches!(r.kind, RefKind::FunctionCall) && r.binding.is_none() {
                    let Some(class) = implicit_class(r.scope) else { continue };
                    if methods.contains(&(class, r.target_name.as_str())) {
                        sibling_calls.push((i, class.to_string()));
                    }
                }
            }
            for (i, class, local) in bare_reads {
                // Pushed after the read's own edge to the name's `Variable`,
                // so the member answers first and a name no member answers (a
                // global, an enumerator) keeps that edge's value. The binding
                // answers goto-def / references / rename; one without the
                // other is the projection disagreement the consistency net
                // flags as I4.
                let name = refs[i].target_name.clone();
                let payload = match local {
                    Some((fsym, fscope)) => {
                        refs[i].bind_symbol(fsym);
                        WP::Edge(WA::Variable { name, scope: fscope })
                    }
                    None => WP::Projected {
                        base: WA::TypeName(class),
                        step: crate::model::witnesses::ProjectionStep::ValueHop {
                            member: name,
                            spaces: crate::model::file_analysis::SpaceAsk::only(
                                crate::model::conventions::member_spaces_for(self.language).values,
                            ),
                        },
                    },
                };
                bag.push(Witness {
                    attachment: WA::Expr(refs[i].span),
                    source: WitnessSource::Builder("implicit_field_read".into()),
                    payload,
                    span: refs[i].span,
                });
            }
            // A bare sibling call pinned to the class resolves through the same
            // package-scoped callable lookup a qualified `Class::foo()` uses. A
            // name no member answers stays free.
            for (i, class) in sibling_calls {
                refs[i].bind_function_package(class);
            }
        }
        // Implicit return: a callable whose syntax declares no return takes
        // its type from what it returns. `return_sites` is the extractor's
        // language-blind record (enclosing scope, returned expression); each
        // site becomes an arm of the nearest owning callable. One whose
        // declaration may leave something out has arms too, which only that
        // declaration reads.
        {
            use crate::model::witnesses::{Witness, WitnessAttachment as WA, WitnessPayload as WP, WitnessSource};
            // Decided once per callable, from the bag as the declarations left
            // it: this loop writes the very `Symbol` witnesses a live check
            // would read, so the first arm would block every later one.
            let mut undeclared: std::collections::HashMap<SymbolId, bool> = Default::default();
            // A callable that yields returns its language's generator, so
            // its `return` arms type nothing; a declared return still
            // answers first. Pushed before the arms, which then read it as
            // a declaration.
            for (scope, span, class) in &self.class_returns {
                let Some(sid) = owning_callable(&self.scopes, *scope) else { continue };
                let open = *undeclared
                    .entry(sid)
                    .or_insert_with(|| bag.for_attachment(&WA::Symbol(sid)).is_empty());
                if open {
                    bag.push(Witness {
                        attachment: WA::Symbol(sid),
                        source: WitnessSource::Builder("class_return".into()),
                        payload: StatedType::class(class.clone()).into(),
                        span: *span,
                    });
                    undeclared.insert(sid, false);
                }
            }
            let tested = crate::model::file_analysis::TestedRegions::of(&self.control, &self.control_bounds);
            let mut linked: std::collections::HashSet<WA> = Default::default();
            for (ret_scope, ret_span) in &self.return_sites {
                let Some(sid) = owning_callable(&self.scopes, *ret_scope) else { continue };
                let first = !undeclared.contains_key(&sid);
                let open = *undeclared
                    .entry(sid)
                    .or_insert_with(|| bag.for_attachment(&WA::Symbol(sid)).is_empty());
                if !open && !filled.contains(&sid) {
                    continue;
                }
                // A way out goes with the others under the nearest test, and
                // those are together one way out under the test around it, so
                // it states no test but its own (`docs/adr/return-expr.md`
                // §Tests).
                let body = crate::model::file_analysis::callable_reach(&self.scopes, *ret_scope).last().map(|b| self.scopes[b.0 as usize].span);
                let around: Vec<_> = body.into_iter().flat_map(|body| tested.around(*ret_span, body)).collect();
                let set = |i: usize| match around.get(i) {
                    Some(o) => WA::ReturnArmsUnder { sub: sid, cond: o.cond, holds: o.holds },
                    None => WA::SymbolReturnArm(sid),
                };
                let mut way = |into, payload, span| bag.push(Witness { attachment: into, source: WitnessSource::Builder("return_arm".into()), payload, span });
                way(set(0), WP::Edge(WA::Expr(*ret_span)), *ret_span);
                for (i, o) in around.iter().enumerate().take_while(|&(i, _)| linked.insert(set(i))) {
                    way(set(i + 1), WP::Edge(set(i)).under(o.tests.clone()), o.cond);
                }
                // One chain edge per callable; its arms accumulate under it.
                if first && open {
                    bag.push(Witness {
                        attachment: WA::Symbol(sid),
                        source: WitnessSource::Builder("return_arm_chain".into()),
                        payload: WP::Edge(WA::SymbolReturnArm(sid)),
                        span: *ret_span,
                    });
                }
            }
        }
        let mut packages: std::collections::HashMap<
            String,
            crate::model::file_analysis::PackageFacts,
        > = std::collections::HashMap::new();
        // The order members are looked up in: a mixin's stand in place of
        // what the class inherits, wherever each is written.
        #[cfg(any(test, feature = "php"))]
        for p in self.parents.extract_if(.., |p| p.edge == ParentEdge::Forward) {
            packages.entry(p.child).or_default().forwards.push(p.parent);
        }
        let (mixins, inherited): (Vec<_>, Vec<_>) = self.parents.iter().partition(|p| p.edge == ParentEdge::Mixin);
        for p in mixins.into_iter().chain(inherited) {
            packages.entry(p.child.clone()).or_default().parents.push(p.parent.clone());
        }
        for (id, source) in renames {
            symbols.edit(id, |sym| {
                if let crate::model::file_analysis::SymbolDetail::Sub { installs, .. } = sym.detail {
                    *installs = Some(Box::new(source));
                }
            });
        }
        // A class that defers its obligations to a composer (an interface, a
        // trait, an abstract class) is a role, and each contract it declares
        // is a require of it (docs/adr/role-contracts.md).
        for sym in symbols.every() {
            let defers = SymbolFlags::INTERFACE | SymbolFlags::TRAIT | SymbolFlags::ABSTRACT;
            if sym.kind == SymKind::Class && sym.flags.intersects(defers) {
                let facts = packages.entry(sym.name.clone()).or_default();
                facts.is_role = true;
                facts.flavor |= sym.flags & defers;
            }
            if sym.flags.contains(SymbolFlags::CONTRACT) {
                if let Some(pkg) = &sym.package {
                    let requires = &mut packages.entry(pkg.clone()).or_default().requires;
                    if !requires.contains(&sym.name) {
                        requires.push(sym.name.clone());
                    }
                }
            }
        }
        let pack = crate::model::file_analysis::PackFacts {
            names: std::mem::take(&mut self.names),
            // Specialization family edges (spec → primary). NOT an inheritance
            // edge: a spec inherits nothing from its primary (it replaces
            // wholesale), so member resolution must never fall through this
            // edge — only the graph's `Specializes` family view reads it.
            specializes: self.specializations.drain(..).collect(),
            // Per-class ordered template params — the substitution axis the
            // dispatch ladder + field substitution read (methods already carry
            // `ParamOf` witnesses from the writeback above).
            template_params,
            // Include/import path tokens carry a span so goto-def can resolve
            // the header (the bare `imports` list is span-less). Resolution to
            // an absolute path happens where the file path is in hand (the
            // driver), which also fills `macro_defs` / `include_closure`.
            include_directives: self
                .import_sites
                .drain(..)
                .map(|(raw, span)| crate::model::file_analysis::IncludeDirective {
                    span,
                    raw,
                    target: None,
                })
                .collect(),
            use_rows: std::mem::take(&mut self.use_rows),
            domain_sites: std::mem::take(&mut self.domain_sites),
            moved_from: move_sites,
            control_regions: std::mem::take(&mut self.control_regions).into(),
            param_regions: std::mem::take(&mut self.param_regions).into(),
            ..Default::default()
        };
        let sub_needs = declared_needs(&self.symbols, &symbols, std::mem::take(&mut self.taken_types));
        let fold_ranges = fold_ranges_of(&self.scopes);
        let ref_delegates = stamp_delegates(&refs, &names);
        let mut fa = FileAnalysis::new(FileAnalysisParts {
            fold_ranges,
            reexport_modules: std::mem::take(&mut self.reexport_modules),
            scopes: self.scopes,
            symbols,
            refs,
            ref_delegates,
            witnesses: bag,
            packages: packages.into(),
            pack,
            flow_edges: std::mem::take(&mut self.flow_edges),
            namespace_ranges: std::mem::take(&mut self.namespace_ranges),
            unreadable: std::mem::take(&mut self.unreadable),
            ignores: std::mem::take(&mut self.ignores),
            file_loads: std::mem::take(&mut self.file_loads),
            sub_needs,
            ..Default::default()
        });
        fa.language = self.language.to_string();
        // The extractor keys a variable's facts to the scope they were made
        // in; the assembled analysis knows each name's binding.
        fa.bind_variable_witnesses();
        // A stored variable may change past a callable's entry and each
        // call; those writes cut what a test proves of it, as a rebind does.
        let untraced = fa.lay_untraced_writes(&self.control.bodies);
        fa.bind_variable_regions(std::mem::take(&mut self.variable_regions), &self.control, &untraced);
        // A write to a part of a variable is a delta on the place it binds,
        // and a construct holding it joins the variable past it.
        let (tokens, key_writes): (Vec<Span>, Vec<_>) = std::mem::take(&mut self.key_writes).into_iter().unzip();
        let bindings: Vec<_> = key_writes.iter().map(|w| fa.variable_binding_of(&w.var_text, w.span.start, w.scope)).collect();
        crate::model::witnesses::emit_mutation_extension_witnesses(
            &mut fa.witnesses,
            crate::model::conventions::member_spaces_for(self.language).values,
            &fa.scopes,
            &key_writes,
            &bindings,
            |_| crate::model::file_analysis::ListForm::Ref,
            false,
        );
        let parts: Vec<crate::model::file_analysis::PartWrite> = key_writes
            .iter()
            .zip(tokens)
            .filter(|(w, _)| !w.escapes())
            .map(|(w, token)| crate::model::file_analysis::PartWrite { name: w.var_text.clone(), scope: w.scope, at: w.span.start, token })
            .collect();
        let guards = guard_facts(&fa, guards, guard_places, std::mem::take(&mut self.control_bounds), disturbances.as_ref(), &untraced);
        let handed_on = crate::model::file_analysis::handed_on(key_writes.iter().zip(bindings.iter().map(|(b, _)| b)));
        fa.assemble_joins(&std::mem::take(&mut self.control), guards, disturbances.as_ref(), member_stores, &parts, &untraced, &handed_on);
        // Seal base_*_count so a later enrich pass (the CLI/--batch path
        // runs it unconditionally) truncates to the FULL analysis, not to
        // zero — otherwise enrichment wipes every pack-language symbol.
        fa.finalize_post_walk();
        // Last, over the assembled analysis: an owner is a type, and the
        // registry answers types from the whole bag. The member writes settle
        // first, so a slot's owner is read off settled receivers (a slot is
        // the write itself, never a member the settling resolves to).
        settle_member_writes(&mut fa, member_writes, &class_scopes);
        declare_slots(&mut fa, slot_writes, &class_scopes);
        fa.lay_unseen_member_writes();
        fa
    }
}

/// The free names a call or a constant read written at a use-map site may
/// name in its table: the language's lookup order over them
/// (`UseMap::free_name_ladder`; a token inside a row of the table names
/// that row's), and the first of them this file declares, which stands for
/// the rest — PHP runs the namespace's function where it is declared and
/// only then the global one, and reads its constants the same way.
struct FreeCall {
    ladder: Vec<crate::model::file_analysis::QualifiedName>,
    local: Option<(usize, crate::model::file_analysis::SymbolId)>,
}

impl FreeCall {
    fn named(
        map: &crate::model::file_analysis::UseMap,
        table: crate::model::file_analysis::NameTable,
        lookup: super::FreeNameLookup,
        rows: &[crate::model::file_analysis::UseRow],
        written: &str,
        at: Span,
        declared: &FreeNames,
    ) -> Self {
        let ladder = match crate::model::file_analysis::row_covering(rows, &at).filter(|row| row.binds_in(table)) {
            Some(row) => vec![row.name.clone()],
            None => map.free_name_ladder(table, written, lookup),
        };
        let local = ladder
            .iter()
            .enumerate()
            .find_map(|(i, f)| declared.get(&(table, f.namespace.as_str(), f.leaf.as_str())).map(|&sid| (i, sid)));
        FreeCall { ladder, local }
    }

    /// The name the site names when it names one for certain: the one this
    /// file declares, or the only one the spelling can name.
    fn pinned(&self) -> Option<&crate::model::file_analysis::QualifiedName> {
        match self.local {
            Some((i, _)) => self.ladder.get(i),
            None => self.ladder.first().filter(|_| self.ladder.len() == 1),
        }
    }

    /// The name the call's `Invoke` looks up: the declared one, else the
    /// first the language tries.
    fn callee(&self) -> &crate::model::file_analysis::QualifiedName {
        &self.ladder[self.local.map_or(0, |(i, _)| i)]
    }

    /// The name looked up when nothing declares `callee`, for a call this
    /// file does not resolve: the language's next.
    fn fallback(&self) -> Option<&crate::model::file_analysis::QualifiedName> {
        self.local.is_none().then(|| self.ladder.get(1)).flatten()
    }
}

/// A file's free names by (table, namespace, leaf); the global namespace
/// is `""`.
type FreeNames<'a> =
    std::collections::HashMap<(crate::model::file_analysis::NameTable, &'a str, &'a str), crate::model::file_analysis::SymbolId>;

/// The callable whose body a scope sits in: the nearest callable around it
/// (`callable_reach`), so a return in a closure is the closure's, and one
/// that names no callable owns nothing.
fn owning_callable(
    scopes: &[crate::model::file_analysis::Scope],
    scope: crate::model::file_analysis::ScopeId,
) -> Option<crate::model::file_analysis::SymbolId> {
    let body = crate::model::file_analysis::callable_reach(scopes, scope).last()?;
    scopes.get(body.0 as usize).filter(|s| s.kind.is_callable())?.owner
}

/// Settle each write through a receiver. Its owner is the class the
/// receiver is typed as at the write, asked of the assembled analysis's own
/// registry (`inferred_type_via_bag`): the receiver parameter's class, an
/// annotated parameter's or local's annotation, a local's value
/// (`o = Counter()`). A write through an untyped receiver declares nothing.
/// A write declares the slot only when neither its class nor an ancestor
/// already declares the name — a class-body binding, a member, an earlier
/// slot of the class, or any slot write of an ancestor's — and every other
/// write stays the reference to that member it already is.
///
/// Runs after `finalize_post_walk`, adopting the slots into the sealed
/// baseline: it is the latest point a fact of the build can land. Anything
/// later is enrichment, which truncates back to that baseline.
///
/// TODO(slot-owner-deferred): an owner only the index can name — a
/// receiver typed by another file, a parent declared in another file — is
/// still decided here without it, so the declare rule sees the file's own
/// classes alone. The target is Perl's shape: the write is a ref whose
/// owner is a late binding (`cursor_queries.rs` `key_owner`, which reads
/// the lexical's type with the index), and "declared" becomes the first write
/// whose decided owner is the class, possibly on the query-delayed-facts
/// deferred carrier.
///
/// TODO(assigned-unify): `unify_assigned` (extraction) is this rule for
/// variables over the write lookup chain. The two become one pass once a
/// slot's owner is a late binding too (`TODO(slot-owner-deferred)`): until
/// then a slot's owner needs the assembled analysis, a variable's does not.
fn declare_slots(
    fa: &mut crate::model::file_analysis::FileAnalysis,
    mut writes: Vec<SlotWrite>,
    class_scopes: &[(String, crate::model::file_analysis::ScopeId)],
) {
    use crate::model::file_analysis::{class_or_ancestor, SymKind};
    if writes.is_empty() {
        return;
    }
    writes.sort_by_key(|w| (w.symbol.name_start.row, w.symbol.name_start.column));
    // Each write's owner, by the receiver's type at the write.
    let _answer_memo = crate::model::witnesses::FoldMemoScope::enter();
    let owners: Vec<Option<String>> = writes
        .iter()
        .map(|w| {
            fa.variable_top(&w.receiver, crate::model::witnesses::ReadPoint::position(w.symbol.start), None)
                .and_then(|t| t.class_name().map(str::to_string))
        })
        .collect();
    let written: std::collections::HashSet<(&str, &str)> = writes
        .iter()
        .zip(&owners)
        .filter_map(|(w, o)| Some((o.as_deref()?, w.symbol.name.as_str())))
        .collect();
    let mut accepted: std::collections::HashSet<(String, String)> = Default::default();
    let mut slots = Vec::new();
    for (w, owner) in writes.iter().zip(&owners) {
        let Some(class) = owner else { continue };
        let name = w.symbol.name.as_str();
        let declares = |c: &str| {
            fa.symbols().named_in(name, Some(c)).any(|m| {
                matches!(m.kind, SymKind::Field | SymKind::Sub | SymKind::Method)
            }) || accepted.contains(&(c.to_string(), name.to_string()))
                || (c != class && written.contains(&(c, name)))
        };
        if class_or_ancestor(class, &fa.packages, declares) {
            continue;
        }
        accepted.insert((class.clone(), name.to_string()));
        let mut s = w.symbol.clone();
        s.package = Some(class.clone());
        if let Some((_, scope)) = class_scopes.iter().find(|(c, _)| c == class) {
            s.scope = *scope;
        }
        slots.push(skel_symbol(0, &s));
    }
    fa.adopt_path_symbols(slots);
}

/// Each member write is an assignment to the member of the class its
/// receiver's value is, asked of the assembled analysis's own registry, as
/// `declare_slots` asks for a slot's owner. A member this file declares on
/// that class or an ancestor takes the write the way a variable takes one:
/// into its declaration's place, whose declared bound caps what flows in.
/// Any other member — an instance slot, or one declared in another file —
/// takes it on `Member{owner, name, Holds}`, the attachment a member
/// read's `ValueHop` chases, where every write is one arm of the slot's
/// value. A write through a receiver of no known class states nothing.
///
/// Class-wide, as a member declaration's value is: a method above
/// `__init__` reads what `__init__` writes.
///
/// TODO(member-write-declared-elsewhere): a write to a member declared in
/// another file (a parent's annotated attribute) lands on the writer's
/// `Holds` member, and an answer there is found before the declaring file's, so
/// the write's value shadows the declared type. Deciding the declaration
/// needs the index, the same deferral as `TODO(slot-owner-deferred)`.
fn settle_member_writes(
    fa: &mut crate::model::file_analysis::FileAnalysis,
    writes: Vec<MemberWrite>,
    class_scopes: &[(String, crate::model::file_analysis::ScopeId)],
) {
    // A receiver can be a member another write fills (`self.a.b = v` reads
    // `a`, which `self.a = A()` writes), so the writes settle to a fixed
    // point: each round re-derives every write against the bag the rounds
    // before it left, and keeps only what no earlier round stated. The
    // rounds accumulate rather than clear-and-emit: a write whose value
    // retypes its own receiver (redis `it->lp.lp = o->ptr`, where `lp`
    // names both the struct member and its field) flips its owner every
    // round, and a replacing pass never settles. A write a later round
    // retypes keeps the owner an earlier one gave it too, an
    // over-approximation that ends once no round adds a fact.
    if writes.is_empty() {
        return;
    }
    let _t = crate::util::ghost_stats::ScopedNs::start("member_write::settle");
    let mut stated = Default::default();
    // A declared bound stands in for a value no round has found yet only
    // once the rounds stop finding values: filled in earlier, it would be
    // kept beside the value a later round finds (docs/adr/declared-bounds.md
    // §Monotonicity). A file that declares no type has no bound to defer.
    let mut rounds = 0;
    if fa.witnesses.has_bounds() {
        rounds += crate::model::witnesses::with_bounds_unfilled(|| settle_rounds(fa, &writes, class_scopes, &mut stated));
    }
    rounds += settle_rounds(fa, &writes, class_scopes, &mut stated);
    // Once per file, so attributing to the file is cheap: which file pays
    // the rounds is the question the counters answer.
    for (tag, n) in [("member_write::writes", writes.len() as u64), ("member_write::rounds", rounds)] {
        crate::util::ghost_stats::count_by(tag, n);
        crate::util::ghost_stats::count_for_file(tag, n);
    }
}

/// `settle_member_writes`' rounds, to a fixed point over `stated`; the
/// number of rounds run.
fn settle_rounds(
    fa: &mut crate::model::file_analysis::FileAnalysis,
    writes: &[MemberWrite],
    class_scopes: &[(String, crate::model::file_analysis::ScopeId)],
    stated: &mut std::collections::HashSet<(crate::model::witnesses::WitnessAttachment, ExprId)>,
) -> u64 {
    use crate::model::witnesses::{Witness, WitnessAttachment as WA, WitnessPayload as WP, WitnessSource};
    let mut rounds = 0u64;
    for _ in 0..=writes.len() {
        rounds += 1;
        let mut values = Vec::new();
        // A round reads one bag: receivers share what their types are made
        // of, and `$this` at each write is asked on the writes before it.
        let _answer_memo = crate::model::witnesses::FoldMemoScope::enter();
        for w in writes {
            let Some(class) =
                fa.expr_top(w.receiver, None).and_then(|t| t.classes(&fa.classes_in_reach(None)).hoped().map(str::to_string))
            else {
                continue;
            };
            let want = crate::model::file_analysis::MemberKind {
                mode: crate::model::file_analysis::MemberMode::Value,
                spaces: Some(w.spaces),
            };
            let declared = match fa.resolve_member_in_ancestors(&class, &w.member, None, want) {
                Some(crate::model::file_analysis::MethodResolution::Local { sym_id, .. }) => Some(fa.symbol(sym_id)),
                _ => None,
            }
            // Only a declared member has a place; a key a write itself
            // minted (python's `self.x = …` HashKeyDef) is the write.
            // TODO(member-bound-across-files): a member declared in another
            // file lands its writes on the class's `Member` here, which its
            // declaration's bound (on the declared place, in that file) never
            // caps, so `l->head = NULL` joins `Numeric` into a `cb *head`
            // (docs/adr/declared-bounds.md).
            .filter(|m| m.kind == crate::model::file_analysis::SymKind::Field);
            let (attachment, scope) = match declared {
                Some(m) => (WA::Place(Box::new(fa.declared_place(m.id))), Some(m.scope)),
                None => (
                    WA::holds_of(class.clone(), w.spaces.in_order().next().unwrap_or(fa.member_spaces().values), w.member.clone()),
                    class_scopes.iter().find(|(c, _)| *c == class).map(|&(_, scope)| scope),
                ),
            };
            if !stated.insert((attachment.clone(), w.place)) {
                continue;
            }
            values.push(Witness {
                attachment,
                source: WitnessSource::Builder(MEMBER_WRITE.into()),
                payload: WP::Edge(WA::Expr(w.value)),
                span: scope.map_or(w.value, |scope| fa.scope(scope).span),
            });
        }
        if values.is_empty() {
            break;
        }
        fa.adopt_witnesses(values);
    }
    rounds
}

const MEMBER_WRITE: &str = "member_write";

/// Each parameter with which of a call's arguments it takes. The receiver's
/// is no argument.
pub(super) fn taken(params: &[SkelParam]) -> impl Iterator<Item = (&SkelParam, crate::model::witnesses::Takes)> {
    use crate::model::file_analysis::ParamPass;
    use crate::model::witnesses::Takes;
    let names = move || params.iter().filter_map(|p| p.info.label().map(str::to_string)).collect::<Vec<_>>();
    let written = params.iter().filter(|p| !p.info.is_invocant());
    let places = crate::model::file_analysis::arguments_of(params.iter().map(|p| &p.info));
    written.zip(places).map(move |(p, (info, place))| {
        let from = place.unwrap_or(0);
        let takes = match info.pass {
            ParamPass::RestPositional => Takes::Places { from, beside: None },
            ParamPass::Rest => Takes::Places { from, beside: Some(names()) },
            ParamPass::RestNamed => Takes::Names { but: names() },
            ParamPass::Positional | ParamPass::Either | ParamPass::Named => Takes::One { place, name: info.label().map(str::to_string) },
        };
        (p, takes)
    })
}

/// A parameter: the variable it binds, where, and what it holds.
type EnteredBy = (String, Point, crate::model::witnesses::Parameter);

/// The callable `says`, which says what the symbol `of` leaves in the
/// variable it takes by reference as its parameter `param`.
struct Left {
    says: crate::model::file_analysis::SymbolId,
    of: usize,
    param: usize,
}

impl SkeletonAnalysis {
    /// Declare, beside each callable that takes the caller's own variables,
    /// what it leaves in them (`conventions::left_name`): once by the place a
    /// call passes one at and once by the name.
    fn declare_left(&mut self) -> Vec<Left> {
        use crate::model::file_analysis::SymbolId;
        use crate::model::witnesses::Takes;
        let mut left = Vec::new();
        let mut beside = Vec::new();
        for (of, skel) in self.symbols.iter().enumerate() {
            let params = skel.params.as_deref().unwrap_or_default();
            if !matches!(skel.kind, DefCap::Sub | DefCap::Method) || !params.iter().any(|p| p.by_reference) {
                continue;
            }
            let callable = (!skel.flags.contains(SymbolFlags::CONSTRUCTOR)).then_some(skel.name.as_str());
            let at = Span { start: skel.name_start, end: skel.name_end };
            for (param, (p, takes)) in taken(params).enumerate() {
                let Takes::One { place, name } = takes else { continue };
                for argument in place.map(|p| p.to_string()).into_iter().chain(name).filter(|_| p.by_reference) {
                    left.push(Left { says: SymbolId((self.symbols.len() + beside.len()) as u32), of, param });
                    beside.push(skel.beside(crate::model::conventions::left_name(callable, &argument), at, p.leaves.clone()));
                }
            }
        }
        self.symbols.extend(beside);
        left
    }
}

/// Each parameter of `callable`.
fn parameters(callable: crate::model::file_analysis::SymbolId, params: &[SkelParam]) -> Vec<EnteredBy> {
    use crate::model::witnesses::{Parameter, WitnessAttachment};
    let parameter = |(p, takes): (&SkelParam, _)| {
        Some((p.binds.clone(), p.info.binding_site?, Parameter { callable, takes, default: p.default.map(WitnessAttachment::Expr), handed: None }))
    };
    taken(params).filter_map(parameter).collect()
}

/// What each function and method that types its parameters needs of the
/// arguments they take (`docs/adr/argument-needs.md`), in source order.
fn declared_needs(
    skels: &[SkelSymbol],
    symbols: &crate::model::file_analysis::SymbolTable,
    taken_types: Vec<(String, crate::model::file_analysis::ScopeId, StatedType)>,
) -> Vec<crate::model::file_analysis::SubNeeds> {
    use crate::model::file_analysis::{ArgumentUse, SubNeeds};
    use crate::model::witnesses::Takes;
    let mut types: std::collections::HashMap<_, _> = taken_types.into_iter().map(|(name, scope, t)| ((scope, name), t)).collect();
    if types.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<SubNeeds> = Vec::new();
    // A call of a name declared twice may run either.
    let declared_once = |sym: &crate::model::file_analysis::Symbol| symbols.callables_in(&sym.name, sym.package.as_deref()).nth(1).is_none();
    for (sym, skel) in symbols.every().zip(skels).filter(|(sym, _)| declared_once(sym)) {
        let (DefCap::Sub | DefCap::Method, Some(params), Some(scope)) = (&skel.kind, &skel.params, skel.body) else { continue };
        let receiver = u32::from(skel.kind == DefCap::Method);
        let uses: Box<[_]> = taken(params)
            .filter_map(|(p, takes)| {
                let Takes::One { place: Some(place), .. } = takes else { return None };
                let t = types.remove(&(scope, p.binds.clone()))?;
                Some((u16::try_from(place + receiver).ok()?, ArgumentUse::Declared(Box::new(t.into()))))
            })
            .collect();
        if !uses.is_empty() {
            rows.push(SubNeeds { at: sym.span.start, names: Box::new([sym.name.as_str().into()]), uses, hands: Box::new([]) });
        }
    }
    rows.sort_by_key(|row| row.at);
    rows.dedup_by_key(|row| row.at);
    rows
}

/// What a call gives the parameter that binds `name`: one value of those a
/// rest parameter takes, as its declared type is.
#[cfg(any(test, feature = "php"))]
pub(super) fn given(params: &[SkelParam], name: &str) -> Option<crate::model::witnesses::ReturnExpr> {
    use crate::model::witnesses::{ReturnExpr, ValueRead, WitnessAttachment};
    let (p, takes) = taken(params).find(|(p, _)| p.binds == name)?;
    let default = p.default.map(|d| Box::new(ReturnExpr::Of(WitnessAttachment::Expr(d))));
    let given = ReturnExpr::Given { takes, default };
    Some(match p.info.pass.is_rest() {
        true => ReturnExpr::Read(ValueRead::Element, Box::new(given)),
        false => given,
    })
}

/// The model symbol a skeleton def mints, as the `i`-th symbol.
fn skel_symbol(i: usize, s: &SkelSymbol) -> crate::model::file_analysis::Symbol {
    use crate::model::file_analysis::{Symbol, SymbolDetail, SymbolId};
    Symbol {
        id: SymbolId(i as u32),
        name: s.name.clone(),
        kind: s.kind.sym_kind(),
        span: Span { start: s.start, end: s.end },
        selection_span: Span { start: s.name_start, end: s.name_end },
        scope: s.scope,
        package: s.package.clone(),
        // A slot is its class's instance key, as Perl's `$self->{k}`.
        detail: match (s.kind, &s.package) {
            (DefCap::Slot, Some(class)) => SymbolDetail::HashKeyDef {
                owner: crate::model::file_analysis::HashKeyOwner::Class(class.clone()),
                is_dynamic: false,
            },
            // A callable whose parameter list the document states.
            (DefCap::Sub | DefCap::Method | DefCap::Anon, _) if s.params.is_some() || s.gives_name_to.is_some() => SymbolDetail::Sub {
                params: s.params.iter().flatten().map(|p| p.info.clone()).collect(),
                is_method: s.kind == DefCap::Method,
                doc: None,
                opaque_return: false,
                is_constant: false,
                lexical: false,
                returns_own_keys: false,
                installs: None,
                prototype: None,
            },
            _ => SymbolDetail::None,
        },
        namespace: crate::model::file_analysis::Namespace::Language,
        presentation: crate::model::file_analysis::Presentation {
            // An include-guard `#define` is compilation plumbing,
            // not a program entity — folded from listing views but
            // still resolvable (rule #7), as is a callable only the engine
            // asks for. The listing verdict is stamped here so warm stub
            // rebuilds mint it identically.
            hide_in_outline: (symbol_flags_of(s.kind, &s.attributes) | s.flags)
                .intersects(SymbolFlags::INCLUDE_GUARD | SymbolFlags::UNSPELLED),
            deprecation: None,
            doc: s.doc.clone(),
            display: None,
            listing: crate::model::file_analysis::Presentation::listing(s.spelled.clone(), None),
        },
        attributes: {
            let mut a = s.attributes.clone();
            // The kind's marker (`union` for the hover-overlay /
            // outline-nesting consumers) — a value-borne property,
            // never a name test.
            a.extend(s.kind.marker().map(str::to_string));
            a
        },
        flags: symbol_flags_of(s.kind, &s.attributes) | s.flags,
        member_space: s.member_space,
        declared_with: None,
        deref_stack: s.deref_stack.clone(),
        arity: s.arity,
        in_force: None,
    }
}

/// The closed flag set a pack symbol carries, from the skeleton's kind and
/// the pack's attribute vocabulary — the ONE place a pack's attribute
/// spellings become model facts (rule #12: the model asks the flag, never
/// the string).
fn symbol_flags_of(kind: DefCap, attributes: &[String]) -> SymbolFlags {
    let mut flags = SymbolFlags::empty();
    if let Some(f) = kind.marker().and_then(|m| SymbolFlags::try_from(m).ok()) {
        flags.insert(f);
    }
    // A variable an assignment declares is its callable's from the top of
    // the body (`defs::unify_assigned`).
    if kind == DefCap::Assigned {
        flags.insert(SymbolFlags::SCOPE_WIDE);
    }
    // A `@sym.attr` token is source text (cpp's `register`, a php `#[Attr]`
    // name): a spelling the table does not know is display-only, never an
    // error — the query-DECLARED spellings are validated at overlay compile.
    for a in attributes {
        if let Ok(f) = SymbolFlags::try_from(a.as_str()) {
            flags.insert(f);
        }
    }
    flags
}

/// Folding follows the scopes the document minted, so an editor folds the
/// same structure navigation walks: every multi-line scope but the file is
/// a region, one per line pair (a definition and its body block often span
/// the same lines).
fn fold_ranges_of(scopes: &[crate::model::file_analysis::Scope]) -> Vec<crate::model::file_analysis::FoldRange> {
    use crate::model::file_analysis::{FoldKind, FoldRange, ScopeKind};
    let mut lines: Vec<(usize, usize)> = scopes
        .iter()
        .filter(|sc| !matches!(sc.kind, ScopeKind::File))
        .map(|sc| (sc.span.start.row, sc.span.end.row))
        .filter(|(start, end)| end > start)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
        .into_iter()
        .map(|(start_line, end_line)| FoldRange { start_line, end_line, kind: FoldKind::Region })
        .collect()
}

/// The guard records as facts about places: a member subject at the place
/// its token roots, a variable at its binding where the test reads it.
fn guard_facts(
    fa: &crate::model::file_analysis::FileAnalysis,
    records: Vec<GuardRecord>,
    members: Vec<Option<crate::model::file_analysis::Place>>,
    bounds: std::collections::HashMap<crate::model::file_analysis::Span, tree_sitter::Point>,
    disturbances: Option<&crate::model::file_analysis::PlaceDisturbanceIndex>,
    untraced: &[crate::model::file_analysis::UntracedWrite],
) -> crate::model::file_analysis::GuardFacts {
    use crate::model::file_analysis::{still_proved, Place};
    let rebinds = records.iter().any(|g| matches!(g.fact, GuardFact::Untaken(_))).then(|| fa.rebind_index_with(untraced));
    let mut out = crate::model::file_analysis::GuardFacts { bounds, ..Default::default() };
    for (g, member) in records.into_iter().zip(members) {
        let place = match (member, &g.variable) {
            (Some(p), _) => p,
            (None, Some(name)) => Place::variable(fa.variable_binding_of(name, g.subject.start, g.scope).0),
            (None, None) => continue,
        };
        match g.fact {
            GuardFact::Seed => out.seeds.push((g.of, place, g.scope)),
            GuardFact::Untaken(payload) => {
                let writes = if place.is_variable() { rebinds.as_ref() } else { disturbances };
                if still_proved(&[g.since], |over| writes.and_then(|idx| idx.earliest_in(&place, over))) {
                    out.untaken.push((g.of, place, payload));
                }
            }
            GuardFact::Narrowed(arm) => {
                out.narrowed.hold(place, arm);
            }
        }
    }
    out
}
