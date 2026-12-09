# ADR: The answer memo — one memo across a scope's queries

`QueryState` dedups within one `ReducerRegistry::query`. A build, a pass
over a finished analysis, and the persist path each ask many top-level
queries over one bag, and those queries re-derive the same sub-answers.
The answer memo (`FOLD_MEMO` in `model/witnesses/registry.rs`) shares a
settled sub-answer across every query of one scope.

## Scopes

A memo exists only while a `FoldMemoScope` is open, one per thread:

- `FoldMemoScope::enter()` — a build's fold, and the persist closure in
  `index_perl` around the bake and both Surface projections. Admits any
  bag, but no query that can reach a module index.
- `FoldMemoScope::for_pass(bag, index)` — a pass over a finished analysis
  (the receiver stamp, diagnostics): exactly one bag under exactly one
  lookup, pinned for the scope's life.

- `FoldMemoScope::for_request(index)` — one request: a verb's blocking hop
  (`Backend::run_query`) and a CLI query (`run_one`). Pins the lookup and no
  bag, so it admits no registry query, only key-owner questions (Key owners).

`PERL_LSP_NO_FOLD_MEMO=1` leaves every scope closed: the A/B control.

## Key and validity

An entry is keyed by the per-query key (attachment, receiver, arity, read
point) plus the arguments and the scope table the context reads. Every
part of the key is something the question binds; nothing in it says who
asks. A package's framework is the package's own fact
(`PackageFacts::framework`), which a fold that needs it reads from the
context by the owner it folds for, so a query carries none: the session's
candidate keys and the sweep's verdict keys leave it out the same way, and
a sub's return asked from a plain package and from a Moo one is one entry,
solved once. The bag's address is not in the key: the bag's generation names its
content, and a clone or a move keeps it, so the bake (which takes the bag
out of a clone) and the projections (which read it in place) share answers.
The memo holds one generation of the bag, of the parent graph and, for a
pass, of the index's resolution epoch; when any moves on, every entry is
dead and the memo empties. A bag at generation 0 names nothing and is never
shared.

Only answers no frame above them shaped are stored (`Taint::CLEAN`): a
subtree cut by a cycle that closed above it, or by the depth cap, depends
on the path it was reached from. Ladders longer than 64 rungs are not
stored, and the memo empties past 32 MiB per thread.

A recursion is the exception, once solved (`promote_solved`). An answer cut
at a frame above it is stored when that frame closes clean: the pass that
reached the frame's fixed point is the one whose answers the frame keeps
(the passes before it are set aside and dropped), and the frame's name in
each of them is closed over its answer, so each is what a fresh question of
its key computes, the least fixed point read at another member. Without
this, every question entering a recursion at another member (a dozen
methods calling one `objectify` that calls them back) solves it again. An
answer beneath a pass that ended short of its fixed point (the pass limit,
a pass refused for depth, an arm left untyped) is never stored: a fresh
question, with fewer passes open, may reach further. That mark (`short`)
rides up the frames like the cut and is replayed by a memo hit.

Within one query, an answer a frame above shaped is remembered under that
frame's path position, and a hit replays that position as its cut, not the
root's: a later read reusing it cuts where a fresh walk would have, so every
frame above the one it depends on still closes clean and is stored. When the
frame closes, its entries are re-filed by `promote_solved`'s rule
(`refile_cut_at`): one that names no pass was computed in the pass the frame
kept, so it now depends on what the frame depended on (nothing, when it
closed clean); one that names a pass, or sat beneath a pass that ended
short, leaves the memo, and a later read walks it afresh. Reusing every such
answer as a root cut made one loop's answer, read once inside a callee's
loop, keep every answer of the top-level read it sat under out of the memo,
and each later read solved the whole chain again.

The persist path (a workspace file's and a dependency's alike) opens one
memo around the bake and the projections: they ask the same questions of
the finished analysis, index withheld.

## What an entry carries

An answer is not only its value. A chase also records, for the bake, the
ladder rungs it reached at its own opaque depth (`note_exit`) and whether
anything beneath it poisoned the chase. These are the frame's `Effect`, built per frame and folded into the parent
as frames close. Every memo entry (this memo, the per-query memo, the
fan-out memo) carries its subtree's effect, and a hit replays it at the
depth it is re-reached from: transparently it records the rungs a fresh
chase would; under a combining frame (`in_opaque_frame`) any recorded rung
poisons, as it would fresh. The bake reads the top-level effect from
`query_with_residuals`.

**Every answer is its receiver's.** The receiver is part of the key, so N
classes reading one inherited slot hold N entries, one per receiver, even
where all N answers agree. Measured on real code that costs nothing (Cost).

**The shape for a receiver-free answer, if one is wanted.** An answer that
never consumes its receiver's value is the same for every receiver, so it
could be filed once with the receiver blanked (a memo whose key depends on
which inputs the answer read). The `Effect` is where that goes: a
`reads_receiver` bit set wherever the receiver's value is consumed (a
`Receiver` / `ReceiverOr` substitution, a fresh dispatch derived from it,
the first-parameter-is-the-receiver fold, a baked conclusion evaluated
against it, a session or sweep candidate-memo hit, since those are keyed
by the receiver and record no read), carried on each `EffectFrame` with the
frame's receiver so a sub-query's read counts for its parent only under the
same receiver, plus a `cuts` bit, since where a cycle closes depends on the
receivers along the path. The probe then tries the blanked key after the
exact one. A read site that forgets its mark serves one receiver's answer
to another, so the equivalence net must run against it. Built and measured
once: 1000 classes sharing one base went from 23.5 s to 15.1 s, and no real
corpus moved, so it was taken out.

## Slot owners

`owned_slot_writes` groups a `SlotWrites` bucket's writes by the class each
write's object resolves to. That index is the answer to a root query of the
bucket (no receiver, no arguments, a fresh `QueryState`) and is filed in the same memo as a `MemoAnswer::SlotOwners`
entry, under the same key, stamp and cap. A read folds the index's effect
in under a combining frame. A read that reaches its own bucket while the
bucket is being built (`in_flight`), or that no memo may serve, chases the
bucket on its own path, where the cycle guard cuts it. A top-level query
with no index and no scope open opens one for its own duration, so a slot
read answers by the index wherever it is asked. A `Reentered` read is the
one answer that still depends on what is in flight above it, which `Taint`
does not see.

A write's object is asked only what it is as a whole
(`ReducerQuery::for_identity`): its classes, which no write to one of its
parts changes. So the chase of `$h` at `$h->{k} = $self->k` lays none of
`$h`'s earlier part writes over it and opens no literal's elements, and the
whole-value hops it takes (edges, a variable's binding, a join's arms)
carry the question while a drill into a part asks the full one. Asked in
full, each bucket's index read every earlier write's value, each of those
read another accessor's bucket, and a sub copying thirty caching accessors
into a hash (`stress/shapes` `SlotCopies`) nested past the depth cap and
re-derived the truncated answers on every loop pass.

## Key owners

A key-owner question asked of another file — the keys of what a sub there
returns, the values it writes under an owner's key — is the same question
for every site that reads the key, and without the memo each site's chase walks it
again (BMO's `Bugzilla->params->{maintainer}`: 62 sites re-walking
`params` → `params_as_hash`, 74% of it re-typing the same return arms).
It is filed as a `MemoAnswer::KeyOwners` entry keyed by the file's path and
the question, and holds for one resolution epoch of the pinned lookup; a
lookup the scope does not pin (an origin's `ScopedLookup`) is not shared.

The same questions asked of the analysis walking them (a sub's return arms,
a value's owners, the writes under a key) are filed by its content instead
of a path, since two copies of one file (a clone being enriched, an overlay)
share a path and answer differently: `FileAnalysis::content_generation`,
the generations of its bag, its refs and its symbols. `RefTable` and
`SymbolTable` draw a fresh one on every `&mut` access, as the bag does on
every push, so an enrichment that re-stamps refs and pushes no witness
still moves the key (`layering_tests::lane_mutators_move_their_generation`
pins the bump). A lane at 0 names nothing and is never shared.

A key-owner walk is cut by its own guards (`KeyChase`: expressions, held
keys, sub returns, the return-depth cap), not by the registry's frames, so
an entry carries the guards its walk checked instead of an `Effect`. A walk
that met a guard of the chase it was asked in was cut by its path and is
not stored; an entry is served only to a chase whose guards it would meet
none of, depths counted from where it is asked, and its guards are added
to that chase's, so an enclosing walk is judged by them too. A served
answer is therefore the one a fresh walk gives there. Walks that checked
more than 512 guards are not stored. Under `PERL_LSP_FOLD_MEMO_EQUIV=1`
every hit is walked again with the memo off and compared
(`key_owners.memo.equiv.agree` / `differ`).

## What stays separate

| Memo | Why |
|---|---|
| `QueryState.memo` | the only home for path-shaped answers, valid for one query |
| `fan_out_memo` | keyed without the bag, over other files' bags |
| builder `invocant_memo` | keyed by CST node, not by an attachment |
| resolution-session receiver memo | cross-file, path-keyed, owns the consult budget |
| sweep memos | cross-thread, hold rehydrated files |

## Equivalence

`PERL_LSP_FOLD_MEMO_EQUIV=1 cargo test` rebuilds every file the suite
touches with the memo off and asserts the analyses agree, and re-asks the
bake and the Surface at encode time with a memo open and with none
(`without_fold_memo` sets an enclosing scope's memo aside, or the control
would read the answers it checks). The two passes over a
finished analysis — the receiver stamp and diagnostics, the latter under the
module index — re-run with no memo and no resolution session and compare
(`check_pass_equiv`, `fold_memo.equiv.pass_agree` / `pass_differ`); a control
that hits the depth cap is incomplete and is skipped
(`pass_control_truncated`). On a
real run the encode-time check counts `fold_memo.equiv.agree` /
`fold_memo.equiv.differ` and logs a difference; run it with
`PERL_LSP_MINT_LINKS` both unset and set, since `OpenReason` and
`Link.targets` are where a lost rung shows.

## Cost

Measured 2026-11-16 (`--check`, cold, three runs each side): a file of 1000
classes inheriting one base's slot writes goes from 28.7 s with no memo to
22.4 s, the per-receiver entries being the remainder; FHEM flat (49.4 s →
48.6 s). On 2026-11-14 the CPAN substrate cost +2.3%, the bookkeeping on
files that share nothing.
