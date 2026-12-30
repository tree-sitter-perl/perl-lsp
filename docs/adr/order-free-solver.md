# ADR: The order-free solver

A cyclic group of type questions (a loop's variables, mutually recursive
subs, a slot written from its own read) has to be answered without the
answer depending on which question was asked first. Asking order showed up
as different answers for the same file in a shared and an unshared dump.
The solver (`src/solver/`, a layer of its own below the model) computes the **least fixed point** of
the group's equations, one cell of one equation at a time, each step adding
what the cell's equation says of the values as they stand. Every operation is
monotone and the join takes its members in any order, so whatever order the
steps come in, as long as none is left out, they end at the same answer. The
Lean development (formalisms, `Full.lean`; checklist in
`design/term-algebra/lean/PORT-CHECKLIST.md`) proves this for every operation
here. The solver's tests check it: a shuffled schedule (`SolveConfig::chaos`)
must give the same answers.

One case is outside the proof: the join is a least upper bound only up to the
union's cap. Past four classes it answers "anything", and the classes it met
are forgotten, so a later round that brings their common parent comes too
late (`TODO(cap-forgets-classes)` at `graph::Turns`; Lean: `cut_order_wrong`
in `InnerLoops.lean`).

The order decides the cost. A round takes the cells that wait **in the order
values flow** (`graph::Turns`): each after what it reads, the way back round
a loop last. All that a loop's body writes then goes round together, and the
rounds are as many as the loops are deep, not as the body is long. Where each
round reads only what the round before it left, a value moves one step a
round and each key of a hash makes the trip on its own, so a loop of N writes
to N keys costs N². ExtUtils::ParseXS's `process_file` (one loop of over 600
lines over `$self`) takes 8 rounds in order and 336 that way.

## The lattice

A value (`graph::Val`) is a set of arms (atoms, classes, hashes, lists) plus
four flags: open (`…`, anything else too), top, and two absence flags,
`absent` (may be missing: `Hopefully`) and `undef` (may be undef:
`Optional`). Absence is a flag on the value, never a wrapper arm, so one
value has one spelling. The rules are L1-L8:

- L1: literals are exact.
- L2: a hash's pairs read as one repeated (key, value) group.
- L3: past 4 kinds a value is top. Top absorbs every arm, but never absence
  it does not say.
- L4: an exact list joins an open one through the open side's layout.
- L5: an open list is a prefix plus a repeated group, with no suffix. A
  suffix folds into a group of gcd(group, suffix) slots, each position a lap
  apart (`Core::folded`): `reverse` of pairs is pairs, and folding to one slot
  would say less at a position than a wider list with no suffix does.
- L6: a read off undef is undef.
- L7: the least list join is prefix = min, group = gcd.
- L8: list forms count once toward the cap of 4.

Reads follow one rule: **a part read off a value whose parts nothing names
may be absent**. That covers open, a class, and top; a class reads as the
hash of anything it stands above. `HashRef` and `ArrayRef` are the hash and
the list of anything under a shorter name: every join, read, write and
comparison takes them as what they spell (`Core::spelled_out`), so no answer
depends on which spelling came first. This keeps every read monotone
in the meaning order (`Store::le`), which the join order refines.

## Where it sits

`solver` is a layer of its own and pure. It has one form of a type,
`solver::value::Value`, and `InferredType` is that form with the engine's
kinds in it: equations are stated in it, and an answer is read out of the
cells straight into it (`Store::read_back`). `solver::ty::Ty` is a spelling
for the tests' documents and laws only. `witnesses::solver::engine` spells the
engine's equations as the solver's terms: a frame's answer with the frames it
waited on held by name (`InferredType::Pending`, no copy) is its equation, a
hold of a part is a read of the unknown. Inside the solve a method invocant
(`FirstParam`) is a constant atom; which class it is, is the asker's to
settle (`settle_self`), so a frame keyed by its receiver's class hands it
on unsettled. Settling an answer the solver still holds by name is a
term too (`AuxOp::Settled`, `Core::settled`): done at once it would do
nothing, since the name holds no invocant to see, and the invocant the answer
turns out to be would then be read as "or a child" of its class, by the
question that met the call unsolved only. The term reaches a part of the answer
only where the equations let an invocant of the class into it
(`Core::may_hold_invocant`): a recursive method dispatched to its class and
those below settles its own answer for each, and settling what holds no
invocant would copy it once for every order of those classes (stress family
`settled-circle`). The solver's bottom (a frame that never ends) comes back as no
answer, the wider reading; the engine's "no answer" never enters as bottom.

Nor does what the solver itself can't open. A part read off an object
(`Core::is_object`: a class, the invocant or a parametric type held
whole) is anything, however the object is spelled, and a call on a
receiver no case names (`Guard::Uncased`: open, a string that may name a
class, a bare reference that may be blessed) may answer anything. `bless`
makes an object of the class a string names, so a string still being solved
is a case of a `bless`, as it is of a call (`Met::of`). Bottom is a
proof that no value arrives, and it spreads: a write of it, the object
written into and every caller's result are bottom with it, so one unopened
read makes a constructor in another file never come back.

A call's case holds where some arm of the receiver is the case's receiver or
took it in (`Core::stands_over`). The join drops an arm for one above it (a
string `ref` gave for `String`), so a case read by its own arm alone would
hold or not by which arm came first. Which arm takes in which is one function
(`Core::name_under`), read by the join, the comparison and the cases.

## The switch

A cyclic group is answered by the solver alone; there are no rounds.

- **Unknowns.** Every name a hold can carry: a recurring frame's and a
  recurring loop head's.
- **Equations.** A frame's body and a loop head's recurring arms are chased
  once, with every open name held without a copy. The chase's answer is the
  equation.
- **An operation on a held value is a term, never a drop.** A part read is a
  hold of the part (`Pending { part }`). A write laid on a held value makes
  an auxiliary unknown (`extend`), a part read through a join a `project`, a
  method call on a held receiver a case term over every class the system can
  reach, closed under what the calls answer (`send`; past 64 classes the
  group bails). A list with an entry holding a held name is a term too
  (`entries`): it splices or counts one as the entry's solution says. A
  part read under a key known by its texts (`$o->{$k}`, `$k` one of `a` and
  `b`) is one read per text, so each asks the container's classes; only a
  key that is held itself leaves the lookup to the solver, which reads what
  containers hold and lets an object's part be anything.
- **Groups.** A frame whose body names a frame still open above it defers
  its equation into that frame's system, so nested loop heads and mutually
  recursive subs are one system, solved when the outermost frame closes. An
  answer that names a pass is never memoised.
- **Bail.** A group the solver cannot take answers its body with its own
  name read as the top (`registry::bailed`; counted under
  `solver.frame.fallback.*` / `solver.head.fallback`). The least value lies
  below it, and it does not depend on which question reached the group.
- **Spelling.** A solved frame reads back off its minimised graph, absence
  on the slot and outermost (`readback::Reader`), so one value has one
  spelling whichever system solved it.
- **Deleted.** Pass rounds, loop-head rounds, round stops, the nesting
  bound, and with them the answer so far a pass's name used to carry.

Precision given up for now: a spread of a held list
(`TODO(held-list-splice)`) and a read that meets an open frame with no name
held (`TODO(solver-cycle-none)`) both read the top.

Conditions the proofs put on it (Bekić plus uniqueness of the least fixed
point; `PORT-CHECKLIST.md`):

- A key's equation is a function of the key alone. A name read in a chase is
  held or memoised with its group's final answer, never a partial one. No
  budget or depth cut may trip on the path that reached a body: a cut is a
  function of the body. Everything read from the caller (callable, class,
  demand, arity, the asker's narrowing) is in the key or is a parse fact.
- Whether an operation is a term or the top depends on its syntax only,
  never on whether an operand happens to be held or solved when the chase
  meets it. An operation evaluated natively on a solved operand must give
  what the solver's term gives on it, so the engine's own joins and reads
  follow the lattice above, not only the solver's.
- A part read off a hold applies the read rules at solve time. The top a
  part read falls back to is the absence-inclusive `~Top`.
- An edit to a fact the index delivers late resets every reader of it,
  transitively, to the bottom before the group is solved again.

## Knobs

None. `SolveConfig::default()` is the production solve. Its other fields
(a schedule, full rounds, a lifted width cap, the monotonicity check) exist
so tests can compare a solve with a variant of itself. They are never read
from the environment.

## A store that outlives a question

A `ValueStore` (`src/solver/value/store.rs`) keeps the closed values one
memo scope lowers, writes and joins, and starts afresh past
`VALUE_STORE_BYTES`. It is a memo: what it answered before never changes
what it answers now. Lean states the condition (`Solver/Afresh.lean`:
`afresh`), and it holds because

- a kept read is served only under a budget its own walk needed, not one
  its printed size fits;
- a recursion's display name is the question's own. The lowering memo keeps
  the names each entry laid, and a read is served only to a question that
  gives those cells those names. A system solved by
  its equations keeps the names of the recursions it is handed the same way:
  both read their answers back through `LowerMemo::read_back`, which takes
  every name the values brought, and the solve memo serves an answer that
  holds a recursion only to a system whose recursions go by the same names;
- a join folds its members exactly and is widened once, at its end
  (`Widening` in `union-types.md`), so the order cells were made in, which
  is what a used store changes, reaches no answer;
- the class order holds every class the values name, one a `ref` string
  names included, before the join starts.

What a reset does change is which equal lists one answer shares, so two
answers may be equal and serialise differently.
`store_afresh_tests.rs` asks a used store and an empty one the same random
questions and compares the wires.

## A question carries only what it touches

`$h{a} = …; $h{b} = …;` has N values, each with every key before it. Three
things keep a step's cost the step's own:

- **A hash is a tree of short lists** (`solver/keyed.rs`). A step makes the
  lists on the way to its key and shares the rest; the tree is a function of
  the keys alone, so equal hashes are the same tree and two hashes are told
  apart by walking down to what differs.
- **A question names the parts it does not go into**
  (`solver/value/focus.rs`). The keys no hop goes down stand behind two
  stand-in keys, one there and one maybe missing, and a container no hop goes
  into behind one stand-in for the whole of it. The slots of a list no hop
  goes to stand behind one stand-in for each stretch of them, and the question
  names each place by where it stands in the shorter list; a numbered key is
  such a place where a list is a map. Lists of several lengths that meet share
  one numbering: a stretch stops at every list's end, so no two lengths are
  spelled alike, and a write past a list's end spells each place it makes. The
  answer is told with the parts put back. Where a stand-in comes back holding or beside anything it
  should not, the question said something of every part and is asked whole.
- **A call goes to its receiver through the registry alone**, so a chain of N
  calls is N questions, each over the answer before it.

Lean: `OneKey.lean` (`write_named`, `join_same`, `path_read`) for a write
through named keys, a join of two steps of one value and a read down a path.
`Places.lean` for the slots of lists cut alike; `Lengths.lean` for several
lengths, whose lengths and places are proved and whose join is only tested.

## A hash of the solver is a tree too

The solver's own hash (`Arm::Hash`) keeps its keys in the same tree
(`graph::Keys`). A loop of N lines that each write a key of their own joins N
hashes a key apart, every round, so whatever goes over a hash whole is N
squared. The lists a write leaves alone are the same lists, and each step does
them once:

- **A join** meets two trees list by list (`KeyedList::met`). Lists that are
  one list, or that met before, are not gone into (`KeptLists`).
- **A round, the settle and the minimise** go over the lists no earlier one
  told them of (`KeyedList::each_untold`, `ListTable`): the minimised graph has
  a node for each list, so its classes, its recursions and what waits on what
  are counted by the lists.
- **Lowering and readback** keep an answer for each list
  (`LowerMemo::keys`, `Reader::keys`). Inside a recursion a list that leads
  back into it reads by where it stands, so those are read each time.
- **A charge** counts equal lists once, over all the values it is for
  (`held_size`): by what they hold, not by which are one allocation, which
  goes by what was asked before.

`Keys` has no push and no sort, so a hash cannot be built up flat. What still
goes over every key is listed with its reason
(`layering_tests::a_walk_over_every_key_of_a_solver_hash_says_why`), and
`stress/shapes` holds the loop, the recursive sub and the recursive method to
work that grows with their lines (`LoopedKeys`, `PassedKeys`, `MethodKeys`).

`KeptLists` keeps the lists it has met for as long as the store stands, so
that an address names one list.

## Joins held as one member

`$x = $x->m if ...` on N lines is N joins, each of the one before and a
value more. Spelled out as leaves they list N squared members, and every
round reads them. `Core::seal` therefore holds more than `MOST_SPELLED`
members as one `Op::Part`, and a join that takes the join in takes its part.
A part of many members is itself cut into parts, by what the members are and
not by where they stand, so joins a member apart share all but a few.

- **A part is not cut.** `K1..K5` alone is anything (more than four kinds),
  but beside `Base`, over `K1` and `K2`, it is `Base|K3|K4|K5`. The join the
  program reads is cut; its part, which only joins name, is not.
- **A part is no equation of the rounds.** It is brought up to date with its
  members, members first, before a round reads it
  (`Store::bring_parts_current`). Left to the rounds it would tell of them
  late, and a join that heard of others first may have been cut for good.
- **A part is valued in the settle it belongs to** (`Readers::values`).
  Brought up to date with a member that settles before it, it would name
  joins that settle forgets.
- **A join is found by the members it holds**, so sealing one that takes a
  part forgets the spelled set it was made under (`Store::seal`). A slot
  that gained its last member would else become the join of one part, and
  the rank, which counts members, would fall.
- **A step over a join goes to each member** (`part_by_member`): a stored
  read or an escape of a part is the part of that step of its members.

With these a join over parts answers round for round what the spelled-out
one does, loops included, and the rounds end (Lean: Solver/PartCells.lean,
`round_same`, `part_current`, `ends`; `lag_wrong` is the late case). That a
part's value may be as wide as its members is the cost that is left: N
values of N different classes, never more than the leaves held.

## The writes below a slot

A slot (`$s->{d}` of any object of a class) is the least `S` that holds what
stands and `extend(S, w)` for each write `w` below it, each run any number of
times in any order. N writes laid on `S` are N copies of it, so `lay_writes`
lays on it only what depends on it:

- **Writes under named keys are one hash**, joined in once: a write to `a`
  says nothing of `b`. A key only some of them make may be missing.
- **A write that goes by what its key holds** (a push under `a`) makes that
  key an unknown of its own, over what the slot's hashes hold there
  (`Step::UnderKey`): nothing where the key is missing, and nothing of the
  slot's other arms, which the write does not go into.
- **Writes to one place that is no named key are one write** of either value.
- **Writes at the places of a list are writes at one place** (`one_place_each`).
  One past the first place finds nothing there and makes a list of unknown
  length, so `S` holds one, and a write lands on every place of that list,
  whichever it names.
- **Writes under named keys of one list place are one hash there**, joined in
  as one value.
- **A write that makes nothing** (a `delete`, an escape) is laid on `S`,
  those alike but for the key as one.

The first three are proved the same least `S` (Lean: Relay.lean, on the laws
of a hash's join it lists, which our code is tested for and not proved). The
two for lists are tested alone.

## Costs

A store holds one cell per term node plus the cells its reads and writes
make (bounded by `SolveConfig::max_cells`, which no measured input reaches),
and it is dropped with the group's solve. The minimise step before printing
(a bisimulation refinement) is the hot part, measured in the lab at about
half of a solve.

## The layer

`src/solver/` names nothing above it but `util`
(`layering_tests::solver_layer_names_only_util`). The engine's side lives in
`model/witnesses/solver/`: `engine` (the systems the registry sets aside),
`stored` (stored equations) and the readback. A value the solver has no
shape for rides as an opaque atom carrying the engine's value
(`ty::Opaque`), and what the solver needs to know of one (what `new` builds
on it, the string `ref` makes of it, which uses may hold it, whether it is
a lazy right side) it asks the `graph::EngineRules` that every solve is
handed (`SolveConfig::new`); the model's are `file_analysis::SOLVER_RULES`.
There is no default: a solve names whose values it holds, and a law or lab
run that holds none says `graph::NoRules`.
