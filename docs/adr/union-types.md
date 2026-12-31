# ADR: Union types and the one join

`InferredType::Union(UnionArms)` is `A|B`: a value that is one of several
types no single type sits above. It exists because the folds that read a
value's arms (return arms, ternary and `||`/`//` arms, slot writes,
hash-key values) need a total join, and a fixpoint over cycles (the
whole-program engine) needs that join on a finite-height lattice.

## The join

`types.rs::join(a, b, order)` is the one least upper bound; every fold
reads it, through `join_all` / `join_return_arms`. It is total:

- equal → that type; `Unknown` beside a typed arm leaves the typed arms
  open (`X|…`, §Open unions), and alone it stays the lattice's top
- `Never` is the identity: an arm that does not complete drops out
  (`join(Never, T) = T`)
- an `Undef` or `Optional` arm makes the result `Optional<the rest>`
- otherwise each arm folds into an arm it joins precisely with
  (`Core::precise`: an object over a hash shape, keyed hashes merged, hash/array shapes coarsened,
  `Bool` into `Numeric`), and the rest stand side by side as a union

`None` is bottom (no evidence) and is never produced by a join of
two types; `join_all` answers `None` only for no arms. `Never` is not
`None`: it says the expression leaves, and only an evaluation answers it
(`WitnessAttachment::is_evaluation`). A slot that would hold only `Never`
holds nothing, and arms that all leave beside an undef arm are `Undef`
(`docs/adr/cfg-tier.md` §Effects).

Every language's null literal (PHP and C++ `null`/`nullptr`, Python
`None`, R `NULL`, Perl `undef`) types as `Undef`, and each pack spells it
back in its own word (`X|None`, `X|null`). An `Undef` arm says only that
the value may be absent, so beside an arm that came back untyped
(`tags::FACT_UNTYPED_ARM`: a flow the registry could not type, or a data
member declared with a type the pack cannot read) an all-`Undef` answer is
no answer, and a typed answer stays open beside it (`X|…`, §Open unions):
a return arm or a member write that came back untyped is an arm like any
other. An arm a cycle guard cut came back through the fold itself
(`return __SUB__->($n - 1)`) and is not counted. A place's writes are not
counted this way: which write a read sees is the window's to say, and the
flow joins keep what an untyped path leaves open. The `||`/`//` fallback
with no left in sight stays closed: writing the fallback says the author
expects it to run. An `Undef` stated on the attachment itself (a guard)
still stands, and a declared bound still caps what is left
(`docs/adr/declared-bounds.md`). A member's class-wide writes are arms of
one value and join. Regions guards prove hold together instead
(`docs/adr/both-classes.md`).

The join sees no inheritance: `Kid|Lib` keeps both classes
(`docs/adr/exact-classes.md`). What covers what is asked where a value
leaves the registry, through `TypeOrder::ancestry`, which answers about one
class at a time: a class with everything above it. A `BagContext` answers
through the local + cross-file isa seam (`ancestry.rs::ancestry`).

## Open unions

`InferredType::Open(known)` is `X|…`: on some path the value is one of
`known`'s arms, and on another it is something nothing could name. `join`
builds it, and only `join`, wherever an `Unknown` arm meets a typed one, so
every fold that reads the join (control-flow joins, return and ternary arms,
slot writes) answers the same shape:

- `join(X, Unknown) = Open(X)`; `join(Open(X), Y) = Open(join(X, Y))`
- nothing known is not open: with no value arm the join is `Unknown`, and an
  `Undef` arm beside one nothing names says nothing of what the value is
- an open value a join makes carries no `Optional` or `Hopefully`: the `…`
  may be undef or missing as much as anything, so `join(Open(X), Undef) =
  Open(X)`. Kept, the mark would be there or not by whether the unnamed arm
  met the undef one before any known arm did. A read of a place not proven
  present marks what it reads all the same (`InferredType::hoped`, the mark
  on the known part): `[-1]` on a stored `[Item->new, 3]` reads
  `Hopefully<Numeric|…>`, and the next join drops the mark again
- past the width cap the known arms widen as a closed union's do, to
  `Unknown`
- what stands beside the known arms is a fact of the open type (`Beside`).
  `Overload` is what an operator gives where an operand may be an object whose
  class overloads it (`$n + 1`, `build/builder/operators.rs`): every check
  takes it as the guess it is, and a person is shown the known arms alone,
  since that is what the operator gives everything else. `Anything` is every
  other `…`, and in a join it wins. `Undef` and a missing key are said beside
  an `Overload` (`Maybe<Numeric>`), and a use or a test names nothing more of
  one: `"$n"` makes no `String` of it

A known arm is a real possibility, so what reads ONE possibility reads it:
completion, navigation, the per-arm unresolved-method hint ("which `$x` may
be"). Nothing claims the WHOLE value from it: `class_name()` is `None`, it
is never provably undef (`may_be_undef` is false), a bound `fit` is
`Undecided`, and an open receiver has no single dispatch edge
(`ReceiverClasses::single`, `ReceiverArms::Open`). A class ladder walks on
past an open rung as past an untyped one, and an open plain-axis answer
yields to later rep evidence as an untyped one does. Display spells it
`X|…` in every language.

## Per-language subsumption

The join's core (equality, the union and its canonical form, undef,
`Unknown`, the cap, structural shape merges) is the same in every language.
What differs is which family of types one language's values let absorb
another, and that is a closed set, `Subsumption`:

- `ObjectAbsorbsHash` — an object over a hash shape is the object. Perl
  (a blessed hashref). Not PHP, where an array and an object are distinct.
- `BoolIntoNumeric` — `Bool` folds into `Numeric`. Perl (`1`/`''`), Python
  (`bool <: int`), C++ (promotion), R (logical arithmetic).

A language declares its set as data: Perl in `conventions::PERL_CONVENTIONS`,
beside its other conventions, and a pack on `LangPack::lattice`. The model
cannot see the packs, so the build layer registers each pack language's
set by id with its other conventions (`conventions::register_conventions`,
from the driver registry and from each pack analysis); Perl's is declared, never registered. Every
reader, the Perl builder's fold included, asks `lattice_for(language)`,
and a `BagContext` reads the set of the analysis it queries
(`lattice_for(&fa.language)`). Nothing is stored per file beyond the
language id the analysis already carries, and a cross-file recursion into
a cached module's bag joins under that module's language. A language
nobody registered holds no rules (and debug builds assert): it never
borrows another language's.
`TypeOrder::holds` is how the join asks; it never asks which language it
serves. A context-free join (`Unordered`) holds no
rule. A new rule is a new variant, and every language's declaration is
where it is decided.

## Canonical form

`UnionArms`' field is private; `join` is the only constructor. Its arms:

- are two or more, sorted by the derived `Ord`, deduped;
- hold no union, `Optional`, `Hopefully`, `Undef` or `Unknown`
  (`A|B|undef` is spelled `Optional(Union[A, B])`, so `optional-types.md`
  holds unchanged; a union of slots not proven present is
  `Hopefully(Union[A, B])`);
- hold every class met, one beside its ancestor too;
- are at most `UNION_WIDTH_CAP` (4) kinds, all the classes together being
  one and all the strings one, and `OBJECT_CAP` (16) classes and as many
  strings, once the join that made them returns.

## The join is a lattice join

The join is idempotent, commutative and associative, and what it answers
absorbs what went in (`join(join(a, b), a) = join(a, b)`): the answer is a
function of the SET of values, so a fold over callers in path order, one
over arms in source order and one over a store's cells agree, and two
spellings of one type serialize to the same bytes (the engine hashes
bincode bytes; there is no `HashSet` in the type).
`file_analysis/join_law_tests.rs` holds it to the laws over generated
values. Each value has one spelling for that: a shape's keys stand in
`key_order` (`SharedKeys::in_order`, whoever makes the shape), a union's arms
in `arm_order` (`UnionArms::of`), a proven key nothing types is `None`, an
array nothing is known of is `ArrayRef`. A container that needs a part with
no value is `Never`, joined alone or beside another, and handed to the solver
it goes through the literal's own constructor (`Core::built`).

One gap is named there: a recursion can come back opened one level
(`TODO(recursion-normal-form)`).

Where a list is a map (`ListIntoMap`), a map's rest that takes numbers
takes in every numbered key that may be missing, and any past the ones a
computed list keeps (`Core::keys_beside_rest`). Two lists that merge forget their positions past
the shorter one, so a map that kept such a position would answer by whether
the lists met each other before they met it. A key the rest does not take
says nothing of the rest's values: `['k' => 1]` beside a built list of
strings says `k` is a number. A rest that takes numbers and other keys too
has one value for both, so every key that may be missing beside it holds
that value as well (`TODO(one-rest-per-map)`: two rests, one for numbers,
would keep them apart).

## Widening

The cap is no part of the join. A union cut to `Unknown` half way through a
fold has forgotten arms a later value would have absorbed (`A1|A2|Int|Str|
Regexp` is over the cap; with their parent `Base` it is `Base|Int|Str|
Regexp`), so no capped join is associative. The join is exact at every depth
and its answer is widened once, when the whole is joined: every union wider
than the cap, wherever it lies in the value. A caller that joins a part of
what it will answer asks for it with no cap (`join_step`, `join_part`) and
caps the whole (`joined_whole`). Whatever
joins more than two values to one answer (`join_all`, a list's slots merged, a
cell's members) is one join, so the same values widen to the same answer
in any order. A widened answer joined again is a new join: `join(join(a, b),
c)` and `join(a, join(b, c))` may differ where one of them crossed the cap.

Two strings `ref`/`blessed` gave (`RefTagOf`) name different subjects, so
they stay two arms, as two lists of different lengths do; merging them to
`String` as they meet would forget the class one of them names, which a
later member may be (`ref $x` with `Foo`, then a `Foo`). They count as one
kind at the cap and merge to `String` past `OBJECT_CAP` of them, and they
print as one `String`. A string that names a class is taken in by that class and by its
ancestors.

A string literal (Perl's, PHP's), a `qw` word or a quoted key is the text it spells
(`Value::Text`), so `$c ? 'x' : 'y'` is `'x'|'y'` and a class name in a string
is that class to a call or a `bless`. `String` takes in every text. Texts
merge to `String` past the same count as `RefTagOf`: sixteen, what classes
have, so a table of class names gives a call the classes a table of their
objects gives, and a text of more than 64 bytes (`LONGEST_TEXT`) is `String` from the
start: a long text names nothing and would ride in every value. An object does
not take in the text of its own class, since a string and an object answer
`ref` differently. An operator on a text (`.`, `lc`, `x`) gives `String`.
Whether a value is a string is `is_string`, never a match on `String`.

A class takes in another only where the order goes one way
(`Ancestry::is_under`): two classes that inherit from each other stay two
arms, or the join would keep whichever it met last.

Two parts that meet again take the first answer: a join of two cells is
itself a cell, named by the pair. A recursion's values share their parts,
so without that a join walks every path through them, and a path count
grows with each level the values hold.

Past the cap, the sequence arms of one list form merge structurally into
one (`sequence-types.md`); a union still too wide is `Unknown`.

No union, wide or narrow, becomes a class none of its members is: two
classes under one parent stay `A|B`, so goto-def reaches both overrides.
A class is weighed against others by the names it answers with
(`TypeOrder::ancestry`), looked up among the members, so a join of many
classes asks about each once and never about a pair.

## Consumers

A union is not a class: `class_name()` is `None`, as for `Optional`, so
no single-class dispatch lane reads one. Rendering spells `A|B`.

A consumer of a receiver's VALUE reads each value the receiver may be —
`InferredType::receiver_arms`: the arms of its defined part, so an
`Optional<A|B>` distributes exactly like `A|B`, and `Optional<Foo>` reads
`Foo` (the dispatch lanes' long-standing leniency; a deref diagnostic owns
"might be undef") — and joins what the arms answer
(`InferredType::join_over_arms`). No consumer matches the `Union` variant
to decide whether to distribute. A call on a union receiver
dispatches on every arm with that arm as the receiver its method sees
(the `Invoke`), a drill (`->{k}`, `->[i]`, element, key, slot) projects
every arm, and so do the query-time member reads (`member_value_type`,
`field_value_type`). An arm that answers nothing adds no evidence, the
same as any other `None`: `$pet->purr` on `Cat|Bird` is Cat's `purr`, the
Bird there a runtime error rather than a type. An arm that holds the
part read with nothing typing it (a key the shape names, a position the
list has) is a value the read may give, so the answer is open beside it
(`ProjectionStep::lands_untyped`): `[] | [$x]` read at `[0]` is no proven
`undef`.

Every per-arm query runs in an opaque frame, so a conclusion bake that
crosses files under a union poisons to a decode instead of minting a
first-answer `Link` for what is a join.

Navigation reads every arm too. `FileAnalysis::receiver_classes(ref,
index, policy)` is the one answer to "which classes does this member
access dispatch on": one class per `receiver_arms` arm that dispatches
(`dispatch_classes_of`), so a receiver dispatches when ANY arm does. The
stamp (`stamp_method_call_targets`) resolves it once (`resolve_receiver`).
Without an index it freezes the whole answer on the ref as a
`FrozenReceiver`: every arm with its own resolution, an empty answer too,
and whether the classes came from the value or from the enclosing-class
guess. With an index it freezes only the single-class dispatch edge: a
cross-file answer on the ref has nothing tracking its providers, so a
union or empty answer stays in the resolution session's receiver memo
(`resolve_receiver_shared`, keyed by analysis copy, ref and lookup),
where the lints after the stamp in one publish read it. A freeze carries
the view it was stamped under (`ReceiverView`) and answers a reader
holding the same view, and under any other view only as
`ReceiverPolicy::Edge`'s single-class edge (`FrozenReceiver::answers_for`);
anything else resolves through the memo. `ReceiverPolicy::Stated` (diagnostics) drops
the enclosing-class guess, so a lint never warns about a class the code
never named. It returns `ReceiverClasses`; a consumer whose answer is one class
(the frozen edge itself, a hash-key or domain owner, an overload family)
asks `.single()` and says why at the call. Every other consumer iterates:

- a member token resolves through one pipeline per class (the accessor
  group an attribute mints, else the `RenameKind::Method` target with its
  pack visibility identity); one class answers itself, several answer
  one `Group`, so references and rename reach every arm;
- goto-def offers each arm's definition; hover shows a section per arm;
- signature help offers each arm's signature, and an argument slot
  expects the join of the arms' parameter types;
- a plugin query hook's call frame carries the receiver as the join of
  its classes;
- the reference matcher counts a union site as a use of each arm's
  member, so `Cat::sound`'s references include `$pet->sound` on
  `Cat|Bird`;
- completion offers the members every class has (`shared_members`), for a
  typed receiver and a text one alike, and so does dispatch-target
  completion.

- the unresolved-method diagnostic checks each object arm on its own:
  `$pet->purr` warns "'purr' is not defined in Bird, which $pet may be".

Rename refuses a union site whose classes it would not all rename. The
matcher records, on each union site it matches, the classes the site
names outside the target (`SiteRewrite::Shared { also_on }`). Renaming `Cat::sound`
from its declaration finds `$pet->sound` naming Bird too, so it refuses
and names the site to rename from. Renaming from that site renames every
arm; a group rename refuses only a site that no member's image covers
(a second site on `Cat|Fish` while renaming `Cat|Bird`). prepareRename
answers the refusal as its error, before a name is typed.

Python annotations mint unions: `A | B`, `Union[A, B]`, `Optional[A]`
(`A | None`). PHP's `A|B`, in code and in docblocks, does the same.

Latest-wins reducers (`ExprReturn`, `SubReturnReducer`) are not joins:
two witnesses on one attachment keep the latest, union or not.
