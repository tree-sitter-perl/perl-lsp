# Entrypoint / program-boundary analysis

**Status: `main` across a program's files is landed; the per-instance half is
forward work.**

A workspace can hold more than one independent *program*: several entrypoint
scripts (`bin/*`, `script/*`, extensionless shebang files), or several apps
(multiple Mojo::Lite apps). Each program is its own runtime. The analyzer has no
notion of "which program does this file belong to," so it can't tell whether two
files share a namespace *because they're one program* or merely *because the
namespace is global by spelling*. Two distinct concerns fall out of this one gap.

## The concern, two faces

1. **`main::` globals across unrelated scripts.** Every package-less script puts
   its `our $x` in `main::x`. Two unrelated scripts both land there, but they are
   NOT the same variable. A cross-file rename keyed on the global name would
   rewrite one script's `$x` from another's.

   *Landed*: `main` is one package per program, and a program is what files
   load (`docs/adr/program-boundaries.md`).

2. **Multi-app / per-instance dispatch.** Two Mojo::Lite apps in one workspace
   shouldn't see each other's helpers; `$app->minion` and `$app->other_minion`
   are different queues. This is the **instance-brand** problem, parked behind the
   long-distance value-provenance tier (`docs/prompt-graph-walking.md`). Same
   root: "which program/instance does this receiver belong to."

## The forward work

Per-app helper and instance dispatch (the instance brands) keys on the program,
not a syntactic accessor name. The relation to key on exists: which files run
together (`CrossFileLookup::program_of`).

## Why it's parked

Sequenced after the value-provenance tier the instance brands depend on.
