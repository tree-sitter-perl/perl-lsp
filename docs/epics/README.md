# Epics — the scheduled work, and where every design doc stands

Each numbered file here is a **self-contained implementation prompt**:
mission, reading list, grep-able code anchors, phased ladder with
per-phase acceptance criteria, hard non-goals, invariants, and the
verification gate. An implementing session starts with `CLAUDE.md`,
then its epic file, then the epic's listed design docs.

Ordering is a schedule, not a dependency graph — dependencies are
stated inside each epic. `docs/ROADMAP.md` links here and carries what
is deliberately *not* scheduled.

## Every epic carries three axes, not one

The slate was first drawn when this was a Perl analyzer with a
performance appendix. It is now a multi-language engine with a measured
scaling envelope, and those two facts are not a separate workstream —
they are properties of every seam anyone touches. So each epic file
carries two standing sections beside its ladder:

- **`## Language-pack beat`** — what this epic owes the pack languages
  (C/C++, PHP, Python, R, CMake). There are three legitimate answers and the
  epic must give one explicitly: *the seam is neutral and packs inherit
  it*, *the seam is Perl-flavored and here is where the pack sibling
  lives*, or *this is Perl-only and here is why that is honest*.
  Leaving it unanswered is how a Perl-shaped rule ends up in a shared
  layer — `src/layering_tests.rs` catches a file in the wrong layer,
  but nothing catches a Perl *semantic* in a shared function.
- **`## Scaling beat`** — the measured cost this epic must respect, and
  the scaling row it advances or endangers. Numbers come from
  `docs/scaling-limits.md`, `docs/prompt-scale-validation-hitlist.md`,
  `docs/cpp-status.md` and `bench/RESULTS.md` — always with the date
  they were taken, because a number without one rots silently
  (CLAUDE.md's own warning; abseil's warm RSS was recorded ~2× low in
  two ADRs seven weeks apart).

Epics 13–15 exist because the two axes have mass with no home in a
feature epic: the pack-language ceiling, the C++ per-file stall, and
the Tier-1 query-path residual are each an arc, not a paragraph.

**Epic 16 is a third kind of entry: a tier three shipped features are
parked on.** `use-after-move` ships a decidable subset because there is
no CFG; the cpp D-codes have no facts to read; D9 reachability has no
pass. The tier's facts shipped in 0.10.0 (phases A–C, the #446–#519
stack); `docs/adr/cfg-tier.md` is the contract — it departs from the
epic's original ladder (joins are bag edges, control structure is
declared in each language's query document, effects get their own
lane). What is left is Phase D, the diagnostics. Epics 4 and 7 carry
pointers back to it; read the ADR before acting on them.

## The slate

Status as of the 2026-12-30 audit (see "Audit at every release" below).

| # | Epic | Size | Depends on | Status |
|---|---|---|---|---|
| 3 | [Openness — one answer to "is this name real?"](03-openness.md) | M | — | A and B landed; C, D, E open |
| 4 | [Value provenance, tier 1](04-value-provenance.md) | L | — | C landed except go-to-definition on a spread key; A, B, D open |
| 6 | [Rename provenance (residual)](06-rename-provenance.md) | S–M | — | C's mechanism landed (negative pin owed); A, B open |
| 7 | [Diagnostic framework: codes, config, SARIF](07-diagnostic-framework.md) | L | after 3's promotions | C (ignore comments) and the check registry half of A landed; PL codes, config, SARIF open |
| 8 | [Heatmap residuals: Handlers + plugin-owned reachability](08-heatmap-residuals.md) | M | interlocks with 7 | not started |
| 9 | [Mojo polish: routes, stash, hooks, chains](09-mojo-polish.md) | L | — | A landed except Lite auto-names, hook parameters typed (half of C); B, D, E open |
| 10 | [CLI analysis subcommands + `--migrate`](10-cli-analysis-and-migrate.md) | L | 7/8 for two lint aliases | A.1 landed (`--completion`); rest open |
| 13 | [Pack-language ceiling: diagnostics, framework tier, calibration](13-pack-language-ceiling.md) | L | — | A done for C and C++, open for PHP and Python; D open; B's first codes shipped with PHP; C open, not in 0.11 |
| 14 | [The per-file stall — C++ beta → GA](14-per-file-stall.md) | M | — | not started; only `is_context_free_safe` of the ranked fixes landed |
| 15 | [Query paths at scale — Tier 1 residual](15-query-paths-at-scale.md) | L | 1 interlocks (candidate sets) | open; its 138k board dates from 2026-08-17 |
| 16 | [The CFG tier — path sensitivity on the bag](16-cfg-tier.md) | L | **4 and 7 carry pointers to it** — see above | A–C landed (`adr/cfg-tier.md`); D open, with one slice of D9 there (`never-runs`) |
| 17 | [Builder decomposition](17-builder-decomposition.md) | S–M | — | not started |
| 18 | [Editor features](18-editor-features.md) | L | D shares its codes with 7; E's extract sub reads 16's flow facts | B and A's completion half for Perl done; the rest of A, and D, come after 0.11.2; C planned for 0.12 |

**Suggested order.** The release plan comes first, and most of it is not an
epic: `docs/ROADMAP.md` §"Work with no epic file" lists it. 0.11 ships array
types, named arguments, one solver for every type and plugin API 2; 0.11.2 ships
inferred bounds for direct calls, and 0.12 leads with the rest of them, then
callables. Between releases: 14 and 15 first,
because they are the two places the product is currently *unusable* rather than
merely incomplete; then 3 and 4, which finish the standing type-intelligence commitments; then the rest
pull-driven, Epic 7 ahead of the others.

## Coverage map — every open design doc and item

The rule: every forward-design doc is either (a) scheduled in an epic,
(b) parked with a named unblock condition, (c) landed with only parked
residuals, or (d) explicitly out of scope. Nothing is unaccounted for.

### Perl / type-intelligence

| Doc / item | Disposition |
|---|---|
| `open-problems.md` §"Duplicate-package resolution" | **Landed** (Epic 1, retired 2026-12-29): a name is answered from the file and the package that declare it, never from one file picked by the package's name (`adr/program-boundaries.md` §A symbol, not a file; `layering_tests::a_file_is_never_picked_by_its_package_name`). Open, in the design doc: which of two project copies comes first when no `use lib` says |
| DBIC out of core | **Landed** (Epic 2, retired 2026-12-27): dbic.rhai says what DBIC's methods return in Perl, over objects that hold their row (`adr/plugin-system.md` §A container and what it holds). Left: `prefetch` / `join` keys name relationships and link to nothing |
| `prompt-graph-walking.md` — Scope nodes / Openness | **Epic 3** |
| `prompt-catch-all-surface.md` — what an `AUTOLOAD` / `__call` answers | **Queued**, unscheduled, once main carries the catch-all flag and forward-declaration stubs (the brief's prerequisite). It narrows the `CatchAll` cause of the one verdict Epic 3 landed (`method_may_exist` takes the member's name for it) |
| `prompt-graph-walking.md` — instance brands | **Parked**: unblocks after Epic 4 + constructor/field flow; rebuild ONLY per its birth-site rule, never the syntactic spike |
| `prompt-type-inference-residual.md` Parts 1, 2, 5a | **Epic 4** |
| `prompt-type-inference-residual.md` Parts 3, 4 | Queued after Epic 4 (same engine, QA pulls decide) |
| `prompt-type-inference-residual.md` Part 5c residuals (prefetch, `join =>` keys) | Queued |
| `prompt-type-inference-residual.md` Part 7 (Rhai reducers) | **Parked**: wants a second concrete consumer beyond route aggregation |
| Magic tokens, the cst/conventions backlog | **Landed** (Epic 5, retired 2026-11-19): `__PACKAGE__` / `__SUB__` / `__FILE__` / `__LINE__` are expression witnesses (`adr/bag-canonical.md`); the cst seams are `cst::string_value`, `FileAnalysis::written_receiver_type`. The raw-CST long tail and the unbuilt `typed_node!` wrappers are a strangler rule in `PARKED.md` |
| `prompt-ref-provenance.md` | **Epic 6** — `Ref.folded_from` and override scoping LANDED; the import-list pin, package→file rename and the override negative pin remain |
| `prompt-class-name-arguments.md` (`bless {}, 'Foo'`, `->isa('Foo')` as references to the class) | **Proposed**, not started, unscheduled: its scope waits for a yes |
| `prompt-cli-tools.md` — diagnostic framework | **Epic 7**; its suppression comments landed (`adr/ignore-comments.md`) |
| `prompt-config-schema.md` | **Epic 7** (its named forcing function) |
| `adr/heatmap.md` §residuals | **Epic 8** (SARIF piece rides Epic 7) |
| `prompt-mojo-todo.md` | **Epic 9** (route names + `url_for` landed; Lite auto-names remain) |
| `prompt-cli-tools.md` — analysis subcommands + `--migrate` | **Epic 10** |
| `prompt-entrypoint-analysis.md` | `main` across a program's files **landed** (Epic 11, retired 2026-12-27; `adr/program-boundaries.md`). The per-instance half is the instance brands, **parked** below Epic 4 with the row above |
| Type::Tiny check-guards | **Landed** (Epic 12, retired 2026-11-19): `type_check_functions` / `type_check_methods` in `frameworks/type-tiny.rhai`, the import-scoped name gate and `Maybe[T]` → `Optional<T>` (`adr/type-constraints.md`); `completion-typetiny-imported-blessed` is `gold`. Residuals (coercions, `Enum`/`Dict`/`Tuple`, `ArrayRef[T]` elements) are in `PARKED.md` |
| `open-problems.md` §"Cross-file `ClassIsa`-trigger emissions" | **LANDED** — `plugin.gated_emissions` + `class_descends_from` + `enrichment::apply_gated_emissions`; the doc section is stale and Epic 3 Phase A retires it |
| `prompt-enrichment-inheritance-residual.md` | Landed with the above; only the `ClassIsa`/`param_types` applicability matrix rows remain, verified in **Epic 3** |
| `prompt-helper-consumption.md` | Phases 1–2 landed (`helper-not-loaded`); phase 3 (per-app surfaces) **parked** with instance brands |
| `prompt-long-distance.md` | Landed; open-world caller gather **parked** on Epic 3's enumerability witness |
| `prompt-method-resolution-residuals.md` | §§1–3 landed; probe-based plugin generation **parked** (needs a runtime-probe design); §4 rides Epic 4 |
| `prompt-flow-narrowing.md` / `prompt-optional-types.md` | Landed; residuals parked in-doc |
| `prompt-sequence-types.md` | **Parked — QA pulls** |
| `prompt-value-flow-gaps.md` | Queued, in its own order: what the Jedi comparison (2026-12-28) typed and we did not. Each item names its owner in `docs/ROADMAP.md` §"Work with no epic file" |
| `prompt-value-lane.md` (constant folds as values on the bag) | **Design, not ratified.** Rides Epic 16's `Place` and joins; replaces the builder's fold table. Overlaps Epic 4 (keyed returns, hash-key unions) without being it — reconcile the two before either starts |
| `prompt-type-constraint-flow.md` (the import installs the sub) | **Unscheduled.** Its phase 3 (check-guards) landed with Epic 12; the other phases (retire the name gate, the isa projection on the bag, home minting, per-name import spans) wait for a motivating case |
| Class identity | **Landed** — promoted to `adr/class-identity.md` (CLAUDE.md's class-identity paragraph); its in-doc residuals are unscheduled |
| `prompt-type-is-the-gate.md` | **Parked**: waits for the next motivating strict-eq gate; nothing queued is likely to surface it |
| `prompt-type-system-encoding.md` | **Parked**: DBIC left core through a manifest (`containers()`), with no axis encoding |
| `prompt-type-system-futures.md` | Pillar 1 (narrowing) LANDED; pillar 2 (effects/throws): the first slice, how a call ends (`Ends`: completes / unwinds / exits), landed in Epic 16's effect lane (`adr/cfg-tier.md` §Effects); the rest of the effect set is aspirational, out of the QA loop by its own charter |
| `open-problems.md` — untyped param/hash-element boundary | Hard boundary; Epic 4 + constructor/field flow are the approach vector |
| `open-problems.md` — runtime export generators | Hard boundary; MooseX::Role::Parameterized and Sub::Exporter ride it |
| `prompt-optional-types.md` | Landed (`adr/optional-types.md`); the `FieldValueReducer` `{T, undef}` residual stays in-doc |
| `prompt-relational-iteration.md` | Direction brief for the scaling push; the member pre-filter, bridged-walk early exit and `RetainedReader` landed (`adr/relational-ref-index.md`), the rest of its ladder is ranked and not started |
| `prompt-cfg-tier.md` | **Epic 16**, phases A–C landed. The brief stays background; `adr/cfg-tier.md` is the contract and supersedes its ladder where they differ (`Place` landed; joins are bag edges; typed persisted regions are dropped) |
| `prompt-cfg-tier.md` §5 — interprocedural effects (ladder step 4) | **How a call ends** (`Ends`, the effect lane) **landed with Epic 16** (`adr/cfg-tier.md` §Effects). **Argument effects are blocked on a design round, not on an epic.** §5.2 is a deliberately open hole: parameter identity for dependent effects, where positional vs invocant vs Perl `@_` flattening/aliasing vs kwargs vs unpacking projections disagree about what a parameter *is*. The brief enumerates the axes and the requirements any answer must satisfy. Its own arc once that round closes; note it is also the phase where summaries join the Surface |
| `prompt-cfg-tier.md` §8 — path-symbolic refinement | **Forward-looking and additive.** P1 (the chase reports its arm trail) is carried in span form: each join arm records its condition as `(Span, bool)` (`adr/cfg-tier.md`). P2 (guards keep a decidable-fragment `SymExpr`) is not built (`SymExpr` has no hits). The checker ladder (atom-SAT → intervals → optional SMT) and its placement are all later |
| `adr/use-after-move.md` residual classes | **Epic 16** Phase D: `adr/cfg-tier.md` lists must/may use-after-move among the diagnostics not in the tier yet. The ADR's decidable subset is the honest floor until then |
| `prompt-lsp-surface-parity.md` | Type-hierarchy / call-hierarchy / typeDefinition and a re-scoped documentLink landed, each with gold rows; pull diagnostics and codeLens are the forward verbs, **Epic 18** Phase F. The brief's own non-goals stand; `linkedEditingRange` stays OFF |
| `adr/wasm-target.md` forward work | The VS Code web extension and the single-threaded build (hosts without cross-origin isolation); store persistence (`TODO(wasm-store-persistence)`). Unscheduled |
| Indirect-object calls only another file can decide (`throw Error::Simple(..)` under `use Error`) | The type **landed**: the site holds both readings and the index picks (`IndirectReading::Held`, `build/builder/visit_method.rs`). Left, unscheduled: go-to-definition and references take the method reading only where the file names the class |
| `parser-shortcomings.md` | Upstream tree-sitter-perl bugs, handed off to the parser team. Not schedulable here; `adr/error-recovery.md` is what we do about them meanwhile |

### Language packs

| Doc / item | Disposition |
|---|---|
| `prompt-multi-language.md` §"What pack languages still don't get" | **Epic 13** — diagnostics, framework tier (capture-event hooks), completion context, the calibration substrate |
| `prompt-multi-language.md` §"Shipping shape" (the `lsp-engine` crate cut) | **Parked** by its own text: does not start before a second pack language's ceiling work forces the split to pay for itself — i.e. after Epic 13 |
| "Calling a class constructs it" as a query-document predicate (`TODO(names-class-predicate)`, `NameSpellings::class_call`) | **Deferred past 0.11**, unscheduled: the behavior is on main (python's cross-file `User()` constructs), read from a per-language switch by `class_named_by_call`. The cleanup states it as `#names-class?` in the query document and deletes `ClassCall` |
| PHP, the next serve-in-anger pack language | **On main at Alpha** (`build/packs/php.rs`); 0.10.0's headline. Its arc is driven outside the epics; its calibration substrate is **Epic 13** Phase A |
| `cpp-status.md` §"The scaling limit: measured" | **Epic 14** — the per-file stall is the beta→GA gate |
| `prompt-macro-salvage-scaling.md` | **Epic 14** (its ranked fixes are the epic's Phase B) |
| `prompt-vendored-dirs.md` | **Epic 14** (Phase D — the role-remap lever; `scaling-limits.md` §2 is the Perl-side evidence) |
| `prompt-cpp-member-refs.md` §residuals | Queued behind Epic 14; each is a separate careful change |
| `prompt-unify-language-paths.md` (serving tier) | **Parked** with a stated condition in-doc: a cleanup with no user-visible product, and it gets cheaper every time a pack seam generalizes. Epics 3/7/13 each shrink it; re-read after 13 |
| `prompt-php-member-access-residuals.md` | PHP arc residuals for `readonly-write`, each a `TODO(<tag>)` at the rule site; driven by the PHP arc, not an epic |
| `prompt-unify-semantic-tiers.md` (the emission twin) | **Parked** with its sibling above. Perl and the packs already share ONE witness engine, registry, chase and storage stack; what differs is emission. Its phase 4 just points at the serving-tier brief, so the two land together or not at all |
| `prompt-parallel-realities.md` (config-lifted `#ifdef`) | **PARKED — needs deep thought before any build**, by its own header. The spike PoC modules it cites were removed in the 2026-07-13 GC; re-land from the brief if the arc starts. Sibling to `adr/reparse-stratification.md` |
| `cpp-system-headers.md`, `cpp-stdlib-autoconfig-research.md`, `cpp-lsp-experience-research.md`, `clangd-comparison.md`, `clangd-benchmark-procedure.md` | Research and procedure records, not schedulable work. Epic 14 reads them |
| `cpp-golive-map.md` §Deferred | Recorded, not queued — each line names its own prerequisite |
| `docs/adr/cpp-templates.md` parked residue (deduction, template-template params, `extern template`) | **Parked** on their own brief |
| Pack framework plugins (PHP frameworks, tidyverse, CMake conventions) | **Epic 13** Phase C, as one extension channel for every language; after 0.11 |

### Scaling

| Doc / item | Disposition |
|---|---|
| `prompt-scale-validation-hitlist.md` Tier 1 #3 (`references` at scale) | **Epic 15** Phase A — RETURNS at 138k but 265–368 s; slow, honest, bounded, not yet fast |
| `prompt-scale-validation-hitlist.md` Tier 1 #5 residual + #6 | **Epic 15** Phase B — CLI one-shot is O(corpus); pack share gone (one language per process) but unconfirmed at 138k |
| `prompt-scale-validation-hitlist.md` §Validation ("OWED" rows) | **Epic 15** Phase D — cold cpan5k with every fix in, the differential sweep, the `PackBagCache` re-soak |
| `prompt-scale-validation-hitlist.md` Tier 2/3 open rows (`query_rec` 512-depth, index-family merge) | **Epic 15** Phase E, or explicitly declined there |
| `scaling-limits.md` §1 (FHEM `package main` monoculture) | The 534-member candidate set IS the package-identity relation (Epic 1, landed); **Epic 15** owns the sweep-level dedup |
| `scaling-limits.md` §5 (`--heatmap` is a batch verb) | **Landed** (2026-09-06). The residuals it records — the 8-thread knee (allocation churn in the walk) and the pack-only per-visit costs — are Epic 15 Phase A and Epic 14, not Epic 8 |
| `prompt-incremental-build.md` | **Parked** with a named bar in-doc; Epic 15 Phase D's measurements are its forcing function |
| `prompt-storage-residuals.md` | Known unbounded residuals, deliberately listed; not an epic until one is measured to hurt |
| `scaling-limits.md` §9 (three slow shapes) | Queued under solver follow-ups; found by the Jedi comparison; real code not searched for them |
| `prompt-enrichment-delta.md` (enrichment as a delta artifact) | **Design, not started.** Its three named pressures — level-indexed enrichment's rejection, the FHEM crest, the overlay retention story — are all Epic 15 territory; it is the candidate design if Phase B's dedup proves insufficient. Do not start it before Epic 15 Phase C measures the enrichment path fresh |
| `build/builder/` grab-bag parts | **Epic 17** — behavior-frozen decomposition; the split rule is CLAUDE.md's own, applied per concern rather than per line count |
| `bench/RESULTS.md` + `bench/baselines.jsonl` | The standing record. Every epic that moves a KPI updates it — see the house rules |

### Ledgers, not design docs

These are records with their own lifecycles. They are **not** covered by
the rule above, and the epics do not supersede them:

- **`docs/PARKED.md`** is THE deferred-work ledger and stays the source
  of truth for what is deliberately not done — design-debt, feature and
  residual-bug tiers. The relationship: **PARKED is the pool, an epic is
  a commitment.** Work moves PARKED → epic when it gets scheduled, and
  an epic's dropped phase moves back. Its design-debt tier is drained by
  the `tighten-loop` skill between feature arcs, not by an epic.
- `docs/open-forks.md` — architectural forks picked mid-flight and
  logged for later ratification, per the loosely-coupled-option
  convention. Read it before relitigating a fork.
- `docs/forks-resolved.md`, `docs/review-narrow-seams.md`,
  `docs/gold-roadmap.md`,
  `docs/cpp-golive-map.md`, `docs/hitlist-*.md` — completed audits, arc
  records and working docs. The `docs-gc` skill converts them to their
  durable form when their arc closes; do not treat a closed hitlist as
  a worklist.
- `docs/PLUGIN_AUTHORING.md` — user-facing reference.
- `docs/systems-inventory.md` — one entry per "the one X" system, with
  its owner, second-copy signature, tripwire and nets; the review agent
  reads it. Kept current by the PR that creates an owner.
- `src/model/limits.rs` — every `TODO(<tag>)`: who closes it, what it loses.
- `gold-corpus/KNOWN-GAPS.md` — the live per-row gap tracker. Always
  current, always readable, never an epic.

## House rules for implementers (apply to every epic)

- Read `CLAUDE.md` first; its numbered rules override anything an epic
  doc accidentally contradicts. When in doubt, the rule wins and the
  epic doc gets a PR comment.
- **Verify every anchor before editing it.** These files name grep
  targets, not line numbers, and the tree moves. An anchor that does
  not resolve is a signal that the epic's premise changed — go read
  what replaced it before writing code against a memory.
- Every epic ends at the same gate: `cargo nextest run` (and `--features cpp`
  when the change is not Perl-only), gold harness 0 FAIL / 0 XPASS
  (XPASS → promote the row) built `--features cpp` with `lang-skip 0`
  in the summary, `./e2e/run.sh`, and — for anything touching inference
  or diagnostics — the substrate audit diffed against a pre-epic
  binary with always-on `undef-deref` at exact parity:

  ```
  perl-lsp --clear-cache gold-corpus/local/lib/perl5
  perl-lsp --check gold-corpus/local/lib/perl5 --format json --severity hint \
    --optional-deref --redundant-guard --deref-shape --unresolved-method-cross-file
  ```

- **A measurement claim needs three runs and a date.** A single run is
  not a baseline (a phantom +400 ms "regression" survived a day on
  one). The protocol is the `edit-bench` skill; the store is
  `bench/measure.sh` → JSONL, and `bench/baselines.jsonl` is the
  checked-in KPI record. Never hand-roll an env-gated `eprintln!`
  timer — route through `util/timings.rs`.
- Bump `EXTRACT_VERSION` (add a file under `cache-epochs/extract/`) whenever FA shape or bag rules change; new
  Fact families / source tags go into `witnesses::tags`, never inline.
  A new `FileAnalysis` lane goes INTO its owner sub-struct, and
  `surface_feed` will not compile until its Surface fate is decided.
- One phase = one reviewable commit (or PR); each lands with its
  negative tests, not just its happy path.
- Update the owner design doc + this README's coverage map in the same
  PR that changes a disposition.

## Audit at every release

The release PR (the one that rolls up `cache-epochs/`) also audits this
directory, so the slate never claims a landed phase is open or an open
one is landed:

1. For every epic, check each phase's anchors and acceptance against
   `main` — grep the named types, functions and tests; read the gold
   rows the phase promised. Mark landed phases **Landed** in the epic
   with the evidence (file, test or PR), and correct any anchor that no
   longer resolves.
2. Retire an epic whose every phase landed or was dropped: delete the
   file, move what survives to `docs/PARKED.md` or the owner design doc,
   and drop its row from the slate, the coverage map and
   `docs/ROADMAP.md`.
3. Refresh the slate's **Status** column and its audit date, and
   re-check the coverage map: every `docs/prompt-*.md` must have a row.
4. Read `perl-lsp --limits`: a marker whose rule holds is deleted with its
   row, a kept one states its rule, and a row nobody has taken (`Fits`) is
   raised. The tests hold the rows and the markers to each other.
5. Leave an epic that an open PR stack is building to that stack; it
   updates its own epic when it lands.
