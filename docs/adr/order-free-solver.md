# ADR: The order-free solver

A cyclic group of type questions (a loop's variables, mutually recursive
subs, a slot written from its own read) has to be answered without the
answer depending on which question was asked first. Asking order showed up
as different answers for the same file in a shared and an unshared dump.
The solver (`model/witnesses/solver/`) computes the **least fixed point** of
the group's equations by **synchronous rounds**. Within a round every cell
reads only the values the previous round committed, so the order a round
evaluates its cells in cannot change what it commits. The Lean development
(formalisms, `Full.lean`; checklist in
`design/term-algebra/lean/PORT-CHECKLIST.md`) proves this for every operation
here. The solver's tests check it: a shuffled one-cell-at-a-time schedule
(`SolveConfig::chaos`) must give the same answers.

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
- L5: an open list is a prefix plus a repeated group, with no suffix.
- L6: a read off undef is undef.
- L7: the least list join is prefix = min, group = gcd.
- L8: list forms count once toward the cap of 4.

Reads follow one rule: **a part read off a value whose parts nothing names
may be absent**. That covers open, a class, `HashRef`, and top. `HashRef`
and a class read as the hash of anything they stand above. `ArrayRef` is the
list of anything and is read as that list. This keeps every read monotone
in the meaning order (`Store::le`), which the join order refines.

## Where it sits

`solver` is model-layer and pure. `ty::Ty` is `InferredType`'s serde
spelling (`Ty::of_inferred` / `to_inferred`), so an answer goes back to the
engine as the type the rest of the engine reads. `solver::engine` spells the
engine's equations as the solver's terms: a frame's answer with the frames it
waited on held by name (`InferredType::Pending`, no copy) is its equation, a
hold of a part is a read of the unknown. Inside the solve a method invocant
(`FirstParam`) is a constant atom; which class it is, is the asker's to
settle (`settle_invocant`), so a frame keyed by its receiver's class hands it
on unsettled. The solver's bottom (a frame that never ends) comes back as no
answer, the wider reading; the engine's "no answer" never enters as bottom.

## The switch

Today a cyclic group is answered by rounds the chase drives: a recurring
frame is chased again seeded with its answer so far (`pass_rounds`), a loop
head's recurring arms likewise (`rechase_recurring`), nested at most
`MAX_PASS_NESTING` deep, cut at `MAX_LOOP_PASSES`, and ended early by
`round_stops`. The answer depends on which question entered the group. The
switch replaces all of it with one rule:

- **Unknowns.** Every name a hold can carry: a recurring frame's and a
  recurring loop head's.
- **Equations.** A frame's body and a loop head's recurring arms are chased
  once, with every open name held without a copy. The chase's answer is the
  equation.
- **An operation on a held value is a term, never a drop.** A part read is a
  hold of the part (`Pending { part }`). A write laid on a held value, a
  spread of one, and any other operation that needs the value make an
  auxiliary unknown whose equation is the operation over its operands (the
  solver's `extend` / `project` terms). An operation the solver cannot spell
  answers the top (`Unknown`) and is counted; it is never silently dropped.
- **Groups.** The chase's own stack is the depth-first search: a name held
  below the frame that opened it joins that frame's group, and the group is
  solved, as one system, when its outermost frame closes. Every key of the
  group is memoised with its solved answer.
- **Deleted.** Pass rounds, loop rounds, round stops, the nesting and pass
  caps, the seeds, and `Pending::so_far`.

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

The census (`solver.shadow.*` under ghost stats) solves each recurring frame's
first answer beside the rounds. On the eq set (240 files): of about 214 root
frames, 197 answer as the rounds do. 7 are wider: the rounds drop absence under
open, and the solver keeps it (the lattice rule above). 9 are narrower, all in
one class: the first chase drops a read of a held value (a spread of the
frame's own hash, a write onto it). Making those reads terms is the next
layer, and it comes before the switch.

## Knobs

None. `SolveConfig::default()` is the production solve. Its other fields
(a schedule, full rounds, a lifted width cap, the monotonicity check) exist
so tests can compare a solve with a variant of itself. They are never read
from the environment.

## Costs

A store holds one cell per term node plus the cells its reads and writes
make (bounded by `SolveConfig::max_cells`, which no measured input reaches),
and it is dropped with the group's solve. The minimise step before printing
(a bisimulation refinement) is the hot part, measured in the lab at about
half of a solve.
