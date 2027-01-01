//! Single-walk tree-sitter visitor that builds a FileAnalysis.
//!
//! One depth-first walk populates scopes, symbols, refs, type constraints,
//! and fold ranges. Post-passes resolve hash key owners and variable refs.

use std::sync::Arc;

use tree_sitter::{Node, Point, Tree};

pub(super) use crate::cst::{Field, Kind, NodeExt};
use crate::cst::{fq_tail_span, node_to_span, Choices, KnownText};
use crate::model::file_analysis::*;
use crate::model::witnesses::{RefIdx, ScalarUse, StatedType};

/// A ready-to-parse tree-sitter Parser for the Perl grammar — the one
/// constructor every parse site (resolver, document, CLI, the s///e
/// replacement parse, `isa` strings, cpanfiles, plugin pattern examples)
/// shares (`layering_tests::perl_parsers_come_from_create_parser`). Lives in the builder layer: the resolver
/// calling down is fine, the builder reaching up was not.
pub fn create_parser() -> tree_sitter::Parser {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .expect("failed to set Perl language");
    parser
}

/// Run `f` with this thread's reused Perl parser. The build parses fragments
/// per site (every `isa => '…'` string, each `s///e` replacement, a `__DATA__`
/// section), and a fresh parser per fragment re-allocates its stacks and
/// lexer each time. Included ranges are reset afterwards, so a
/// range-restricted parse never leaks into the next caller.
pub(crate) fn with_fragment_parser<R>(f: impl FnOnce(&mut tree_sitter::Parser) -> R) -> R {
    thread_local! {
        static PARSER: std::cell::RefCell<tree_sitter::Parser> =
            std::cell::RefCell::new(create_parser());
    }
    PARSER.with(|p| {
        let mut p = p.borrow_mut();
        let out = f(&mut p);
        let _ = p.set_included_ranges(&[]);
        out
    })
}
use crate::build::plugin::{self, PluginRegistry};

pub use crate::build::plugin::plugin_registry;

/// Flow-sensitive narrowing: guard recognition + span-scoped emission.
/// A child module so its `impl Builder` methods keep private-field access
/// while the code lives in its own file (rule #1: still driven by `build()`).
mod narrowing;
mod sub_needs;
pub(crate) mod control;
mod joins;
mod aliases;
mod eval_text;

/// Query-declared plugin capture (`docs/adr/plugin-system.md`):
/// runs plugin-declared tree-sitter patterns post-walk and dispatches
/// `on_match`. Child module for the same private-field reason as
/// `narrowing` — still driven by `build()` (rule #1). `pub(crate)` so
/// `--plugin-check` can run `verify_pattern_expects`.
pub(crate) mod pattern_dispatch;

/// Time one build-pipeline phase into a running TOTAL, not a printed line.
///
/// These regions run once per FILE, and `build()` has ~19 of them: printing
/// each one emits ~4,800 lines/s at corpus scale — 3.2M lines on a 138k walk,
/// which turns the run being measured into a different, much slower run. A
/// per-call line is also the wrong shape for a per-file region; what a hot
/// phase needs is the sum and the call count, so a share and an average are
/// derivable. A single-file debug run gets the same information with n=1.
///
/// Reported by `PERL_LSP_GHOST_STATS` under "accumulated time".
/// `PERL_LSP_PHASE_TIMING` keeps its meaning for regions entered ONCE per run
/// (`cli::*`, `index.*`), where a line per entry is exactly right.
macro_rules! bphase {
    ($label:literal, $body:expr) => {
        $crate::util::ghost_stats::timed(concat!("build::", $label), || $body)
    };
}


pub(crate) mod pipeline;
pub use pipeline::*;
mod arity;
mod demand;
mod value_tests;
mod separator;
use arity::*;
mod infra;
use infra::ForwardDeclaration;
mod plugin_emit;
mod callback_contracts;
mod class_names;
mod overloads;
mod plugin_code;
pub(crate) use plugin_code::reads_as_sub_body;
#[cfg(test)]
mod plugin_code_tests;
pub(crate) mod walk;
use walk::WalkTask;
mod visit_decl;
mod visit_use;
mod emit;
mod operators;
mod visit_calls;
mod frameworks;
mod visit_method;
mod visit_bless;
mod constructors;
mod extract;
mod fold;
mod consts;
mod name_lists;
mod string_eval;
mod prototypes;
pub(crate) use prototypes::stub_subs;
mod docs;

/// A `MethodCall` ref's call site, minted where the walk emits the ref: the
/// receiver and argument nodes it had in hand, so a post-walk pass reads them
/// instead of finding them again by span. Facts on the main tree's call node
/// (`Builder::call_sites` until the walk ends).
#[derive(Clone, Copy)]
struct CallSite<'a> {
    ref_idx: usize,
    /// The call's `arguments` node.
    ///
    /// Tree-sitter-perl `arguments` field shapes encountered in the
    /// wild (notes for parser-side adjustments — `args` is the value
    /// of `child_by_field_name("arguments")`):
    ///
    /// | Call shape | `args.kind()`                 | Notes |
    /// | --- | --- | --- |
    /// | `f()`                | (no `arguments` field)        | empty arglist; field absent |
    /// | `f($x)`              | `scalar`                      | single non-literal arg, unwrapped |
    /// | `f('x')`             | `string_literal`              | single string, unwrapped |
    /// | `f('x', 'y')`        | `list_expression`             | flat positional list |
    /// | `f(k => v)`          | `list_expression`             | fat-comma is flat in this list |
    /// | `Foo->new(k => v)`   | `parenthesized_expression`    | constructor wraps in parens |
    /// | `f({k => v})`        | `anonymous_hash_expression`   | hashref-arg shape — DBIC's `search`/`find`. The hash's children are a `list_expression` of the k=>v pairs |
    /// | `qw(a b c)`          | `quoted_word_list`            | DBIC `add_columns(qw(...))` shape |
    ///
    /// Recursive-into-wrapper rule: emitters typically walk one level
    /// past `parenthesized_expression` / `anonymous_hash_expression`
    /// to the enclosed `list_expression`. The k=>v iteration logic
    /// expects a flat positional list; nested wrappers want unwrapping
    /// at the call site, not in the arg-walker.
    args: Option<Node<'a>>,
    receiver: Option<Node<'a>>,
}

/// Every call site the walk minted, as facts on the main tree.
type CallSites<'a> = crate::cst::NodeFacts<CallSite<'a>>;




/// The key a hash literal is stored under: a key ref already minted, or a
/// hash element (`$h->{opts} = {…}`) whose key ref the element mints.
#[derive(Clone, Copy)]
enum HoldingKey {
    Ref(usize),
    Element(usize),
}

/// The receiver of a plugin's `MethodCallRef`, as its ref holds it.
struct PluginReceiver {
    invocant: crate::model::conventions::Invocant,
    /// The receiver's expression, when its value is what the class is read
    /// off.
    span: Option<Span>,
    /// The class the plugin named.
    class: Option<String>,
}

/// A named sub of a package, whose first argument is its invocant if it is
/// called as a method; guessed by `guess_invocants`.
struct MethodOrHelperSub {
    sub_id: SymbolId,
    scope: ScopeId,
    span: Span,
    package: String,
    /// Its first parameter's name says invocant (`$self`, `$class`).
    named_invocant: bool,
}

/// What `use MODULE` grants a package under a `framework_mode_makers()`
/// entry, baked at plugin load.
#[derive(Debug, Clone)]
struct FrameworkModeGrant {
    mode: FrameworkMode,
    imports: Vec<String>,
    base: Option<String>,
    inputs: Vec<crate::build::plugin::InputAlias>,
    ctor_key_option: Option<String>,
    fills: Option<crate::build::plugin::FillOptions>,
}

/// One way a sub leaves by falling off its end.
///
/// Perl yields the value of the body's last statement, so that statement is
/// a way OUT of the sub — an arm, exactly like an explicit `return`. A
/// compound tail fans out into several (each `if` branch's own tail), and a
/// tail that is itself a `return` contributes none here: it minted its arm
/// as a `return`. Undef-ness uses the return side's classification, so "is
/// this way out undef" has one answer and not two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TailArm<'t> {
    /// The arm yields the value at this span, whether or not it types.
    Value(Span, ArmRuns<'t>),
    /// The arm yields undef. Carries WHICH spelling, because `undef` and
    /// `()` diverge in list context (`crate::model::witnesses::tags::UndefArm`).
    Undef(Span, crate::model::witnesses::tags::UndefArm, ArmRuns<'t>),
}

/// When a return arm runs, and what it gives where one value is asked
/// (`docs/adr/return-expr.md` §Tests, §Demand).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ArmRuns<'t> {
    /// The innermost test of a value it runs under.
    pub(self) tested: Option<demand::TestedOutcome<'t>>,
    /// The caller demands it runs under.
    pub runs: crate::model::witnesses::DemandSet,
    pub reads: crate::model::witnesses::ScalarReads,
}

impl ArmRuns<'_> {
    /// Whenever the sub does.
    pub fn always() -> Self {
        ArmRuns { tested: None, runs: crate::model::witnesses::DemandSet::ALL, reads: crate::model::witnesses::ScalarReads::Value }
    }

    /// The arm's payload, guarded where its demand matters.
    pub fn guard(self, arm: crate::model::witnesses::WitnessPayload) -> crate::model::witnesses::WitnessPayload {
        use crate::model::witnesses::{DemandSet, DemandedArm, ScalarReads, WitnessPayload};
        if self.runs == DemandSet::ALL && self.reads == ScalarReads::Value {
            return arm;
        }
        WitnessPayload::Demanded(Box::new(DemandedArm { runs: self.runs, reads: self.reads, arm }))
    }
}

/// A value a plugin made the topic DSL's route base: the verb calls after
/// it inherit its `plugin` marks while it is in force.
struct RouteBase {
    at: crate::model::file_analysis::Span,
    plugin: String,
    on_class: String,
}

/// An expression that writes parts of a variable.
struct PartSite<'a> {
    node: Node<'a>,
    var_text: String,
    /// The key writes it makes, by index into `key_writes`.
    writes: std::ops::Range<usize>,
}

/// A part write or an edit through the variable `name`, evaluated around a
/// node, and the ones of other variables further out.
struct PartWrite {
    name: String,
    span: Span,
    outer: Option<std::rc::Rc<PartWrite>>,
}

/// The sub a name holds at one use of it (`Builder::held_by`).
enum HeldBy {
    Sub(SymbolId),
    /// One of several.
    Unknown,
    /// None this file declares: another file's, or none.
    Elsewhere,
}

/// A callable, by where it is written, that wraps a method of `package`: the
/// method's name and which of its wrappers this is, for one that runs in its
/// place.
struct WrappingBody {
    callable: Span,
    package: String,
    around: Option<(String, u32)>,
}

/// The sub a glob assignment installs under another name.
enum GlobSource<'a> {
    /// `*a = \&Pkg::b`, as `(package, name)`, and the assignment.
    Named(String, String, Node<'a>),
    /// `*a = sub {…}`.
    Written(SymbolId),
}

/// `*a = *b`: each glob by its package and name.
struct GlobCopy<'a> {
    from: (String, String),
    to: Vec<(String, String)>,
    glob: Node<'a>,
    assign: Node<'a>,
    /// Under `local`.
    local: bool,
}

/// `*f = $h->{f}`: a glob, by its package and name, given a value only a read
/// can call a sub.
struct UnreadInstall<'a> {
    name: (String, String),
    /// `None` where the source does not say which expression it is.
    value: Option<Node<'a>>,
    assign: Node<'a>,
}

struct Builder<'a> {
    source: &'a [u8],
    /// Every parse this build reads (the main tree and each `s///e`
    /// replacement's code), navigable by node identity — upward reads go through it, never
    /// through `Node::parent`, which rescans from the root.
    syntax: &'a crate::cst::SyntaxForest<'a>,

    scopes: crate::model::file_analysis::Nested<Scope>,
    symbols: SymbolTable,
    /// Callable symbol → the scope that is its body (`Scope::owner`'s
    /// inverse) and the node declaring it, recorded where the Sub/Method
    /// scope is pushed. The node, not the scope's span: a declaration and
    /// its body can share a span (`try_ok { … }`, whose `sub` the prototype
    /// reparse adds at zero width).
    owner_scope: std::collections::HashMap<SymbolId, (ScopeId, Node<'a>)>,
    refs: Table<Ref>,
    /// What the plugins say of the file as code (`WitnessPayload::Code`).
    plugin_code: plugin_code::CodeTexts,
    /// Plugin `callback_contracts()`, by the name of the callable each
    /// addresses, with the plugin stating it.
    callback_contracts: std::collections::HashMap<String, Vec<(String, plugin::CallbackContract)>>,
    /// Each `sub {…}` a call runs before it returns, as its contract says
    /// (`callback_contracts::RunsNow`).
    runs_now: Vec<callback_contracts::RunsNow<'a>>,
    method_or_helper_subs: Vec<MethodOrHelperSub>,
    /// The argument windows the walk saw a head for (a declared invocant):
    /// `(sub scope, where the window opens, its values)`, laid with the
    /// rest by `seed_arg_windows`.
    arg_window_seeds: Vec<(ScopeId, Span, Vec<StatedType>, Option<InvocantSaid>)>,
    /// `(package, name)` of each sub the file calls as a plain function
    /// (`name(...)`; a `\&name` reference is not a call).
    plain_called_subs: std::collections::HashSet<(String, String)>,
    fold_ranges: Vec<FoldRange>,
    unreadable: Vec<Span>,
    imports: crate::model::file_analysis::ImportTable,
    /// Return values collected during the walk (explicit `return` + implicit last expr).
    /// A plain call's argument list, its call ref, the callee name and the
    /// package the call is written in (where an unpinned name resolves): its
    /// keys are emitted once every call is pinned to its package and the
    /// callees' collecting parameters have minted their keys
    /// (`bind_collected_keys`), so a call above its `sub` links the same as
    /// one below it.
    pending_call_arg_keys: Vec<(Node<'a>, usize, String, Option<String>)>,

    /// A call of a value (`$f->(k => 1)`): its arguments and the ref of the
    /// operand that holds the callable, whose value names the callee.
    pending_value_call_keys: Vec<(Node<'a>, usize)>,
    /// An anonymous callable a plugin registered as a helper or handler,
    /// and the input of what it was registered as: its keys answer to that
    /// name (`adopt_registered_inputs`).
    registered_inputs: Vec<(crate::model::file_analysis::SymbolId, HashKeyOwner)>,
    /// `(from, to)`: a framework says `from`'s input is `to`'s
    /// (`FrameworkModeMaker::inputs`); adopted with the registrations.
    input_aliases: Vec<(HashKeyOwner, HashKeyOwner)>,
    /// What the symbols say about inputs, kept as they are added
    /// (`InputIndex`): the gates ask it per call, per key.
    input_index: std::cell::RefCell<InputIndex>,
    /// The nodes a plugin pattern read in a match it emitted for
    /// (`pattern_dispatch::framework_reads`): a call whose arguments a
    /// framework reads is no callable taking names, and an argument it
    /// reads is no key, so its keys are the framework's
    /// (`docs/adr/named-arguments.md`).
    framework_read: std::collections::HashSet<usize>,
    /// For each Sub/Method scope, its fallthrough arms (see [`TailArm`]).
    /// The tail-arm pass mints them on the sub's return arms; types ride the
    /// bag, this only points at source spans.
    sub_tail: std::collections::HashMap<ScopeId, Vec<TailArm<'a>>>,
    /// For each `$obj->{k} = <rhs>` hash-key WRITE, maps the key node's
    /// span (the span the matching `HashKeyAccess` Write ref carries) to
    /// the RHS expression's span and the span of the reference it writes
    /// through (`$obj`; `None` for a named hash). `populate_witness_bag`
    /// reads it to seed the slot's value. Hash-element LHS only; plain
    /// variable assignments never enter it.
    ///
    /// TODO(ref-site-links): the reader holds the write's ref, not its
    /// node, so the join is by span. It becomes a fact on the ref's own
    /// site when the builder's ref-index tables (`call_refs`,
    /// `method_call_invocant`, `method_call_args`) move onto `CallSite`.
    slot_write_rhs_span: std::collections::HashMap<Span, SlotWriteSite>,
    /// The pairs of hash literals that become an object's slots — a literal
    /// blessed where it stands or assigned to a variable — each a slot write
    /// `(key, key span, value span, the object written)`, filed like an
    /// `$obj->{k} = v` write whose object is not typed yet.
    literal_slot_writes: Vec<(String, Span, Span, crate::model::witnesses::WitnessAttachment)>,
    /// One-argument member calls (`$o->m($x)`): a write of `$x` to the slot
    /// `m` keeps, if `m` is a slot's accessor.
    setter_writes: Vec<(String, Span, Span, crate::model::witnesses::WitnessAttachment)>,
    /// Raw POD text blocks collected during the walk (for tail-POD post-pass).
    pod_texts: Vec<String>,
    /// Parent classes for each package (from use parent/base, @ISA, class :isa).
    package_parents: crate::model::file_analysis::PackageParents,
    /// Modules the current package has `use`d, in source order. Used by
    /// `PluginRegistry::applicable` for `Trigger::UsesModule` matching.
    package_uses: std::collections::HashMap<String, Vec<String>>,
    /// `(span, current_package, module, raw_args, imports)` tuples already
    /// processed by `process_use` in this build. Both real `use`
    /// statements (from `visit_use`) and plugin-emitted `SyntheticUse`
    /// actions go through the same gate, so a second `use Moo` — real
    /// or synthetic — is a no-op. Cleared between files (lives on
    /// Builder, not FileAnalysis). Also breaks cycles when a kit
    /// plugin's SyntheticUse re-triggers the same kit plugin's `on_use`
    /// (the re-fired synthetic carries the originating use's span, so the
    /// key still collides and the cycle terminates).
    ///
    /// `span` leads the key because two distinct source statements with
    /// otherwise-identical work identity are genuinely separate work:
    /// `use constant ALPHA => 1; use constant BETA => 2;` share
    /// `(pkg, "constant", [], [])` — the constant name isn't yet folded
    /// into the constant table when `imports` is extracted, so it's empty
    /// for every such line. Without the span the second statement would
    /// short-circuit and its symbol never register.
    use_dedup: std::collections::HashSet<(Span, Option<String>, String, Vec<String>, Vec<String>)>,
    /// (span_start, span_end, dispatcher, target_name) of DispatchCall refs
    /// already emitted. Two plugins can legitimately both claim a dispatch
    /// site (e.g. the bundled `minion` plugin and a project plugin that adds
    /// the same verb for a Minion subclass); identical refs at one span are
    /// pure noise that would double-count in `refs_to`. First write wins.
    dispatch_dedup: std::collections::HashSet<(Point, Point, String, String)>,
    /// Framework mode per package (Moo, Moose, MojoBase) for accessor synthesis.
    framework_modes: std::collections::HashMap<String, FrameworkMode>,
    /// Known compile-time string values, accumulated during the walk and
    /// keyed by what each name resolves to (`consts.rs`).
    consts: consts::ConstTable<'a>,
    /// The subs a glob installs, each with the one it hands on, joined
    /// post-walk because a sub it names may be declared later in the file.
    glob_aliases: Vec<(SymbolId, GlobSource<'a>)>,
    /// The globs copied from another (`*a = *b`), bound once the walk ends.
    glob_copies: Vec<GlobCopy<'a>>,
    /// The globs given a value that may be a sub or not (`*f = $h->{f}`). A
    /// sub declared by that name may be it no longer (`join_alternates`).
    unread_installs: Vec<UnreadInstall<'a>>,
    /// Every sub a glob installs (`join_alternates`).
    glob_installs: std::collections::HashSet<SymbolId>,
    /// The subs a glob installs or the file declares again, by package and
    /// name: what one holds turns on where it is used (`held_by`).
    name_histories: std::collections::HashMap<(String, String), crate::model::file_analysis::NameHistory>,
    /// What each `\&name` takes, by node, as `(package, name)`.
    taken_subs: std::collections::HashMap<usize, (String, String)>,
    /// Whether `settle_declarations` ran: which sub a name runs is known.
    declarations_settled: bool,
    /// The bodiless declarations (`sub NAME;`) the walk passed, for
    /// `mint_forward_declarations`.
    forward_declarations: Vec<ForwardDeclaration>,
    /// What each `has` accessor pair says of its class's member, by the
    /// getter: published once its declaration is known to hold the name.
    accessor_unions: Vec<(SymbolId, Vec<(crate::model::witnesses::ArgGuard, crate::model::witnesses::ReturnExpr)>)>,
    /// Names declared via `use constant` (NAME and block forms), per the
    /// enclosing package. A standalone bareword whose text is in this set is
    /// a usage of the constant sub, so it earns a `FunctionCall` ref back to
    /// the def (rule #7). Recognized by set membership, never by name pattern.
    declared_constants: std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// Export-list member token sites: (member name, span, enclosing package).
    /// Each member of `@EXPORT` / `@EXPORT_OK` / `%EXPORT_TAGS` value arrays
    /// that names a local sub earns a `FunctionCall` ref to that sub, emitted
    /// in a post-walk pass (subs are typically declared after the export list,
    /// so the local-sub filter can't run live). Tag-name keys never enter this
    /// list, so they get no ref (rule #7 narrow scope).
    export_member_sites: Vec<(String, Span, Option<String>)>,
    /// (package, sub name) for every export-list member: a sub its package
    /// exports is a plain function (`is_plain_helper`).
    exported_subs: std::collections::HashSet<(Option<String>, String)>,
    /// Exported function names from @EXPORT assignments.
    export: Vec<String>,
    /// Exported function names from @EXPORT_OK assignments.
    export_ok: Vec<String>,
    /// `%EXPORT_TAGS` membership: tag name (without the `:`/`-` selector
    /// prefix) → member sub names. Feeds the consumer-side `:tag` selector
    /// expansion in `ExportSurface`; `:DEFAULT` is synthesized there from
    /// `export`, so it is not stored here.
    export_tags: std::collections::HashMap<String, Vec<String>>,
    /// What tags take whole, whatever it ends up holding.
    export_tag_takes: Vec<(String, name_lists::TagTakes)>,
    /// Every write to an export variable, with the package it is made in.
    export_writes: Vec<(Option<String>, name_lists::ExportWrite<'a>)>,
    /// Re-export edges minted during the walk: module names whose export
    /// surface this module folds into its own (static `@Other::EXPORT` splice,
    /// loop-push over a resolvable module list, declarative `also => [...]`).
    /// Flushed into `FileAnalysis.reexport_modules`; the surface walks them
    /// transitively at query time. Dedup'd on insert via `record_reexport_edge`.
    reexport_modules: Vec<String>,
    /// `use lib` arguments, as written. Flushed into
    /// `FileAnalysis.lib_roots` — the per-asker half of module visibility.
    lib_roots: Vec<crate::model::file_analysis::StringPattern>,
    /// Flushed into `FileAnalysis.file_loads`.
    file_loads: Vec<crate::model::file_analysis::FileLoad>,
    /// Those a plugin says may run (`EmitAction::MayLoad`), which join them
    /// once it is settled how the written ones run (`settle_load_runs`).
    may_loads: Vec<crate::model::file_analysis::FileLoad>,
    /// Flushed into `FileAnalysis.computed_subs`.
    computed_subs: Vec<crate::model::file_analysis::ComputedSub>,
    /// Flushed into `FileAnalysis.unread_exports`.
    unread_exports: crate::model::file_analysis::UnreadExports,
    /// Settled into `FileAnalysis.name_guards` (`settle_name_guards`).
    name_guards: Vec<narrowing::PendingNameGuard>,
    /// Plugin-declared namespaces collected during the walk via
    /// `EmitAction::PluginNamespace`. Flushed into the final
    /// `FileAnalysis.plugin.namespaces`.
    plugin_namespaces: Vec<crate::model::file_analysis::PluginNamespace>,
    /// Per-symbol provenance for return types. Populated by plugin
    /// `overrides()` (PluginOverride) and by reducer-driven folds
    /// (ReducerFold). Empty entry == `TypeProvenance::Inferred`.
    /// Flushed into `FileAnalysis.type_provenance` at construction.
    type_provenance: std::collections::HashMap<SymbolId, TypeProvenance>,
    /// The single, unified witness bag — canonical at every phase,
    /// walk-time included. Idiom detectors (branch arms, arity
    /// gating), TC seeding (`push_type_constraint`), and post-walk
    /// passes (hash-key obs, mutations, call-binding propagation) all
    /// push directly here. Moved into `FileAnalysis.witnesses` when
    /// the analysis is constructed — no second seeding pass.
    bag: crate::model::witnesses::WitnessBag,
    /// Whether the walk is done, so every declaration exists and a variable
    /// fact can be keyed to its binding as it is pushed
    /// (`bind_walk_witnesses`).
    vars_bound: bool,
    /// Nodes that `emit_expr_witness` couldn't resolve at walk time.
    /// Two common shapes:
    ///   * **Forward-defined sub call** — `sub a { b() } sub b {…}`
    ///     is legal Perl, but the walk emits witnesses live and the
    ///     callee isn't in the symbol table yet when `b()` is
    ///     visited.
    ///   * **Walked-before-children parent** — `visit_function_call`
    ///     fires before its arg subtree is walked, so any
    ///     `emit_expr_witness` called inside the parent visitor on
    ///     a method-call arg finds no matching `MethodCall` ref
    ///     yet (refs are pushed during `visit_method_call`,
    ///     which runs later).
    ///
    /// `resolve_forward_expr_witnesses` retries `expr_payload` on
    /// each queued node post-walk — refs are complete + the
    /// symbol table is final by then, so the live and recovery
    /// paths produce byte-identical witnesses (same span, same
    /// `expression` source tag).
    unresolved_expr_nodes: Vec<Node<'a>>,
    /// The calls the joins' gates name, a bareword (`throw_io;`) and a
    /// builtin among them, which `state_every_call` passes over. Each needs
    /// its `Expr` witness; they are emitted with
    /// the forward references, so no pass before the fold types a stored
    /// call's value through a callee the walk had not reached.
    gate_calls: Vec<Node<'a>>,
    /// Per-package framework fact, computed from `framework_modes` once
    /// the walk finishes. Available before the fold's passes so
    /// the bag-aware return-arm fold can ask the framework-aware
    /// reducer with the right context.
    package_framework: std::collections::HashMap<String, crate::model::witnesses::FrameworkFact>,

    /// Packages with a `bless` in this file (`PackageFacts::blesses`).
    blessing_packages: std::collections::HashSet<String>,


    // Walk state
    scope_stack: Vec<ScopeId>,
    /// The scope each node opens, by forest id (`u32::MAX`: none): a node's
    /// scope is the nearest one up its arena chain, so no lookup scans
    /// every scope's span.
    scope_opened: Vec<u32>,
    /// The part writes around each node asked about (`part_writes_around`).
    written_around: crate::cst::Climbed<Option<std::rc::Rc<PartWrite>>>,
    /// The scope around each node asked about.
    scopes_around: crate::cst::Climbed<ScopeId>,
    /// The loops and bodies around each node asked about (`reruns_of`).
    reruns: crate::cst::Climbed<Option<std::rc::Rc<narrowing::Rerun<'a>>>>,
    current_package: Option<String>,
    /// The source is code plugins wrote about a file (`plugin_code`), where
    /// `Mojolicious->new` says what a call returns and not what it runs.
    written_by_plugins: bool,
    next_scope_id: u32,
    next_symbol_id: u32,

    /// The namespace lane (`FileAnalysis::namespace_ranges`) as the walk
    /// writes it.
    namespace_ranges: crate::model::file_analysis::Nested<crate::model::file_analysis::NamespaceRange>,
    /// The statement-form `package X;` / `class X;` sections still running.
    open_sections: crate::model::file_analysis::OpenSections,
    /// The end of each `{ … }` block enclosing the walk: the regions a
    /// statement-form package is bounded by.
    package_regions: Vec<Point>,

    /// Framework plugin registry. Shared Arc so multiple builders in one
    /// process avoid re-compiling the same Rhai scripts.
    plugins: Arc<PluginRegistry>,

    /// Plugin `dispatch_verbs()` manifest by method name, read once at
    /// construction (trigger-independent, like overrides). Drives provisional
    /// dispatch collection in the method-call walk.
    dispatch_manifest: std::collections::HashMap<String, Vec<plugin::DispatchVerb>>,
    load_manifest: std::collections::HashMap<String, Vec<plugin::LoadVerb>>,
    /// Constraint-constructor name gate from plugin `type_constraint_names()`
    /// (`InstanceOf`, …), flattened once. A call to one of these is typed as
    /// `TypeConstraintOf` via the plugin's fold rather than its callee return.
    type_constraint_names: std::collections::HashSet<String>,
    /// Plugin `ref_tag_functions()` manifest union, flattened once.
    ref_tag_functions: Vec<plugin::RefTagFunction>,
    /// Plugin `meta_methods()` manifest union, flattened once at build.
    meta_methods: Vec<String>,

    /// Plugin `rails()` manifest union, flattened once.
    rails: Vec<crate::model::file_analysis::Rail>,
    /// Plugin `param_types()` manifest, by method name, each with its plugin. At a matching
    /// sub declaration in a role-doer, the named param gets a typed TC.
    param_type_manifest: std::collections::HashMap<String, Vec<(String, plugin::ParamType)>>,
    /// The parameters loaders hand a config to, by method name.
    config_slots: std::collections::HashMap<String, Vec<crate::model::file_analysis::ConfigSlot>>,

    /// Caller-side loader facts (`plugin 'X', {...}`) — flushed into
    /// `FileAnalysis.plugin.loads`.
    plugin_loads: Vec<crate::model::file_analysis::PluginLoadFact>,
    /// Callee-side markers: params whose type arrives from loader
    /// config at enrichment. Flushed into
    /// `FileAnalysis.loader_config_params`.
    loader_config_params: Vec<crate::model::file_analysis::LoaderConfigParam>,
    /// Value-flow edges minted at assignment sites — the provenance tier; each
    /// lowers to the same type witness the builder used to push inline.
    flow_edges: Vec<crate::model::file_analysis::FlowEdge>,
    /// The `@flow` document's matches, when the plugin pattern walk
    /// collected them; the minter reads them after the walk.
    flow_matches: Option<Vec<narrowing::FlowMatch<'a>>>,
    /// Rules from `param_types()` with `method: None` — applied to every sub
    /// declaration in a matching class, regardless of method name. The
    /// "every action in a controller" case (Catalyst `$c`).
    param_type_wildcards: Vec<(String, plugin::ParamType)>,
    /// True when any rule in `param_type_manifest` or `param_type_wildcards`
    /// has `requires_action_attr: true`. Precomputed after manifest load so
    /// `apply_param_type_manifest` can skip `collect_attributes` (a CST walk
    /// + Vec alloc per sub) for projects with no attribute-gated rules.
    any_requires_action_attr: bool,
    /// Dispatch candidates recorded during the walk, promoted to refs in
    /// enrichment once the receiver's cross-file class is known. See
    /// `file_analysis::ProvisionalDispatch`.
    provisional_dispatches: Vec<crate::model::file_analysis::ProvisionalDispatch>,
    /// Plugin pattern emissions deferred because a class trigger
    /// couldn't be confirmed against LOCAL ancestry at build (rule #1). Each
    /// is re-fired at enrichment when the package's ancestry resolves the
    /// gate prefix cross-file. See `file_analysis::GatedEmission`.
    gated_emissions: Vec<crate::model::file_analysis::GatedEmission>,

    /// The class a plugin-emitted `MethodCallRef` declares as its receiver
    /// (`invocant: "Minion"`), keyed by ref: a ref the walk never saw has
    /// no receiver expression, so its call's value looks the method up on
    /// this class. Walked calls read their receiver's `Expr` instead.
    method_call_invocant: std::collections::HashMap<usize, String>,
    /// Plugin-declared projection-group members: accessor methods whose
    /// names derive from an attr (`predicate => has_x`). Flushed into
    /// `FileAnalysis.attr_accessors`.
    attr_projections: crate::model::file_analysis::AttrProjections,

    /// Places whose escape is already recorded as an open-switching
    /// `KeyWrite`, with the scopes it is recorded in (walk-local dedup: one
    /// escape write opens the place from that point on through its scope,
    /// and the mutation-extension pass charges one bag query per record).
    /// Keyed by binding, then the hops of the escape's write: two subs'
    /// `my $p` are two variables, and a new value at a place forgets the
    /// escapes at and below it (`place_rewritten`).
    escape_recorded:
        std::collections::HashMap<crate::model::file_analysis::Binding, std::collections::HashMap<Vec<crate::model::file_analysis::WriteKey>, Vec<crate::model::file_analysis::ScopeId>>>,
    /// The answer of `statement_run_before` past each node a read climbed,
    /// so a read under a deep `elsif` ladder climbs only what none before it
    /// did. **Build-only**.
    run_before: std::cell::RefCell<std::collections::HashMap<crate::cst::NodeId, Option<Span>>>,
    /// The control document's roles per construct node, read on first use
    /// (`control::ControlRoles`).
    control_roles: std::cell::OnceCell<control::ControlRoles<'a>>,
    /// Each write of the record separator, read on first use
    /// (`Builder::reads_whole`).
    separator_writes: std::cell::OnceCell<Vec<separator::SeparatorWrite>>,
    /// The ways a condition comes out so (`Builder::ways`), by its node.
    cond_ways: std::cell::RefCell<std::collections::HashMap<(usize, bool), std::rc::Rc<[value_tests::DecidedBy<'a>]>>>,
    /// The one string a condition coming out so tests, and the texts it
    /// leaves (`Builder::one_text`), by the condition's node.
    one_texts: std::cell::RefCell<std::collections::HashMap<(usize, bool), Option<value_tests::OneText<'a>>>>,
    /// What each block's early exits leave holding below them, at each of its
    /// statements.
    /// Whether no object can come out of an operator, by its text
    /// (`operators.rs`).
    plain_operators: std::cell::RefCell<std::collections::HashMap<crate::cst::NodeId, bool>>,
    past_exits: std::cell::RefCell<std::collections::HashMap<crate::cst::NodeId, demand::Exits<'a>>>,
    /// The node each of `flow_edges` writes through, in step with it
    /// (`push_flow_edge` is the one writer): where a rebind cuts is where
    /// control goes on past that node.
    flow_edge_sites: Vec<Node<'a>>,

    /// Variables whose value is handed to something other than a lexical
    /// copy (`f($h)`, `$o->{k} = $h`, `\$h`, a string eval naming it):
    /// their alias group (`aliases.rs`) stays open.
    whole_escapes: std::collections::HashSet<crate::model::file_analysis::Binding>,
    /// Each plain copy of a lexical into a lexical (`my $r = $h`).
    lexical_copies: Vec<aliases::LexicalCopy<'a>>,
    /// Each plain copy of a value under a lexical into a lexical
    /// (`my $o = $args{options}`).
    place_copies: Vec<aliases::PlaceCopy<'a>>,
    /// The escapes each copy recorded (`key_writes` indices), by the node of
    /// the name written: of what it copies, where they were the first, and
    /// of the name itself where the copy is an assignment's value.
    copy_escapes: std::collections::HashMap<usize, Vec<usize>>,
    /// Places under a lexical whose value is copied out to anything but a
    /// lexical (`f($args{options})`), by the place copied.
    other_copy_outs: std::collections::HashSet<EscapedPlace>,
    /// Each closed alias group's members by member (`aliases.rs`).
    alias_groups: std::collections::HashMap<SymbolId, std::rc::Rc<Vec<SymbolId>>>,
    /// The part writes of a closed alias group laid on its other members,
    /// weakly, with the member each lands on.
    alias_writes: Vec<(crate::model::file_analysis::KeyWrite, crate::model::file_analysis::Binding)>,
    /// The same writes as the joins see them (`part_writes` with the member).
    alias_part_writes: Vec<(Node<'a>, String, crate::model::file_analysis::Binding)>,

    /// Scalars declared holding a value read out of an object's storage
    /// (`my $h = $self->{s}`, `my $l = $self->items`): a write through one
    /// is a write on the slot, unless the scalar is reassigned.
    stored_aliases: std::collections::HashMap<SymbolId, StoredRoot>,

    /// Writes through a value read out of storage with no variable between
    /// (`push @{ $self->items }, $x`), filed on the slot.
    stored_writes: Vec<StoredWrite>,

    /// The `Variable` refs that reassign their variable (`$v = …` targeting
    /// the variable itself; element writes go to `key_writes` instead).
    /// Resolved to their symbols into `FileAnalysis.reassigned_vars` once
    /// `resolve_variable_refs` has bound them.
    reassigning_refs: Vec<usize>,

    /// `$var->{key} = …` writes in walk order — input to the
    /// mutation-extension pass (shape extension / open-widening).
    /// Flushed into `FileAnalysis.key_writes`.
    key_writes: Vec<crate::model::file_analysis::KeyWrite>,

    /// The expression making each part write and what it writes:
    /// `assemble_joins` plans a join past every construct holding one, as
    /// for a rebind.
    part_writes: Vec<PartSite<'a>>,
    /// Each array or hash a reference is taken to, where no join carries the
    /// escape (`record_escape_write`).
    handed_on: Vec<(Node<'a>, String)>,
    /// What each `local` of an element gives back where its block is left:
    /// the code in the block that leaves it, the variable written and where
    /// that lands (`Builder::lay_restored_elements`).
    given_back: Vec<(Node<'a>, String, Point)>,
    /// The vivifies laid so far, by place (`lay_vivify`).
    vivified: std::collections::HashMap<(String, crate::model::file_analysis::WriteKey, Vec<crate::model::file_analysis::WriteKey>), extract::VivifyMark>,
    /// The part writes that are escapes: they open what the variable holds
    /// and never what it is, so no test of the variable sees them.
    escape_writes: std::collections::HashSet<usize>,

    /// Each `bless` of a variable, with the variable: it holds a new object
    /// past the call.
    blesses_of_variables: Vec<(Node<'a>, String)>,

    /// Each call that may write a scalar it is handed, with the variable
    /// and what it binds to: `assemble_joins` joins it as it joins a rebind.
    call_writes: Vec<(Node<'a>, String, crate::model::file_analysis::Binding, crate::model::witnesses::WitnessPayload)>,

    /// Each write a second name makes of a scalar (a reference taken to it,
    /// a loop or `map`/`grep` alias of it written, a ternary target arm),
    /// with the variable and what it binds to: joined as a call's write.
    name_writes: Vec<aliases::NameWrite<'a>>,
    /// Each node that runs text as code (`eval_text::runs_text`).
    text_runs: Vec<Node<'a>>,
    /// Each loop and `map`/`grep` pass whose alias is each element of its
    /// list (`aliases.rs`).
    element_aliases: Vec<aliases::ElementAlias<'a>>,
    /// Each `\EXPR` met, laid once the walk has declared every name it
    /// can reach (`\my $v` declares the name it refers to).
    references: Vec<Node<'a>>,
    /// Second names the file stops following: every later write the file
    /// cannot trace may land through one (`lay_untraced_writes`).
    escapes: Vec<aliases::Escape<'a>>,

    /// Each construct that binds a topic (`$_` in a `map`/`grep` pass or a
    /// loop with no variable, `$a`/`$b` in a `sort` block), with where its
    /// pass starts: the topic is rebound there and restored where the
    /// construct ends, so nothing known of one binding holds in another.
    topic_rebinds: Vec<(Node<'a>, Point, &'static [&'static str])>,

    /// Per-role `requires` lists. Flushed into
    /// `FileAnalysis.role_requires`.
    role_requires: std::collections::HashMap<String, Vec<String>>,

    /// Count of dynamic method-dispatch sites (`$obj->$method(...)`) whose
    /// method name is a scalar, not a bareword. Such a call never becomes a
    /// nameable `MethodCall` ref (the dispatched method is unknown at build
    /// time unless const-folding resolves it), so it is invisible to the
    /// static reference graph. Flushed into
    /// `FileAnalysis.dynamic_dispatch_sites`; the heatmap reads it as the
    /// soundness gate that keeps zero-fan-in methods OFF the dead-code list
    /// (Perl may reach them through this invisible edge).
    dynamic_dispatch_sites: u32,

    /// Modules whose `use` makes the consuming package a role — the
    /// union of every plugin's `role_makers()` manifest (the base
    /// engines live in `frameworks/moo.rhai`). Core holds no list;
    /// the set is open by construction.
    role_maker_modules: std::collections::HashSet<String>,

    /// Module → (framework mode, exported keyword surface) for modules
    /// whose `use` grants Moo-family `has` semantics — the union of every
    /// plugin's `framework_mode_makers()` manifest (the bundled set lives
    /// in `frameworks/moo.rhai`), flavor-validated at bake. Core holds no
    /// module list; `visit_use` looks consumers up here. Mojo::Base is
    /// not in this map — its `-base` gate is structural, not a name match.
    framework_mode_modules: std::collections::HashMap<String, FrameworkModeGrant>,

    /// Package → the base class its framework `use` names
    /// (`FrameworkModeMaker::base`), wired as a parent by
    /// `apply_framework_bases` unless the package is in
    /// `extended_packages`.
    framework_bases: std::collections::HashMap<String, String>,
    /// Package → the `has` option spelling its constructor keys
    /// (`FrameworkModeMaker::ctor_key_option`).
    ctor_key_options: std::collections::HashMap<String, String>,
    /// Package → the `has` options that say what fills its slots
    /// (`FrameworkModeMaker::fills`).
    fill_options: std::collections::HashMap<String, crate::build::plugin::FillOptions>,
    /// Package → the class whose `new` runs its constructor
    /// (`FrameworkModeMaker::base`).
    constructor_runners: std::collections::HashMap<String, String>,
    /// The methods each package has something run around, before or after
    /// (`EmitAction::WrapMethod`; `around BUILDARGS`).
    modified_methods: std::collections::HashSet<(String, String)>,
    /// The slots its classes' constructors fill (`state_constructors`).
    declared_fills: Vec<constructors::DeclaredFill>,
    /// By node, the declaration of a `:param` field: its place there.
    param_fields: std::collections::HashMap<usize, usize>,
    /// Packages whose parents a call replaced (`Inherits::Replaces`), the
    /// framework base among them, as Moo's and Moose's `extends` reset `@ISA`.
    extended_packages: std::collections::HashSet<String>,
    /// The roles each package has composed (`Inherits::Composes`), which a
    /// later `extends` leaves in place.
    composed_roles: std::collections::HashMap<String, Vec<String>>,

    /// Per-file verdict: packages that ARE roles. Flushed into
    /// `FileAnalysis.role_packages`; `is_role_package` reads the baked
    /// set, never re-derives from use lists.
    role_packages: std::collections::HashSet<String>,

    /// Spans of topic-DSL group-scope calls (`group { … }` in lite): a
    /// route base set inside one is restored when it closes.
    topic_group_spans: Vec<crate::model::file_analysis::Span>,
    /// Spans of topic-DSL verb calls (`get '/x'` in lite): each one's value
    /// inherits the marks of the route base in force at it.
    topic_verb_calls: Vec<crate::model::file_analysis::Span>,
    /// The route bases plugins set (`EmitAction::SetRouteBase`).
    route_bases: Vec<RouteBase>,
    /// Plugin-emitted diagnostics (`EmitAction::Diagnostic`), flushed
    /// onto `FileAnalysis.plugin.diagnostics`.
    plugin_diagnostics: Vec<crate::model::file_analysis::PluginDiagnostic>,
    /// Matches of the patterns plugins' checks are on, flushed onto
    /// `FileAnalysis.plugin.check_sites`.
    check_sites: Vec<crate::model::file_analysis::CheckSite>,

    /// Topic-route DSL manifests collected from the plugin registry —
    /// see `plugin::TopicRouteDsl`.
    topic_dsls: Vec<plugin::TopicRouteDsl>,

    /// Per-MethodCall-ref argument operands, keyed by ref index — the
    /// `args` of the call's `Invoke`. Absent for plugin-emitted refs, whose
    /// arguments were never walked. **Build-only**, like
    /// `method_call_invocant`.
    method_call_args: std::collections::HashMap<usize, Vec<crate::model::witnesses::CallArg>>,

    /// Per-MethodCall-ref demand its call site states, keyed like
    /// `method_call_args`: the `demand` of the call's `Invoke`.
    /// **Build-only**.
    method_call_demand: std::collections::HashMap<usize, crate::model::witnesses::SiteDemand>,

    /// Call node id → the call refs it minted (one per folded name of a
    /// dynamic `$o->$m`), so an assignment or a `return` binds to its
    /// call's refs. **Build-only**.
    call_refs: std::collections::HashMap<usize, Vec<usize>>,
    /// The bare words a method is called on (`Foo->new`, a half-typed
    /// `Foo->`), by node.
    receiver_words: std::collections::HashSet<usize>,

    /// Hash-element node id → the ref its static key minted, and each key
    /// ref read off another element's value with that element's node id:
    /// the walk reaches the outer element first, so the pair is bound once
    /// both refs exist (`bind_element_value_keys`). **Build-only**.
    element_key_refs: std::collections::HashMap<usize, usize>,
    /// Where each variable read for one named slot of its hash stands, and
    /// the slot (`Mentions`).
    keyed_reads: Vec<(tree_sitter::Point, String)>,
    element_value_keys: Vec<(usize, usize)>,

    /// Each hash literal stored as the value of a key, with the key that
    /// holds it: its keys are that key's level (`HashKeyOwner::Held`),
    /// emitted once the holding key's ref exists (`emit_held_literal_keys`).
    /// **Build-only**.
    held_literals: Vec<(Node<'a>, HoldingKey)>,

    /// Each `MethodCall` ref's call site on the main tree, in mint order;
    /// they become `NodeFacts` when the walk ends. **Build-only**.
    call_sites: Vec<(crate::cst::NodeId, CallSite<'a>)>,

    /// Dedup for plugin-emitted `MethodCallRef`s, keyed by
    /// `(span, method_name)`. The fold-phase pattern dispatch re-runs
    /// `->to(...)` route patterns after the receiver brand resolves;
    /// this set keeps a walk-phase full-form emission at the same span
    /// from being duplicated by that fold-phase re-run.
    method_call_ref_dedup: std::collections::HashSet<(Point, Point, String)>,

    /// Recorded tag guards (`$ref eq 'ARRAY'`), paired with the tags that
    /// may reach them by `emit_tag_narrowing_witnesses`.
    tag_narrowings: Vec<narrowing::TagNarrowing>,
    /// Every tag computed of a variable (`ref $x`): its site, the variable
    /// and the builtin. A guard may compare any of them.
    ref_tag_sites: Vec<(Span, String, crate::model::file_analysis::RefTagFn, Span)>,
    /// Recognized narrowings whose region cutoff resolves post-walk against the
    /// minted FlowEdges (`apply_narrowing_cutoffs`) — the edge-driven rebind
    /// truncation that replaced the `cst::rebinds_scalar` grammar scan.
    pending_narrowings: Vec<narrowing::PendingNarrow<'a>>,
    /// Counts the constructs that state narrowing facts, in walk order.
    walk_clock: u32,
    /// The walk-order stamp of the construct whose guard is being read.
    narrowing_at: Option<u32>,
    /// Regions where a guard proves a variable defined (`defined $g`, a
    /// truth test), with the variable's place: the loop heads read there
    /// are partitioned on it (`assemble_joins`).
    partition_guards: Vec<(crate::model::file_analysis::Place, crate::model::file_analysis::Span)>,
    /// Every rebind, as a write of the whole variable it binds; built with
    /// the narrowing cutoffs, once the FlowEdges are minted.
    rebinds: crate::model::file_analysis::PlaceDisturbanceIndex,
    /// Each variable's part writes, where a held test of a list asks
    /// (`Builder::held_stands`).
    value_writes: crate::model::file_analysis::PlaceDisturbanceIndex,
    /// Every use that makes a container of an undef, where a held test an
    /// undef gives the outcome of asks (`Builder::held_stands`).
    filled_undefs: crate::model::file_analysis::PlaceDisturbanceIndex,
    /// Every disturbance of a narrowed place's root, from the same survey:
    /// where a join for a place with steps stops holding.
    place_disturbances: Option<crate::model::file_analysis::PlaceDisturbanceIndex>,
    /// What each test proves on its construct's untaken path, and the
    /// constructs whose tests prove something: read by `assemble_joins`.
    untaken_proofs: Vec<narrowing::UntakenProof<'a>>,
    guard_seeds: Vec<narrowing::GuardSeed<'a>>,
    /// Each read of a part of a variable a narrowing is about
    /// (`WitnessBag::read_parts_as_places`).
    part_reads: Vec<(Span, Place)>,
    /// Each arm a test narrows, by the place it narrows there.
    narrowed_arms: crate::model::file_analysis::HeldRegions<Place>,

    /// Recognized guard conditions, for the redundant/contradictory-guard
    /// diagnostics (D3/D4). Recorded alongside narrowing emission; moved into
    /// `FileAnalysis.guard_sites`.
    guard_sites: Vec<crate::model::file_analysis::GuardSite>,

    /// Every use of a value as a reference, for `mint_sub_needs` to keep the
    /// ones that are of an argument.
    reference_uses: Vec<sub_needs::ReferenceUse<'a>>,
    sub_needs: Vec<crate::model::file_analysis::SubNeeds>,

    /// `$x->[i]` / `$x->()` arrow-deref receivers — the forms with no typed
    /// ref. Moved into `FileAnalysis.arrow_deref_sites` for the deref
    /// diagnostics.
    arrow_deref_sites: Vec<crate::model::file_analysis::ArrowDerefSite>,

    /// The `anonymous_subroutine_expression` node →
    /// SymbolId of the synthesized `(anon)` Sub symbol. Populated by
    /// `visit_anonymous_sub`; read by `coderef_return_edge_for` so
    /// the edge for `sub { ... }` literals lands on
    /// `Symbol(sym_id)` instead of `Expr(body_last)` — uniform
    /// attachment shape with named subs, so `ReturnExprReducer`
    /// sees anon-sub arity arms and substitutes Receiver
    /// placeholders without any per-shape dispatch in the chase
    /// site.
    anon_sub_symbols: std::collections::HashMap<crate::cst::NodeId, SymbolId>,
    /// How many callables run in the place of each method of a package so
    /// far (`EmitAction::WrapMethod`).
    wrappers: std::collections::HashMap<(String, String), u32>,
    /// The bodies written here that wrap a method, whose parameters
    /// `state_wrapping_bodies` states after the walk.
    wrapping_bodies: Vec<WrappingBody>,

    /// Current nesting of expression-shape typing — see
    /// `MAX_EXPR_TYPE_DEPTH`. Post-order type construction cannot be
    /// queued the way the walk is, so it is bounded instead.
    expr_type_depth: usize,

    /// Pending walk work. The CST descent lives here rather than on the
    /// native stack — see `walk.rs`.
    walk_stack: Vec<WalkTask<'a>>,
}

/// How `emit_call_arg_key_accesses` owns a call's argument keys: a free
/// call this file pins owns them by its input (`Strict`), or defers a key
/// its file doesn't declare to the call; a call whose callee the build
/// cannot name binds them to the call (`Deferred`), and a plugin-named
/// argument region binds its names to the dispatch call (`Region`).
#[derive(Clone)]
enum Gate {
    Strict(HashKeyOwner),
    /// Strict, but the owner's class is not defined in this file, so a
    /// local def miss is NOT authoritative (the def may live with the
    /// class, cross-file). A miss binds the key to its call (`CallArgKey`),
    /// whose owner is decided at query time with the index in hand.
    StrictOrDefer(HashKeyOwner, RefIdx),
    /// The callee is decided at query time, and with it where its names
    /// begin: every key binds to the call (`CallArgKey`).
    Deferred(RefIdx),
    /// A region a plugin names holds its handler's names from its first
    /// element; every key binds to the dispatch call (`CallArgKey`).
    Region(RefIdx),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum FrameworkMode {
    Moo,
    Moose,
    MojoBase,
}

impl FrameworkMode {
    /// Parse a manifest flavor string (`FrameworkModeMaker::flavor`).
    /// The flavor vocabulary is core's — each name selects a core
    /// synthesis/isa rule set — so `MojoBase` is deliberately absent:
    /// its gate is structural (`-base`), never a declared module name.
    fn from_flavor(flavor: &str) -> Option<Self> {
        match flavor {
            "Moo" => Some(Self::Moo),
            "Moose" => Some(Self::Moose),
            _ => None,
        }
    }

    /// The mode as the finished analysis carries it.
    fn fact(self) -> crate::model::witnesses::FrameworkFact {
        use crate::model::witnesses::FrameworkFact;
        match self {
            Self::Moo => FrameworkFact::Moo,
            Self::Moose => FrameworkFact::Moose,
            Self::MojoBase => FrameworkFact::MojoBase,
        }
    }

    /// Does an unrecognised `isa` STRING name a class in this flavor?
    ///
    /// Moose's type registry accepts a class name where a type is expected,
    /// so a string it does not know is a class. Moo rejects a plain-string
    /// `isa` at class-definition time — it wants a coderef or a Type::Tiny
    /// object — so an unknown string there names nothing, and guessing a
    /// class would be inventing one. Mouse rides the Moose flavor through
    /// the `framework_mode_makers` manifest.
    ///
    /// A property of the mode value, asked by the isa reader (rule #10).
    fn unknown_isa_string_names_class(self) -> bool {
        matches!(self, Self::Moose)
    }
}

// ---- Tests ----

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "type_inference_invariants_tests.rs"]
mod invariants_tests;

/// A place an escape opens: a variable and the hops below it.
pub(super) type EscapedPlace = (crate::model::file_analysis::Binding, Vec<crate::model::file_analysis::WriteKey>);

/// Where a value read out of an object's storage lives: the object (as the
/// edge a read of it takes), the slot, and the hops below the slot.
#[derive(Clone)]
pub(crate) struct StoredRoot {
    pub(crate) receiver: crate::model::witnesses::WitnessAttachment,
    pub(crate) slot: String,
    pub(crate) hops: Vec<crate::model::file_analysis::WriteKey>,
}

/// A write landing inside a slot's value: the slot's root and the write's
/// delta below it.
pub(crate) struct StoredWrite {
    pub(crate) root: StoredRoot,
    pub(crate) ext: crate::model::witnesses::KeyExtension,
    pub(crate) span: Span,
}

/// Where a `$obj->{k} = <rhs>` write's stored value and object come from.
#[derive(Clone)]
pub(crate) struct SlotWriteSite {
    pub(crate) rhs: Span,
    pub(crate) receiver: Option<crate::model::witnesses::WitnessAttachment>,
}

/// The keys this file declares per input owner, read off the symbol table
/// as it grows.
#[derive(Default)]
pub(crate) struct InputIndex {
    /// How many symbols it has read, under the registration and alias
    /// counts their owners were read with: a later count re-reads every
    /// owner.
    keys_seen: usize,
    adoptions: (usize, usize),
    /// Each owner's declared key names, the owner as `as_registered` reads it.
    keys: std::collections::HashMap<HashKeyOwner, std::collections::HashSet<String>>,
}

impl InputIndex {
    pub(crate) fn declares_keys_of(&self, owner: &HashKeyOwner) -> bool {
        self.keys.contains_key(owner)
    }
    pub(crate) fn declares_key(&self, owner: &HashKeyOwner, name: &str) -> bool {
        self.keys.get(owner).is_some_and(|names| names.contains(name))
    }
}
