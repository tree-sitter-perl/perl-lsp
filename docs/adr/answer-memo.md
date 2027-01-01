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
  (`Backend::run_query`) and a CLI query (`run_one`). A verb's readers ask
  the file under the cursor the same questions one after another
  (go-to-definition in Evergreen asked for one receiver four times, each time
  walked whole), and other files theirs, each through its own scope of the
  index. So it admits every bag and every scope, and an entry's key names
  both. It also keeps key-owner questions (Key owners).

There is no switch that runs the binary with the scopes closed: the memo is
the path production runs, and a run without it measures nothing anyone
pays. `--equiv-dump` asks its answers as one pass (`query_pass`), as the lints do.
So do the two readers that ask one question per row while a cursor waits
(`sweep_pass`, a pass plus one `ResolutionSession`): the typing of a member
list's method rows (`typed_rows`; when a list types its rows at all is
`cursor-context-completion.md` §Method rows), and the keys of a class, where
every written key asks whose hash it lands on.

A per-file pass inside a walk over many files is not free: it takes the place
of the request's scope until it drops, and the key-owner answers the request
shares across files are out of reach meanwhile.

## Key and validity

An entry is keyed by the per-query key (attachment, receiver, arity, read
point) plus the arguments and the scope table the context reads. Every
part of the key is something the question binds; nothing in it says who
asks. A package's framework is the package's own fact
(`PackageFacts::framework`), which a fold that needs it reads from the
context by the owner it folds for, so a query carries none: the session's
candidate keys and the sweep's verdict keys leave it out the same way, and
a sub's return asked from a plain package and from a Moo one is one entry,
solved once. The bag's address is not in the key: the bag's name (`BagId`, its
file and content) is one for every copy, so the bake (which takes the bag
out of a clone) and the projections (which read it in place) share answers.
The memo holds one bag, one generation of the parent graph and, for a
pass, of the index's resolution epoch; when any moves on, every entry is
dead and the memo empties. An empty bag with no name is never shared. A
stored row is answered over an empty one named by the row's file and content
(`BagId::Row`): its answers read no bag and no parent graph, only the index,
so they stand beside the held bag's until the epoch moves.

The name matters beyond the memo, because a chase also carries it: in its
visited keys, in the frame a held call's arguments answer from, in a delayed
right side and in a send's home. A landed dependency is held whole, stripped
once its row is on disk and read back when asked, so one chase can meet two
copies of a file, at moments set by the writer thread. Named by address or per
copy, those are two files: the loop between them closes a level later, and the
same check does twice the work on some runs and not others. For the same reason
two values that differ only in the bag they name are ordered by it last.

Only answers no frame above them shaped are stored (`Taint::CLEAN`): a
subtree cut by a cycle that closed above it depends on the path it was
reached from. A subtree the query's budget cut is asked again on a lane of
its own and stored under the budgets (Query budgets, Cut answers). The
memo ages past 64 MiB per
thread (`FoldMemo::age`: the older half is dropped). An entry is charged for
everything its effect holds (`ChaseTrace::heap_bytes`).

A dependency's stored rows are solved one ask at a time, each in a memo of
its own, and hand each other their clean answers (`stored::Kept`). Those are
the open scope's too: they go when it closes, and age past 64 MiB as this memo
does. They were once the thread's, for the process: 100,483 of them by the end
of one `--check` of Perl's library. Keeping none is no choice either:
Math::BigFloat then takes 376 s of CPU, against 155 to 190 s kept either way
(2026-12-23, cloud box, one worker).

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
short, leaves the memo, and a later read walks it afresh. The exception is a
frame set aside for a system above it (`unname_frame`), an inner loop of a
loop still being solved: the name such an answer holds is an unknown of that
system, so the answer is one of its equations, kept until the system closes
and settles it. It leaves all the same where it rests on a guess about how a
call ends. Without that, every read that goes on past an inner loop walks
the outer loop's body again: ExtUtils::ParseXS's `process_file` asked 7,123
questions 38,387 times (2026-12-27). A later question
is served such an answer once it is settled only if something above the inner
loop read it (`KeptInside`): the read makes it, and what it was made of, part
of the outer system. The rest go with the query. Reusing every such
answer as a root cut made one loop's answer, read once inside a callee's
loop, keep every answer of the top-level read it sat under out of the memo,
and each later read solved the whole chain again.

The persist path (a workspace file's and a dependency's alike) opens one
memo around the bake and the projections: they ask the same questions of
the finished analysis, index withheld.

The index can move while a long walk is under way. The walk still holds the
epoch it began in, and an epoch only grows, so it finds nothing in a memo of a
newer one, and files nothing there (`with_current_memo`). It must not empty it
either: each frame of such a walk that was asked again on a lane of its own
emptied what the lane before it had filed, and Math::BigInt solved one
question twelve times over (2026-12-29).

A file has several analyses at once: as built, with its imports typed, as
last saved and as edited. Each has a bag of its own, so a question that goes
on to other files skips its own by path (`CachedModule::is_file_of`). Told by
bag, an enriched copy consults the file it was made from as if it were
another, and pays for the whole chase a second time under a second key.

## What an entry carries

An answer is not only its value. A chase also records what it rests on:
the binders of its question it read, the open frames that shaped it, a
dispatch through an invocant no caller supplied, and a refused consult.
These are the frame's `ChaseTrace`, built per frame and folded into the
parent as frames close. Every memo entry (this memo, the per-query memo, the
fan-out memo) carries its subtree's, and a hit replays it.

**Every answer is its receiver's.** The receiver is part of the key, so N
classes reading one inherited slot hold N entries, one per receiver, even
where all N answers agree. Measured on real code that costs nothing (Cost).

**A method is asked of its receiver's class.** Wherever a receiver reaches
a member's key (an `Invoke`'s dispatch, a bare call a body makes on its own
class, an edge into a class's method, an iteration protocol's methods, a
member's slot or parameter read on a value), a receiver whose value is its
class and nothing more is handed over as that class's symbolic Self
(`FirstParam{C}`, `self_receiver`), and the caller settles the answer back
to its own value (`settle_self`). The Self names that class and no other, so
an answer that still holds one where the caller could not reach it (a value
still being solved, a right side nobody typed yet) names the right class all
the same: only the invocant a sub states over itself
(`WitnessPayload::OverInvocant`) is bound to the receiver a call brings, never
one that came in as a value. A call from outside on a `C` and the
body's own call through `$self` are then one key, so a recursion entered
from outside closes at its first recurrence instead of unrolling once more
under `ClassName(C)` before it meets itself under `FirstParam{C}`, and a
cycle's closing position no longer depends on which spelling asked first.
A value holding more than its class (a parametric flavor, plugin marks, a
hoped term) is something the body can read beyond dispatch, so it stays the
key; the ghost counters `recv_class.value_key.<why>` count those, and none
fired on the files measured (2026-12-10). A top-level ask keeps the
receiver its consumer passed: `query` settles it already, and the body's
own calls meet under Self one level down.

Measured 2026-12-10, `--check` hops (the `hop.*` counters): SQL::Abstract::Tree
572,968 → 428,325, DBIx::Class::ResultSet 1,290,136 → 797,214, the same
diagnostics. Where a cycle closes is where its rounds run, so an answer
read beneath a recursion can move with it: on the 241-file substrate
oracle the eight call sites of `DBIx::Class::ResultSet::_merge_with_rscond`
read `Open(ArrayRef)` where they read `Open(Sequence[])`, wider and sound,
and a cut of the same file moves the other way. Nothing narrowed. That is
the closing position's path dependence (`TODO(cycle-close-binders)`), not
a loss the rule can win back on its own.

## What an answer read

An effect also names the binders of its own question the answer turned on
(`ChaseTrace::reads`, a `Binders` set: point, arity, receiver, arguments,
demand, and the unsupplied invocant). The memo files an answer by it: an
answer that read none of its caller's binders is served to every caller. A
read that goes unrecorded therefore serves one caller's answer to another,
so recording is
structural, not a list of sites:

- **The accessors mark.** `ReducerQuery::receiver()` / `arity_hint()` /
  `demand()` / `args()` / `point()` record the read on the query;
  `keyed()` reads the same fields to build a key and records nothing. A
  frame takes its query's marks when it closes, and a parent takes a
  child's reads only for the binders it handed down unchanged
  (`passed`).
- **A question no frame owns is asked through `QueryState::asking`.** A
  query derived from the open frame's and put to the reducers in place (the
  base a write extends, a slot bucket's walk) has no frame to collect what
  it reads; `asking` gives it one. A `ReducerQuery` dropped still holding a
  read of a handed binder is a lost read, and the audit counts it.
- **A bare call's window is the receiver's.** A call that passes no
  argument binds its callee's argument window only when it has a receiver,
  so `CallArgs::key` / `types_key` take that fact and the window's reader
  reads the receiver with the arguments.
- **Naming an open pass is a read.** A receiver or an argument that names
  a pass nests the frame inside that pass whatever the answer does with
  the value (`passes_named_by_binders`).
- **A remembered candidate answer keeps its reads.** The session's
  candidate memo and the sweep's verdict store hold, with each answer, the
  binders of its key the consult read; a hit records exactly those. Both
  are keyed by demand. The session's also holds what the candidate's walk
  recorded (a dispatch through the invocant, a refused consult) and a
  hit replays it (`session::CandidateAnswer`): served without it, one
  question had two effects, smaller wherever the session answered first.
  The sweep's verdicts carry no effect yet.
- **The cycle guard is asked before any memo.** A question already on the
  path is that frame's recurrence whatever a memo holds for its key
  (`QueryState::on_path`, the per-query memo, this memo and the fan-out
  memo alike). A memo keyed more finely than the guard (by arguments, by
  demand) otherwise answers the recurrence with a value computed off the
  path, and the answer turns on which was asked first:

  ```perl
  sub parse { my ($s) = @_; my $tokens = [];
              foreach my $t (split //, $s) { push @$tokens, $t }
              return $tokens }
  ```

  asked first as its body states and then as a call, the loop's
  recurrence met the uncalled entry and the pushes never reached the list.
- **An answer cut at a frame above owes that frame's effect.** Its trace
  carries the debt (`CutRead`: the frame, and the binders that reached the
  meeting question unchanged); when the frame closes, what it read of
  those binders is the promoted answer's
  (`ClosedFrame`, `absorb_cut`). A candidate answer remembered beneath an
  unpaid debt records every binder of its key as read.

A read into a pass still being solved is recorded on the pass, not on a
binder (`recursion::asked`), and the same rule holds there: `\@a` taken
while `@a` is a pass holds the list as far as it is solved
(`InferredType::referenced`), as a spread reads it. Left as a bare
`ArrayRef` the answer named no pass, was kept when the recursion closed,
and differed from what a later question computed.

**The unsupplied invocant over-records, on purpose.** An answer that turns
a `FirstParam` invocant into something else records `INVOCANT`, and a frame
with a receiver in hand settles that as a receiver read
(`settle_invocant_read`) even where the receiver supplied is the class the
invocant already named. Telling the two apart needs the value the callee
would have computed for another receiver, which is the question itself.
The cost is an answer filed as its receiver's that every receiver shares.

**The read audit.** `read_audit::with_audit` checks the record in a test,
sharing nothing: where this memo holds an answer for the same
attachment, point and bag under other binders, the question is solved
afresh and scored against it. A different value or effect where the stored
reads name none of the differing binders is `read_audit.differs` /
`effect_differs` (logged, with both keys); a difference in the reads alone
is `reads_differ`; a query dropped holding a read is `lost_read`. An answer
cut by the path is one path's and is only counted (`cut_same` /
`cut_differs`). `read_marks_tests.rs` runs it.

One difference the audit reports is not a read some site forgot, and in
every case measured it leaves the value alone. The cycle guard's key
carries the arity and the receiver, and a body expression is asked under
its callable's arity from the callable and under none from a slot it is
written to:

```perl
sub cursor { my $self = shift; return $self->{_cursor} ||= do { $self->build } }
```

Asked with no arity, the `||=` meets itself through the slot and the cycle
closes above the slot's frame; asked as a call (arity 0) the inner
expression is another question, the cycle closes at the slot, and the
slot's class ladder is consulted where the first walk never reached it.
No accessor read the arity. Recording
where a cycle closes as a read of the binders its key compares is the
sound answer and makes every such callable its caller's; it is not done
(`TODO(cycle-close-binders)`, owned by the array-types stack).

The value and the effect of every answer are a fresh walk's in whichever
order the questions are asked: `read_marks_tests.rs` asks the shape above
and its neighbours at every receiver, arity, demand and argument list under
one scope, forwards and backwards.
The audit scores within one bag address for a second reason of the same
kind: a `Bound` argument frame carries the address, so two addresses of
one bag hold separate entries computed on separate paths.

## Shared by recorded reads

An answer is filed a second time by the keyed binders its effect read
(receiver, arity, arguments, demand), the others blanked (`ReadKeyed`).
A question that misses its own key is served a clean answer filed there
under binders it agrees with on every one that answer read, and the hit
replays the answer's effect as an exact hit does: a solve that never read
its arguments answers every call whose arguments alone differ. It is the
rule the audit checks, so under the audit the found answer
is scored against a fresh solve instead of served. The index holds an
entry per memo entry, charged to the memo's bytes, and goes with it.

The arguments are recorded one by one (`Binders::arg`), with how many there
are, how each is passed and which never completes (`ARG_SHAPE`), so an answer
that read the second is every call's that passes the same there. The body's
`@_` is where they are read: `my ($x, $y) = @_`, `shift` and `$_[1]` each ask
it for one place, and the window reads that argument alone
(`the_place_asked`). It reads the whole list where the body stores in `@_`,
shifts it on one path only or hands it to code that runs later, and where a
call passes a list among its arguments, since what stands in a place then
turns on the others. Past the 24th argument they are recorded together.

Within one question the same index serves no answer that rests, at any depth,
on what a walk gives other calls, unless that walk has closed and is known to
give this call its own (`QueryState::takes_anothers_answer`,
`Solver/JoinWalk.lean`): one still open may yet look at any argument it was
handed. The frame an answer was cut at may itself have read such a walk after
the answer was made, so the frames are followed to the end.

Sharing by reads comes after the answer, so it saves nothing while the
question is still being asked. Methods that each write a key of their class
from another's ask for that key from inside each other, every time with their
own call's arguments, and each spelling is an unknown of its own. A question
about what a class's member holds therefore leaves the call before it is asked
(`ReducerQuery::leaving_call`): it carries the arguments only where the
callable they were passed to writes that member itself
(`WitnessBag::writes_member`), as a setter does. 64 methods in a ring:
573,906 steps to 76,681 (2026-12-25). An answer stored for another file asks
its members with its asker's arguments still on their way (`Frame::Passed`),
and those are left too: `Math::BigRat` alone, 25.1 M steps to 10.9 M
(2026-12-27).

The demand is the exception: an answer is shared only under the demand it
was asked under, read or not. Two members of one call cycle answer by
whichever is solved first, which then holds the cycle open while the other
reads the first's stored answer as a fixed value (Mojo::Server's `app`
default and `build_app` give `None` one way and `Unknown` the other). Exact hits meet that order already; serving across demands
reorders it, and no read of the demand is there to record. Across the
other binders the audit finds no such difference on the corpora measured.

Measured 2026-12-10, `--check` hops: SQL::Abstract::Tree 428,325 →
418,116, DBIx::Class::ResultSet 797,214 → 790,793; the families whose
shared answers hold a pass round (registry, tokenizer) lose a quarter of
their hops, the rest a constant.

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
into a hash (`stress/shapes` `SlotCopies`) re-derived every bucket on
every loop pass.

## Key owners

Whose keys a value carries is asked again by every site that reads the
value (BMO's `Bugzilla->params->{maintainer}`: 62 sites re-walking `params`
→ `params_as_hash`, 74% of it re-typing the same return arms), so a
request answers each key-owner question once. A question is what is asked
(a key, a value, a variable at a read, what a sub returns, what is stored
under a key) and of which analysis: another file by its path, the analysis
asking by its content, since two copies of one file (a clone being
enriched, an overlay) share a path and answer differently. The content is
`FileAnalysis::content_generation`, its bag's name and the generations of
its refs and its symbols. `RefTable` and `SymbolTable` draw a fresh one on
every `&mut` access, as the bag does on every push, so an enrichment that
re-stamps refs and pushes no witness still moves the key
(`layering_tests::lane_mutators_move_their_generation` pins the bump). A
lane at 0 names nothing and is never shared.

An entry is a `MemoAnswer::KeyOwners`, filed under the question and the
lookup it was asked under, since a name resolves by who asks, and holds for
one resolution epoch.

One solve settles every question it reaches (`structural-shapes.md` §Whose
keys a held value carries), and files them all: none is cut by the path it
was asked on, so there is no answer to hold back. They share one cost node,
the whole solve's, which an asker served any of them pays once. A solve the
budget stopped, or one the index moved under, files nothing. An entry keeps
the round each owner landed in, and a later solve reads it round by round,
so what a solve finds does not turn on what an earlier one left.

## Query budgets

Every top-level query runs under a WORK meter and a BYTE meter
(`util/query_budget.rs`). The outermost `QueryState` on a thread opens them
and every state nested in it charges them, so a reducer re-entering the
registry, a probe, a slot-owner build or a cross-file chase spends its
asker's budget.

- **Work** is one unit per witness a fresh frame reads of the attachment
  it enters (a hop), and in the solver's store (`solver::graph::Core::charge`,
  which every store calls, so none runs unmetered inside a query) one per
  cell made, per evaluation and each cell it read, and per cell a walk
  over the cells visits (sealing joins, the closed-cell walk, the reach
  test between rounds). A read of a variable at a point reads the window
  live there, not every write the variable ever had
  (`docs/adr/flow-narrowing.md` §Reaching writes). **Bytes** are what the solver allocates, counted as made and
  never freed: per fresh reduction what its answer adds (64 B per node of
  the type it carries, less the shared lists the answers to its own
  questions already hold, which were charged where they were made) and the
  per-query memo entry it is filed under, per graph node and pair its
  size, and per solver cell its size and what a round grows its value by. An answer that holds the one beneath it, N deep, is N nodes in all,
  not N²/2; counted as each answer's whole tree, a 320-literal run
  (`shape_stress_tests::a_long_run_of_literals_and_writes`) charged 1.5 GB
  against a 72 MB peak and was cut at its top. No answer is ever serialized to be measured.
- **Defaults** (`cache_policy::query_budgets`): 32M work and 1 GiB, the
  same in every process whatever its role or worker count, because a
  budget shapes the answers baked under it and an answer must not differ by
  machine. 1 GiB is about 3x the largest query that finished, as
  counted-as-allocated ran about three times live bytes on the blowup that
  sized it. Census of 2026-12-10
  (project design notes, `loop-fixpoint/budget-census-2026-12-10.md`; 1.16M queries over
  Conch, WeBWorK, BMO, openfoodfacts, the gold files, the families and both
  blowup files): the largest query on real code did 2.59M work and 127 MiB
  (an openfoodfacts dependency's `Math::BigFloat::new`), the largest
  anywhere that finished 321 MiB; SQL::Abstract::Tree's `--equiv-dump`
  killer passes 32M work at about 300 MB RSS and was killed at 901M. None
  of the 1.16M is cut at the defaults. A budget bounds work, not time: the
  stress shape stages-2 (2026-12-10, 4 workers) has two queries cut by
  bytes at 11M work, 12.5 s and 9.8 s in, each answering under a second
  later, 23 s of the run's 38 s; SQL::Abstract::Tree's cut query is cut by
  work 4.7 s in, of an 85 s run.
- **What an answer reaches is a tree it shares** (`query_budget/reach.rs`).
  Whether a hit fits is decided on the frames its cold walk would open, each
  once. An answer made over the last query's answer reaches all that one did,
  so the frames are held as trees that share what they have in common, and a
  join of two costs what tells them apart. Held as a list per answer, 5,000
  calls that may each write a hash were 1.1 GB of lists (2026-12-24).
- **A spent query answers open.** The meter is polled where the solver can
  stop: entering a frame (`query_rec`), a frame's pass rounds, the
  recursion graph's `settle` worklist, `join_skels`, and the solver's
  rounds and SCC loop (a spent store answers nothing: `Unspelled::Spent`). Every frame still
  open answers what it has; the query's own answer is that joined with
  what nothing names (`T|…`, `opened`), and `ChaseEffect::cut` says so.
- **Cut answers.** Where a walk is cut turns on what its asker had spent
  before it, so a frame cut in what its asker had left is not that
  question's answer. It is asked again as a top-level query of its own
  (`query_budget::own_lane`): a full lane at the same limits, its own ledger.
  That walk is a function of the question and the budgets, and is filed
  like a whole query's (`Paid::cut_under`); a frame with nothing cut beneath
  it is filed as any clean answer. Its asker is charged the lane's walk, as
  a hit on the filed answer charges it: past the limit when the lane ran
  out, so whoever reads a cut answer is cut right after it, walked or
  served, and is asked again in turn. The innermost cut frame meets this
  first, on its way out, so each frame above finds the ones beneath filed
  and its lane is the walk up to them. A cut slot-owner build is asked again
  the same way (`on_own_lane`). Without this, every query that reached a
  question the budget cut walked it to the budget again (49_SSCam.pm: one
  `%owndata` join walked to the budget by ten queries in the first minute).

  A lane is the answer only where nothing outside it shaped it. It starts
  from nothing, so inside a recursion it walks afresh a question that is
  open above it, where the walk in place closes the cycle: it is dearer, and
  is cut somewhere else. So a lane that enters a question open above it ends
  there and answers nothing, and its asker keeps its own walk
  (`util/query_budget/lanes.rs`). Every cycle guard's key is a question
  there, a fan-out's and a slot-owner build's included. What a walk entered
  is kept in its query's log beside what it cost, over the same runs of
  ticks, so an answer a lane is handed is looked through as if it were
  walked. A lane that names a pass or an unknown its walk minted is no
  answer either; that is the question's own doing, so it is kept for the
  memo's generation (`lanes_refused`). Once a lane has ended at an open
  question no lane is started until that question closes: each frame between
  the two reaches the one whose lane ended, and through it the open question,
  so its lane would end there too. Starting them all is quadratic in the
  length of the cycle.

  Whoever reads a filed cut answer is cut in it, whatever its meter reads
  (`hit_cut`): the walk passes the limit from nothing, and what the reader has
  paid of it is part of what the reader has spent.

  Only a scope's memo files a lane, so with no scope open a cut frame
  answers its asker's walk.

  Which frames are asked again is a function of the cut alone. A rule read
  off the asker's path (skip a frame beneath an open recurrence, say) makes
  the answer turn on ask order: a memo hit skips the walk the rule reads.
  A right side forced after a query is answered is a question of its own,
  asked in what that query left, so it goes to a lane too and is never
  filed as if it had had the whole budget (`QueryState::whole_query`).

  So no question inside a recursion is filed while the recursion is open,
  and a recursive sub's cut answer is one answer whatever was asked before it.
  Tested by sweeps over every pair of subs (`budget_tests.rs`), not proved.
  `TODO(cut-answer-order)` is what is left: two
  questions of one cycle each asked from outside it (two subs that call each
  other). The second reads the first one's cut where its own walk would have
  closed the cycle, so the open part of the later answer depends on which was
  asked first; the proven part cannot. Refusing to read a cut answer whose
  walk entered a question open at the reader removes that too, and was
  measured (2026-12-23, cloud box, release, `--check`): each of a cycle's
  questions then walks it to the limit for itself, and 32 subs sharing one
  file lexical go from 15 s to 115 s. The rule that would do both: a cycle the
  budget cannot finish is walked once and cut as one, whichever of its
  questions is asked. The charge below has the same root
  (`TODO(cycle-charge)`).

  The budgets are in `derivation_fingerprint`, so a run under other budgets
  clears the stored rows rather than reading them; a row its own budget cut
  (`Unstorable::Spent`) is never kept. Past the meter, nothing enters the
  read-keyed index, key owners, the session's candidate memo, the sweep tier
  or the enrichment overlay (`TODO(cut-consults-on-own-lane)`).
- **A hit charges a cold walk.** Each frame that answers a question
  (`query_rec`, a slot-owner or key-owner build, a cross-file candidate, an
  overlay copy) closes a `CostNode`: the work and bytes it spent itself, and
  the nodes of the answers it was handed. Every shared answer carries its
  node (`Paid`), and a hit charges the nodes under it that the query has
  not paid for: a node it holds already, or a question it paid for under
  another top-level query (its own memo would serve the second ask), is
  skipped, while two nodes of one question under one origin are two walks
  (a pass's rounds) and both count. Only a walk that answered its question
  whole (`Walk::Whole`) pays the question: one inside a cycle, beneath a cut
  or under the depth cap (`Walk::Assumed`) is kept only while its path is
  open, so a cold walk asks the question again and a whole walk of it under
  another origin is still charged. A hit the asker cannot afford is walked
  instead and stops where a cold walk stops. The charge is exact where a
  question's first walk answered each question once (SQL::Abstract::Tree,
  below) and an overcharge where that walk repeated one in a cycle:
  `Paid::holds` skips a node already paid under another origin, but two
  nodes of one question from one origin both count, and when the second
  was a memo replay a cold walk would have paid it once. It is an overcharge
  too where several answers of one cycle are handed over: each was solved by
  a query that entered the cycle at it, and a cold walk solves the cycle once
  (three subs calling each other: 2,305 units alone, 3,655 after another of
  them). `TODO(cycle-charge)`, owned by the ask-order work: a query pays for
  solving a cycle once, whichever of its answers it is handed. An overcharged hit
  can cut a query its cold walk finishes, and that cut answer is filed
  (`cut_under`) and served to the next fresh ask under the same budgets, so
  in that case where a query is cut does turn on which query filled the
  memo, and in the sweep tier on which worker filled it first. The bound it
  meets: at most the stored walks of the questions handed over, and never
  less than the cold walk, except after a query that was cut: what a cut walk
  of a cycle filed whole can be charged a few units less (3,522 for a query
  of 3,531 alone), so a budget between the two finishes it, with the answer
  an unbounded one gives. No real query measured comes near the 32M default
  even overcharged (ResultSet's largest query walks 95K cold and no query
  there is charged more than 13x its cold walk, so none passes about 1.3M),
  so at the defaults this moves no cut. Measured 2026-12-10, taking a
  shared answer only when the asking query made it against the same run
  without that (one thread, unbounded): SQL::Abstract::Tree
  at 4M work, all 1729 queries charged exactly their cold walk;
  stages-1's `--equiv-dump` total within 0.5%; clique-5 `--check` total
  +14%, worst query +46%; DBIx::Class::ResultSet `--check` 88% of queries
  exact, total 1.9x and worst query 13x, where the origin walked a
  question again that a cold walk here answers once from its own memo.
  Charging the whole stored cost instead had the largest ResultSet query at
  55M work against 95K cold.
- **The charge is exact; the walk runs only near the limit.** Walking a
  hit's graph on every hit costs more than the queries it meters (what is
  paid is per query, so every top-level query that takes a shared answer
  walks it again), so the meter decides most hits without walking. Each
  node carries a `bound`: its own cost plus its dependencies' bounds,
  saturating, which is the cold walk counted along every path, so a node
  two paths reach counts twice. When that is too loose to decide a hit, the
  node's `whole` cost is worked out once and kept: its cold walk with
  nothing paid, each node once. It is summed over runs, not walked node by
  node. Each query keeps a log of its frames in the order they closed, with
  their own costs summed as it goes (`OriginLog`), and frames nest, so
  every frame the query closed while a frame was open is reachable from it:
  a node's reach in its own query is the one run of ticks its frame spanned.
  A node's runs are that run joined with its deps' runs, worked out once
  and kept; `whole` adds up each run from the log's sums. A chase within
  one query is one run however many answers it closed and handed back.
  Walked node by node, Math::BigFloat's `whole` visited about 200k nodes
  per answer, 1,000 times (2026-12-21, cloud box, two thirds of its
  `--check`). The exact charge of a hit counts each node
  it reaches once and skips the paid ones, so it is never more than either.
  Near the limit both add up answers that overlap, so a second upper count
  is kept beside the first: the query's own frames plus every node its hits
  reach, each once (`ceiling`). One function takes a hit (`ledger::hit`,
  in `util/query_budget/ledger.rs`, which keeps both counts private), so no
  hit is in one count and not the other. The second is the union of the hits' runs (`Cover`),
  worked out only once the first count no longer fits. It bounds the query,
  not one hit: a node beneath a question already paid is reached but not
  paid, and a later hit on it still pays, which the union counted already.
  On Math::BigFloat (2026-12-22, cloud box) it takes the hits walked from
  598 to none.
  A hit whose bound fits under the limit on top of what the query has at
  most spent is taken and the meter is charged the bound. The query's
  ledger logs it, in order with the frames that closed, and works out its
  exact charge later (`settle`), in that order, so the charge comes out as
  a walk at the time would have made it. It settles when something needs
  the exact spend: a charge that puts both upper counts past the limit, a
  hit no bound fits (walked then, and only until it has counted more than
  is left, and never more nodes in a query than the work it has done: a
  query just short of its limit is refused at one answer after another), a
  replayed charge that fits under
  neither count (`affords`), the query's `used`, and the trace line. The
  solver's solve and closed-write memos replay what a solve charged,
  measured as the difference in the charged count (`measure`): exact
  without settling, because a solve takes no shared answer (debug-asserted),
  so a solve settles nothing. Settling there instead walks the graph of each
  pending hit at every solve, near the limit or not: on Math::BigFloat
  (2026-12-21, cloud box) about 23k walks over 120M nodes, 17% of its
  `--check`. A
  node the query already closed or took costs nothing more and is not
  looked into. So every comparison with a limit is made on the exact
  spend, and the meter cuts the same queries at the same points, with the
  same answers and the same per-query totals, as walking every hit; far
  from the limit no walk runs. A frame's own cost stays exact because a hit
  is taken out of it at the amount the meter was charged. Which bound
  decides a hit can depend on which thread worked out a node's `whole`
  first; what is charged cannot. The trace settles every query, so a traced
  run pays the walks; `budget.meter.exact` counts the hits walked. The
  ledger keeps a thread's last query's nodes alive until its next query
  opens. The pointer-keyed sets hash with a multiply-and-fold hasher
  (`Spread`): the keys are addresses, spread already and chosen by no
  adversary. Measured 2026-12-11 (callgrind, release, one thread,
  `--check`): Conch warm 44.0G → 27.0G instructions (−39%), WeBWorK warm
  32.1G → 23.4G (−27%), Conch cold 82.6G → 63.3G (−23%); at the default budgets
  no hit on Conch or WeBWorK is walked. A build running the per-hit walk
  beside the meter in one process agreed on every hit, cut, frame cost and
  query total over Conch, WeBWorK, SQL::Abstract::Tree and
  DBIx::Class::ResultSet, cold and warm, at the defaults and at work
  budgets down to 2000 (914 cuts on Conch cold).
- **What holds a node.** A node keeps the nodes of the answers it was
  handed alive, each once per frame however often it was handed over,
  including nodes of frames no memo stored. Every holder counts what it
  keeps alive: a fold-memo entry its node (the nodes beneath are mostly
  other entries'), the overlay each entry's whole graph, and the sweep tier
  each graph node once across its verdicts (`CostNode::graph_bytes`), under
  a cap of its own (`cache_policy::sweep_answers_cap`, 512 MiB or half of
  RAM): past it a verdict is not kept and is walked again by its next asker.
- **What charges nothing.** A persisted Surface's return
  carries no node: its hit is a lookup, so the meter misses the walk it
  replaces but not any work the query does. The persisted
  Surface and the warm stubs are keyed by the budgets as the stored rows
  are (`schema::answer_steering`): a Surface projected under
  `--query-work 1000` holds returns its budget cut, and a run under other
  budgets re-projects instead of reading them. Re-projecting under unbounded
  budgets instead would make every persist pay what the budget exists to
  stop.
- **Determinism.** The solver's own tables use a fixed-seed hasher
  (`FixedState`; its keys are written down, since ahash's own default draws them
  per process), so the same file costs the same, run to run and at any thread count. The
  bag's indexes are point lookups by source names and stay seeded per
  process (`BagMap`). The exception is the overcharge above: where it cuts
  a query, the sweep tier's fill order can move the cut. Whether a stored
  row is there yet turns on which ask reached its key first, so across a
  whole-project run some queries cost differently run to run.
- **Tuning.** `--query-work N` / `--query-bytes N` (`unbounded` for either),
  or `PERL_LSP_QUERY_WORK` / `PERL_LSP_QUERY_BYTES` beneath them. Both
  `unbounded` is the layer off. The budgets are in the keys of the stored
  rows, the persisted Surfaces and the warm stubs, so a run under other
  budgets against a warm cache neither reads the default run's stores nor
  leaves its own for the default run. `budget.cut.<lane>.<kind>`
  counts each cut query by the lane that ran out and its attachment's kind;
  `PERL_LSP_BUDGET_TRACE=<file>` writes one line per top-level query (work,
  bytes, the lane that cut it, its milliseconds, the millisecond the cut
  came at, its attachment).

## What stays separate

| Memo | Why |
|---|---|
| `QueryState.memo` | the only home for path-shaped answers, valid for one query |
| `fan_out_memo` | keyed without the bag, over other files' bags |
| builder `invocant_memo` | keyed by CST node, not by an attachment |
| resolution-session receiver memo | cross-file, path-keyed, owns the consult budget |
| sweep memos | cross-thread, hold rehydrated files |

## Tests

Named tests state a shared answer on the inputs that once told it from the
unshared one (`query_pass_tests.rs`, `held_key_nav_tests.rs`). Nothing turns
the memo off.

## Cost

Measured 2026-11-16 (`--check`, cold, three runs each side): a file of 1000
classes inheriting one base's slot writes goes from 28.7 s with no memo to
22.4 s, the per-receiver entries being the remainder; FHEM flat (49.4 s →
48.6 s). On 2026-11-14 the CPAN substrate cost +2.3%, the bookkeeping on
files that share nothing.
