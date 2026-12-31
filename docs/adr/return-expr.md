# ADR: `ReturnExpr` — receiver-relative return types

A sub's return type often depends on the call: a template's `get` returns
the receiver's type argument, Mojo `has`-synthesized writers return the
receiver itself, an arity-discriminated sub returns one type at
zero args and another at ≥1. Three different answers, one shape:
"the type is a function of the call."

## Decisions worth keeping

### `ReturnExpr` is a payload, not a type

```rust
pub enum WitnessPayload {
    // ... existing variants ...
    ReturnExpr(ReturnExpr),
}

pub enum ReturnExpr {
    Concrete(InferredType),
    Receiver,
    ReceiverOr(InferredType),                // fallback when there's no call-site receiver
    Operator(ParametricOp),                 // ParamOf, InstanceOf: read off the receiver's type arguments
    UnionOnArgs { branches: Vec<(ArgGuard, ReturnExpr)> },
    Arg(u32),                               // n-th call argument, the positional mirror of Receiver
    AnyOf(Vec<ReturnExpr>),                 // one of the arms' values (php `static|false`, `?static`)
    AllOf(Vec<ReturnExpr>),                 // an object of every one of them (`MockObject&T`)
    Given { takes, default },               // what the call gives a parameter, by place or name, else its default
    Read(ValueRead, Box<ReturnExpr>),       // a value's element, key, itself without null, or the class it names
    Picked { picks, otherwise },            // a callable's own type parameter
    When { of, is, then, otherwise },       // `($x is T ? A : B)`
    Run { of: Box<ReturnExpr>, with: Vec<ReturnExpr> }, // what calling the callable a value is gives, passed `with`
}

pub enum ArgGuard { Empty, Exact(u32), AtLeast(N), AtMost(N), Any }
```

Subs publish one `ReturnExpr` on whichever attachment carries the
answer (`Symbol(sid)` for per-sym, `Member{package, name}`
for cross-symbol class-keyed dispatch). `ReturnExprReducer`
evaluates against a `ReducerQuery` — substituting `q.receiver` for
`Receiver` placeholders, dispatching `UnionOnArgs` against
`q.arity_hint`, and recursing through `Operator` arms. The
evaluator is pure substitution; the only context it reads is
`q.receiver` / `q.arity_hint`.

Putting it on the witness payload (not on `InferredType`) is
load-bearing. `InferredType` is the value side — what a variable
holds. `ReturnExpr` is the rule side — what a callable returns.
Folding the rule into the value would re-create the consumer-
side projection problem the parametric ADR solved: every reader
of `InferredType::Foo(ReturnExpr)` would need to ask "is this
fully-evaluated?" before consuming, and a missed projection
would silently surface as a type the analyzer can't name.

### A callable's own type parameter is what its arguments say

`@template T`, `@param class-string<T> $id`, `@return T` is no type of its
own: each place a `@param` names `T` is a path from an argument to it
(`Read(Object, Given)` for `class-string<T>`, `Read(Element, Given)` for
`T[]`, `Run` of the `Given` for `callable(TIn): T`, passed what the call says of `TIn`), and `Picked` joins what the paths give. A result that says nothing, or
that steps outside the parameter's bound, leaves the bound, and with no bound
any value: never what the body gives, which the comment is there to replace.

A path is left out where the argument does not show it. `T|string` leaves open
which arm a value is, so it picks nothing; `T|class-string<T>` reads as the
object either way.

`When` has three answers. A test a value may pass or fail gives both branches,
and so does one that asks more than the type we read it as: `ArgTest::Among`
for `non-empty-string` or a literal, whose pass shows nothing and whose
failure does. A class's name reads as the class, so `is string` on one stays
open.

What a site says where no call is (`StatedReturn::OfCall::at_site`, the type of
`$x` in the body of a callable with `@param T $x`) is the bound.

### A class's own type parameter is what the object asked is one of

In a class documented `@template T`, `T` is the argument of the object the
member is asked on: `ParamOf(i, As(C, Receiver))`, held to its bound like a
callable's own. `As` sees a value as an object of a class: a `C<Dog>` is
itself, and an object of a class below answers what that class states of `C`.

`@extends C<Dog>`, `@implements` and `@use` state it. Each is a witness on a
member of the class below that no source can name (`WitnessAttachment::seen_as`),
so the class that states it is found as any inherited member's is: past
classes that say nothing, and in other files. What it states may name the
class's own parameters (`@template V`, `@extends C<V>`), which are read on the
same object, so a chain of generic classes needs no rule of its own. Nothing
stated leaves the bound.

`new C($dog)` gives a `C<Dog>` where the constructor's documentation says which
argument is `T`. The constructor states it on another member no source can name
(`WitnessAttachment::made_of`), and a construction asks for it. The member's
name holds the class, so a child that declares no constructor inherits no
answer. Where the arguments decide nothing the value is the class alone, which
keeps that it is exactly that class.

The registry resolves `As` before a reducer sees it, since it asks the index.
A parameter written `C<T>` picks `T` the same way (`As(C, Given)`), and a loop
over an object asks it for the classes its language iterates by their arguments
(`IteratorAggregate<int, Dog>`) before it runs the protocol's methods.

### `Receiver` is a placeholder, evaluated at the consumer

A call's `Invoke` threads its invocant as `q.receiver`.
`Receiver` evaluates to whatever the caller asks about — and the
same declaration answers the direct call (`$rs->find(...)`),
the coderef-of-method (`\&MyRS::find; $cb->($rs, ...)`), and the
dynamic-method (`$rs->$cb()`) routes uniformly. One declaration,
three call shapes, no per-shape emitter.

`q.receiver` defaults to `ClassName(class)` for class-keyed
lookups (`find_method_return_type` / `query_sub_return_type`)
when no explicit invocant is supplied, so introspection queries
on the symbol still answer the fluent-writer arm.

### `$obj->$m` calls the method the text in `$m` spells

`Callee::Held` says only that the method is what `$m` holds. A read opens it:
a callable runs as it stands, and each text a string may be is the call that
text spells, with its qualifier (`Callee::spelled`, the same rule a written
token goes through), joined. A string nobody knows leaves the call open.

`sub call { my ($obj, $m) = @_; $obj->$m }` is stored without knowing `$m`.
Its row keeps the call as a question (`Question::Spelled`) whose first
argument is the name, and each reader answers it with the name it passes and
its own index.

How such a call ends is not read: a held name that only ever dies cuts no
path.

### `UnionOnArgs` picks by the call's count, joining the arms it may take

A `UnionOnArgs` is a declaration: a plugin's or a generated accessor's. A
sub the file writes out states its own ways out instead (§Tests).

`ArgCount` says how many values the asking call passes: `Exactly(n)`,
`AtLeast(n)` past a list nothing measured (`f(1, @_)` is at least one), or
`NoCall`. The last two are different questions. A call of unknown count may
take any branch from `n` up; no call takes none of them.

Dispatch is strict: `Exactly(n)` runs through the branches in declaration
order, and the first guard that admits it is the band. Every arm under
that same guard can return at that arity (`return undef unless $h; return
join …` after one arity exit), so they join: an `undef` arm (`return;`,
`return undef`, `return ()`, minted as `Concrete(Undef)`) makes the rest
`Optional`, and an arm that does not type leaves the band with no answer.
A broader guard further down is a fall-through the band's arms already
left by, so it does not join.

`AtLeast(n)` takes the band of every count from `n` up and joins them
(`ArgCount::picked`): `sub e { return 1 unless @_; return [] }` read
through `e(@_)` is a number or an array ref. Which guard comes first
changes only at a guard's own bound, so only those counts are tried. A
band that has no answer leaves the join open beside the rest. Taking one
band there is wrong twice over: it drops a value the call can give, and in
`sub d { return 1 unless @_; return d(@_) }` it leaves only the call
itself, which reads as `never`.

A method's object is in the callee's `@_` beside what the call writes, so
the count a guard is matched against is the call's own plus one when it has
a receiver (`ArgCount::with_object`, applied at the one place guards are
picked). Whether a sub is a method is never asked: `$o->f` and `R::f($o)`
both pass one value, and a guard counts values. An `ArgCount` anywhere else
leaves the object out, as the call is written.

`NoCall` is sym introspection (`--dump-package`, class-keyed cross-file
lookup with no specific call site). The union resolves it by preferring
`Any` (the catch-all default), falling back to the arm of the call that
passes nothing or its object alone (`ArgGuard::takes_a_bare_call`, the
conventional primary for getter + writer pairs), so introspection keeps an
answer. A union of one arm (a synthesized writer's own symbol) answers it. A
sub's parameters say nothing of the count: `my $self = shift; return
$self->{path} unless @_; …; return $self` lists one and takes two.

### An operator reads the receiver's type arguments

`Operator(ParamOf { .. })` evaluates against the call's receiver: the class
parameter `T` is what the receiver's `Box<Widget>` puts there
(`docs/adr/cpp-templates.md`). It is recursive, so it composes with the other
shapes. What a plugin says of a method in terms of its receiver is Perl
(`$_[0]->{row}`), solved as a sub's body is, and never a `ReturnExpr`.

### A name the file gives more than once

`*f = sub {…}` and `*f = \&g` install a sub over whatever the name held, and
which one a call reaches depends on when it runs (`sub mtime { *mtime = sub
{…}; goto &mtime }` answers through both). So each later install of a name is
one more return arm of the first (`join_alternates`), and may end any way.
A sub told apart by its argument count still reads only its own arms.

`cst::glob_writes` reads every form of the assignment: `*f = V`, a list
(`(*f, *g) = (V, W)`), and either under `local`. What `local` gives is there on
some paths only, so it never takes the name over. A value that may be a sub or
not (`*f = $h->{f}`, `(*f, *g) = @{$h}{qw(f g)}`) makes no symbol, but a sub
the file declares by that name gets one more arm for it: a call of whatever the
value holds when read, unknown where the source does not say which value of the
list it is. Without that arm a stub (`sub f { die 'not set' }`) some code fills
in later reads as never coming back. Another package's sub filled in from this
file is not reached: only the declaring file's own assignments count.

### Class-scoped union via `publish_class_accessor_union`

When two symbols with the same name carry distinct per-arity
returns (Mojo getter + writer), per-Symbol
attachments aren't enough — class-keyed lookups
(`Member{package, name}`) need to disambiguate. The helper
emits one multi-arm `UnionOnArgs` on the class slot:

```
publish_class_accessor_union("level", vec![
    (READER,   Concrete(String)),    // the object alone
    (WRITER,   Receiver),            // a value too: fluent
])
```

Moo / Moose accessors share return types between getter and
writer (the writer returns the same isa-typed value), so they
emit a single-arm `(Any, Concrete(t))` declaration. A plugin's
accessors (DBIC relationships) are one Symbol per accessor name, so the per-Symbol UnionOnArgs is the only
needed declaration — class-keyed lookups fall through to it via
the standard inheritance walks.

### Receiver identity in the cycle guard

`ReturnExprReducer`'s receiver substitution and `UnionOnArgs`
dispatch can produce different answers for the same attachment
under different `q.receiver` / `q.arity_hint`. The cycle-guard
key widens to `(bag_ptr, attachment, receiver_identity,
arity_hint)`, where `receiver_identity` is the receiver's full
structural identity (a Debug projection of the whole
`InferredType`), not a coarse discriminant — two different
`ClassName` receivers must stay distinct or the memo hands one
class's answer to another. Without the widening, inheritance
walks that visit the same class with different invocants would
short-circuit and return `None` on the second hop.

### Anon subs are `Symbol(_)`, not `Expr(_)`

`sub { ... }` literals get a synthetic `(anon)` Sub symbol;
`coderef_return_edge_for` routes them through `Symbol(sym_id)`
instead of `Expr(body_last)`. The walk-order is reordered so
assignment RHS visits run before the LHS's TC extraction,
guaranteeing the anon symbol exists when consumers read its
`return_edge`.

This collapses a third shape into the same attachment family.
Anon-closures whose returns count `@_` answer through their `Symbol`
edge exactly like named subs.

A value travels to other files and a `SymbolId` counts within one, so
the value holds the sub as `HeldSub`: the id with a mark of the file's
source. Only that file's bag hands the id out (`WitnessBag::here`);
a call in any other file runs the sub there
(`ReducerRegistry::run_in_its_file`), on what the call passes.

`CrossFileLookup::file_of_source` finds the file by its mark. The files the
question is being read through come first: each chase hands the next file its
own handle as the index (`IndexReads::within`), so an open document with
unsaved text, which the index does not hold, answers for the closures it
passes. Then the index's files, by a table kept beside them (`HeldFiles`): one
entry per file, dropped with it. A file whose text moved on has another mark,
so an old value finds nothing instead of another sub.

### A constant returns what it was declared with

`use constant` mints a return arm on the constant's symbol, so `RD`,
`MAP->{read}`, `Conf->KIND` and `RD->new` read like any sub's answer. One value is an
edge to it. Several are the list, whose scalar read is its count, as perl's
is; one value that is itself a list may be one value or many, and its scalar
read says nothing.

The value was made once and every caller is handed it, so a hash or list it
refers to may hold what any of them wrote (`use constant cache => {};
cache->{x} ||= 1`, which is BMO's request cache). It reads as `my $t = {...}`
does in a sub below it: each value is the one arm of a `WritesOpen` join, the
keys written keep their types and any key may be there.

### Calling a value runs every callable it may be

`$cb->()` where `$cb` is one of several subs is the join of what each
returns (`Value::run_over_arms`). An arm nothing answers for leaves the join
open, and a call of a value that may be missing dies there, so it adds
nothing.

## One evaluator across every call shape

A declared count is `ReturnExpr::UnionOnArgs`, evaluated by
`ReturnExprReducer`, which runs before `SubReturnReducer` — the latter
claims only a plain `Symbol + InferredType` attachment. A written one is a
`Tested` arm (§Tests), opened by the registry.

Tests in `return_expr_tests.rs` pin the cross-shape uniformity:

- `\&Foo::name; $cb->($foo)` resolves to the right Mojo arm.
- `$obj->$cb()` routes through the CodeRef edge with the right
  receiver substitution.

## Who answers a bare call

`foo()` with no `sub foo` in the file is stated as `Callee::Bare { package,
name }`: which package it is written in is a fact, whose sub it is only the
index knows. The read asks in Perl's order (`BagContext::declarer_of`): the
file's own `use` lines, the last one that brings the name first; then the
package itself, where another file declares the sub; then a `use` line of
another file that fills the package. The package found is followed to the one
that declares the sub, and that sub answers. What the call returns and how it
ends (`die`, `exit`) are read from the same sub.

When nothing says whose sub it is, the read takes the answer of a module that
exports the name, which is a guess. A `main` that a loaded file shares is one
such case: the read has the asker's index but not the asker's program.

A word before an arrow (`mk->go`) and a name written with its package
(`Foo::mk()`, `Foo::mk->go`) never take that guess. Both are `Callee::Package
{ package, name }`, the package being the one written or the one the word is
in, and both are read through one lookup (`registry.rs::package_sub`): the
package's own sub, never a parent's, else the one a `use` brings it. When the
package has none, a word before an arrow is the class it spells. The editor
asks the same lookup of a receiver at the cursor (`query_package_sub`).

A word the file itself says is a class (a package it declares, a qualified
module it loads, a parent it names) is stated as the class and not asked
about: the question would stay open in every stored answer that reads it. A
module of one word is asked about, because it may export a sub of its own
name (`use boolean; boolean->isTrue`).

### What a callback is given is its caller's callee's to say

In `$users->map(function ($u) { … })` the documentation of `map` says what `$u`
is: `callable(TValue, TKey): TMade`. That type is read as a return type is, by
the object and the arguments of the call, so it is one: beside `map` stands a
callable no source can name (`conventions::handed_name`, one per value a
callback is given) that returns it. A callback written as an argument carries
the same call under that name on each of its parameters (`Parameter::handed`),
so inheritance, other files and stored rows need no rule of their own.

A parameter reads it where no call of the callback says what it was given, and
under its own declared type like any value. A callback held in a variable is
given nothing: the same variable may be passed anywhere. What it returns to
the call that runs it is still read under what that call passes
(`ReturnExpr::Run`), so `$users->map($f)` types as if `$f` stood there. A type
parameter such a callback both takes and returns (`TNext` in a fold) is read
off its return once, and stands open in what it takes (`Picking`): one turn of
a loop is not all of them.

## Parameters

A read of a callee's parameter answers the argument the call passed, when
the return is evaluated for a call; with no call it answers what the body
states, exactly as before.

- **The producer mints the binding.** The `@_` window is stated where it
  is bound (`infra.rs::push_arg_window`): beside the `Sequence` the window
  holds, a `ReturnExpr::Passed { known }` on the same `@_` place says "this
  is what the call passes, past the `known` head". It is stated once, at the
  sub's entry; a `shift` is a write that takes the first slot off. A signature parameter is a
  `Projected` edge to its `@_` slot (`visit_decl.rs::push_param_slot`;
  a `method` signature starts at slot 1), so every binding spelling —
  list assign, `shift`, `$_[N]`, signature — reads the one window. One
  with a default (`$d = D`) is the first value of the list `(@_[N..], D)`:
  what was passed, undef among it, else the default (an entry made only
  where the ones before it give nothing, `EntryGives::OneIfReached`: one
  that dies leaves the list built); `//=` and `||=` read
  as `$_[N] // D` and `$_[N] || D`. The default runs only where the
  argument is missing, so `queries/perl/ctl.scm` makes it a branch's arm.
- **The query substitutes.** `ReducerQuery::args` is a `CallArgs`, a
  typed call frame: only a call mints one (`CallArgs::passed` — an
  `Invoke`, a free-name ask, or a question that is itself a call, like a
  method's return on a receiver). The frame is `Passed` until the chase
  enters a `Symbol`, which binds it (`CallArgs::entering`); entering any
  other `Symbol` after that — a glob alias, a default's closure, a bridge
  into a sub nobody called — carries no frame in. So which edges point at
  a `Symbol` decides nothing: a window reads only the arguments of the
  call that reached it. The registry materializes `Passed` against the
  bound call (`registry.rs::passed_window`) only when the window's scope
  is owned by the bound callable; otherwise it stays unresolved and the
  stated `Sequence` answers.
- **A pack states the binding per parameter.** PHP and Python have no
  window, so each parameter's declaration carries a
  `WitnessPayload::Parameter { callable, takes, default }` on its variable,
  minted from the signature's `ParamInfo`s (`skeleton.rs::parameters`).
  `Takes` is one value (by place, by name, or either), the places from one
  on (`...$rest`, `*xs`), or the names no other parameter takes (`**kw`).
  The registry opens it against the bound call exactly as it does `Passed`,
  and `CallArgs::given` has three answers: the value, nothing (the default
  stands), or untold (an unmeasured spread may fill it), which types
  nothing. The receiver is no parameter here: it is the call's receiver.
  A call known to pass nothing binds too (`f()` holds each default), which
  a question asked by name alone does not.
- **A named value rides past the places.** `PassedArgs` holds the values by
  place, then those by name in the order of the names, and `PassedAs` says
  which is which, so two calls that write their names in another order share
  an answer and a name never counts toward the arity. A spread fills places,
  names or whichever its keys say (`Unpacked`); one whose keys are not all
  proven leaves both open. A list of unknown length still fills the places
  of what it surely starts with (`known_start`).
  What a file answers is told to other files by place, so its surface says
  which place each name fills (`MethodSurface::names`), and asks once with
  nothing passed where a parameter has a default (`edge_systems::Shapes`).
- **Method index rule.** A call passes `[receiver?] ++ args`. Under a
  receiver, the window's stated head (`known`: the `FirstParam` a method
  is minted with) stands for slot 0 — receiver handling is unchanged —
  and the arguments fill the slots after it. A plain call fills from
  slot 0. A sub not guessed to be a method but called as one gets the
  receiver in slot 0.
- **A deferred read is `Called(inner)`.** A value the body can only know
  per call — `bless {…}, ref $obj` — is minted as `Called(New(Of(…)))`
  at the site; it resolves only while the call binds the enclosing
  callable (`call_binds_site`) and is nothing otherwise, so no build pass
  reads a type to decide it.
- **Cost.** Arguments are in the answer-memo keys (in-query, fold memo,
  fan-out, session, sweep) by value — `ArgTypes`, shared, hashed as the
  types themselves, never a rendering — but not in the cycle keys, so a
  recursion on ever-new argument types meets itself (next bullet). Calls passing
  different argument types do not share an answer. A stored system
  keeps each argument a free unknown (`docs/adr/stored-equations.md`), so
  an argument-dependent answer is solved per reader, never stored as a value.
- **A recursion on other arguments.** A call that comes back round to its own
  callee reads the call it is in only where that one was walked for the very
  arguments it passes. A call the solver dispatches, which has left the path,
  reads one whose arguments take in its own, place by place (`takes_in`):
  `$n + 1` under a number does; `$self->wrap([$x])` under a string does not,
  and reading the outer call there answers `String` for a sub that returns the
  array. Such a call reads the callee's **round call** (`registry.rs`,
  `RoundCall`): one more walk of the callee, whose arguments are unknowns,
  each equal to the join of what every call that comes back round passes
  there. The calls inside the round call come back round to it, so the
  callee is walked twice, never once per depth of its arguments. The unknowns
  are part of the cycle key, so nothing asked inside a round call is taken for
  the same question outside it.
  - A frame between the outermost call and a round call may solve the round
    call with its own system: the answer holds for the arguments met so far,
    and a call met later that passes no more reads it. One that passes more
    asks a round call of its own. The last one's answer may be in what the
    next call passes (`{@_}` handed on), and then there is no end of them
    (Moose's `Class::MOP::Class`; `stress/shapes/lib/HandedOn.pm`), so a
    place that grows a second time takes anything (`Rounds::widened`): a
    callee has at most twice as many round calls as places, and one. What
    may not close a round call is another system's solve while the outer
    call is open: its calls would not have been dispatched yet, and it would
    read the top (`engine::waits_for`).
  - A call whose arguments are themselves still being solved (they hold an
    unknown, or a right side nothing has typed) reads the round call too,
    wherever its callee is part of the recursion: its body is on the path, for
    any receiver, or a walk of it came back to a frame still open
    (`QueryState::came_back`). `$h->{k} = f($h->{k}, 1) if $c == 1;` on N lines
    of `f` passes N different unknowns, and a walk for each is N walks of N
    lines; with `$h` passed whole, each walk hands on a hash no walk had seen,
    and there was no end of them at four lines. What it costs is telling those
    calls apart: each answers for what all of them pass. A call whose
    arguments are known is asked for itself (`stress/shapes/curves/fed-back-*`,
    2026-12-26).
  - One rule, asked in two places: a call met on the path
    (`ReducerRegistry::answer_round`), and a call the solver dispatches once
    its receiver is known (`QueryState::dispatch_round`), which has left the
    path and finds the call it is in by the names set aside under it. A call
    that passes an unknown and comes back to none is asked for what the
    unknown comes to (`stored-equations.md` §Calls asked by value).
  - A recursion that counts its places in more than one way (`f()`, `f(1)`)
    asks one round call for a call that passes anything, and every call the
    others don't take in reads that one: `f(@_, 1)` has no last count, so there
    is no round call for each. It passes no fewer than the calls before it
    did, and a call that passes fewer asks one more: with none passed, the 1
    could come first. It is walked for that count, not for the count of the
    call that happened to ask, which would decide `@_ > 5`. A place that holds
    anything is `Unknown` and no name: what is passed on from it is then known,
    and no call waits for it. Such calls read the top before, but only those
    asked after a call of another count, so the answer went by what was asked
    first (Math::BigFloat's `bpow`; and 663 of Math::BigInt's 673 answers that
    differed, 2026-12-29).
  - A question asked for no call (what a slot holds, what a body states)
    stands on its own: a call met beneath it is asked afresh, and comes back
    round to nothing open above that question (`QueryState::asked_afresh`,
    `MetUnder::Afresh`). Read from above, its answer went by who had asked
    for the slot. What is asked afresh may be the question a frame above
    already is, with other arguments; it opens a frame beside that one
    (`QueryState::path_key`). Not so a call that passes something still being
    solved, which reads what is open above whoever asks: a body of N lines
    that each call it with what the lines before gave would be walked N times
    over, and one that passes a wider hash at each depth has no end.
  - What a call reads of a frame asked with other arguments is not kept past
    that frame (`QueryState::assume_cut_at`): it is that call's answer, not
    this one's. It is kept where what was read is its own answer: at every
    argument the walk looked at, the call passes what the walk was made for
    (`QueryState::looked_at`, Lean `Solver/JoinWalk.lean`), or, of a round
    call, one of its calls passes anything, which each of them meets again in
    the body (`stands_for_one`). What they pass is compared as it comes
    out. Two that come out alike only by what this very walk gave, as Lean's
    `$u = f($u)` beside `f(1)`, pass for the same; no file is known to show it
    (`TODO(alike-by-its-own-answer)`). Compared as they are written instead,
    as many that are alike by themselves are refused: the merge curve of
    `stress/shapes` took 7,904 equations, not 2,200 (2026-12-31).
    Which arguments a walk looked at is known once it has closed, from the
    reads its effect records one argument at a time (`Binders::arg`). A frame it came back to
    that is still open counts as looking at all it was handed.
    Dropping it always has every member of a ring of N methods walk the ring
    for itself. Each may pass something of its own, such as the slot it writes
    (`$self->{s0} = $self->b1($h, $self->{s1})`), and as long as none reads it
    the ring is walked once: at 48 methods 118,000 solver steps, where comparing
    every argument took 1.6 million (2026-12-31). Where one does read it, each
    walks the ring for itself still.
    An answer read from another file is kept all the same
    (`TODO(assumed-across-files)`), so between files it may still hold what
    other calls gave. Held to the same rule, each question works out the
    slots of the other file's classes again: a warm check of Type::Tiny took
    20 to 65 million solver steps, not 3.4 (2026-12-31).
  - A round call that has answered was walked for what its recursion passes,
    so the calls of that recursion read it (`RoundMet::of`), and `find(\@b)`
    after `find(\@a)` is none of them. One that passes something unsolved reads
    it for as long as the circle the recursion is part of goes on
    (`QueryState::goes_on`). Any other call reads it only where it was walked
    for that call's own arguments, or for anything (`rounds_met_for`).
  - A frame types the right sides its solve left at the top of the answer, and
    one of those may come back round to the frame. It is still on the path, so
    it is named and solved again, for as long as that happens.
  - A call that meets a round call whose arguments a question of the body has
    already closed asks another, wider one. `Rounds::widened` counts the open
    ones too, so there is an end of them.
  - Proved in Lean (formalisms, `Solver/OtherArgs.lean`): one solution for
    the join of all the arguments is an answer for each of them
    (`joined_sound`), reading the outer call is sound where its arguments
    take in the inner ones (`round_sound`) and false otherwise
    (`round_wrong`), and the top is always sound (`top_sound`).
- **Limits.** A closure reading its outer sub's parameter does not get the
  outer call's arguments: the call binds the closure. Slurpy signature
  parameters (`@rest`, `%opts`) are not minted (`TODO(slurpy-parameter)`:
  a `Tail` read of `@_`), nor is a write that reaches the caller's
  variable through an element of `@_`.
- **The receiver is asked, never spelled.** `$_[0]->m`, `shift->m` and
  completion after either ask what `@_` holds at that point with an object
  of the enclosing class passed first (`query_front_argument`), and take its
  first slot. So the object answers until something moves the front, on one
  path or all, and a body's `$_[0]` after its `shift` is the first argument.
  A `splice` written at offset 0 with a literal length is the shifts and the
  `unshift` it stands for; one past the front leaves the slots before its
  literal offset (`WriteKey::Insert`), and a computed offset opens the list.
- **A parameter sits at its argument's place.** `my (undef, $x) = @_`,
  `shift; my $x = shift` and `$_[1]` each leave a nameless `$` where nothing
  names the argument, as `sub f ($, $x)` does.
- **`@_` is an array.** The window is what the call leaves in it at the
  sub's entry, once. A bare `shift` or `pop`, `push @_`, `unshift @_`,
  `splice @_`, `@_ = (…)` and `$_[1] = …` are writes of it like any other
  array's, so they join at loops and branches as those do, and `&f;` and
  `goto &f` hand on what it holds there.

## Demand

A call carries the demand its caller puts on it (`CallDemand`: list,
scalar or void), read off the construct that holds it
(`Builder::call_demand`): a list assignment's right side (`() = …`
included), a call's arguments and an anonymous list or hash's elements
are list; a scalar assignment, a condition, an operand and an invocant
are scalar; a statement that is not the callable's last is void. A
`return`, or a last statement, hands the call its own caller's demand
(`SiteDemand::Caller`): a tail call forwards the demand it was asked
under, and forwarding is not a read, so only a callee whose answer turns
on it makes the caller binder-dependent. The last statement of a `do` /
`eval` block, and a `return` that ends an `eval`, takes the demand on the block, of a `map` callback a list,
of a `grep` / `sort` callback one value.

Only a call takes a demand. Anything else where one value is asked of it
is read through the scalar operator, the one the `scalar` builtin spells:
the build records the slot and the expression's rule, and the reader
applies the rule. A slot that asks for one value wraps its edge to the
expression in `WitnessPayload::ScalarOf { of, reads }` (`Builder::
slot_value`), which the registry opens at every read
(`read_as_one_value`): a scalar assignment's right side (so the value a
scalar target or an element write stores is the assignment's own,
`Builder::stored_value`), `scalar`'s operand, and the arms of a choice or
a short-circuit read as one value, whose tested side always is. The
expression's own value stays its value as written. `ScalarReads` is the
rule, by the expression's kind: an array or hash gives its count, a comma
list its last slot, a list assignment the count of its right side, a `do`
block its last statement's read as one (the operator moves inside), a
builtin what its `model::builtins` row states as one value
(`grep`, `map`, `keys`, `values`, `split` a count; `reverse`,
`localtime`, `caller` a string; `stat` whether it succeeded; `sort`,
`each`, `unpack` nothing typed), and a call to a sub its value, since it
reads its own demand. A builtin whose value is one value either way has
no such column.

A return arm runs under the demands the conditions in force at it leave
(`Builder::conditions_in_force`, read off `queries/perl/ctl.scm`):
`wantarray` holding is list, failing is scalar or void; `defined
wantarray` is list or scalar. An early `return … unless wantarray` leaves
list holding below it. A returned value made of choices, `do`s and
`eval`s is one arm per way out of it (`Builder::ways_out`) where one of
them runs only under some demands or reads otherwise as one value; an
`eval`'s ways are its returns, its end and the undef a die leaves
(`Builder::eval_ways`, which its own value folds too). The arm also states
what it gives where one value is asked, by the same rule (`ScalarReads`):
`return grep …` is a count to a caller asking one value and the list to
one asking a list. Both ride the arm as
`WitnessPayload::Demanded`; the registry opens it under the query's
demand (`open_demanded`), dropping an arm that does not run under it. A
query with no demand reads every arm, so it answers their join. The demand
set is closed: there is one arm type, and a demand the set lacks is no arm.

## Tests

An arm of a choice whose condition tests a value runs only where the value
may be what that outcome leaves. The build records these kinds of test, where
each stands (`builder::value_tests`, and for the pack languages
`narrowing::finish`):

- a list the condition counts (`@_ == 1 ? $_[0] : {@_}`, `@$x > 2`, `!@_`,
  `1 < @x`), with the lengths that outcome leaves (`Holds::Length`);
- a string it compares with a text the source fixes (`$mode eq 'read'`,
  `'x' ne $h->{k}`), with that text or with every other one
  (`Holds::Text`). The string `ref $x` gives is one such
  (`ref $x eq 'HASH'`), and by itself it asks for any text but `''`
  (`ref $x`, `!ref $x`);
- the kind of a value, in a pack language: `$x instanceof Dog`, `$x === null`,
  `is_array($x)`, with how the test came out (`Holds::Kind`). The query
  document says which kinds pass (`#set! narrow.passes`), and the same marks
  narrow the variable, so a test that narrows also rules out.

Of an `&&` that holds and of an `||` that fails, both sides say so. The
other outcome either side may have decided. Where both sides test one
string, by the place that holds it (`Builder::one_text`),
`$m eq 'r' || $m eq 'R'` is one test of `$m` that leaves two texts, and
`$s ne '+' && $s ne '-'` one that leaves every other. Such a test names up
to 16 texts (`MOST_TEXTS`). Where the sides test different values, the
outcome is one arm per side, each under that side's tests
(`Builder::ways`): `return $all unless @_ > 1 || ref $_[0]` reads past the
exit through the count or through the `ref`, and a call that passes one
string can take neither. A side that says nothing may always be the one
that held, so then nothing is said, and past four ways (`MOST_WAYS`)
nothing is either.

The arm is `WitnessPayload::Tested`, and the reader asks each value what it
holds at its test. A value drops the arm only where all it may be is known:
a list whose values are counted (`Value::may_have_length`), an exact text or
`undef`, which compares as `''` (`Value::may_be_text`). A list of unknown
length or a string nobody spelled reads both arms. So a call reads the ways
out its own text reaches:

    sub open_it {
        my ($mode) = @_;
        return Reader->new if $mode eq 'read';
        return Writer->new if $mode eq 'write';
        die "bad mode";
    }
    open_it('read')        # Reader
    open_it($ENV{MODE})    # Reader|Writer

`ref $x` is known by its text where `$x` is known to be no object: `HASH`
or `ARRAY` of a hash or a list that holds only what was written into it,
`''` of a string, a number or `undef` (`Value::unblessed_kind`). Code
handed a hash may bless it and may write to it, and either way the type
says so by an open rest, so there the string is any. Of an object it is a
class's name, never `HASH`. So `kind({ a => 1 })` reads the way under
`ref $x eq 'HASH'` alone.

A write under such a test is read the same way. Each path into a join past
a branch (`docs/adr/cfg-tier.md`) that runs one of its arms, or none of
them, is `Tested` by what that way leaves (`TestedPaths`; a join none of
whose paths the tests let through is `Never`), so past
`if (@_ == 1) { $x = 's' }` a call with one argument reads the write alone
and any other reads what came in. A loop's test is not read: what a
value is as the loop ends is not what it was at the first test. A test
inside a loop's body reads its value as every round leaves it.

In a chain (`@a || @b || …`) each operator is a branch, and its test is the
whole chain before it. The build reads the tests inner first
(`Builder::tested_conds`), and a longer one names the shorter one's outcome
(`WitnessAttachment::Outcome { cond, holds }`, `Never` where the values rule
it out) instead of repeating its tests, so N operators state N tests.

A value still being solved decides in the solver: the arm's value goes
under `AuxOp::When { holds }`, `Guard::Length` or `Guard::Text` there, the
same filter that reads a slot write by the class of its object. A value's
arms only grow from round to round, and so do the lengths and the texts it
may have, so an arm let in is never taken back out.

A way out of a sub is such an arm too. Each condition in force at a
`return` or at the last statement (the arm it stands in, and each early
exit above it: `return X unless @_;` leaves `@_` with a value for the rest
of the body, and `die` leaves as a `return` does) that tests a value puts the ways out under it in a set of
their own, `ReturnArmsUnder { sub, cond, holds }`, and the set is one
`Tested` arm of the set around it, up to `SymbolReturnArm(sub)`
(`Builder::return_arms`). So a sub with N such tests states each test once,
and a call reads the sets it can reach. A set none of whose arms the call
can reach is `Never`: nothing comes out of it, which is not an arm nothing
types.

The test reads `@_` as it stands there, so what was shifted, pushed or
popped before it is counted by the array's own writes, and an edit whose
length no value says (`splice @_, 1, 1`) leaves both outcomes. What a call
passes is a list even where only its count is known (`f(@x, 1)`, an asker
that states a count): the values nothing types are counted ones
(`Untyped`). An unknown call counts as the one value it is written as. A
question with no call behind it knows no count, and reads every arm.

What this does not say:

- which class passes `$x instanceof Dog`: any object may, so a call that
  hands a `Cat` reads that branch, and one that hands a `Dog` reads the other
  too (`TODO(class-tests-by-argument)`: the solver's guards do not read the
  class order);
- a kind test in Perl (`$x->isa('Dog')`, `defined $x`): it narrows, and rules
  no branch out (`TODO(perl-kind-tests)`);
- in a pack language, an `||` whose sides test different kinds
  (`is_array($x) || $x === null`) or different values;
- below a block, that a `return` inside a test in it was not taken
  (`if (@_ > 1) { return 1 if @_ == 2 }` leaves `@_ == 2` standing below);
- that a call dies when no way out takes its text: `open_it('nope')` types
  as nothing, and the code after it still reads as reachable. How a call
  ends is asked of the callable, without its arguments
  (`docs/adr/cfg-tier.md` §Effects, `TODO(effect-by-argument)`: a gate, the
  names that come back, an index row, a stored wait and the surface would
  each carry them; whole-program engine);
- which class's name `ref $x` is: a class known only as "that or one below
  it" spells either's, so `ref $x eq 'Foo'` reads both ways
  (`TODO(ref-of-an-exact-class)`: a value says when its class is exactly the
  one, `docs/adr/exact-classes.md`, and `ref` does not read that yet; its
  name should then be the text);
- that `ref $x` is `HASH` where a use alone says what `$x` refers to
  (`$x->{k}` proves a hash, blessed or not), and `CODE` of any sub;
- that a test for truth fails (`if ($mode)`), but for a count and a `ref`;
- which of two tests held where a branch writes
  (`if (@_ > 1 || ref $x) { $y = 1 }`): a way out and an arm of `?:` are
  read by the side, a write is read by every call;
- two conditions on one value are read apart: a value that may be `'a'` or
  `'b'` passes both `return if $m eq 'a'` and `return if $m eq 'b'`.

Cost: a call reads the tests of a sub up to the one its text passes, so N
calls of a sub with N texts read about N²/2 of them.

A call's `arity_hint` is the length of the list it passes, measured where
the call is read: a spread argument (`f(@pair)`, `f(%h)`) gives its values
when its list is exact, and otherwise leaves the values before it as the
least the call passes (`ArgCount::AtLeast`), never a guess. `@_` is one more such list, passed by `f(@_)` and by a call by sigil
with no parentheses (`&f;`, `goto &f`). The build mints it as
`CallArg::Window` (the syntax fact: this entry is the callable's own
argument array); under the call that entered that callable its length is
what the call passed less the shifts the window has pulled where `@_` is
read (`window_length`), so `sub parts { shift->_parse(x => @_) }` asked
with no argument calls `_parse` with one, and with one, two. The frame a
call binds says whether its types are every value it passed (`ArgTypes`'s
whole flag, set when the arity counts them all); a window cut at an
unmeasured spread stays open past what it holds. A window the call has
exhausted still reads nothing rather than `undef`: its reads past the
arguments sit under guards no read narrows (`@_ > 1 ? $_[1] : …`), and an
`undef` there is a hard `undef-deref` warning on the getter arm. Only its
length is known.

## Trade-offs

**Cycle-guard cost.** Widening the cycle key to include the
receiver's full identity + arity hint inflates the guard map under
deep inheritance chains. Acceptable today — hot-path bag queries
short-circuit on the first matching reducer and don't recurse
through the full registry. Coarsening the receiver slot to a
variant-only discriminant (or "any non-None vs None") is not a
safe pruning — two distinct receivers reaching the same attachment
would then share a memo entry, and the memo would hand one
receiver's answer to the other.

**Cycle-guard cost** (above) is the standing trade-off. Per-arm
return witnesses live on their own `SymbolReturnArm(sid)`
attachment, so `SubReturnReducer` claims plain `Symbol(_) +
InferredType` by attachment shape with no source-tag filter — the
"claim by attachment shape, not source tag" rule holds with no
exception.

**Cache invalidation.** `EXTRACT_VERSION` bumps on every payload /
observation shape change. Bumping is free; old blobs re-resolve
lazily.

## Where this is going

The receiver-relative shape is open under `ArgGuard`. New guard
kinds (type-of-arg dispatch, truthiness)
become new variants — `ReturnExprReducer` already handles the
union evaluation. Effects on `Operator` (`Promise<X>`,
`Try<X>`) compose by wrapping the inner evaluator. The
`prompt-sequence-types.md` lattice plugs in here when the
sequence flavors land.

## Test discipline

`return_expr_tests.rs` is the regression suite — red-pin tests
covering the three cross-shape routes that used to break
(coderef-of-method, dynamic-method, anon-closure) plus the
sub whose own returns count `@_`.

`witnesses_tests.rs` covers the evaluator: `Concrete` /
`Receiver` / `UnionOnArgs` / `Operator(ParamOf)` resolution
without the bag in the loop, so reducer logic is testable in
isolation.

External-behavior tests (`builder_tests.rs`,
`type_inference_invariants_tests.rs`) hold unchanged — the
fluent-chain assertions, the Mojo arity tests, and the DBIC
projection tests. Internal-shape pins on
`InferredType::Parametric(...)` from the parametric ADR still
hold; `ReturnExpr` payloads are tested separately.
