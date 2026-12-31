# ADR: The resolution session — one memo across a walk's consults

`QueryState` dedups within ONE `ReducerRegistry::query`. A backward
reference walk issues one such query per candidate call site, and each
re-derives the same `Member{package, method}` lattice from scratch.
At 138k files that re-derivation is combinatorial — 5–12 files declare a
common package name, the chase is keyed by that name rather than by an
import edge, and it recurses through every provider — and the verb does
not return. Measured: one `references`
request performed **10.7M cross-file consults in 15 minutes** and never
reached the projection, with the blob caches sized so large that
rehydration hit ~100% and the query still did not finish. Cache sizing
moves that wall; it cannot remove it.

The session is the outer memo, plus the bound that catches whatever the
memo does not.

## Shape

`ResolutionSession::enter(index)` is an RAII guard, thread-local, opened
once around a WALK — `CandidateSet::references()` (target minting resolves
invocants too, so it belongs inside), `refs_to` for its other callers, and
`enrich_imported_types_with_keys_for` itself, because enrichment runs the
same cascade and has callers of every kind: the open-doc heal on a
background thread, the enriched overlay, and every CLI verb. Opening it in
the enrichment body rather than at each call site means no caller can
enrich without the memo and the budget — a CLI `--completion` that did,
on FHEM, ran for hours with no deadline to stop it. Nested enters ride
the open one. While it is open the candidate hops of the class-keyed
ladder — one ladder, `class_fallback`, for `Member`,
`Param` and `TypeName` — answer from a memo of **candidate
contributions**: "what does the file at `path` contribute to this query".
It also shares `visible_def_candidates` (a clone + sort of the whole
candidate vec per call, asked millions of times per walk) and carries the
walk's consult budget.

Keyed on the candidate's **path**, never on a bag address. A bag-keyed
memo that outlives one query has an ABA hazard the moment an evicted
analysis is dropped and a rehydrated one lands at the same address — and
avoiding it would mean pinning every consulted analysis for the walk
(gigabytes at this scale). A path is stable and free.

## The soundness gates

**One lookup, one set of answers.** Entries are used only under the lookup
they were made under (`CrossFileLookup::identity`). The session keeps two
sets: the index's it was opened on, and the scope's last asked under. A
file scoped by its own include closure gets a set of its own, dropped when
the next file's scope asks, so a closure-narrowed candidate view never
reads an answer made under the whole index, nor makes one for it.

A walk over a name-keyed language (php, python) asks under ONE scope for
all its files (`ScopedLookup::for_identities`): class names are identities
by the time they are looked up, so no file's use-map has a say in what one
means, and what `Maker::make()` returns is worked out once for the walk.
The walk's budget covers every lookup it asks under.

**The epoch.** Validity rides `CrossFileLookup::resolution_epoch()` — the
same additive counter (`gen_counter` + `shape_bumps` + freshness writes)
the enrichment-key memo validates against. Any index mutation moves it and
the session drops memo, candidates and interned paths wholesale. A new
mutation path must move one of the counter's legs; it never needs to know
this memo exists.

An answer computed across a mutation saw the index half before and half
after, so everything kept says when its computation began (`AsOf`) and is
kept only if the epoch has not moved since.

**Truncated values are remembered like any other — measured, not assumed.**
The first design refused to store a value the cycle guard fed by cutting a
key above the evaluation's own root, on the theory that such a value is
path-dependent. At CPAN scale the split-package fan-out makes those cuts
near-universal: **508,319 refusals against 5,870 stores** in one walk, so the memo
remembered nothing and the walk still did not return. It is also a gate the
codebase does not otherwise apply — `QueryState`'s own memo stores every
off-path resolution regardless of ancestor cuts and reuses it elsewhere in
the query. The session widens that existing window from one query to one
walk; it does not open a new class of answer. The next person to reach for
this gate should read this paragraph first.

**Full query identity in the key.** Attachment, receiver identity, arity
hint, point and framework all ride the key, for the same reason they ride
`QueryState`'s: two queries differing in any of them resolve differently.
Receiver is the whole structural identity, not a variant tag —
`ReturnExpr::Receiver` substitutes the receiver, so `ClassName("Foo")` and
`ClassName("Bar")` must not share a slot.

## The self-skip

Hop (1) skips a candidate whose bag IS the querying bag: the reducers
above already ran on it, and re-entering would recurse. A memo HIT can't
make that check — it has no bag in hand. It doesn't need to: the stored
value for candidate `X` is `query_rec(X.bag, q, ctx_X)` — X's own answer,
with the class's candidate fan-out cut (next section) — which is exactly what a query
already running on `X.bag` with the same key computes. Serving
it early is the fixpoint, not a different answer. Self-skipped candidates
are never STORED, so an entry always describes a full evaluation.

## The candidate fan-out is keyed without the bag

A candidate is consulted through a chase of its own bag, and when that
candidate cannot answer locally, its chase reaches the same class's
candidates again. Keyed by the bag (`VisitedKey`), that inner fan-out is
a new node and walks every other candidate again, so a class with n
files nests n deep per query. FHEM has 534 files declaring `main`. One
slot write in `70_Jabber.pm` sat at the 512-frame depth cap, with every
frame holding a rehydrated analysis (2.7 GB). The open never finished.

With an index, hop (1) of the ladder is a node of its own in
`QueryState` (`fan_out_node`), keyed by attachment, receiver and arity.
Where some file only opens the class, what the fan-out says also turns on
which programs the asking file runs in (`program-boundaries.md`), so its
answer is remembered with them (`programs_of`), and with whether one of the
files that declare the member is surely there for the asker: files that agree
on both share it (`ClassLadder::heard_by`).
When it is on the path, the inner frame skips it and counts a cut, and
the frame that owns it walks the remaining candidates. Off the path, the
first walk's answer serves the rest of the query. The key drops the
asking bag because the bag cannot move the fan-out's answer: each
candidate is chased on its own bag, and the asker's own candidate is
the self-skip above.

Only the fan-out is bag-free. The ancestry hop reduces the attachment
re-keyed to each parent on the bag that asked, and a candidate's bag can
state its parent's member where the asker's cannot: `Base.pm` writes
`my $self = Grand->new; $self->{_area} = {..}`, which is
`Member{Grand, _area}`, so `Member{Base, _area}` asked from `Kid.pm`
reaches it only through `Base.pm`'s chase walking ancestry on its own
bag. A skipped fan-out still walks the ancestry. Keying the whole ladder
without the bag lost exactly those answers (Znuny's chart `_plotarea`).

So a candidate's stored contribution is its own answer: its bag, its
bag's view of the class's ancestry, and wherever those edges lead, with
the class's fan-out cut.

An index-less chase (a bake, a hand-built FA) has no fan-out to key.

A free name's cross-file half (`free_name_cross_file`: its
exporters, then a pack's linkage-visible definitions, and for a
constructing call the class's definitions) is the same shape — a
fan-out over files, each chased on its own bag — so it is the same node,
keyed by names and what it asks (`FreeAsk`: a call's return and the
class it constructs, or a constant's value), and spends the consult budget per
file it decodes as the ladder's candidates do. Two fan-outs, one node:
whatever bounds one bounds the other.

The no-decode `Link` walk (`follow_link`) resolves a hop to candidate
files through `ClassLadder::of` on the key's attachment, so every key a
ladder bakes (methods, slots, type names) walks, and the walk can never
name a class's files differently from the ladder that baked the `Link`.

## What actually made the verb return

The memo alone did not. Four changes did, and no single one of them was
enough — the attribution matters more than the total:

- **the memo** — breadth: the same candidate answered once per walk instead
  of once per call site;
- **the budget at the cross-file BOUNDARY, not per hop** — gating hops
  individually (the class ladder's candidate loop only) let the cheap hops
  through and the walk kept running. One gate at the entry to the whole
  cross-file fallback region is the honest placement;
- **an enrichment depth cap** — depth: `ENRICHING` refuses only a path
  already on this thread's stack, so a chain of DISTINCT files recurses as
  deep as the dependency graph is long, deep-copying and enriching a whole
  analysis per level. Measured at 138k files: one consult descended 220+
  frames of enrich → query → enrich and never came back. A memo cannot help
  a walk that never comes back up to the hop where the memo is consulted;
- **a session inside enrichment** — the open-doc heal, the overlay and
  the CLI verbs run the identical cascade with no walk to bound it.

The depth cap is a containment measure, not a tuned value. It exists to
bound a recursion whose real defect is that the cycle guard is
context-dependent (whether a file comes back enriched or raw depends on who
asked first, which is also why a cyclic build can never be cached). Stratified
"level-indexed" enrichment removes that defect and should make the cap a high
backstop.

## The consult budget, and how a bounded answer says so

Even memoized, some query at some scale exceeds any bound, and degrading
honestly beats running forever. The budget has **two units** because neither
alone can be sized. A COUNT is deterministic — the same query degrades in the
same place on every run — but a consult costs microseconds on a warm small
project and ~2.5 ms at 138k files (~9 blob rehydrations each), so any count
generous enough for a healthy walk (Koha: ~5k consults) is already tens of
seconds at scale. A DEADLINE is scale-free and gives the verb a real latency
contract, at the cost of being load-dependent. `PERL_LSP_RESOLVE_FUEL`
(5M, the deterministic backstop) and `PERL_LSP_RESOLVE_BUDGET_MILLISECONDS` (30s, what
actually fires); `0` disables either.

A spent budget stays spent, so an answer short of a refused consult is filed
like any other, for the session that refused it (`Paid::filed`): walking the
question again before that session closes is refused at least as much. No
later session reads it. Were it thrown away, every question above it would be
walked again by each question that follows, and reaching the clock would cost
more than having none: with the clock at 0.5 s, `ExtUtils/ParseXS.pm` took
54 s that way against 9 s with no clock, and 4.8 s with the answers kept
(2026-12-23, 4 cores).

**A search ends where it was refused.** A question asks several holders in
order: the class's files, its parents, a member's namespaces, the modules
exporting a name. One that says nothing after a refused consult may still hold
the answer, so the next is not asked: with `@ISA = ('Mid', 'Me')` and `Mid`
refused, `Me`'s method is the wrong one. The answer is what was known so far.
`RungAnswers::offer` and `QueryState::first_answering` are where such a search
moves on, and both ask.

The gate sits at the entry to the cross-file fallback region, so a spent walk
still answers from what each bag knows locally and only stops CHASING.

**A bounded answer must be visible to the person reading it.**
`textDocument/references` returns `Location[]` — the protocol has no
`isIncomplete` for it — so the verdict leaves the walk out of band:
`ResolutionSession` publishes it on the owning guard's drop,
`take_last_walk_degraded()` reads it on the projection's own thread, and the
handler raises one `window/showMessage` WARNING per server session (a toast
per query is how a signal is trained into noise; the log still records
every occurrence). The enrichment depth cap feeds the same marking — a
decline serves a raw bag where an enriched one was due, and that is exactly
the quietly-smaller-answer failure mode the marking exists to prevent.

Over-marking is deliberate. At Koha the cap declines 130 builds, marks the
answer incomplete, and the answer is byte-identical anyway — a user told
"possibly incomplete" about a complete answer will learn to discount the
signal, and that cost is accepted rather than traded for silence.

## A walk over many files is read on every core

`refs.rs::read_candidate_files` lists a walk's files in order and
`on_every_core` reads them in runs of four over the global Rayon pool, putting
what each run found back in that order. A session keeps answers a cycle cut
short, so what it answers can turn on what was asked in it before. Sharing one
session between threads would let chance pick the answer. So each run has a
session and an answer memo of its own, and which files make a run depends on
the list alone.

- `SharedWalk` runs each part in a session of its own
  (`ResolutionSession::apart`, which reads of a sub's callers use too) and
  carries the walk's budget. Every run ends at the walk's one
  deadline and starts with the fuel the walk had left when it split; it does
  not get a share, which would turn on the number of runs. A run that was
  refused marks the walk's answer as short.
- `ReadTerms` carries what the asking thread set for its reads: whether they
  wait for a module that has not landed, and whether something gathers the
  names they went without. A new thread-local setting for reads belongs there.
- A walk already on a pool worker reads its files itself. Heatmap workers wait
  for each other's walks, and a waiting worker that took up another's file
  could end up waiting for itself.

The price is work done once per run that one session would have done once.
Runs of four files keep it down. Find references on Laravel's slowest method,
500 places, two runs each (2026-12-31, 4 cores):

| | one thread | every core |
|---|---|---|
| nothing stored | 6.3 to 7.0 s | 3.3 to 3.7 s |
| an earlier search's work on disk | 2.8 to 2.9 s | 1.0 to 1.2 s |
| processor time, nothing stored | 6.7 to 7.6 s | 8.7 to 9.5 s |

## Where policy goes

A new cross-cutting axis belongs in the session or in CandidateSet
construction — never in a handler. The session is per-walk state, so it is
the natural home for anything a walk must budget or remember across its
consults.
