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
    slots: SharedSeq, // prefix, then the rest group, then the suffix
    rest: u32,        // how many slots the rest group is; 0 = exact length
    suffix: u32,
    pub form: ListForm, // values (`@a`, `(1, 2)`) or a reference (`[…]`)
}
```

A positional container is a prefix, a rest group repeated any number of
times, and a suffix. The slots are one shared list, so a walk over a
sequence's parts is one walk over one list; `prefix()`, `rest()` and
`suffix()` slice it. `form` is set where the value is produced: a list,
`@a` and `return @rows` are values, `[…]` and `\@a` are a reference; it
is what a list read counts by. `ArrayRef` stays the one spelling of an
array nothing is known about.

Placed at the END of `InferredType` so cached-blob bincode variant
indices stay stable; new variants always go at the end and bump
`EXTRACT_VERSION`.

### Sequences absorb; they merge only past the union cap

The containers follow the union ruling: below the cap of 4, arms that
nothing sits above stay arms. So two sequences join in three steps
(`types.rs::join_precise`, `merge_seqs`, `merge_sequence_arms`):

1. **Absorb.** One side whose layout admits the other's takes it in, slot
   by slot: a list admits a tuple, two tuples of one length are one tuple
   (`(Int, Str)` and `(Str, Int)` join to `(Int|Str, Int|Str)`, as two
   hashes with one key set join key by key), `ArrayRef` admits every
   sequence. "Admits" is "the structural merge of the two has this side's
   layout" (prefix, rest group and suffix lengths, `merged_layout`).
2. **Otherwise two arms**, lengths intact: `(A, B) | (A, B, C)`. Reads
   distribute over arms, so a destructuring or an index reads the join of
   what each arm answers.
3. **Past the cap, merge.** Where a union of more than 4 arms widened to
   `Unknown`, its sequence arms of one form merge into one (traced as
   `Widening::Sequences`), so the answer stays a typed sequence.

Which of the three a join takes is read off the layouts alone, never off
what the slots hold. A recursion's join is solved on its shapes' heads
first, each slot a placeholder (`recursion.rs::Graph::join_skel`), so a
head that depended on its slots would be one head there and another once
the slots are known: the join of two recursions through a list would not
be the value joining them again gives, and a loop's passes
(`rechase_recurring`, `pass_round_loop`) would never agree. Every head the
join builds is a function of its arms' heads.

The structural merge: exact tuples of one length merge slot by slot;
otherwise the common prefix and the common suffix merge slot by slot and
everything between (a longer side's extra slots, every rest) is the rest,
group slot by group slot where every side holding anything there is a rest
of one group size over the same prefix and suffix, else one slot joining
all of it. A slot nothing types is an `Unknown` slot, so its neighbours keep
their types; a rest of one unknown slot and nothing else is `ArrayRef`. A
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
name (`{id} | {id, name}` reads `{ id: Int, name: Hopefully<Str> }`, joined
with the other side's rest value when it has one), and the reads that go
past what a length proves. It dispatches, completes and hovers as `T`
(`class_name`, `receiver_arms`), a `defined` guard strips it
(`defined_part`), and joined with `T` it stays `Hopefully<T>`; joined with
undef it is `Optional<T>`, which says more. It is never a setting's doing:
the strict reading is the opt-in lints `unchecked-index` /
`unchecked-key`, which read the mark, and the type is the same with the
lints on or off. An optional shape key (`array{a?: int}`, `NotRequired`) is
a key whose slot holds `Hopefully<T>`, not a flag.

### Reads

All of them live in `model/file_analysis/list_reads.rs`.

- **An index** (`Seq::element_at`): a prefix slot is proven `T`; past the
  prefix the read reaches the rest slot at that place in the group, and
  every suffix slot that could land there, as `Hopefully<…>`. Past either
  end of an exact tuple it reads `Undef`. A negative index reads a suffix
  slot as proven; past the suffix it reaches the rest and the prefix slots
  that end could fall on, hoped for.
- **A key** (`key_value`): a named key is proven; a key the shape does not
  name reads its rest's value, hoped for, where the rest says more than
  `Unknown`. Through a hoped-for container both are hoped for.
- **`Element` / `Key`** (iteration): any slot's value, or a keyed shape's
  values; positions are `Numeric`, a keyed shape's keys `String` joined
  with its rest's key. The list is there when it is iterated, so neither
  is hoped for.
- **`Tail(n)`**: the list from slot `n` on, the slurpy target of
  `my ($a, @rest) = …` (`Extraction::Slurpy(n)`). Past the prefix one rest
  slot holds anything the rest or the suffix may.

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
class constants) is written by its declaration alone and stays closed. A
pack writes an open tuple in its tuple carrier ending in `…`
(`array{string, string, …}`), as it writes an open shape.

**Measuring.** The build records one entry per written element; the read
measures them (`Seq::measured`). A list of values (`@a`, `return (1, 2)`,
`return @rows`) splices its slots in, a hash of values (`%h`) its pairs,
and a reference (`[…]`, `{…}`, `\@a`) or anything else is one value.
After an entry of unknown length the rest are a suffix; after two, one
rest slot holds what lies between. Array literals, paren lists and the
argument window `@_` (`passed_window`) are all measured, so `f(@pair)`
places its arguments where Perl does. `list_values` is the same count
read where a list is read (`list-in-pairs`): a list of values its length,
a hash twice its keys, one of unknown length `Even` for pairs or `Any`.
An entry whose type says nothing counts as one
(`TODO(unmeasured-call-entries)`).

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
dereference (`@$xs`, `@{ $h->{items} }`) iterates the reference. `map EXPR,
LIST` opens no scope, so its `$_` stays unbound.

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
Perl's `$x->{k}` and `$x->[0]` are. A key or index that is not a literal
drills nothing. PHP writes every subscript as a key (`$a[-1]` is the key
`-1`, not the last entry), and a key read of a list reads its positions as
keys where the lattice makes a list a map.

### Each language writes its containers

A label asks the language how it writes a container
(`LanguageConventions::carrier_spelling`, reached by the renderer through
`TypeWords::carrier`), by kind: a list of one type (no prefix or suffix, a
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
(`extend_in_place`):

- an append extends an exact list (the values measured, as a list reads
  them) and joins into the rest of one that has one;
- a literal index sets its slot; one past an exact list's end appends;
  one further leaves holes, so the list becomes a list of what it held;
  a negative one counts from an exact list's end;
- a computed index, or a literal one the list cannot place, joins its
  value into every slot it may be and the rest;
- `shift` drops the first prefix slot (the `Tail(1)` read), `pop` the
  last slot of an exact list or the suffix.

A bare `my @a` / `my %h` declares the empty list or map, and an empty
literal (`[]`, `{}`, PHP's `[]`, Python's `[]` and `{}`) is one, so the
writes after it grow from nothing; an escape opens it. Whether a write ran is the CFG's: past a
branch or loop holding it a join folds the arms. At a loop head, list
arms merge structurally (`merge_list_arms`, pick 25) instead of staying
union arms, so `my @q; for (…) { push @q, User->new }` settles on a list
of `User` in two passes; a read under a write whose base is the head
still being solved is untyped until the head's passes say what stands
there (`LoopPass`). A member's slot has no order of writes: its methods run
in any order, any number of times, so its writes are laid over the
slot's value again until they add nothing, and the lists a push
lengthens merge as at a loop head (`lower_extensions`).

A pack states the same deltas in its query document. A subscript write
is a `@flow.place` whose `@expr.drill` names the hop: a literal key or
index as on a read, a `@drill.computed` key (`WriteKey::AnyEntry`, a
computed key on a map and a computed index on a list, since `$a[$k]` and
`xs[i]` do not say which) or a `@drill.append` (`$a[] = v`). A call that
edits a list or map in place is an `@edit.<what>` over its `@edit.list`:
`append` / `prepend` a value at an end, `shift` / `pop` one off, `extend`
by a list's values, `insert` at a position the call computes (`splice`,
`xs.insert(i, v)`: how many values it holds is unknown after), `clear`,
`merge` a map's keys (`d.update(e)`), `default` a literal key
(`d.setdefault('k', v)`) and `reorder` (the sorts: the same values, each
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

### Walker emits on `Variable`, projection lives in `resolve_expression_type`

The walker pushes one `Variable{name, scope} + InferredType(Sequence(…))`
witness per array, deferred to a post-fold pass
(`emit_array_push_witnesses`) so method-call return types are
resolvable by the time each contribution is queried.

`resolve_expression_type` gains an `array_element_expression` arm
that queries the array's witness and projects via `element`.
Cursor-context completion falls back to this arm when no witness is
recorded at the node's span; `method_call_invocant_classes` (hover,
dispatch) reads the same witness tree-free, through
`expr_type_at_span`.

No new bag attachment was needed. `Variable{"@arr", scope}` is
already the canonical store; tuple-shape sequences ride a richer
payload there. `Container(ArrayId)` and `SequenceAccess(Span)`
attachments earn their entry in later phases when cross-method
contributions and reducer-time projection become load-bearing.

### List operators would ride a `SequenceTransform` payload

Proposed shape, not landed — the spike scope was the container only.

```rust
pub enum WitnessPayload {
    // … existing
    SequenceTransform { source: WitnessAttachment, op: SeqOp },
}

pub enum SeqOp {
    Map(WitnessAttachment),   // block's last-expr; its type is the new element
    Grep,                     // preserve element type, lose precise length
    Sort,                     // identity on element type AND shape
    Reverse,                  // reverse a Tuple; identity for Homogeneous
    Flatten,                  // `(@x, @y)` and splat contexts
}
```

A `SequenceTransformReducer` would claim the payload, recurse on
`source` via the registry, and apply the per-op rule. Nested
operators (`map { … } sort grep { … } @names`) would be nested
witnesses; the reducer would materialize innermost first.

New operator (`first`, `pairs`, `pairmap`) → one `SeqOp` variant +
one `match` arm, once this lands.

### Top-level scripts seed `current_package = Some("main")`

`Builder::new` seeds the implicit package. Without it, top-level
`Mojolicious::Lite` scripts never recorded their `use` lines in
`package_uses` and `Trigger::UsesModule` plugin triggers never
fired. Matches Perl's runtime semantics — every script starts in
`main`.

Hash-key owners on top-level subs carry `Some("main")`.

## Where this is going

Map / grep / sort / reverse / flatten lands as the `SequenceTransform`
shape above plus the reducer — concrete next step. Then
`Container(ArrayId)` for cross-method contributions (the
`$self->add(...)` / `$self->kids->[0]` split-sub case). Then
framework synthesis (`has 'kids'` returning slot shape).

Each extends the data model without retrofitting consumers.
`prompt-sequence-types.md` carries the per-phase scope.
