# ADR: Stored equations — a file's answer to an asked key, kept as its system

## Context

A cross-file type query asks a key of another file (`ConclusionKey`: a
member's return or held value, a sub by name, a type name). Answering it by
reading that file means decoding its bag and running the chase. Most asks
repeat across runs with the file unchanged, and most of a chase is decided
by the file alone: what it cannot decide is what the caller passes (the
receiver, the arguments) and what it would ask other files.

## Decision

For each key a reader asks of a file, the file keeps the chase's equation
system solved as far as the file decides it (`solver::stored`):

- the receiver is a free unknown (`engine::free(0)`), argument `n` is
  `free(1 + n)`;
- every question the file would put to the index (a call it cannot
  dispatch itself, a read of another file's attachment) is an aux unknown
  `AuxOp::Ask`, held by `IndexReads::residual` instead of answered;
- the rest is solved.

The row is a `StoredRow`: `System { term, eqs }` (aux names renamed to
`AUX_BASE + i`), `Nothing` (the file answers nothing whatever is passed), or
`Decode(Unstorable)` (the system names something only the file's bag can
read: a lazy write's site, a handed-out frame, a deferred frame, a callee
of its own, a local read, a filled call).
A refusal is counted under
`stored.refused.*`; `Spent` (a budget cut) is never kept.

A run without the index cuts a union where a reader would: a join asks
nothing of how classes stand (`docs/adr/exact-classes.md`), so the kinds it
counts are the same whatever is indexed.

A reader loads the system under fresh names, binds the frees to its own
receiver and arguments, and answers it with its own index
(`ReducerRegistry::answer_residual`): an `Ask` goes through the reader's
ladder, a `Send` dispatches on the bound receiver. It never decodes the
file. An `Ask` the index answers nothing for is no answer, and so is every
step on it. The fill loop runs solve → fill until nothing new
(formalisms `Solver/Demand.lean`: `demand_exact`, `demand_open_wrong`).

### Whose `main`

A row names packages, and one name says too little: every script's code is in
`main`. A question about `main` is about the program of the file the row was
solved from (`BagContext::row_of`): that file first, then those that run with
it (`Program::runs`). The index alone, asked for no file in particular, has no
answer to it. The row's own `use` lines go with it for the same reason: they
say what a bare name in it is.

### The key

`StoredKey` = `(ConclusionKey, receiver passed?, nargs, gives, arity
band, demand)`: the shape of what the reader passes, never its values, so
one row answers every caller with that shape.

A reader that holds a place in the file asks for the value written there
(`ConclusionKey::Written`, `ReducerRegistry::written_in`): the receiver of a
call that hands an argument on (`argument-needs.md`). Nobody calls it, so the
rest of its key is empty, and the row goes with the file's stamp as the place
does. No digest of what a file answers lists these keys.

`gives` says what each argument place's syntax gives where its value does
not say (`InferredType::gives`): one value, a list, or a call's. A row holds
one free binder for each place, and `@_` is a term over them: the list the
places give (`InferredType::listed`), read once the reader's values are in.
So `f(two())` with `sub two { (3, 'x') }` fills `$_[1]` and `$_[2]` whether
the reader learned what `two` gives from its file or from its row.

### Where rows live

Table `stored_systems(path, key, source_fingerprint, row)` in the derived
store of the served language, every tier (`index/module_cache/stored_store.rs`,
`index/stored_rows.rs`). An index always has a row lane: before its store is
known it keeps rows nowhere, and a test's keeps them in memory, so another
file's answer takes one path in the program, in every language and in a test.
A miss reserves the key for its thread, records
the residual, writes the row at once and answers from it. A hit reads the
row and no bag. An ask beneath a key's own solve is refused the key and
reads the file's bag; an ask on another thread solves the key too. Sent to
the bag instead, it walked the whole file live under its own arguments, and
two files on two threads that call into Math::BigFloat took 34 s where one
thread did both in 16 (2026-12-25, 4 cores; 9 s since). Waiting for the
other thread is no choice, as each could hold the row the other waits for.

A row is stamped with `FileAnalysis::equations_stamp`: a hash of the
file's bag as sealed at build and of what the query context hands out
beside it (scopes, symbols, packages), since an answer reads those too. An enriched copy has no
stamp (its bag is not the one a row was solved from), so it neither reads
nor writes rows. A row whose stamp differs is not read. Rows of a file the
store forgets go with it (`forget_stored_rows`). The derivation fingerprint
(`schema::derivation_fingerprint`: the derivation sources, the
answer-steering flags, the query budgets) clears the table when it moves;
blobs are kept.

### The file reads its own rows

A row stops at the file's own callables, as the digests below do: a call to
another sub of the file is an `Ask` of that sub's key. Walked in place, each
row held a copy of every sub it reaches, once more for each argument it left
open (Math::BigInt 5.40: 14.5M steps for one `new`, 48K so held).

- A query of a callable, in its own file, reads the same row
  (`ReducerRegistry::own_row`) with the receiver and arguments it passes. One
  body is walked once for each shape it is asked at, whoever asks.
- All rows of a file are answered over one bag name (`BagId::Row`: file and
  content), so an answer one row's reader worked out serves the next.
- A row says what its own file knows. What another file adds is the reader's.
- A call that comes back round to a callable still open above it, with other
  arguments, is asked once with unknown arguments (`answer_round`), and those
  unknowns are solved by the system that waits for them. That this gives no
  type too narrow is proved (formalisms `Solver/OtherArgs.lean`,
  `round_sound`, `joined_sound`); that it does not turn on the order of asking
  is only tested. Which file asks makes no difference: the callable open above
  is known by its name in no file (`named_anywhere`), the round's unknowns
  cross into the declaring file as they are, and a round asked for any
  arguments is asked for any number of them. Its answers stay in the query.
- A question of a place no call enters (what a slot holds, a parameter's
  declared type, an alias) is asked without the arguments its asker was called
  with (`ReducerQuery::leaving_call`). A slot holds what its writers put there,
  whoever reads it. Carrying them made one slot of Math::BigFloat 245
  questions.
  That this changes no answer is proved where no equation of the place reads
  the arguments (formalisms `Solver/OutOfCall.lean`, `drop_args`). One does:
  a write in the body of the callable being asked (`$s->{n} = $x`). Those
  writes are part of the row, joined beside the slot's question on the
  condition that the object is of the class (`written_as_called`).
- A member read off an object the row leaves open is held like any other step
  (`ProjectionStep::waits_for_its_base`); its reader's class answers it.
- An answer read off a row says what the row was picked by: receiver,
  arguments, their count and the demand. The memo files it under those.
- A call the row holds is asked the way one read in place is asked
  (`dispatch_on_each`), once its receiver and arguments are closed, so it meets
  the callables open above it. In a system of its own it never came back round
  to them: a method that calls itself on N lines was walked once for each value
  it was passed. A call that passes nothing (`$o->f`) is a call all the same
  (`CallArgs::of_a_call`).
- One callable has one name in what is open above a question (`as_named`),
  whether it was asked as the sub or as the member of its class.
- An answer reads its arguments as `Binders::ARG_SHAPE` where only how many
  there are and how each is passed bears on it, and as `ARGS` where a value
  does. A solve shares by the same reads (`memo_by_reads`), so a body that
  only counts its arguments is walked once for each count.
- What the front of a list holds is known whatever follows it: `shift`, `$_[0]`
  and a test of the length read past an open tail. A list asked with every
  place taken is therefore at least that long, so the surface asks each count a
  length test tells apart for itself (`edge_systems.rs`, `Shapes::answers`).
- A system reads the classes in each of its equations once for all of its calls
  (`engine::Dispatched`). Each call walking them for itself was the square of
  the calls.
- A written or guarded value is asked only once its base is closed and keeps it
  (`OpenAbove::wanted`): a write to a key of a blessed object leaves nothing in
  its type, and those were most of the 36,000 unknowns of BigFloat's `round`.
- Every operation closes once what it is given is closed: `answer_row` lists
  them all, and only a call or a question with an open argument, or a slot with
  an open write, waits. One that never closes keeps all that reads it open, and
  each reader solves the lot again: with a `Relay` left waiting, 16 methods that
  all call each other cost 7.4M steps, and 137K without. A slot's writes are
  solved as a system of their own, never laid once in order, which is too
  narrow. That closing an operation early gives the system's own value is
  proved (formalisms `Solver/Alone.lean`: `alone_least`, `alone_rest`,
  `one_pass_wrong`, `half_known_wrong`).
- What the rows being read hold open is one set, brought up to date by what was
  written since (`rows_hold_now`), and read by every system that closes.
- A call whose answer waits for another system's name leaves with all that
  reads it (`Filling::leave_out`), and the system is read whole once a round.
  That this is the system read afresh, but for extra names that change no
  value, is proved (formalisms `Solver/Leaving.lean`: `leave_exact`,
  `leave_both`, `more_same`).

### Calls asked by value

A system is filled one call at a time: a call is dispatched on what its
receiver is, and its answer becomes the case of that receiver. What it passes
may still be an unknown of the system. Passed by name, the answer is a term
over that name, and a circle of methods that hands an argument on brings a
new name with each way round it. So the work follows the ways through the
circle, not its methods: eight methods that each call two others took 9.5M
steps, and each method more nearly doubled it.

So a call that passes a value still being solved is held back
(`registry/by_value.rs`). Once nothing else can be filled, the fill solves the
system with the cases in hand, asks each held call for the values its
arguments have there, files the answers, and goes on until no call is asked
anything new. An argument the solve gives no value waits, then is `never`
(`sub f { f($x) }` passes one). Where the system can't be solved, its calls
all go by name.

- **A question is one entry.** `QueryState::ask_method` is the one way a call
  asks: a question already asked in the query (callee, receiver, demand,
  count and arguments: `Asking`) answers with the entry it has, whether it is
  still being asked or long done. So a circle of methods is one system however
  many ways lead round it. What an entry gives out is a name, or a term over
  the names of its callee's body, and never a value: a value read before the
  circle is solved lacks what the circle adds to it. The entry gets a name
  only where somebody shares it, since a name is one equation more.
- **The order is free.** Each value asked for is at or below the solution's,
  and the last ones asked are the solution's own, so the answer is the one
  that walking every way gives (formalisms `Solver/Climb.lean`,
  `climb_within` and `climb_covers`), whichever calls go by name
  (`Solver/Mixed.lean`, `mixed_within`). It is free to choose, then, and asks
  first the calls that pass nothing another held call answers
  (`engine::waiting_for_none`): asked before, a call is asked again at each
  step its argument grows by. Math/BigInt.pm asks 1,100 questions for 2,200.
  Two exceptions are wider, never
  narrower: an argument past `MOST_NESTED`, folded by value and not by name,
  and a call answered by one whose arguments are strictly wider than its own
  (`taken_in_wide`). An argument with no value yet is asked
  as `never`, not as unknown: unknown is above the solution and stays in the
  answer (`guess_wrong`).
- **What a call answered for less stays in its answer.** Taken out, whoever
  read it would be solved from nothing, which in a circle is the circle.
  Joined, it adds nothing the wider answer lacks (`climb_harmless`,
  `Solver/Grown.lean`).
- **A call answered nothing reads as nothing until no call is left to ask**,
  and then as anything, all such calls at once. Read as anything at once, a
  call it is passed on to would be asked for that or not by which of them is
  asked first, and keep the answer (`Solver/Weighed.lean`,
  `missing_as_top_wrong`, `then_top`).
- **A call that comes back round is not held.** Where the callee on the same
  receiver is what the call was met under, one round call stands for every
  such call (`return-expr.md` §Demand), and what they pass joins there. Held,
  each step of a sub that passes itself its argument in one more object is a
  question more, and a circle that overrides its methods never ends. One that
  comes back to it for a value read another way (`{ a => $self->m }` under
  `return $self->m`) is asked by name, which meets the open body and its round
  call too: held, a method that calls itself on each of N lines was walked N
  times.
- **The system stays open.** The equations reached from what the held calls
  pass are brought to one solve (`engine::OpenSolve`), which each batch of
  answers adds to and settles on from where it stood
  (`Store::stay_open`). The values are the ones a solve of everything at once
  gives, whatever order the batches come in (formalisms `Solver/Grown.lean`,
  `grown_exact`, `batches_any_order`). That holds because no cell of it is
  final: what a cell reads may be given more yet (`frozen_wrong`). An unknown
  a call answers is an `Op::Grows`, so a case read after its cell settled
  reaches every reader, and a "does not hold itself" that a cell was told is
  asked again. A frame grows too: an arm more, or, where whoever sets it aside
  says it only takes more in (`engine::widen_frame`, what a round call passes),
  whatever it is spelled as now, beside what it was. An equation written anew
  starts the solve over. A wider frame taken for one of those started half of
  them over in a circle whose classes override each other's methods.
  Solved from nothing each batch, the circle of Math::BigInt's 71 methods
  cost its size times the number of batches.
- **A system that reads an equation not of it goes by name**, all of it
  (`engine::whole_system`): it can't be solved, whatever is asked.
- **An argument is told `MOST_NESTED` containers deep** (`solver::value::nested`).
  `Net::Ping->new($host)` calls `new({ host => $host })`, and `sub m { m([$_[0]]) }`
  wraps once more each call, so by value there is always a new question. Past
  the depth, a place is the way to it cut at the depth and its last step, and
  holds what any value at such a place does: a recursive type, wider than
  what was passed. Everything wider passed gives something wider told
  (formalisms `Solver/Routed.lean`), which holds only if a type already
  recursive is told the same way (`exempt_wrong`) and hashes that meet at one
  place are one hash, a key one of them lacks being perhaps missing. An
  unknown value just past the depth counts as too deep: what it was cut from
  may have gone on.
- **A held call is open to every reader but the fill that holds it**
  (`engine::Fill`): an answer that reaches one is not closed on it, and is
  read again when the call has its answer. What waits for a held call is told
  as open too while the fill asks (`Fill::tells_waiting`); each question
  walking the open circle again was two thirds of BigFloat's work.

### The surface keeps the same form

Two builds of a file are compared by what they answer: for every key another
file can ask, a digest of the key's system (`surface::edge_digest`,
`FileAnalysis::edge_answers`, `Equations`):

- **Only a compare works it out.** Asking every key solves the whole file, a
  quarter of a first index of Moodle (2026-12-24), and a first index has
  nothing to compare. The surface holds the stamp of the file's equations;
  while that stands, nothing was edited. Where it moved and the rest of the
  surface did not, `ModuleIndex::record_surface_write` digests both builds,
  the earlier one off its registered copy or stored row, so the record comes
  before the row is replaced. The record keeps a digest once it has one, and an
  open document's is worked out as it is recorded, since no copy of a buffer
  is stored. An earlier build that is gone (another process wrote the row; a
  landing, whose row is written first) cannot be compared: it reads as a
  change, so more is redone, never less.
- One form serves both readers. A store row says what a key answers; the
  digest says whether that moved. An open document compares digests, so an
  edit to what a sub does with an argument, or to what a slot holds, dirties
  the files that read it.
- Each system stops at the file's other keys too
  (`IndexReads::residual_of`): a call to another sub of the file is an `Ask`
  of its key, which has a digest of its own beside this one. Inlined, subs
  that call each other with untyped arguments each carry a copy of all the
  rest (FHEM's `98_DOIF.pm`: up to 10,000 equations a sub).
- Rows are asked lazily, per shape. The digest cannot wait to be asked, so
  it asks each key with a place for every argument the file reads by
  position, a callable with and without a receiver. A key whose answer read
  its arity or its demand is asked again on each side of every count the
  file tests, and in each context. Each row is hashed with the shape it was
  asked at: `@_ > 3` and `@_ > 4` give the same rows at other counts. A shape
  may be left out only when it looks like an asked one to everything the
  file reads (formalisms `Solver/Edge.lean`, `shapes_cover`).
- The keys digested are every key a system holds as a question, not only
  those with an equation: a slot one method reads and another only writes to
  has none (`EdgeReads::keys`). Asking is repeated until no new key turns up,
  so an answer that keeps every digest keeps every answer (formalisms
  `Solver/KeyByKey.lean`, `alike_every_key`).
- A value that stands behind a call that may not come back is held with that
  call: `Ask { HoldsIf(waits), args: the value if it returns, otherwise: the
  value }`. In `if ($_[1]) { Ext->stop; $x = 1 }` which call the write stands
  behind is as much the answer as `$x`, and which write stands behind which
  call as well: an edit that swaps two calls moves no type and no fact, only
  the pairing (formalisms `Solver/Gates.lean`, `held_exact`, `apart_wrong`).
  The calls a system waits on wait on each other, so they are digested
  with everything else the file says (below), and every waited call is
  compared, not only those an answer names (`EdgeAnswers::waits`; formalisms
  `Solver/WaitRounds.lean`, `all_compared`).
- **Each equation is read once a file** (`solver/equations.rs`). The
  answers name each other: with `$x = $x->m if $y->ok;` on forty lines, the
  fortieth names the thirty-nine before it. A row written out per question
  would write them all again, which is the lines squared. So the digest is
  taken of one table of equations. Each is hashed with its names numbered in
  the order they stand in it, beside the list of what it holds, and is told
  by that and the digests of what it holds. Equations that name each other
  round about are told as one, once, from where the sorted keys first enter
  them, each by its place there: an edit that moves the way in moves the
  digest, so more is redone than needed, never less. An equation only the
  file can say has no digest, nor has anything that reaches it.
- What a system goes on without is part of the digest too: a fact asked of another file, a receiver a call waits
  on, and how each callable of the file ends (`EdgeReads`).
- A package's parents are compared in the order they stand, which is the
  order Perl looks a method up in.
- An exit answers with a free unknown in these runs (`engine::outside`), so a
  loop over one stays open. Answered by nothing, the loop closes as if
  nothing were left to ask, and an edit inside it does not show.
- The digest says what a file offers. Whom it reads is `Surface::uses`
  (every class it names or its values are of), which draws the edges a
  change travels and takes no part in the digest. A class is read through its
  subclasses as well, because `$self->f` runs an override, so a file also
  reads whatever extends its packages (`surface::Read::Below`).
- Types are spelled without what only a position in the file decides
  (`Spell`): an anonymous class goes by its place among the file's. The
  names of a recursion take no part.
- A key whose row is `Decode`, or whose system gave up (`EdgeReads::unsaid`),
  has no system to digest. The digest then
  takes in the equations' stamp too, so any edit to the file's equations is
  a change: more is redone than needed, never less.
- Keys that share one system each write all of it (a file variable every sub
  writes) where solving closes it, since a closed system names nothing the
  next key could share. That grows with the square of the subs. Past eight times the
  file's own facts (`MOST_COPIES`), counted by what the equations hold
  (`Equations::written`) and not by how many they are, the stamp stands in
  place of the digests, for the same reason: more is redone,
  never less.
- A key the file answers nothing for has the system that asks the index
  that same key, and digests like any other.
- The keys of one file are asked one after another, and each takes what the
  ones before it answered (`EdgeMemo`). What another file answers keeps one
  name for the whole file (`Exits`), and so does all that is said of it: a
  call on it, a part read of it, a write into it. An answer that waits on it
  is taken too. No operation is left out by its kind (`Scope::keep_exits`):
  each one left out makes the next key walk again what led up to it. An answer is also found by what it read of how it was asked, as the
  fold memo finds one (`answer-memo.md` §Shared by recorded reads): the
  subs that read one variable each ask under their own arguments, and what
  was written to it reads none of them. Freed when the file is done.

## Constraints

- **The build observes.** A row is written only when a reader asks, from
  the same chase the reader would run; nothing is baked at build.
- **No answer is narrower than reading the file.** A system that names the
  file's bag is refused, not approximated.
- **Order-free.** Which ask records a row first varies run to run; the
  answer it gives does not (the reader solves the same system the recorder
  did).

## Open

- The system a key gets can differ with which keys of the file were solved
  before it (131 of 10,182 keys over 729 core files, 2026-12-22), and
  why is not traced. One file always asks in one order, so its digest is
  stable; an edit that adds a sub can move another's.
- A reader's solve over a large system costs more than a decode on some
  dependencies (Math::BigFloat); rows that fail to answer at read time
  should be decided when recorded.
- An answer over a row files its arguments as read, whatever it used of them,
  so siblings with other arguments work it out again: 56,037 of the 80,083
  answers a check of Moose stores (2026-12-27), 10 to 30% of its time. Reading
  only what the row's system names would let them share.
- Rows are never collected beyond their file being forgotten or the
  derivation fingerprint moving.
