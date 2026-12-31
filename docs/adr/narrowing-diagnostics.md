# ADR: Narrowing / Optional diagnostics

The flow lattice (`flow-narrowing.md`, `optional-types.md`) was built for
hover/goto precision; its payoff is **bug detection**. A value's type now
answers "are you `undef` here?", "might you be?", "are you the class this
guard tested?" — and a diagnostic is just a consumer that asks. Every fire
reads `inferred_type_via_bag` / a narrowing witness at the use point and
asks the *type*; none match syntax (rule #10), so a new narrowing shape
they can't yet see is a silent miss, never a false positive.

## Two seams, not one pass per diagnostic

Every diagnostic routes through one of two `FileAnalysis` reads:

- **`deref_receiver_sites`** — every deref whose receiver is a variable
  or a part of one (a `Subject`), paired with the receiver's narrowed type
  at the use point. `undef-deref` (D1), `optional-deref` (D2),
  `unchecked-index` / `unchecked-key` (a `Hopefully<T>` receiver, coded by
  the read that left it, `FileAnalysis::hoped_read`), and
  `deref-shape-mismatch` (D6) are filters over this one stream. Method-call
  and `$x->{k}` receivers come from refs; array (`$x->[i]`), code
  (`$x->()`) and through-a-place hash (`$x->{a}{k}`) derefs carry no ref
  naming their receiver, so the builder records them as `arrow_deref_sites`
  and the seam merges the two sources — `DerefForm` is the common currency.
- **`guard_redundancies`** over build-recorded `guard_sites` — the
  redundant/contradictory-guard verdicts (D3/D4).

A diagnostic that needs a new fact extends a seam; it does not grow a
parallel walk. A check reaches a seam through an input it declares
(`checks-declare-inputs.md`): the seven on `deref_receiver_sites` read
`Derefs`.

The structural-shape lint follows the same law: `unknown-hash-key` reads
the `closed_shape_key_typos` / `projected_key_typos` seams (variable-base
and expression-base spellings; `docs/adr/structural-shapes.md` owns the
shape and trust-gate semantics), and the adapter only renders the
`KeyTypoSite`s they return.

## D1 is the only always-on lint; the rest earn trust

`undef-deref` is always-on `WARNING`: the lattice says the receiver *is*
`Undef` (the negative side of a `defined`/`blessed` guard), not *may be*,
so its confidence is maximal. Only a site that dies on undef fires D1 or D2
(`DerefSite::dies_on_undef`): a method call or a code call always does.
Every receiver in the stream is a variable or a part of one, and an element
access through one autovivifies it (`my $x; $x->{a}` leaves `$x = {}`), so
`->{…}` and `->[…]` die only where the CPAN `autovivification` pragma says
so. Its bits are lexical hints on the scope lane (`LexicalHint`, switched by
`frameworks/autovivification.rhai`, the lane `strict 'vars'` uses): a store
whose vivification is off dies, and a fetch, `exists` or `delete` dies when
its category is off and `'strict'` is on. Which category an access falls in
is read off its syntax (`cst::vivify_context`, the outermost access of its
chain); perl decides lvalue-ness per op (a sub's arguments are lvalues,
`join`'s are not), so a context the syntax can't place counts as fetch or
store and dies only where both would. The builder decides it where the
hints are in force and mints it on the site; elsewhere the element derefs
stay in the stream for D6.
Everything else ships behind a default-off `DiagnosticOptions` flag
(`optionalDeref`, `redundantGuard`, `derefShape`, `uncheckedIndex`,
`uncheckedKey`, `misspelledClass` (`docs/adr/class-tests.md`),
`unresolvedMethodCrossFile`), mirrored as `--…` CLI flags. They graduate
to default-on per code once the gold substrate and real projects show no
false-positive flood; `unresolvedMethodCrossFile` promotes last, because
cross-file classes carry the codegen/XS methods the static walker can't
see, exactly the surface a
cross-file unresolved-method lint trips over.

## The verdict is the model's, the wording is the adapter's

`FileAnalysis::deref_verdict(site)` decides everything a deref lint says:

- `undef: Option<UndefAtDeref>`: the receiver is undef (D1), may be (D2), or
  was read where nothing proved it present (`Unproven`, coded by the read).
  It reads `Value::undefness()`, the closed answer the value itself gives
  (`src/solver/value/questions/verdicts.rs`), so an open value (`Foo|…`) is
  `Unsaid` in one place and no lint takes a possibility for a proof.
- `takes: UseVerdict`: D6, arm by arm. An arm dies where
  `InferredType::admitted(needs)` leaves nothing of it, the same step
  narrowing applies past a use. A blessed object may overload any deref, so
  it is never a mismatch, and an open receiver claims nothing. A method call
  dies on a reference nothing blessed and on a plain number
  (`FileAnalysis::method_verdict`, `docs/adr/argument-needs.md`).

`DerefSite::receiver_ty` is private to the model: an adapter cannot match on
it. The guard lints (D3/D4) read the same `undefness()`.

## Build-recorded, because recognition is CST-bound

`guard_sites` and `arrow_deref_sites` are populated in the builder and
ride `FileAnalysis` (serde, cache blob), because the facts they hold are
recognized by walking the tree — guard conditions by the narrowing
recognizers, arrow derefs by the `array_element` / `coderef_call` visit
arms — and query-time is tree-free. A `GuardSite` is the query-time
projection of a recognized guard: subject, predicate, polarity
(`asserts_when_true`), and the point at which to read the subject's *prior*
(un-narrowed) type — the guard's own location, before any narrowed region,
so the read can't see the narrowing the guard itself produces.

D3/D4 then compare prior-vs-predicate on confident types only: an absent
or merely-`Optional` prior leaves the guard meaningful and is skipped.
Whether the prior is an instance of the tested class is the value's to
answer (`Value::isa`, over the asker's class order): always when every arm
is under it (`$x` typed `Foo`, guard `isa('Base')` where `Foo` ⊆ `Base`),
never when every arm is unrelated to it, and unsaid otherwise. Unsaid
covers a downcast (the subject is the base, the guard tests a child), arms
that disagree, and a class with an ancestor nobody declares: with
`package Foo; use parent 'Not::Installed';`, `Foo->new->isa('Bar')` may
well pass, so it is not reported. Parents worked out at run time (`extends
$base`) count as undeclared, by the one question `unresolved-method` asks too
(`ancestry_closed`), and a class with an `isa` of its own is not judged.

`ref($x) eq 'Base'` and `blessed($x) eq 'Base'` narrow as an `isa` does and
ask something else: the guard's `ClassTest` says the object must be of Base
itself. With every arm below Base the test never passes
(`Value::is_never_exactly`), and it is never sure to pass, because a type
names the class an object has at least.

A type names the class a value has at least, and its own class may be one
below. So "never" also needs that no known class sits under both.

## D5 is D3 on a narrowed prior

Redundant re-narrowing (two guards, same subject, same type, no
intervening invalidation) needs no separate path: the first guard's
narrowing witness *is* the subject's prior type at the second guard — it
survives precisely because no reassignment truncated it (the truncation
scan of `flow-narrowing.md` is what keeps it alive) — so D3 already flags
the second guard. Pinned by `d5_sequential_renarrow_is_flagged_by_d3`.

## Under-narrowing is the friend

The narrower deliberately under-narrows (conservative truncation), so
these diagnostics *miss* some real bugs but never *invent* one. That bias
is load-bearing: never tighten the narrower to catch more bugs at the cost
of a false `Undef`/`Optional`, or every diagnostic built on it inherits
the false positive.

## C/C++ applicability

These diagnostics are Perl-only *today*, and the split is by **fact
source**, not by language name:

| Code | Fact source | C/C++ status |
|------|-------------|--------------|
| D1 `undef-deref` | `deref_receiver_sites` + `Undef` narrowing (guard negation) | ⬜ needs cpp-narrowing layer |
| D2 `optional-deref` | `deref_receiver_sites` + surviving `Optional` | ⬜ needs cpp-narrowing layer |
| D3 `redundant-guard` / D4 `contradictory-guard` | `guard_sites` + prior narrowed type | ⬜ needs cpp-narrowing layer |
| D6 `deref-shape-mismatch` | `deref_receiver_sites` + `ref…eq`-proved rep | ⬜ needs cpp-narrowing layer |
| D8 `unresolved-method` (cross-file) | method resolution (`receiver_classes` + MRO) | ⬜ parked on a macro-cleanliness valve |

**D1/D2/D3/D4/D6 have no cpp facts.** The whole narrowing tier is a child
of `builder` (`src/builder/narrowing.rs`) — the single tree-sitter
consumer for Perl (rule #1). It recognizes Perl sigil places
(`$self->{x}`), Perl guards (`defined`/`blessed`/`isa`/`ref…eq`), and
lowers them to `InferredType::Optional`/`Undef`. The C/C++ path is
`query_extract` (skeleton IR), which never runs `build()` and so mints
none of the `deref_receiver_sites` / `guard_sites` / `arrow_deref_sites`
these seams read. Cross-language narrowing *facts* do exist on the pack
side — the `narrow_guard` pack hook already refines a receiver inside
`if (dynamic_cast<Derived*>(b))` / `std::optional` engagement blocks
(`cpp_dynamic_cast_guard_narrows`) — but that is the hover/goto **type**
tier. The **diagnostics** tier on top of it does not exist: nothing pairs
a cpp deref with a proven-`nullptr` / disengaged-`optional` receiver, and
nothing records cpp guard sites for redundancy. Enabling D1/D2/D6 for cpp
needs a nullability layer that lowers `nullptr` comparisons and
`std::optional` engagement state into the same `Undef`/`Optional` lattice
along cpp control flow; D3/D4 need cpp `guard_sites`. Until that lands,
fake-enabling them ships a diagnostic that never fires (best case) or
fires on facts it never validated (worse) — so they stay off, not faked.

**D8 (`unresolved-method`) has the facts but not the safety.** Unlike the
narrowing tier, cpp *does* resolve everything D8 needs: a receiver types
to its class (`Foo f; f.b()` → `expr_type_whole` = `ClassName("Foo")`,
verified), classes mint `SymKind::Class` symbols, and inheritance edges
ride `PackageFacts::parents`, so `resolve_method_in_ancestors` + the
`class_has_unresolved_ancestor` honest-silent valve both work — the
unscanned-base case (`struct D : Ext` with `Ext` in an un-indexed header)
correctly stays silent. The blocker is **macro member-injection**: a
`#define DECL_RUN void run();` (or a `Q_OBJECT`-style macro from an
unscanned header) inside a class body injects a member the skeleton walker
never sees, so a call to that present method reads as absent and
`class_has_unresolved_ancestor` does not fire (verified false positive).
The class body span is available (the `Class` symbol span and the body
`Block` scope both cover the full multi-line body), so the sound valve —
"stay silent for any class whose body contains a macro/opaque token" — is
buildable; but classifying "member-injecting macro" across every spelling
(object-like macros from unscanned headers surface as bare unknown
identifiers) is a precision knob that must be calibrated against the
macro-heavy real substrate (spdlog/fmt/onednn) before it can be trusted.
That calibration is the deliverable, and it is its own slice — see
`docs/PARKED.md`. The diagnostic reuses no per-language shape: the gate is
a fact the language's document states (as `@scope.sub.implicit_receiver`
states receiver elision), not a `lang == cpp` branch, so wiring it is
mechanical once the valve is sound.

## Forward work

- **D7 — `Optional` into a non-optional sink.** Blocked on declared sink
  types: without a non-optional return/param/slot there is nothing to
  violate. Unblocks when the `param_types` / signature-return work lands;
  then it is a one-pass compare of the source `Optional` against the sink.
- **D9 — dead code after exhaustive early-exit.** Needs a control-flow
  reachability pass (the lattice proves the *type*, not the
  *unreachability*); none exists. D4 already catches the dead *guard*, so
  the D9-only signal is the dead *block*.
- **Rep `ref…eq` redundancy in D3/D4.** D3/D4 evaluate `isa` (class) and
  `defined` predicates; a `ref($x) eq 'HASH'` guard on an
  already-hash-shaped subject is recognized but not yet folded to a
  verdict. Same shape as the class case, on `RepKind` instead of MRO.
- **DBIC column hash-deref (`$row->{col}`).** `$row->{col}` where `$row` is
  a DBIC Result class and `col` is one of its `Bridged` columns — a column
  isn't a hash slot, so the deref is `undef` (the author meant `$row->col`).
  Same thesis (ask the invocant type; the row answers "my columns aren't
  slots"); the detection seam is TODO-marked at
  `FileAnalysis::closed_shape_key_typos`.
  **Blocked on HashRefInflator tracking**: with a `HashRefInflator` result
  class, find/search return plain hashrefs where `$row->{col}` IS valid, and
  we don't model that override yet — so the warning must gate on NOT-HRI first.
