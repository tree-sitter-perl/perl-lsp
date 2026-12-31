# ADR: Sequence types — positional containers as bag witnesses

`@arr`, `push @arr, X`, `$arr[N]`, list literals, and the list-
context operators (`map`, `grep`, `sort`, `reverse`, splat) are all
positional containers. This ADR is the data model + walker contract;
`prompt-sequence-types.md` is the design corpus for the residual
phases (full shape lattice, cross-method contributions, framework
integration).

## Decisions worth keeping

### `Sequence(Seq)` is an `InferredType` variant

```rust
pub struct Seq {
    slots: SharedSeq, // prefix, then the rest group
    rest: u32,        // how many slots the rest group is; 0 = exact length
    pub form: ListForm, // values (`@a`, `(1, 2)`) or a reference (`[…]`)
}
```

A positional container is a prefix and a rest group repeated any number of
times. The slots are one shared list, so a walk over a sequence's parts is
one walk over one list; `prefix()` and `rest()` slice it. Nothing stands
after the group: with a suffix two lists have no least list over both
(`order-free-solver.md`, L5), so an operation that puts values after a
repeated part (`reverse`, `unshift @a, @b`) folds them into the part
(`Core::folded`). `form` is set where the value is produced: a list,
`@a` and `return @rows` are values, `[…]` and `\@a` are a reference; it
is what a list read counts by. `ArrayRef` stays the one spelling of an
array nothing is known about.

Placed at the END of `InferredType` so cached-blob bincode variant
indices stay stable; new variants always go at the end and bump
`EXTRACT_VERSION`.

### Two sequences join by their layouts

The containers follow the union ruling: below the cap of 4, arms that
nothing sits above stay arms. So two sequences join in three steps
(`solver/graph.rs`: `Core::precise`, `Core::merge_seqs`, `Core::widened`):

1. **Merge.** A list of no known length takes in every list of its form,
   slot by slot, and two tuples of one length are one tuple (`(Int, Str)`
   and `(Str, Int)` join to `(Int|Str, Int|Str)`, as two hashes with one
   key set join key by key). `ArrayRef` is a list of any length of values
   nothing names and joins as one: `ArrayRef` and `(Int, Str)` join to
   `Sequence<(Int|Str|…)…>`. A list never picks the lists whose layout sits
   inside its own: one that two others each admit would join whichever it
   met first (`union-types.md` §The join is a lattice join).
2. **Tuples of two lengths are two arms**, lengths intact: `(A, B) | (A, B, C)`. Reads
   distribute over arms, so a destructuring or an index reads the join of
   what each arm answers.
3. **Past the cap, merge.** Where a union of more than 4 arms widened to
   `Unknown`, its sequence arms of one form merge into one (traced as
   `Widening::Merged`), so the answer stays a typed sequence.

Which of the three a join takes is read off the layouts alone, never off
what the slots hold. A slot of a joined value is a cell of its own, still
being solved when the head above it is laid, so a head that depended on its
slots would be one head there and another once the slots are known: the
join of two recursions through a list would not be the value joining them
again gives. Every head the join builds is a function of its arms' heads.

The structural merge: exact tuples of one length merge slot by slot;
otherwise the shortest prefix merges slot by slot and everything past it (a
longer side's extra slots, every rest) is the rest, a group as long as the
greatest common divisor of every group's length and every prefix's overhang,
each position a lap apart (`Core::merge_seqs`). A slot nothing types is an `Unknown` slot, so its neighbours keep
their types; a rest of one unknown slot, proven present, and nothing else is `ArrayRef`. A
list's values and a reference to one (`form`) never merge: they stay two
arms. A tuple that grows a slot per loop pass or call level (`sub ones {
$n ? (1, ones($n - 1)) : () }`) is stopped by this join, not by a cap:
arms up to 4, then a prefix and a rest.

A written literal keeps every slot, as a hash literal keeps every key: it
is built only when something reads it. Only a prefix an operation computes
(`map`, `x`, a range, a concatenation) is capped, at 64 slots, through one
capped constructor.

### Proven and hoped-for slots

`Hopefully<T>` marks a slot not proven present: a key only some join arms
name (`{id} | {id, name}` reads `{ id: Int, name?: Str }`, joined
with the other side's rest value when it has one), and the reads that go
past what a length proves. It dispatches, completes and hovers as `T`
(`class_name`, `receiver_arms`), a `defined` guard strips it
(`defined_part`), and joined with anything it stays `Hopefully<…>`: absence
is a fact beside the value, so neither undef, `…` nor the width cap's
`Unknown` swallows it (`order-free-solver.md` §The lattice). It is never a setting's doing:
the strict reading is the opt-in lints `unchecked-index` /
`unchecked-key`, which read the mark, and the type is the same with the
lints on or off. An optional shape key (`array{a?: int}`, `NotRequired`) is
a key whose slot holds `Hopefully<T>`, not a flag. A label writes such a key
`a?: int`, the mark on the key and off its type, and a label of keys alone
writes `a?`; every other place writes `Hopefully<T>`.

### Reads

All of them live in `model/file_analysis/list_reads.rs`.

- **An index** (`Seq::element_at`): a prefix slot is proven `T`; past the
  prefix the read reaches the rest slot at that place in the group, as
  `Hopefully<…>`. Past either end of an exact tuple it reads `Undef`. A
  negative index off a list with a rest reaches the rest and the prefix
  slots that end could fall on, hoped for.
- **A key** (`key_value`): a named key is proven; a key the shape does not
  name reads its rest's value, hoped for, where the rest says more than
  `Unknown`.
- **`Element` / `Key`** (iteration): any slot's value, or a keyed shape's
  values; positions are `Numeric`, a keyed shape's keys `String` joined
  with its rest's key. The list is there when it is iterated, so neither
  is hoped for.
- **`Values` / `Slot(n)` / `Tail(n)` / `ListElement`** (`my @a = X`, the
  targets of `my ($a, @rest) = X`, `for (X)`): what a list is given of `X`.
  One rule says which lists `X` gives (`Core::given_lists`, `Value::values`):
  a list its values, a hash its pairs, and any other value, undef and a
  reference included, the list of itself. So `my ($p, @rest) = 0` leaves
  `@rest` empty, never untyped, and `my @a = $x` keeps the undef `$x` may be.
  Past the prefix a tail's one rest slot holds anything the rest may.

`()` gives no values where a list is asked for and undef where one value is.
Which of the two is syntax, so an arm of a choice (`$c ? () : @l`, the die
path of `eval`) states it as it is minted (`Builder::push_branch_arm`),
as a return's arm does by its caller's demand (`tags::UndefArm`).

A `map` whose passes may differ in length has no counted length: each pass
picks its own arm, so what they make is a repeated group as long as every
length is a multiple of. `map { $c ? ($k => $v) : () } @l` stays pairs, and
a hash read from a list keeps keys and values apart wherever its even
positions stay even (`Pairs::of`; what the pairs are named is
[structural-shapes.md](structural-shapes.md) §Keys a list names).

**A list read out of a stored place is open.** An object's slot, a
package variable and a Mojo `has` getter's default are written by code no
file in hand need hold, so a read out of one (`read_from_store`, at the
registry's answer for `WitnessAttachment::is_stored_place` and at
`ReturnExpr::StoredDefault`) gains an `Unknown` rest slot — the escape's
carrier, never a second one — and its length is a lower bound. Every
read above then follows from the shape: an index inside the written
prefix stays proven, one past it reads nothing (no type, never `Undef`),
`[-1]` reaches the unseen rest and is hoped for, a target past the
prefix is untyped, a slurpy tail is an untyped list, and `list_values`
is `Any`. The openness is on the value, so it goes where the value does
(`my $items = $self->items`), and a part read out of a value open this
way is opened where it is read (`InferredType::open_to_unseen_writes`),
which keeps a shape held many times shared. A list written where it is
read (`my @l = (1)`) is all there is and still reads `Undef` past its
end. A call's result is open only when what the callee returns is.
A member of a namespace its language fixes (`MemberSpaces::fixed`, php's
class constants) is written by its declaration alone and stays closed. The
value itself is open beside its parts: Perl's `$self->{k}` joins `…` at the
read, and a pack member with no declared type takes one write of the top
(`FileAnalysis::lay_unseen_member_writes`), so PHP's `public $p = '';` reads
`string|…` and `public $p = null;` reads unknown. A declared type holds
whoever writes it, so such a member reads its declaration. A private
instance member's value stays closed (`private $n = 1;` reads `int`), since
in ordinary code its own class writes it; reflection, a bound closure and
`unserialize` are the ways past that, and are not followed. A
pack writes an open tuple in its tuple carrier ending in `…`
(`array{string, string, …}`), as it writes an open shape.

**Measuring.** The build records one entry per written element, with how
many values its syntax gives (`ListEntry`: the value's edge and an
`EntryGives`); the read lays them out. One function does it for every
list and language, `InferredType::listed`: array literals, paren lists,
list assignment, `return (…)`, what `push`, `unshift` and `splice` add, a
declared tuple, a concatenation and the argument window `@_`
(`passed_list`). The rule is the solver's (`Core::entries` and
`Core::laid_out`, read through `ProjectionStep::Entries`), so a list whose
entries are still being solved is a term of their system and one whose
entries are known is the same read run at once.

A typed entry gives what its type gives, whatever its syntax: a list of
values (`@a`, `return (1, 2)`, `return @rows`) its slots, a hash of values
(`%h`) some number of pairs, a reference (`[…]`, `{…}`, `\@a`) or
anything else one value. The syntax decides only the part nothing types
(`cst::entry_gives`):

- `One`: a scalar variable, an element or key read, a literal, a
  reference, an operator that makes one value. It counts as one value.
- `List`: an array or hash, a dereference (`@$x`, `@{…}`, `$x->@*`,
  `%$x`), a slice by a list of keys, a match, a range, a block's last value, a builtin whose
  table row says it gives a list. It is a list of unknown length, and what
  follows may stand anywhere after it.
- `Call`: a function, a method, a coderef `->()`. It is guessed to be one
  value, so what follows is shown where it is written, and it may be a list
  of any length, so each of those positions is open: `(mystery(), 3, 'a')`
  reads `Numeric|…` at 1 and `String|…` at 2, and `my ($p, $q) =
  (mystery(), 3)` gives `$q` `Numeric|…`. An open value proves nothing, so
  the guess never reaches a warning: `(ext_fn(), User->new)` reads
  `User|…` at 2, never `Undef`.

`laid_out` places entries by the fewest values each may give. A position
is certain up to the first entry of unknown length; past it, every entry
that may stand at a position joins there. The kept prefix is the shortest
length the list may have, and the rest holds what may stand past it. Two
laws hold it (`join_law_tests::a_written_list_grows_with_its_entries`):
the list grows with each entry, so the list an unknown call is in lies
above the list any answer for that call gives; and it does not depend on
which entry is solved first.

A computed list keeps `COMPUTED_SLOTS` positions, a written one all of
them. Where the list ends in a group that repeats, whole groups are dropped
(`kept_before_group`), so what is kept stays in step with the group
(`join_law_tests::a_long_list_keeps_its_group_in_step`; Lean Rules.lean
`cut_mono`). A closed list has no group to stay in step with: cut past the
cap, it does not lie below a shorter list that ends in a group of two or
more, and no cut of it can (`cut_exact_wrong`). So for a closed computed
list of more than `COMPUTED_SLOTS` values the first law does not hold.

The arity an arm is picked by counts a call as written, one value
(`->name($self->x)` picks the setter), and `(a => f(), b => 1)` keeps `b`
a key: both are the same guess, which the window (`CallArg::MayGiveList`)
never turns into a proof, and which stands where the window is passed on
(`$self->one(@_)`, `ReducerQuery::counted_as_written`). A `List` entry
nothing measures is no such guess: `f(grep { … } @x)` may pass nothing, so
the call's count is what is written beside it, or more. `list_values` is the count read where a list is
read (`list-in-pairs`): a list of values its length, a hash twice its
keys, one of unknown length `Even` for pairs or `Any`. A pack's list
element and call argument are one value by its language, and its spread is
a `Splice` that reads an untyped value as a list of unknown length, as R's
`c()` reads each part.

### A loop binds an element

A loop variable holds `Projected { base: Expr(collection), step }` from
where each pass writes it: `Element` for Perl's `for my $x (LIST)`, PHP's
`foreach` value, C++'s range-for and R's `for`; `Key` for PHP's
`foreach` key; `ElementOrKey` for Python, whose `for` and comprehensions
iterate a dict's keys. A pack states it on the collection
(`@flow.element`, `@flow.key`, `@flow.element_or_key`) beside the loop's
`@flow.rebind`; a rebind with no write node (a comprehension's, read before
its `for`) holds through its scope. Perl's loop with no variable binds `$_`
in a scope of its own, a `map`/`grep` block binds `$_` and a `sort` block
`$a` and `$b` (`conventions::TOPIC_VARIABLE`, `SORT_OPERANDS`); iterating a
dereference (`@$xs`, `@{ $h->{items} }`) iterates the reference. The
expression of `map EXPR, LIST`, `grep EXPR, LIST` and `EXPR for LIST` binds
`$_` in a scope too (`ScopeKind::Pass`), which declares nothing: a `my` in it
is the enclosing scope's.

### A class value iterates by its language's protocol

An `Element` or `Key` step over a value that is no container asks the
language's iteration document (`queries/<lang>/iteration`, read into
`IterationProtocol`, threaded to the registry on `BagContext::iteration`).
`through m1 m2` calls `m1` on the collection and `m2` on its return, each
asked with the previous return as its receiver so a template's element
substitutes through; the first chain that answers is the element (Python
`__iter__ __next__`, PHP `getIterator current` then `current`, C++ `begin
operator*`). `class Name element=N key=M` names a class with no source to
chase (Python's `set`, `typing.Iterator`; PHP's `Traversable`), read by its
type arguments; a spelling with fewer arguments than `element` writes the
element alone, last (`iterable<Foo>`). Classes match by identity, so an
unimported `Iterator` is not `typing.Iterator`. PHP's generic spellings
arrive with docblocks, so its class rows answer nothing until then.

### A pack's literals and subscripts

A pack states a container literal on its node (`@expr.shape.list` or
`@expr.shape.map`, which says what an empty one is) and each entry as a
match of its own on that node: a literal `@shape.key` with its
`@shape.value`, a `@shape.value` alone (a computed key, which opens the
shape), a positional `@shape.element`, a `@shape.spread` whose `value`'s
values splice in where it stands (`ProjectionStep::Splice`), or a
`@shape.merge` (`**d`) whose keys the literal can't name. The extractor
emits the same `Composite` a Perl literal does, over each entry's own `Expr`
edge, so a literal costs one edge per entry and no type until it is read.
Where a list is a map (`Subsumption::ListIntoMap`, PHP), a positional entry
beside keyed ones is keyed by the next index, one past the greatest integer
key so far; elsewhere it opens the shape.

A subscript read is `@expr.drill` with its `@drill.base` and a literal
`@drill.key`, zero-based `@drill.index` (negative from the end) or one-based
`@drill.ordinal` (R's `x[[1]]`): a `Projected` edge to the collection, as
Perl's `$x->{k}` and `$x->[0]` are. A `@drill.computed` key or index
reads by its value ([structural shapes](structural-shapes.md) §Reads by a
key's value). PHP writes every subscript as a key (`$a[-1]` is the key
`-1`, not the last entry), and a key read of a list reads its positions as
keys where the lattice makes a list a map.

### Each language writes its containers

A label asks the language how it writes a container
(`LanguageConventions::carrier_spelling`, reached by the renderer through
`TypeWords::carrier`), by kind: a list of one type (no prefix, a
one-slot rest), a tuple (exact, non-empty), a map (no named keys, a typed
rest) and a keyed shape. PHP writes `list<int>`, `array{int, string}`,
`array<string, int>`, `array{id: int}`; Python `list[int]`,
`tuple[int, str]`, `dict[str, int]`; Perl `ArrayRef[Int]` and
`HashRef[Int]`. A kind a language has no spelling for keeps the engine's
(`Sequence<…>`, `{ k: … }`), and so does every other layout (a prefix with a
rest). The formal line hover adds beside a named recursion uses the same
spellings, so the two differ only in their back-references.

### A write is a step in the place's history

Every part write is a delta on its place (`WitnessPayload::Extend`,
`docs/adr/structural-shapes.md`), the end edits included: `push` appends
(`WriteKey::Append`, one delta per value), `shift` and `pop` take a slot
(`Shift`, `Pop`), on a named array, the array a scalar refers to (`@$r`),
or the one an element holds (`@{ $h->{k} }`, `$h->{k}->@*`), which the
edit writes below. What a delta does to the list it lands on
(the solver's `write_one`):

- an append extends an exact list (the values measured, as a list reads
  them) and joins into the rest of one that has one;
- a literal index sets its slot; one past an exact list's end appends;
  one further leaves holes, so the list becomes a list of what it held;
  a negative one counts from an exact list's end;
- a computed index, or a literal one the list cannot place, joins its
  value into every slot it may be and the rest;
- `shift` drops the first prefix slot (the `Tail(1)` read), `pop` the
  last slot of an exact list, or of the rest's group;
- a removal (`WriteKey::Remove`, last on the path: Perl's `delete`, PHP's
  `unset`, Python's `del` and `d.pop('k')`) takes a static key out of the
  shape, leaves every key hoped for under a computed one, and leaves a list
  a list of what it held at no known length. It makes no level: where the
  container is not there, nothing changes (Perl's `delete $h{n}{m}` still
  makes `n`, because the delete reads through it, `lay_vivify`).

Where nothing stands under a write, or something the file does not know, the
write makes the container, and what it goes through says in which form
(`Lands::form`, stated where the write is minted): an array or hash is its
values (`push @a, 1` on a global another file may have filled leaves a
list), a scalar, a slot or an element holds a reference to one
(`push @$r, 1`). The value under the write cannot say it, since it is
unknown exactly where the question comes up.

A store lands where its statement ends (`cst::value_end`), past everything
its right side reads and writes. That is also where the join of a construct
the statement closes lands (`for (…) { push @l, (3) }`), and there the join
is read first and the store last.

A bare `my @a` / `my %h` declares the empty list or map, and an empty
literal (`[]`, `{}`, PHP's `[]`, Python's `[]` and `{}`) is one, so the
writes after it grow from nothing; an escape opens it. Whether a write ran is the CFG's: past a
branch or loop holding it a join folds the arms. A loop head
joins as any other place does: `my @q; for (…) { push @q, User->new }` is
`x = () | push(x, User)`, solved whole, so the head settles on a list of
`User` and two exact lists of other lengths (`@best = ($r, 1, $i, {})` over
`my @best = (1, 2)`) stay two arms. A member's slot has no order of writes:
its methods run in any order, any number of times, so the slot is one
unknown over its own writes, solved the same way.

A pack's empty list is no proof that a loop over it never runs
(`IterationProtocol::empty_is_proof`): a callee may have filled it through a
reference the pack does not see.

A pack states the same deltas in its query document. A subscript write
is a `@flow.place` (a removal also `@flow.remove`) whose `@expr.drill` names the hop: a literal key or
index as on a read, a `@drill.computed` key (`WriteKey::AnyEntry`, a
computed key on a map and a computed index on a list, since `$a[$k]` and
`xs[i]` do not say which) or a `@drill.append` (`$a[] = v`). A call that
edits a list or map in place is an `@edit.<what>` over its `@edit.list`:
`append` / `prepend` a value at an end, `shift` / `pop` one off, `extend`
by a list's values, `insert` past the front (`splice`,
`xs.insert(i, v)`: how many values it holds is unknown after, and the slots before a
written position, `@edit.at`, stay; `array_splice` adds the values of the
list it is given, `@edit.values`; a `splice`
written at the front is the shifts and `unshift` it stands for), `clear`,
`merge` a map's keys (`d.update(e)`), `default` a literal key
(`d.setdefault('k', v)`), `remove` one (`d.pop('k')`) and `reorder` (the sorts: the same values, each
any of them). Perl's `push` / `unshift` / `shift` / `pop` / `splice` are
the same deltas (`builtins::list_end_edit`). The
chain of drills ends at a variable, whose place takes the delta once its
binding is known, and whose write joins past every construct holding it
(`FileAnalysis::assemble_joins`'s `PartWrite`s), or at a member, whose
slot takes it as Perl's `$self->{s}{k} = …` does. Where a list is a map
(`Subsumption::ListIntoMap`, PHP), a key write on a list writes the
position it names, or makes the list a map with that key. A write lands
on each arm of a union and on the known part of an open value.

Which reads hand a value on is each language's (`@flow.escape`): PHP
and R copy on pass and assignment, so only PHP's by-reference positions
(`&$a`, `foreach (… as &$v)`, `use (&$a)`) escape; Python escapes every
argument, alias, stored element and return.

### List operators transform a list at the read

`map`, `grep`, `sort`, `reverse`, `keys`, `values`, `each` and a list
repetition (`(LIST) x N`) are one payload, `Composite::Transform { source,
op: ListOp, pass }`, an edge to the list they are given and the operator to
apply. The registry reads `source` and applies the operator
(`InferredType::list_op`, `list_reads.rs`), so an operator over a list
another file returns reads that file's answer. `map`'s `pass` is the block
or expression one element gives. A `grep` block is the `map` that gives
`$_`, as the block left it, where the block's test held: its `pass` reads
`$_` at the closing brace, in a region the test narrows, so
`grep { $_->isa('A') } @l` is a list of `A`s. A new operator is a `ListOp` variant and
its arm there.

A range (`A .. B`) is closed syntax: one `Numeric` per step (`String` when
both ends are string literals), its length computed when both ends are
written whole numbers, else unknown. Read as one value, a range is the
flip-flop and a repetition a string, so neither is a list there. Read as
one value, a list operator gives what its builtin row states, through the
scalar operator (`return-expr.md` §Demand): `map`, `grep`, `keys` and
`values` their count, `reverse` a string, `sort` nothing typed.

### A slice is a list of element reads

`@a[0, 1]` and `@h{qw(a b)}` are a written list with one entry per key,
each the read `$a[0]` or `$h{a}` makes, so a slice is measured, guarded and
joined as any written list is. `%h{qw(a b)}` is the hash of those keys.
`cst::slice_slots` is the one reader of a slice's keys, for its reads, its
writes and the refs on its key words. Each entry's read is a witness at the
point its key starts: the key's own span holds the key's value.

- **A list slice of an empty list is empty.** `(stat $f)[7, 9]` gives no
  values where the file is missing, not two undefs, and code tests for
  that (`my @st = (stat $f)[7, 9]; return unless @st`). `ListOp::IfAny`
  gives the picks where the list has a value and nothing where it has none.
- **A slice by one key is the element** (`cst::picks_one`):
  `{ size => (stat $f)[7] }` is written for one value. The empty list a
  missing file gives there is not modelled.
- **A key that gives a list** is a run of entries. A range between two
  written numbers is `ListOp::Run`, one read per step; any other
  (`@h{@names}`, `@h{keys %h}`) is `ListOp::Pick`, any number of the
  container's values, each of which may be undef.
- **A computed key that gives one value** (`@h{$k, 'a'}`) is the read
  `$h{$k}` makes (`structural-shapes.md` §Reads by a key's value). An index
  in a variable (`@a[$i, 0]`) keeps its place and types nothing there yet,
  though `$a[$i]` does: `TODO(lookup-by-index)`.

`splice` gives what it takes out, `ListOp::Cut`, never more than the array
has. Where a number is not written it is `ListOp::Grep`, any number of the
values. `delete` is its operand's own read, element or slice. Both, and
`pop` and `shift`, read the container as it stood before they changed it,
through every level above it (`read_as_it_is_taken`).

### Top-level scripts seed `current_package = Some("main")`

`Builder::new` seeds the implicit package. Without it, top-level
`Mojolicious::Lite` scripts never recorded their `use` lines in
`package_uses` and `Trigger::UsesModule` plugin triggers never
fired. Matches Perl's runtime semantics — every script starts in
`main`.

Hash-key owners on top-level subs carry `Some("main")`.
