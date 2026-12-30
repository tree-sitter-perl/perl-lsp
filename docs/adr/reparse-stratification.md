# ADR: Reparse as a stratified pre-extraction phase

## Context

A declaration in a (possibly imported) dependency can change how a *different*
file parses:

- **Perl prototype.** `sub sner($) {...}` makes `sner` unary, so `sner 1, 2`
  parses as `sner(1), 2`; `sub sner() {...}` makes it nullary, so `sner + 1`
  is `sner() + 1`. tree-sitter-perl cannot know the grouping until it has
  seen the prototype, which may live behind a `use`.
- **C++ macro.** `class API_EXPORT Widget {...}` only parses as a class once
  `API_EXPORT` is known to expand to (near) nothing. Until then
  tree-sitter-cpp reparses the whole class as a `function_definition` — the
  class evaporates; its methods are recovered as free functions, so names
  survive but the class structure does not. This is the single most
  ubiquitous real-world idiom (every exported / `__declspec` / Windows
  header) and the highest-value reparse target.

Both are the same fact wearing two hats: **the parse of a file depends on
declarations in its dependencies** — not on inferred types, on declarations.
The engine already crosses files for types; a source transform run before
extraction lets the parse cross files too, along the same dependency edge.

## Decision

Run reparse as its own fixpoint, strictly upstream of and never interleaved
with the type worklist:

```
parse → reparse*(facts) → extract → worklist*(types)
        └── fact fixpoint ──┘        └── type fixpoint ──┘
```

**Why this is sound.** The worklist's monotonicity is about witnesses:
append-only, finite lattice, fixpoint when the snapshot stops moving. A
reparse changes the tree, hence spans, hence the identity of every
`Expr(span)` / `Variable{scope}` attachment — interleaved with the fold it
would orphan witnesses and force deletion, breaking monotonicity. The escape
is that **parse-changing facts are type-independent**: a prototype shape or
a macro definition is a declaration, known before any inference runs. So the
dependency is one-directional and the two fixpoints never need to interleave.
The bag is seeded only from the settled tree.

The reparse fixpoint has its own, simpler soundness argument: state is the
set of known proto/macro facts, monotone-increasing and bounded by the
finite set of names in scope; each round either learns ≥1 new fact or halts;
a fact's content is fixed, so learn-order does not change the result.

**The type→parse "leak" is actually declaration→parse.** C++'s `a < b > (c)`
(template instantiation vs. two comparisons) looks type-dependent, but the
disambiguator is "is `a` a template name?" — answered by `a`'s declaration,
not an inferred type. Same for `typename T::x` and most-vexing-parse cases:
the deciding fact is declaration-level, so it lives in the same monotone
fact-set as prototypes and macros and reparses in the stratified phase. No
case of an *inferred* type changing the parse is known to exist for these
languages; if one surfaces, isolate it rather than promoting the whole
pipeline to interleaved.

**Overload does not threaten stratification — it's dispatch, not grouping.**
"Type-sensitive" splits into two claims: type-sensitive *parsing* (does tree
shape depend on a type? — always reduces to a declaration fact for these
languages, never an inferred type) and type-sensitive *dispatch* (given a
fixed parse, which function does a call/operator invoke? — inherently about
inferred types, resolved downstream in the worklist, never touching the
parse). `$a + $b` / `a + b` / `$obj->[0]` parse identically whether or not
the operator is overloaded; overload only changes which sub runs. It is
operator-spelled method dispatch and rides the same monotonic resolution as
any other invocant-typed call — it never asks the parse to change. Overload
*resolution* itself (ranking, ADL, conversions, templates, ODR) is a genuine
depth concern that stays on the Clang/EDG-frontend side, orthogonal to
stratification.

**Anchors carry spans back to user text.** A transform shifts byte offsets,
so every span the skeleton extracts from the transformed buffer must map
back to original source for goto/rename/refs to land correctly. The model
(Zed's `Anchor`: a position bound to a logical point, not a raw offset) is
carried alongside the transformed source as a map (`AnchorMap` / `SpliceMap`
depending on language); extracted symbol and ref spans resolve through it.

**Expansion is amortized to definition time, never per-edit.** The per-edit
path never shells to a real preprocessor. A macro's parameterized template
is learned once (sentinel-probe the definition, observe where the probe
lands in the expansion) and baked into a plugin fingerprinted on the
`#define` text, so editing the macro invalidates it through the existing
plugin-fingerprint hard-clear. Unlearned macros degrade honestly to opaque
tokens (skeleton-only navigation, no type claim) rather than a guess.

## Status

**C++ macro expansion is production, wired into the `cpp` feature's
`PackDriver` (`src/build/cpp_reparse/`, `preprocess_validated_with` as the
driver's `transform`).** The validate-by-reparse gate keeps a splice only
when it does not increase the parser's own ERROR+MISSING count, which makes
expansion monotone: high-value idioms (attribute/declspec macros hiding a
class or struct) land, and the nested/token-paste tail is discarded rather
than corrupting a file. The classification of *what a macro's body means*
(type alias, constant, function-like sub, member-block role, …) is a
separate, more refined layer than plain expand-if-harmless — see
`docs/adr/macro-handling.md`, which owns that design.

**Perl prototypes are production, in the builder's pre-walk
(`src/build/builder/prototypes.rs`).** A parenless call of a named unary
operator (`sub f($)`, `sub f :prototype($)`, or a sub a module generates at
import or writes in C, declared in a plugin's `stubs()`: Type::Library's
`ArrayRef (;$)`, Scalar::Util's XS `blessed ($)`) takes one argument, where the grammar reads the whole list
to its right. The pass that screens the tree before the walk collects the
prototypes in force and every parenless call, plans `(` after the callee and
`)` after its one argument, and parses the text with them in, incrementally
from the first tree. The corrected tree is kept only if it has no more
ERROR+MISSING nodes than the first.

A block-first callee (`&`, `&;@`) gets `sub ` before its block and a comma
past it. A `try` a module provides (Try::Tiny's, off its source; Error's, in
`frameworks/try-blocks.rhai`) is such a callee, though the grammar reads it as Perl's own `try`
statement: `::` before the word makes it a name, so `try { … } catch { … };`
reads as `::try sub { … }, catch sub { … };`. What follows the block is its
next argument wherever a term can start: `DlogS_trace { … } +{ a => 1 }` is two
arguments, not a sum. Each block then has its own
`@_`, and a `return` in it leaves the block. `try { … } catch ($e) { … }` is
the language's, module or not.

A by-reference slot (`\@`, `\$`, `\&`, `\[$@%]`, and `+` for a whole array or
hash) gets `\` before its argument, so `kept(@l)` of `sub kept(\@)` reads as
`kept(\@l)`. The `\` has no width once edited out, which leaves the reference
and its operand at one span; the argument there is the reference, and the
operand's value is filed at the point it starts at (`Builder::witness_span`).

**It needs no span map.** Each insertion is then edited back out of the tree
(`Tree::edit`, last first), so every node reports the bytes and points it has
in the file as written and the inserted parentheses are zero-width tokens.
The walk, the query patterns and `cst.rs` read the corrected tree as they
read any other. That holds only for a transform that adds nothing a reader
reads: a macro expansion adds names the extractor reads as text, which is
why C++ extracts over the transformed buffer and remaps spans afterwards.

A holder that keeps its tree across edits parses through
`builder::parse_as_read` and builds with `build_as_read`: the open document's
tree is the corrected one, so completion and signature help read what the
analysis read. An edit is applied to the held tree and the next parse starts
from it; the zero-width parentheses sit in nodes the edit-back marked
changed, so the incremental parse lexes those statements again from the text.

Cost (2026-11-30): a file with no site pays the collecting visit inside a
pass that already runs. A file with sites pays about 40 µs per site, up to
one more parse of the file when every statement has one. Over 2,168 CPAN and
core files, 8 had a site (39 sites, 2.8 ms of reparse in total).

**An indirect-object call that a comma follows is closed the same way.**
`f(new Foo, $x)` is `f(Foo->new, $x)`, and the grammar gives the whole list to
`new`. Where the file names the package `Foo` above the call and has no sub
`Foo`, the plan writes `new(Foo), $x`. The parentheses read back at zero width,
which is how the walk knows the call is still the parenless spelling
(`cst::indirect_object_call`). A class only another file names keeps the
grammar's reading (`TODO(indirect-list-unnamed-class)`).

**A prototype another file declares arrives through the index, by reading the
file again.** A build says three things of prototypes
(`FileAnalysis::prototypes`): the ones its subs declare, the calls another
file's could change, and the imported ones it was read with. The first two are
off the text as written, before any reparse, so neither turns on what the file
was read with, and the order files arrive in cannot change where they settle.
Nothing runs ahead of the builder: a file is first read with what is in it,
and `FileAnalysis::owed_prototypes` asks the index, by the same binding that
resolves the call (the later `use` wins), whether that was enough.

- *Held files.* `HeldFiles` tells `Rereads` of every copy that comes, goes or
  changes, and the surface record says whether it now tells other files
  something else. The resolver thread, once nothing is asked and no walk is
  under way, checks the files such a move can reach (those that call a name
  some file gives a prototype), reads the ones that owe it again
  (`module_resolver::reread`), saves them, and swaps each in only over the
  copy it was found on. `wait_idle` covers this, so a one-shot run reports the
  final reading.
- *Open documents.* `OpenDocs::enrich_open` asks the same question before it
  enriches. A document can publish once before its module is indexed; the
  landing's refresh corrects it.
- *Stored rows* carry `read_with`, so a warm start holds the final reading.

The file's own sub comes first, then a plugin's `stubs()`, then another
file's source. A plugin's word is for what that last step cannot reach, and a
prototype it can reach is not repeated in one: XS subs (Scalar::Util), subs
built at import (Type::Library), a sub of a package no installed file is named
for (`AE::cv`), and exports no list in the source holds (Error's `:try`,
Mouse, MooseX::Types).

A sub's prototype is its package's: a file of two packages that both declare
`on` keeps two. A typeglob assignment gives a name one too: `*on = sub (&) {
… }`, `*on = \&other`, `*on = *other`, `*{"Pkg::on"} = …`, one of a list of
globs, and a ternary whose arms are any of these, where either one's prototype
counts. One under `local` does not: it is gone before later code compiles. perl reads a call
by the prototype in force when it compiles the call, so the file's own calls
are read with it only where a `BEGIN` block above them did the assigning.
Other files are told of every one, because the file has run by the time they
compile. Two shapes are missed: a name worked out in a loop
(`TODO(glob-prototype-computed-name)`), and a glob given an imported sub, which
the file's own calls are read with but other files are not told of.

Cost (2026-12-27, 6,832 CPAN and core files plus 3,292 they use): 208 files
read again in 2.4 to 2.9 s of a 45 s cold index, 0.3 s of it asking, and none
on a warm start. `--check` wall and peak memory do not differ from the commit
before it over three runs (199 s against 204 s, 3.8 GB both).

A file read again makes no other file owe a reading, so the step ends. The gap
this leaves: where a misread call had hidden a `sub` or an export list from
the build, files that need that sub's prototype find it only when something
else moves.

Whether `sub f($)` is a prototype or a one-placeholder signature is the
grammar's reading: `signatures` mostly arrives through a re-importing module,
so no in-file check can answer it.

**Multimethod dispatch is an unexplored generalization, not started.**
`ReturnExpr::UnionOnArgs { branches: Vec<(ArgGuard, ReturnExpr)> }` is
already a dispatch table keyed on `ArgGuard` (arity-based today). Dispatch
on the runtime types of multiple arguments — C++ overload resolution's
selection-among-declared-signatures shape, or a Perl plugin declaring an
arg-type→impl table — would generalize `ArgGuard` to a type-tuple pattern
matched against `q.arg_types`, reusing `UnionOnArgs` and the `Arg(n)`
positional witness with no new dispatch machinery. No code implements this;
it is future direction, not a tracked open fork.
