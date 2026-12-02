# ADR: Receiver-gated dispatch — filter-on-read, resolved at query time

A dispatch verb (`$minion->enqueue('task')`, `$emitter->emit('ready')`)
links a call site to a handler registered elsewhere, but only when the
*receiver* `isa` the verb's target class. That class often resolves only
cross-file (`GenericCo::Minion` extends `Minion` in another module; a Mojo
helper returns a `Minion` subclass). Two facts force the design:

- The builder is index-free (rule #1), so a call site can't be confirmed
  against cross-file ancestry at parse time.
- Only OPEN documents are enriched. Workspace-index and dependency files
  are built and never enriched, so any promotion that runs at enrichment
  never reaches them.

## The seam: `ReceiverGated<T>`

```rust
pub struct ReceiverGated<T> { gate: String /*ClassName*/, inner: T }
pub enum GateResult<U> { Applies(U), DoesNotApply, ReceiverUntyped }
impl<T> ReceiverGated<T> {
    pub fn resolve_for(&self, receiver_class: Option<&str>,
        local: &dyn LocalParents, module_index: Option<&dyn CrossFileLookup>) -> GateResult<&T>;
}
```

The inner payload is readable through exactly one method, `resolve_for`,
which gates on the receiver. `inner` has no `pub` field, no `Deref`, no
`into_inner` — a consumer **cannot** observe gated content without first
asking "does this receiver qualify?". A future caller that forgets the
filter is a compile error, not a silent drift. This is rule #10 made
structural: the type carries the rule, the consumer can't re-decide it.

`resolve_for` walks the single isa seam — the free `class_isa(class,
target, local, module_index)` over local `PackageFacts::parents` ∪
cross-file `parents_cached`. That is real ancestry only — a strict
subset of what `parents_of` enumerates, which also appends the synthetic
app-surface edge (see "Still deferred," below). No second ancestry walk
exists.

The `gate` is one `ClassName` in Phase 1. Widening it to a small set later
is a change to `resolve_for`'s body, not to call sites — they only ever
see the three `GateResult` arms.

## Query-time dispatch (option C)

Each per-file dispatch candidate rides the cache as
`ReceiverGated<DispatchCandidate>`, recorded at build, ungated, per-file
(the builder still owns the CST walk that finds the call). The receiver
isa-check runs at **query time**:

- `FileAnalysis::applicable_dispatches(mi)` resolves every gated candidate
  against its receiver and returns the `Applies` ones. `resolve.rs`
  (`refs_to` for a `Handler` target) and dispatch goto-def
  (`FileAnalysis::dispatch_at`) both route through it, so a call site in a
  NON-open workspace/dependency file surfaces exactly like an open one.
- The receiver class is the receiver expression's value, read with the
  asker's index (`expr_type_at_span`; the call's MethodCall ref when the
  candidate names no receiver) — gate *input*, distinct from gated
  *content*. The build records the expression, never its class. Only the handler-link payload (name, owner) is protected.

Why C over the alternatives:

- **Enrichment-only promotion** materializes `DispatchCall` refs at
  enrichment, which only open files get — the gap.
- **Eager index over all workspace files** re-enriches dependency/
  workspace `Arc`'d analyses in a post-index pass, introducing an
  ordering + invalidation lifecycle. Large, and it duplicates the lazy
  resolution the type-inference `Member` walk already proved is the
  correctness floor for enrichment-bypassing callers.
- **Query-time (C)** keeps the "no enrichment over deps" invariant and
  mirrors the type path: candidates are facts on the cache, resolution is
  lazy at the query.

The emit-hook path (`EmitAction::DispatchCall`, for files that trigger on
`use Minion` / `ClassIsa`) still materializes refs at build — it doesn't
gate on the receiver. `applicable_dispatches` de-dups gated candidates
against those materialized refs by (span, dispatcher), so a triggered file
surfaces each site exactly once. There are not two promotion paths to keep
in sync: the materialized refs are the emit-hook's own output, and the
gated candidates are the only thing the manifest path produces — there is
no enrichment-time promotion of candidates into refs.

## The 3-way `GateResult` + opt-in diagnostic

Splitting `DoesNotApply` from `ReceiverUntyped` is load-bearing.
`DoesNotApply` is a settled negative (the receiver typed, it just isn't a
descendant of the gate). `ReceiverUntyped` is a typing gap — the receiver
of a known dispatch verb couldn't be pinned to any class, so applicability
is unknown.

The opt-in `unresolved-dispatch` diagnostic fires ONLY on
`ReceiverUntyped`, NEVER on `DoesNotApply`. Collapsing the two would
either bury real gaps or spew an INFO on every unrelated receiver. It is a
QA/plugin-author tool, so it is **off by default**, behind
`initializationOptions.diagnostics.unresolvedDispatch` (LSP) and
`--unresolved-dispatch` (the `--check` CLI). The always-on hints
(`unresolved-function` / `unresolved-method`) ignore the toggle.

## Phase 2: emission-conditionals on the same seam

The receiver-isa rule is one instance of a broader shape: *a plugin
emission applies only when an ancestry/role/surface predicate holds, and
that predicate is cross-file*. The same `ReceiverGated` producer mints
the other deferred emission-conditionals (see
`docs/prompt-enrichment-inheritance-residual.md`).

**`param_types` `in_role`.** A plugin `param_types()` rule types a
named param when the enclosing package `isa` the rule's `in_role` class. The
builder asserts the type in the bag as a `WitnessPayload::WhereIsa { class:
<enclosing package>, ancestor: in_role, arm }`, with no local-ancestry
precondition, preserving the index-free contract. The registry opens the gate
per query through the reader's `BagContext::isa`, so a controller whose
`Catalyst::Controller` ancestor is reachable only through a cross-file base
types its `$c` for an index reader, an index-free reader gets no type, and
every read of the param (its hover, a call on it, a chain through it) sees the
same verdict in every copy, enriched or not. A `from_loader_config` param is
the exception: its callers' shapes decide its type at enrichment, with the
rule's static type as the fallback, because a bag holding both would let the
class claim outvote the gathered shape.

**`ClassIsa` triggers** (mojo-events `$self->on('ready')` / DBIC `has_many`
through a cross-file parent chain). Landed since (H7-5). Unlike `param_types`,
these synthesize symbols feeding every symbol-table consumer, so there is no
single query seam to gate — the answer is DEFERRAL, not gating. The build
records the syntactically-matched-but-ungated `on_match` emission as a
`file_analysis::GatedEmission` (file-analysis-native `GatedSymbol`/`GatedRef`
+ the unfired `ClassIsa` prefixes), and two index-aware consumers re-fire it
once `class_isa_prefix` resolves the ancestry: `enrich_imported_types_with_keys`
(open docs + enriched overlay) and the index's view seam
(`ModuleIndex::gated_view`, so every `*_present` view of a closed file carries
it). Both ask `FileAnalysis::gate_verdicts`, which decides each emission's
`Question`; the producer feeds (the `held` presence rows, reverse index,
bridges, Surface) index the emission ungated, as a candidate.
Idempotent (truncate-to-baseline / dedup) and deterministic. See
`docs/prompt-enrichment-inheritance-residual.md` and the cross-file visibility
fork in `docs/forks-resolved.md`.

**A registration belongs to its receiver.** `$n->on(shipped => sub {…})` in a
script, or in any package that is not itself an emitter, registers on the
class of `$n`. A pattern names the capture holding its receiver
(`PatternSpec.receiver`); when the plugin's triggers do not fire for the
package, the match is deferred with the receiver EXPRESSION
(`TriggerGate::receiver`, a span), never a class the build picked. Deciding
the gate types that expression with the index in hand
(`FileAnalysis::gate_verdicts` → `GateVerdict::Fires { receiver }`): the
emission applies when the package or that class answers the plugin's
`ClassIsa` prefixes, and the handlers it registers are owned by that class
(`GatedEmission::content`), so `Shop::App->notifier->on(...)` registers on
whatever `notifier` returns. Typing reads the bag, so a file holding such an
emission is decided on its whole copy (`ModuleIndex::gate_verdicts_of`; the
`gated_view.verdict_rehydrate` counter), and the applied view is keyed by the
verdicts, receiver class included. A file whose trigger fired at build still
emits directly, with the owner the plugin read from the build's type.

**A plugin fact can be held on its receiver alone.** Two facts used to read
the receiver's type at build and skip a foreign one: a pattern that judged
`recv.ty` in `on_match` (Catalyst's `$c->model('X')` / `$c->forward('/a')`)
and a load verb's receiver (`$app->plugin('X', {...})`). Both now record the
receiver's span and the class it must be (`ReceiverIsa`), and a reader settles
it with its index; an untyped receiver holds.

- A pattern carrying `#receiver-isa? @cap "Class"` records its whole emission
  as a `GatedEmission` with `receiver_isa` set, applied by the view seam
  above like a trigger gate (both must hold when both are present).
- A `PluginLoadFact` carries `receiver`. Demand and Surface read every load
  as a candidate; the readers that act on one — the `$conf` shapes a
  `from_loader_config` param joins and the entrypoint lint's "is it loaded"
  — read `FileAnalysis::settled_loads` through `ModuleIndex::settled_loads_of`,
  memoized per file like the receiver owners (`gated_views::Settled`). The
  index keeps only the set of files that load anything
  (`IndexCore::load_contributors`).

Still deferred:

- the app-surface consumer set (already isa-shaped via `parents_of` +
  `app_surface_consumers`; folding it onto `resolve_for` is a small
  consolidation, not a correctness gap).
