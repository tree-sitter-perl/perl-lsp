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

`solver` is model-layer and pure. Nothing in the engine calls it yet:
equations reach it in a later layer of this stack. `ty::Ty` is
`InferredType`'s serde spelling (`Ty::of_inferred` / `to_inferred`), so an
answer goes back to the engine as the type the rest of the engine reads.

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
