# ADR: Structural hash shapes — `HashWithKeys`, mutation extension, and the whole-story gate

Hash literals carry their keys in the type: `{ host => 'x' }` is not a
bare `HashRef`, it's a shape — and `->{key}` narrows through it, across
assignment hops, double-drills, sub returns, and imports. This ADR is
the data model + lattice + trust contract; `ROADMAP.md`
keeps the residual phases. Arrays get the same treatment — see
`sequence-types.md`; the two variants share every rule below that
mentions them together.

## Decisions worth keeping

### `HashWithKeys { keys, rest, form }` is an `InferredType` variant

```rust
InferredType::HashWithKeys {
    keys: SharedKeys,          // (key, Option<Held>) in key order
    rest: Option<KeyRest>,     // the (key, value) types of keys it does not name
    form: ListForm,            // values (`%h`, `(k => v)`) or a reference (`{…}`)
}
```

`Vec`, not `HashMap`, in `key_order` whoever makes the shape
(`SharedKeys::in_order`; the order keys were written in is no part of a
shape, and two orders would be two values to every comparison). A key's value
slot is `Option` so an unresolvable value keeps its key in the shape
without claiming a type. In a join it is a value nothing names: against a
typed key it leaves `X|…`, and a key one side lacks is hoped for whether
or not anything types it. Placed at the END of the enum (same rule as
`Sequence`): cached-blob bincode variant indices stay stable; new
variants go at the end and bump `EXTRACT_VERSION`.

`rest: None` is a CLAIM: the key set is exhaustive, an unknown key is
a miss consumers may act on (the diagnostic, completion ranking).
A rest withdraws it — a spread (`%$other`, `%other`, and array
spreads like `@_`: `my %h = (default => 1, @_)` is the
args-with-defaults idiom), a dynamic key, or a widening write means
unknown keys may exist. A rest nothing types is (unknown, unknown); a declaration
can type one (`HashRef[Int]` is a rest of (Str, Int)). Everything
trust-shaped in this ADR exists to keep `rest: None` honest.

`form` says whether the value is the pairs spread into a list (`%h`,
`my %h = (…)`, `return %h`) or a reference to them (`{…}`); it is set where
the value is produced and is what a list read counts by.

### One shape builder, both spellings

`Builder::hash_literal_type` types `{ k => v, … }` AND
`my %h = (k => v, …)` — a list literal assigned to a hash variable IS
the hash literal; its meaning comes from the LHS sigil, so the
assignment visit routes it through the same builder rather than
minting a second path. Pair-walking is separator-agnostic and
positional (fat-comma carries no code semantics — CLAUDE.md), and a
spread occupies ONE list slot, so pairing skips it as a unit.

### The latest value stands

A deref shows how a value is used, not what it is, so it lands as a `Used`
witness the read meets after the fold (`docs/adr/flow-narrowing.md`) and
never as a value beside the shape it reads through. Every value left is one a
write made, so the last write before the read is the answer, whatever it
says: `my $l = [1]; @$l = f()` holds a list of unknown length, not the `[1]`
that is gone.

Return-arm folding stays coarse: arms that are all hash-shaped unify
to `HashRef`, not to a key union — arm disagreement is not a shape
claim.

### Keys a list names

A list read into a hash (`my %o = @_`, `{ @_ }`, `my ($self, %args) = @_`)
is its values taken in pairs, and a pair whose first place holds an exact
string (`Value::Text`) is a named key. So `f(kind => $dog)` read through
`my %o = @_` is `{ kind: Dog }`, not a hash whose every key may be a dog.
One reading does it for every such place (`Pairs::of` in `solver/graph.rs`,
`Value::spread_keys` for a value already known): the named keys, and one
key type and one value type for the pairs whose key has no exact text,
which land in the shape's `rest`. The later pair of one name wins, as in
Perl, and a pair of unknown name may be any key, so a named one may hold its
value too, whichever stands first.

A list still being solved may yet name its keys, so a pair waits for its key
place (a write of it is a term the solver applies, and its merge passes over
a key with no value yet) instead of being filed under `rest` first and named
later: a shape's keys never move from one to the other.

A hash that takes the rest of a list assignment is the same spread, past the
places the names ahead of it take: `HashPart::Spread { of, past }`.

What names nothing: a list of unknown length whose repeated group is not
even (either place may be a key), and a hash given back to a list
(`f(%opts, n => 0)`), whose own names are lost to the one pair type a list's
rest slot holds.

### Drills are `Projected` edge witnesses, not values

```rust
WitnessPayload::Projected { base: WitnessAttachment, step: ProjectionStep }
pub enum ProjectionStep { HashKey(String), ArrayIndex(i32) }
```

"Edges, not values" applied to `->{k}` / `->[N]`: the walker emits the
projection relationship; the registry materializes the base at query
time — where the module index is in hand, so imported shapes project
too — and narrows by the step (`key_value_type` / `element_at`). This
single payload is what made cross-file drill hops work: the chase had
dead-ended only because drill expressions emitted no witness at all.

A `Variable` base scope-walks like the `Edge(Variable)` materialize
arm (the shape witness lives on the decl scope, not the access scope).
Container-form reads (`$h{k}`, grammar field `hash:`) project off the
hash variable's own attachment directly.

### Reads by a key's value

`$h{$k}` and `$x->{$k}` are a `Composite::Lookup` of the container and the
key, each its own `Expr`. An index in a variable is not yet one
(`TODO(lookup-by-index)`). The
read is the join of the parts the key names: one part per text the key may
be, asked exactly as the written key is, and any part, or a missing one,
where its text is not known. So `$class_for{$mode}->new` is `Reader|Writer`,
and `Reader` for a caller that passes `'read'`. The solver has the same rule
as a term (`PStep::Lookup`, `Core::looked_up`): a key still growing only adds
parts, and "any part" is above every named one.

The key's own value is asked for only where the container tells its parts
apart (`is_read_by_key`): of a bare `HashRef` or an untyped value every key
reads alike, and most dynamic reads in real code are of those.

Known limits: a set of more than sixteen texts is `String` (`OBJECT_CAP`), so a
table of more class names gives a call on what it holds no class. A test of
the key (`if ($k eq 'read')`) narrows it, and so the part it reads
(`flow-narrowing.md` §Polarity).

### Canonical `%h` is the one identity for the container spelling

`$h{k}` reads `%h`, not scalar `$h` — same node kind as the deref
form, different variable. The `HashKeyAccess` ref's `var_text`, the
shape witness attachment, and the `KeyWrite` all carry the canonical
`%h`, so the three producers and every consumer agree without
translation. The grammar disambiguates for free (`hash:` field with
`container_variable` vs a plain `scalar` child); the one residual trap
— postfix deref slices — uses field `hashref:` instead, encoded once
in the slice-write arm.

### Mutation is modeled on the shape, not gated away

The route-branding lesson (`brands.md`): an effect on a value
belongs on the value's TYPE, not in consumer-side suppression lists.
`$v->{k} = …` is therefore not a trust break — the walk records a
`KeyWrite` (var, key path, scope, span, RHS span), and the
mutation-extension pass (`witnesses::emit_mutation_extension_witnesses`)
turns them into deltas a read of the variable folds into its shape:

- **A static key or index write sets it.** The key joins the closed
  shape (or the slot is retyped), its value typed from the RHS
  expression; the read drills back typed, and a typo beside it still
  hints.
- **A computed key or index joins its value into every slot it may land
  on**, and the rest it may grow. An escape (the reference handed to code
  we cannot see) or a slice write opens the shape. All six slice
  spellings (`@h{…}`/`%h{k}`, `@$h{…}`/`%$h{k}`, `$h->@{…}`/`$h->%{…}`)
  record an open-switching `KeyWrite`.
- **Whether the write ran is the CFG's.** A part write is a write when
  joins are planned (`Builder::assemble_joins`): past each branch or loop
  holding it a join folds the arms, each arm the place at its end with its
  deltas laid over what came in, so `$c->{port} = 1 if $x` leaves `port`
  as one some path holds (`Hopefully`). A write in a scope nested inside
  its binding's holds only to that scope's end, as a rebind's fact does;
  past a bare block the reset marker says the place is unknown, and past
  a later-running body a `MayBe` join (`docs/adr/cfg-tier.md`).

A write is any place Perl stores through the element, not only
`$v->{k} = …`: `++`/`--`, a list-assignment target (`($v->{k}) = …`),
and a container deref Perl autovivifies through (`push @{$v->{k}}, …`,
`@{$v->{k}} = …`; the array-modifying builtins are
`builtins::modifies_its_array_argument`). A nested write
(`$v->{a}{b} = …`, `$v->{rows}[0]{id} = …`) carries its lower hops,
static hash keys and static indexes alike, as the `KeyWrite`'s `path`
and extends the shape it lands in, `a`'s value here, by the same rules:
a hash hop extends a keyed hash, an index hop retypes a tuple slot or
appends at exactly `len`, and a missing level autovivifies as a closed
shape holding just the written path. A tuple has no holes and no untyped
slot: a missing array becomes a tuple only at index 0 (an untyped value
is an `Unknown` slot), and a write past `len` makes it an `ArrayRef`,
which says nothing about elements.
The RHS types the last hop; a list-assignment target takes its slot of
the RHS. Through an object (`$self->{s}{k} = …`) the
inner shape is the slot's, so the extended shape lands on
`Member{class, s}`, where it joins the slot's other writes.

An empty literal is a shape too: `{}`, `my %h;` and `my %h = ()` are a
closed `HashWithKeys` with no keys, so `my $h = {}; $h->{k} = Foo->new`
reads `k` back typed. The key-typo hint skips an empty shape: a typo
needs a key to have mistyped, and a read before the first write is
usually a loop whose write sits later in the source.

A write is a DELTA, never the grown shape: `WitnessPayload::Extend`
carries the write's key path and its value's type,
at a zero-width span at the write position — the
same temporal contract as TC mirrors: invisible to reads before the
write, latest-wins after. The registry folds a place's deltas when the
place is read (`ReducerRegistry::lower_extensions`): each delta lays its
key over the value standing at its site. Consecutive deltas with no
other witness of the place between them are one segment — the standing
value is read once at the segment's first write and grown in place
through the rest — and the grown shape stands where the segment's last
effective write did. A `Member` is not temporal, so each grown shape
joins the value it grew from, as the slot's other writes do. Snapshotting
the grown shape per write instead held N²/2 keys for N writes to one
hash (FHEM's `73_km200.pm`: 1,664 writes, 7.6 GB to dump one file's bag).

The pass reads nothing: a delta carries its right-hand side as an edge
(`KeyExtension::value`, a `WrittenValue`), read where the delta is
folded, with the index. The deltas sit beside the place, on
`PlaceWrites(place)`, and a read lays them over the place's value only
when that value may be a shape (`InferredType::may_be_shape`), so a
place holding an object reads as if they were not there. Within the
fold a delta grows only the shape standing at its own site. A
right-hand side that reads the place it writes (`$s->{r} = $s`) reads
the reference the write lands in, so it reaches the write again: a
cycle being solved, which answers the name of the place's value, and the
place holds itself (`μT1. { r: T1, … }`, below). A write whose own place
stands under it as such a name (`$self->{k} ||= {}` beside `$self->{k}{$n}
= …`) grows nothing from it, and the frame the name belongs to closes over
the grown arm. A value that may be a pass beside what stands (`{..} | N`)
grows from what stands and is still the pass afterwards
(`InferredType::passes_standing`); where the solver holds the pass, the
write is an operation on its name (`AuxOp::Extend`). A nested write through a hash key is
also filed under the slot's `SlotWrites` bucket (`SlotValue::Extends`),
so a root that reads as an object grows `Member{class, slot}`, decided
at the read. Neither the base nor the value is baked: imported shapes
and imported values fold in at read time.

### Escapes are open-switching writes

An escape — a scalar READ in any non-element-access position: call
argument, RHS alias, invocant — hands the reference to code that may
write any key. A call that only asks about its argument (`ref $r`,
`blessed $r`: `Builder::only_asks`, the rule for what a call writes)
keeps nothing, so the shape stands. Any other test (`if ($r)`,
`defined $r`) still opens it (`TODO(tests-keep-nothing)`: keeping shapes
past those too made Math::BigInt's own solve more than 1.7 times as
dear, for no diagnostic that moved on nine codebases). A deref (`@$r`, `@{ $r }`, `$r->@*`) reads or edits the
referent where it stands and hands nothing on, unless the deref is
itself taken a reference of (`\@$r`). That IS a dynamic-key write, so the walk
records it as a `KeyWrite { key: None }` at the escape span (first
site per variable, by binding — two subs' `my $p` are two variables;
one widening witness covers everything after it) and
the mutation-extension pass opens the shape there: a hash gains a rest
nothing types, and so does an exact list (`[]` is the empty list, so
an escaped `[]` is a list nothing is known of; it stays a shape, so a
read takes it over the closed list it grew from). Temporal: reads
BEFORE the first escape keep their closed shape and still diagnose —
strictly better than the suppression set this replaced. Slice bases
are excluded (a slice read copies values out). Hashes are sharper:
bare `func(%h)` flattens to copies — the callee cannot add keys — so
only `\%h` ref-taking escapes.

An escape has a place. `\%h` (or a scalar read) escapes the whole root;
`\$h{k}` / `\$v->{k}` escapes only that element's place
(`Builder::element_escaped`). Taking the reference vivifies the slot, and the
holder may store anything there, so the pass adds `k` to the container with
an unknown value and leaves every other key closed:
`GetOptions('help' => \$opt{'help'})` makes `help` a key and still catches
`$opt{hlep}`.

### A shape read out of a stored place is open

An object's slot (`Member` Holds), a package variable and a Mojo `has`
getter's default answer through `read_from_store`: the shape gains the
unknown rest an escape gives it, so `my $h = $self->{conf}; $h->{nokey}`
is a key this file never wrote, not a typo, and no closed-shape
diagnostic fires on it. A nested shape read out of the open one is
opened at that read. The rule and its list half are in
`sequence-types.md` §Reads.

### What sets a package variable without an assignment

A package variable holds what it held or anything past each site the file
cannot follow (`Builder::untraced_write_sites`): a call into code (a `sort`
by a named sub among them), a file or text run as code (`require`,
`eval $s`, `s/…/…/ee`: `eval_text::runs_text`), a write through a scalar
reference.
Perl sets a few by itself to report how something went, so each of those
has sites of its own (`conventions::status_set_by`, asked by the name Perl knows the variable
by, so `use English`'s `$EVAL_ERROR` counts as `$@`): `$@` where an `eval`
block opens and at the end of every `eval`, `$!`, `$?`, `$^E` and `$.` at
every builtin, command, glob and line read.
A site sets what it sets as it ends, after whatever runs inside it, so it
stands past every path out of a construct that ends with it
(`Written::opens`): an `eval` that is the last thing of a branch hands the
branch's join an open `$@`. A call in a tried body that dies may have set
the variable first, so its write is among those the body unwinds with. A site opens only what it may set, so an `eval` block whose
code makes no call leaves the other package variables as they were.

### A write through a value read out of storage lands on the slot

A `has` getter returns what its slot holds (`ReturnExpr::StoredDefault`
over `Member` Holds), and the default is one arm of the slot beside every
write to it, so `$self->items` and `$self->{items}` read one value. A
write through a value read out of an object lands on the slot it came
from: through an accessor's result (`push @{ $self->items }, $x`,
`$self->conf->{k} = …`), through a slot read off any expression
(`shift->{s}{k} = …`), and through a scalar declared holding either and
never reassigned (`my $h = $self->{s}; $h->{k} = …`). The build knows the
value was read out of storage (`Builder::stored_root`) and files the
write on the slot's `SlotWrites` as an `Extends` delta with the object as
its receiver; the slot's read takes it when the object is the slot's
class, as it takes a nested write. An accessor's slot is the accessor's
name (`TODO(accessor-result-writes)`). Reads stay open: the writes type
more, they close nothing (`TODO(closed-stored-reads)`).

### The whole-story gate is one clause, naming its modeled replacement

`FileAnalysis::closed_shape_is_whole_story(var)` = a lexical, not
reassigned.

**Lexical**: a package variable (`DeclKind::is_package_variable`: `our`,
an undeclared global, a qualified or forced-`main` spelling) is never the
whole story, because any file can write it. Webmin's bare `our %config;`
is filled by `init_config` in another file, and Foswiki's `%Foswiki::cfg`
by `LocalSite.cfg`; closing their shapes put ~2,200 false
unknown-hash-key hints on Webmin alone. This clause stays until the
shape of a package variable is joined across the files that write it.
**Reassignment** (`reassigned_vars`, by declaring symbol): a Write
targeting the variable itself (`$v = …`, `%h = …`); element writes are mutations,
modeled above. The symbol is the ref's binding, and every variable ref has
one: a qualified (`%Foswiki::cfg`) or special (`%ENV`) global binds to its
`(package, name)` global like any undeclared use. The gate asks by name
through `variable_binding`, which applies the binder's own rule
(`variable_use`), so the asked identity is the one the writes bound. The clause is the trust-gate stand-in for the
unmodeled conditional-reassignment disagreement (`$spec = {…} unless
ref $spec`) plus the unknown-RHS reassignment (`$h = fetch()` — the
bag has no retraction, so a stale closed shape would survive
latest-wins). When a disagreement fold lands, this clause comes OUT
of the gate.

### Keys are shared, never cloned — `SharedKeys`

The key list inside `HashWithKeys` is an `Arc` (`SharedKeys`,
`types.rs`): clone is a refcount, equality takes a pointer fast path
(every site of one literal shares one allocation), and the one mutation
path — folding a place's write deltas at read time — goes through
copy-on-write on a shape the fold owns, so a segment of writes copies
the list it started from once. Serde
delegates to the inner `Vec`, so blobs are byte-identical to the
unshared spelling and the wire format is not a compatibility surface.

Why this is load-bearing and not an optimization: rule #10 makes
consumers take rich `InferredType` returns and project at the call
site. That contract is correct, and by-value transport is what broke it
at scale — a 4.8k-key generated literal (Znuny's vendored
`PDF/API2/Resource/Glyphs.pm`) turned every projection into an O(keys)
copy, N sites x O(keys) across three independent consumers, 9.3 GB and
~35 s of `--check` on one 274 KB file. Sharing deletes the product;
what remains is O(keys) once, linear in the input like parsing it. This
is also why there is NO key-count cap: the cost that motivated capping
was the transport, not the keys, and a cap would have degraded exact
answers to fix a representation bug.

**Known boundary:** sharing removes clone cost, not fold cost. A
pathological literal still mints one witness per key on a single
attachment, and every query of that attachment re-folds all of them —
N queries x W witnesses, ~15 s on the Glyphs file standalone. Temporal
reducer semantics (folds legitimately differ by query point) make naive
memoization wrong; bounding this is an open design question, not an
oversight.

**Shapes that share, shapes that recur.** A shape is assembled from other
answers, and an answer read twice is held twice (`{ a => $x, b => $x }`; a
sub returning `{ l => $self->f, r => $self->f }`). Both holds are ONE list
(`Shared`, the allocation behind `HashWithKeys` and `Sequence`), so a chain
of such reads is a DAG as long as the chain, and no walk unfolds it into the
tree: equality, ordering, `Debug` and serde remember the allocations they
have been through, a rewrite memoizes by allocation
(`InferredType::rewrite` / `any_node`, which every whole-value walker is
written on), the join remembers the pairs of lists it has joined, and the
wire form writes a list once and refers to it after. A rendering names a
list it reaches twice (`{ a: S1, b: S1 } where S1 = …`). It names a
recursion by its value (`TypeRender::def_key`): two that are equal are one
name in the text, whether or not their answers share an allocation, so a
label does not change with which answers a memo happened to share.

A shape that holds itself (`$n = { prev => $n }` round a loop, a parser's
node holding the node below it, two subs returning each other's shapes, a
hash stored into itself) is a
recursive type: `μT1. { lhs: T1, rhs: … }`. It is stored as the equations of
its cycle, `Rec(Recursion { defs, root })`: one shape a def, each referring
to the others by `RecVar(index)`, the value being `defs[root]`. Every
recursion is closed (an index is into the nearest enclosing recursion's
defs), so one moves or compares without its context.

Three rules keep it one value however it was reached
(`model/file_analysis/recursion.rs`):

- **It is settled as a graph.** Closing a cycle (`close_pass`) and joining
  through one (`join`) are asked of the solver's store, which holds the
  shapes involved as cells, merges the cells no read can tell apart
  (partition refinement), and reads the cycles back as equations in an order that depends on the graph alone. So
  equal recursions are equal values with the fewest binders, whichever sub
  was asked first: a ring of forty subs returning the same shape is `μT1. {
  next: T1, v: Numeric }`, and `==` on types stays structural. A join never
  recurses through a recursion; it adds cells to a finite store, which is
  what ends it.
- **Only a slot holds one.** A value at large is never a `Rec` at its head:
  it is a shape whose slots (`Held`) hold recursions, so every reader of a
  head (`match`, the reducers, the lattice) reads it as before. `Held::new`
  is the one way in, and folds a value that IS a recursion it holds, opened
  one level, back into that recursion. `Held::open` is the one way out, and
  it opens: a drill (`key_value`, `element`) answers the value one level
  down, with its own slots holding the recursion again. The unopened term
  is visible only inside `model/file_analysis` (`Held::term`), and
  `Recursion`'s fields are private, so a consumer cannot read a
  back-reference as a value or forget to open one: there is nothing else to
  call. Reading deeper than the source text spells is a step per read, so
  no reader unrolls.
- **A cycle being solved has a name, never a value.** Every frame reached
  again on its own path that asks a value — a callable calling itself, a
  loop's join reached from its own arm, a place read inside its own write's
  right-hand side — and a cross-file fan-out for a callable reached from
  one of its files answer `Pending { pass }`: a registry-only value, the
  name of the frame's answer. (A frame asking how something ends answers
  the least fixed point instead, `docs/adr/cfg-tier.md` §Effects. A class
  ladder's fan-out for a stored member is skipped where it recurs: the
  ladder takes its first rung that answers, so a name there would stand in
  place of what the asking file holds itself.)
  What holds it holds the name, and an operation on it is a term of the
  frame's system (`docs/adr/order-free-solver.md`). When the frame answers it
  closes the name (`QueryState::close_pass`) over its own answer and over
  every remembered answer that holds it (the memo tables record their
  holders by name), so no name outlives its frame: `QueryState::leaving`
  asserts it in every checked build and counts
  `lattice.pass_name_outlived_pass` in a measured one. A candidate file's
  answer is remembered across queries (the session memo, a sweep's
  verdicts) only once it names nothing.
- **A pass is a name and nothing else.** No reader is given what the frame
  has found so far: there are no rounds, so there is no answer so far to
  give. A read, a write or a call on the name is an unknown of its own, over
  the name (`engine::mint_aux`), and the solver answers them together. A
  reader with no such operation reads anything
  (`InferredType::top_where_unsolved`).

There is no size or depth bound on an answer, and none on the depth of a
chase: the stack grows (`with_stack_headroom`) and the query's work and
bytes budgets (`docs/adr/answer-memo.md` §Query budgets) are what bound one
chase. A chain of subs of any length, asked from the top with nothing
remembered, is answered whole. `stress/shapes/` and `shape_stress_tests.rs` hold the
adversarial cases (chains, diamonds, rings, growing loops, recursion through
the index) to a wall, a work and a size bound.

### A label writes the keys; the whole shape is the dump's

One renderer writes every type (`TypeRender`). A label — hover, inlay
hints, signatures, completion detail, all through
`FileAnalysis::render_type` — is one line beside code, so it writes a
shape's keys with their value types, four at most, and two levels of shapes
inside one another, and `…` for what it left out: `{ name: String, limits:
{ depth: Numeric, burst: {…} }, … }`. Short of room it writes the keys whose
value has a type before those the code only tests for (`exists $args{k}`),
and beside a name whose sigil says it is a hash or an array it writes no
`HashRef` or `ArrayRef`. A recursion that would start past the
label's room is elided with it. A shape with no key to write reads
`HashRef`. `--dump-package`'s `bag_return_shape` writes the whole value,
naming what it shares.

A value that holds itself is written in the language's own terms where the
recursion knows what its shape is the value of: `{ head: Numeric, tail: $n }`
for a hash stored into `$n`, `{ val: Numeric, kids: Sequence<tree(), tree()> }`
for a sub returning its own calls. The name is minted where the cycle
closes (`close_pass`'s `Naming`): the registry names the frame the pass
closes at and every remembered answer that held the pass by the attachment
each answers (`WitnessAttachment::recursion_name` — a variable, a place's
root variable, a loop's join on one, a callable's return). Which of them an
answer goes by must not turn on what was asked before, and which unknowns a
system has does, so the rule (`solver/value/named.rs`) rests on what does
not:

- Only what *builds* the recursion names it: a cycle of the equations runs
  through it, and through a part of a container on the way. `$was = $tree`
  reads one and is on no such cycle.
- Of two subs that call each other only the one asked first is an unknown,
  and the other stands written out in its equation, so an answer made on the
  way counts as a step too (`GoesBy::inlined`).
- Of the steps that may be a container of the shape's kind, the shape goes by
  the least in one order read off the source (`DefName`'s own): a sub before a
  variable, then by where each is first filled (`my ($was, $tree)` says
  nothing of which matters).
- What came in finished brings its least name along, and the least of those is
  the least of all. Counting steps, or taking a name once per system, is not
  safe (Lean: Solver/ShownName.lean).
- The names are the asker's: two subs that return one shape each name their
  own, though the shape is one value.

The recursion carries the names beside its defs (`Recursion::names`). They are
presentation only: they take no part in `==`, ordering or hashing, so a memo
entry or a union never splits on them. A label may stand for a shape inside
what the variable holds, where that is the same kind of container. Two shapes
of one text that go by one name, or a shape nothing names, are told apart by a
binder (`μT1. { s: T1, x: Numeric, y: Numeric, … }`). The spelling is the
language's (`LanguageConventions::back_reference`); a label writes the
back-reference with no binder, hover adds the formal form on a line of its
own (`*recursive: μT1. …*`), and the whole rendering is always formal.

A name carries where it is declared (`DefName::site`, a `DeclSite`) when the
attachment names one declaration — a lexical, a callable — in a bag whose
analysis knows its file (`FileAnalysis::origin`, set where the analysis is
built from a file, read through `BagContext::file`). The site is the file the
recursion closed in, so a value read in another file still points home. A name
minted with no file, no symbol, or by a fan-out over files (`Member`, a free
callable's candidates) has no site.

### Whose keys a held value carries

A key's identity is `(owner, name)`, and the owner is nominal: the sub
that returns the hash, the class of the instance, the lexical's group. A
value that passes through a second holder has more than one: `sub wrap {
my $c = get_config(); $c->{extra} = 1; return $c }` hands its caller a
hash whose keys are `get_config`'s and `wrap`'s. So the key-owner query
(`FileAnalysis::key_owner`, `model/file_analysis/key_owners.rs`) answers
`KeyOwners`, an ordered, deduplicated set, held first and holder last at
every depth. It is a query answer only, never stored, and has no
conversion to a lone owner: each reader says which reading it wants
(`single`, `iter`, `any`, `declaring`).

One rule builds the set. A value's owners: a literal's keys are its
holder's own, an instance's its class's alone, a call's what the callee
returns, a variable's what reaches it, an element's what its key holds, a
ternary's the union of its arms'. A variable's: its class alone when its
type names one, otherwise the union over the writes that reach the read
(`WitnessBag::reaching_writes`, the flow the type reads), then its group.
A call's: the union over the callee's return arms, each held by the sub,
then the sub. A lexical's group is what the syntax names it: the two roles
of `keys_of`, the input slot of a parameter and the sub that returns it,
else its `Variable` group. A returned parameter carries both roles, so the
argument key, the parameter's own key and the caller's read are one group.

A stamped owner other than a lexical's group (a plugin's, a pack's), a
call-argument key, a `Bridged` column and a class-typed value stay
exclusive.

The rule is an equation per question: an answer's owners are its terms'
(other answers, and what is stored under a key of each owner of another
answer), then its group. `key_owners.rs` reads each question into its
equation once, which is where types, flow and the index are asked, and
`key_owners/solve.rs` moves owners between the answers until none grows. A
question that leads back to itself is the same unknown, so a cycle (`$a =
$b; $b = $a` in a loop, or a key name that occurs inside itself, `{ map =>
{ list => { map => 1 } } }`, where whose `map` the inner one is rests on
every `map` written in the file) costs what its members cost. A walk that
followed each path round such a cycle enumerated them: twenty times the
work for each line of that shape, 6.5 GB for one hover on
`CPAN::Meta::Validator`.

- Whose key a write is of is itself an answer, so the values written under
  a name are listed by owner as those answers land (`KeyWrites`), one list
  for every owner asked about.
- An owner lands at a round, one past the latest it was derived from, and a
  question reads only earlier rounds. What is found therefore rests on the
  equations, never on which question was asked first.
- Levels can be without end: `$n->{next} = $n->{next}{next}` puts every
  deeper `next` under the first. An answer finds sixteen owners and stops;
  a reader is handed four, those the fewest levels down first, and always
  the group that closes the set.
- What is stored under a level is what this file writes there and what the
  files declaring the owner write, together.
- The solve is charged to the query budget, a unit for each question read
  and each of its terms.

Each owner is a source (where the keys came into being: a literal's
holder, a class, a stamped owner, a holder nothing reaches) or a holder of
a value made elsewhere. The projections read the set:

- goto-def answers every owner that declares the key, in order: `my $t =
  $x ? build() : other(); $t->{job}` offers both literals.
- references reach every key ref whose owners meet the target's.
- rename reaches the same sites, and refuses when a matched site holds a
  source the target is not and that source has a site of the key the
  rename misses. `pick()->{job}` holds `other`'s hash too, and `other`'s
  literal `job =>` is outside a rename from `build`, so renaming there
  would split one runtime hash; the refusal names that literal, the site
  to rename from, and from a site holding both the rename takes them
  together. A source with no site of the key outside the image leaves
  nothing behind (a slot also written from a parameter that never reads
  the key), and the site renames. The sources are settled against the
  image (`refs::release_reached_sources`), each one's sites read once per
  rename, so a rename never widens past the sites the target matches. A
  lexical's group from another file is carried with its file, the only
  place it can be read. It refuses too when an owner the cursor's key
  reaches already has a key by the new name.
- completion offers every owner's keys.

A callee in another file answers from its symbols when
`bind_returned_keys` marked it `returns_own_keys`: every return arm is a
hash literal, or a lexical only hash literals write. That answer is
`[Sub S]`, what its arms would give, and the suite asserts the two agree. Any other
callee decodes its file whole to walk its return arms.

A key read off another key's value (`$n->{next}{job}`) is bound to that
key (`RefBinding::ValueKey`), and its owners are the owners of the keys of
the values stored there: every write of a key — a literal's pair, an
element assignment — states its value (`WitnessAttachment::KeyValue`), and
the value names its owners by the rule above, then the level itself closes
the set. A key read off a call's value (`pick(1)->{job}`, `$o->conf->{k}`)
is bound to that call the same way.

Not followed: a value reached through an array element
(`$n->{items}[0]{id}`, `$a[0]{`), which has no owner, and a key of a
lexical's own group has references and no definition, as at the first
drill.

### A level is named by its path, not by the literal that made it

The hash stored under `key` in an owner's hashes is a level of its own,
`HashKeyOwner::Held { holder, key }`: `Held{Sub cfg, "db"}` is "the keys of
whatever hash sits under `db` in `cfg`'s hashes", and it nests
(`Held{Held{..}, "next"}`). A literal written in place under a key carries
that level's keys, never its holder's, so `{ a => { id => 1 }, b => { id
=> 2 } }` keeps the two `id`s apart and `$order{options}{` offers the
options' keys. Every level of a nested literal mints its key refs, bound to
the key that holds them (`RefBinding::ValueKey`), for lexicals,
returns, call arguments and element writes alike.

The alternative was one owner per literal (a shape id carried with the
type, as TypeScript does, `design/nested-keys-prior-art.md`). The path
wins on three counts:

- **No position in the name.** A path is span-free, so an edit above a
  literal never changes the Surface; a literal id is a span in disguise
  and every consumer of a hash-returning sub would re-enrich on any edit.
- **Joins need nothing.** Rows written under one key, both arms of a
  ternary, a later reassignment: all are one level, so their keys are one
  key. A literal id needs a union of ids at every join, which is where
  TypeScript keeps one literal and a rename skips the rest.
- **No key collision.** The key is a step, not a joined string, so
  `$c{'sner.bler'}` and `$c{sner}{bler}` stay apart.

The price is the same one the path pays everywhere: two different literals
under one key share keys even when the program never mixes them.

Matching broadens at the root only (`HashKeyOwner::found_by` recurses
through the holder, the keys must be equal), so `Class(C)` never reaches
the nested keys of C's subs. A held level is file-local or cross-file as
its root is (`HashKeyOwner::root`), and the resolver names it
`TargetKind::HashKeyOfHeld`. A class slot is a root like any other:
`$self->{opts}{size}` is `Held{Class Foo, "opts"}`.

### Calibration is part of done

Every change to the gate, the lattice, or the emission set re-runs
whole-substrate diagnostics (2,293 pinned CPAN modules). The
diagnostic ships at ZERO false positives there; the 23 pre-gate FPs
(Capture::Tiny, Params::ValidationCompiler, Mojolicious::Renderer, …)
are the corpus the clauses were derived against, and the gold rows in
`gold-corpus/fixtures/nested-*.json` pin both halves — the hint that
must fire and the writes/spreads/escapes that must stay silent.
