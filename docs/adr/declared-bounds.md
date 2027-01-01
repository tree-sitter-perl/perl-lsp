# ADR: Declared bounds

A declaration states what every value its binding holds is: `x: int`,
`Foo $p`, `T x;`, `private ?Logger $l`. That is not a value: it says
nothing about which value is there now, only what any value there must be.
So it is not a witness the reducers fold. It is a **bound** the registry
caps their answer by, the same way for every attachment and every
language.

## The shape

`WitnessPayload::Bound { ty, evidence, extent }` sits on the attachment it
bounds (a variable's `Variable` / `Place`, a member's declared `Place`).

- `ty: BoundType` is `Type(T)` or `Edge(TypeName(n))`: a class-shaped
  declared type edges into the alias graph so a typedef chases, exactly as
  the value-flow edge for the same spelling would (`BoundType::declared`,
  the one spelling of "declared type → bound").
  `Refined { says, under }` is a binding declared twice: `says` in its
  documentation (PHP's `@param User[] $x`), `under` in the code (`array
  $x`), which the language holds the value to. Both are stored as written
  and read together (`refined`, `solver/value/fit.rs`), because which of
  them holds turns on classes other files declare. The comment is the more
  exact syntax, so it is read unless it contradicts the code (`fit` says
  `No`); undef the code allows stays where the comment leaves it out. A
  declared `Box` is a `Box` of nothing known, so `Box<Dog>` says more of it.
  A stored row whose half is still another file's to answer holds the pair,
  and its reader tells which is sharper (`refined_by_reader`). A
  bound documentation has a part in is `Advisory`. A callable's return
  declared twice is `ReturnExpr::Refined`, by the same rule.
  A comment over a statement (`/** @var Dog $d */`, and `@global` for a
  `global`) is no bound: it says what the variable holds there, until the
  next write. So it is a write of `Composite::Claimed { says, of }`, the
  value `of` read as the comment says: the statement's own write where it
  stores one, else a write of what the variable held. It reads by the same
  rule without the undef (`sharper`): a comment that says no more than the
  code does, or contradicts it, changes nothing, and one over a `?Dog`
  that says `Dog` is what takes the null away. Over an empty list or a null
  the comment is read though it says less (`claimed`): `$dogs = []` is where
  the variable starts, and `Dog[]` what it is for.
- `evidence: Evidence` is why the bound holds. Today it has one variant,
  `Declared(Enforcement)`, and `Enforcement` is `Advisory` (Python: nothing
  at run time), `Checked` (PHP's declared types, a C++ pointer or
  reference binding: a value that does not fit is rejected) or `Converted`
  (a C++ value binding: what is written becomes the declared type, so
  `Base b = derived` holds a `Base`).
- `extent: Extent` is what it holds over: `Lifetime` (a local, past every
  write), `Entry` (a local until the next write, which retires it like any
  value) or `Slot` (a member, class-wide). A slot's bound is in force
  wherever the slot is asked, so its span decides nothing; a local's sits
  at its binding token.

A guard's region (`isinstance`, `instanceof`, `dynamic_cast`, an optional's
engagement test) carries a sibling `WitnessPayload::Proof` at the same
attachment and span, minted by the guard's producer and cut with the region
at the subject's first rebind. That is what makes a region a proof; the
shape of its span says nothing.

Consumers ask the bound and the proof, never the language or the source:
`Evidence::held_under` / `read_proven` (the rule below),
`Enforcement::of_binding` (a binding through a pointer or reference
converts nothing).

## The one rule

`ReducerRegistry::cap_by_bound`, one step in `query_rec_body` right after
the reducer loop. The reducers fold the value as if no bound were there
(the type fold reads a `Bound` only as "something was bound before").

1. The bound in force is the latest `Bound` stated at or before the query
   point. A `Slot` bound holds wherever it is asked; a `Lifetime` one from
   its statement on; an `Entry` one until the latest write marker the read
   reaches (`WitnessBag::latest_reset`: a binary search over the
   attachment's `SpanOrder` write markers, or a scan of an attachment too
   small to have one, so a read costs O(log writes)).
2. The value it caps:
   - a guard's proof holding the point → the fold's value, read by
     `read_proven`;
   - a slot → the declaration, sharpened by its writes and initializer
     (`written_under`): a member's writes are arms of one class-wide value no
     single write decides, and a write in another file, a subclass or an
     out-of-line method is not seen from here. Where their join fits the
     declaration, each arm of the declaration they land on reads as at least
     what they put there (`X|…`, never proof to a diagnostic), and every other
     arm stays as declared: `private ?Logger $l = null` reads `?Logger`,
     `int|Logger $l = 3` reads `int|Logger`, and a write of a `FileLogger`
     makes either's class arm `FileLogger|…`. An arm that types its contents
     keeps typing them (`list[User] = []` reads `list[User]`). A join that
     misfits, or cannot be placed, reads the declaration. The same in every
     language, with no visibility table; whole-program analysis closes the
     type once every write is known;
   - a local → what the facts from its declaration on fold to (its
     initializer and the writes after it), read by `held_under`. A fact
     made before the declaration is another binding's, and a proof and its
     region count only where a point is asked: at no point a guard holds
     nowhere, so a whole-life read never takes its refinement.
3. No value, or an `Unknown` one, reads as the bound: `x: int = f()` reads
   `int`; `T x; x = g();` reads `T`.
4. A known value reads by the evidence and by how it fits:

| | written value | guard's proof |
|---|---|---|
| `Advisory` | the value | the proof |
| `Checked`, fits or undecided | the value | the proof |
| `Checked`, decidedly does not fit | the bound | both at once |
| `Converted` | the bound | the proof if it fits or is undecided, else the bound |

So `y: Base = Sub()` reads `Sub`, `z: int = 1; z = 'x'` reads `str`
(nothing holds a Python value to its annotation), `def f(path: str):
path = Path(path)` reads `Path`, `Base* p = point()` reads the `Derived`
it points at, and `Base v = make()` reads `Base`.

**Fit is three-valued** (`Fit`, `fit(v, B)` in `solver/value/fit.rs`). Value
and bound are both read as their choices: a union's arms, and undef for one
that may be. A choice of the value fits when it fits some choice of the
bound, and is out when it is out of every one; the value fits when all its
choices do, and is out (`No`) as soon as one is. So a bound that gains a
choice never refuses what it took (Lean `BoundFit.whole_yes_mono`):
`{a: 1}` fits `HashRef`, so it fits `Maybe[HashRef]` and `HashRef|Str`.

One choice against one:

- two containers are read part by part: each key against the bound's key of
  that name or else its rest, each place of a list against the bound's place,
  then the keys and lengths the bound asks for. The parts' answers join the
  way choices of a value do, so what is not known inside a container
  (`[$x]` under `ArrayRef[A]`) is `Undecided`, not a misfit. A bound the join
  merged (`HashRef|Dict[d => Str]` is one map, with a named key and a rest)
  takes all that its choices did;
- anything else fits when `join(v, B) == join(B, B)` under the query's
  `class_order` (local and cross-file ancestry): there is no second order of
  classes. A class outside a class is `Undecided` when its ancestry runs past
  what the order sees (`TypeOrder::ancestry_closed`: every class on its isa
  walk is declared in the file or has an index candidate), since an edge the
  order does not hold could put it under the bound, and `No` when the order
  sees all of it.

A bound nothing types (`Unknown`, or open) takes everything. An undecided value is read as a fit,
written or proven alike: a checked binding rejected anything that did not
fit, so a value there that the order cannot place did fit, and the gap is
the order's. A guard that decidedly does not fit a checked bound proves a
value that is both classes at once (`function f(Countable $c) { if ($c
instanceof Logger) … }`), so the read is `Countable&Logger`
(`docs/adr/both-classes.md`): `count` and `info` both resolve. Where no value
is both, or one side names no class (`?string` and a proven `null`), it is
their join.

**A value the reader fills in.** What a file's stored row says of `function
f(Dog $x) { return $x; }` is asked before anyone has passed `$x`, or before
another file has answered. The rule needs the value, so the row holds the rule
over it (`ReturnExpr::Under`, a stated contract) and the reader applies it with
what it passes: `f(unknown())` reads `Dog` from any file, `f(new Pup)` reads
`Pup`. A converting bound needs no value and is answered at once. A value the
file itself is still solving stands as it is.

One driver step rather than a clamp in each reducer that would need one:
the reducers stay ignorant of declarations, and a new attachment kind is
bounded by construction.

## Monotonicity

The cap is monotone in the value only over known values. It maps a value
that is not yet known (`None`, `Unknown`) to the bound and a later, known
one to itself, so while a fixpoint is still finding values the capped
answer can descend from the bound to the value. The fold's worklist only
looks for motion, so it tolerates that. A pass that keeps every round's
facts does not: `settle_member_writes` files a member write under the
class its receiver reads as, and keeps every class a round gave it.
`p: Base = self.s; p.k = 1` would file `k` under `Base` in the round that
had not yet found `self.s`'s value, and under `Sub` in the next.

So such a pass reads with the bound set aside until its rounds settle
(`with_bounds_unfilled`): the cap leaves an absent or `Unknown` value as it
is, and the fold memo is closed meanwhile so no answer made either way is
reused the other. Once no round finds anything, the pass runs again with
the bound filling in, which files only the writes whose receiver nothing
but the declaration types. `declare_slots` runs after the member writes
settle, so a slot's owner is read off settled receivers too.

## Who states it

The query document states what is a declaration and how long it holds,
because both are facts about the declaration (rule #15):

- `@type.annot` is a `Lifetime` bound; `@type.annot.entry` an `Entry` one.
  PHP marks its parameters, promoted parameters and `catch` variables
  `.entry`: PHP checks a parameter's type when the call binds it, and a
  reassignment of `int $x` to a string is legal. Python parameters stay
  `Lifetime`: a checker holds an annotated parameter to its annotation for
  its whole life, and since the bound is `Advisory` a known rebinding reads
  as itself anyway, so the extent only decides what an untyped rebinding
  reads (`str`, not nothing).
- A member declaration declares the slot, so the extractor mints a bound
  on a member as `Slot` whatever the capture says (the promoted parameter's
  property half; its local half keeps the parameter's `Entry`). A
  member-block macro's members (`inject_member_blocks`) are slots the same
  way.
- A guard's producer mints its `Proof` (the pack narrowing pass, for the
  variable regions and the place narrowings alike).
- The enforcement of a language's own annotations is one `LangPack`
  constant, `annot_enforcement` (C++ `Converted`, PHP `Checked`, Python
  `Advisory`), and the extractor mints it onto each bound, adjusted per
  declaration: a declarator that binds through a pointer or reference
  (`Payload::Deref`, the same stack hover renders the `*` from) is
  `of_binding(true)`, so `Base b` converts and `Base* p` does not.

- The runtime declares its own variables. What it keeps in `%ENV`, `@ARGV`
  or `$1` is a row of `builtins::PERL_VARIABLES`, read through
  `LanguageConventions::variable_holds`, and `runtime_bound` answers with
  it wherever the file states no bound: `Lifetime`, from the first line. No
  file carries a witness for it, since it is the same in every file. A
  variable that makes a string or a number of whatever is stored in it is
  `Converted` (`%ENV`, `$0`); one that keeps what a program stores is
  `Advisory`, so `local @ARGV = (3)` reads as itself.

**Why a pack constant minted onto the payload, not a convention read by
language id (rule #14).** The rule says a per-language constant belongs on
the language's conventions, not in every blob. The enforcement is not a
per-language constant at the point the cap reads it: it varies by
declaration (value vs reference binding), and the evidence will gain
kinds that have no language at all (a plugin's assertion, a whole-program
inferred bound over callers). What the pack declares is the default the
extractor starts from; what the cap reads is a fact about one declaration,
so it rides the declaration's own witness. A reducer that looked the
language up instead would be the per-language branch rule #10 forbids.

## What a declaration does, per language

| Language | Declaration | Bound | Extent | Enforcement |
|---|---|---|---|---|
| Python | `x: T = v`, `x: T` | on the local | Lifetime | Advisory |
| Python | `def f(a: T)` | on the parameter | Lifetime | Advisory |
| Python | `*args: T`, `**kw: T` | a list of `T`, a map from `str` to `T`, on the parameter | Entry | Advisory |
| Python | class-body `a: T` | on the member's place | Slot | Advisory |
| PHP | `function f(T $p)`, promoted `T $p` (local half), `catch (E $e)` | on the local | Entry | Checked |
| PHP | `@param T $p`, `@var T` on a property | as the code's own declaration there, under it where it has one | Entry / Slot | Advisory |
| PHP | `T ...$xs` | a list of `T`, on the local | Entry | Checked |
| PHP | `private T $p`, promoted property half | on the member's place | Slot | Checked |
| C++ | `T x;`, `T x = v;`, `T x[n]` | on the local | Lifetime | Converted |
| C++ | `T* p`, `T& r`, any depth | on the local | Lifetime | Checked |
| C++ | data member `T m;` / `T* m;`, member-block macro members | on the member's place | Slot | Converted / Checked |
| Perl | `my $x` | none: Perl declares no type | — | — |
| Perl | a sub's invocant (`my ($self) = @_`, the class convention, a modifier's or plugin's invocant position) | `FirstParam` of its package, on the parameter | Entry | Assumed |
| Perl | `@_` at a sub's entry | the window the sub states (the invocant, then anything), on `@_` | Entry | Assumed |

A container spelling states its elements (`list[int]`, `dict[str, int]`,
`tuple[int, str]`, `tuple[int, ...]`); PHP's `array` bounds
to the map, the top of its arrays once a list joins a map (`ListIntoMap`),
so `?array` is an optional map, and `iterable` to that map or a
`Traversable`. A local or parameter still reads its
written shape where it fits (`{a: Numeric}` fits `array`).

A C++ plain reassignment (`x = rhs`) is anchored like every other pack's
write (`@flow.assign`): a `Lifetime` bound outlives its marker.

## Assumed bounds

`Evidence::Assumed` is a bound nothing states: a convention standing in for
a value no caller has supplied. Perl's guessed invocant is what it stands
in for: a named sub called as a method takes its invocant first. Every
place that guess types carries it: the named parameter
(`push_invocant_type`) and `@_`'s window (`push_arg_window`), the value
and the bound alike under the question below, so where the guess does not
hold neither is there. Where it holds, every read rule is `Advisory`'s (a
write or a guard's proof reads as itself), and one more holds because the
bound only stands in (`Evidence::stands_in_only`): a guard's operand that
holds just the bound tests no value (`ReducerRegistry::bound_stood_in`). A part of an assumed value is
assumed: a guard on `$_[0]` reads the part of `@_`'s window bound its path
names (`ReducerRegistry::part_stood_in`).

A call never guesses: it fills `@_` with what it passes, invocant
included. Only a read with no caller in hand (hover in the body, the
sub's own diagnostics, a return asked without arguments) takes the guess,
and that read decides it (`Question::ReadsAsMethod`, under a
`WitnessPayload::Where`):

- what the file says of how the sub is called comes first
  (`InvocantSaid`): a parameter named `$self` or `$class` is the
  invocant; a sub the file only calls as a function, or its package
  exports, is not;
- otherwise the sub is a method only in a class, as its own file shows
  the package (`PackageFacts::is_class`). Another file declaring the
  package does not count: in a tree of `package main` scripts one `bless`
  would turn every helper into a method.

A guard in the body does not decide it. `ref $e eq 'ARRAY'` says what one
branch takes, not how the sub is called: the guard's proof types its own
side, where the class is gone, and every read outside that side keeps the
guess, so goto-def, references and rename still find the calls there.

A test the guess passes leaves it standing: `reftype $e eq 'HASH'` asks
what the value is made of, and a blessed hash answers it as a plain one
does, so there `$e` is still a `T`. A call on the guarded side of a `ref`
test has no class: the enclosing class answers for a sub's receiver only
where its type says nothing (`Value::leaves_class_unsaid`), never over what
a guard proved.

```perl
package T; sub new { bless {}, shift } sub tmpl { 1 }
sub f { my ($e) = @_; if (ref $e eq 'ARRAY') { $e->[0] } else { $e->tmpl } }
```

reads `$e` as an array under the guard and as a `T` in the `else`, where a
meet with the guessed `T` left nothing under the guard. A declared bound is
what the value is meant to be, so a guard under one still meets it.

Whether the first parameter is the invocant is the same question wherever
it is asked. The parameter carries `Invocant::Guessed`, and a reader with
no call in hand takes it as the invocant: signature help, completion, the
outline and the dump through `FileAnalysis::params_of`, inlay hints and
semantic tokens through `FileAnalysis::is_receiver` (a stated receiver
keeps `SymbolFlags::RECEIVER`), arity through `FileAnalysis::param_arity`,
and a call binding its arguments through `Callee::params`, so a plain call
skips a guessed head just as it skips a stated one. The build does not
conclude it: it places a call's keys past a guessed head only at the read
(the callee is left unnamed, as for one another file declares), and keys no
input off one.

## What a parameter takes

Signature help and an argument slot's expected type (`param_type_by`)
ask what a parameter is declared to take, not what the body leaves in it:
`FileAnalysis::param_declared_type` reads the bound on the declaration at
the parameter's binding site (`ParamInfo::binding_site`), chasing its alias
edge, and they fall back to the body-end read only where no declaration
bounds the parameter (every Perl parameter). `function load(string $p) {
$p = realpath($p); }` takes `string`. A pack states
its parameters with the same binding site
(`query_extract/extract/members.rs`).

## What is not here

- **Contradictions.** A write that does not fit its bound reads by the
  rule above; nothing says so yet. `bound_contradictions` and the
  `contradicts-bound` diagnostic are the next part of this design: a
  query-time verdict over the writes the producer already mints, with
  severity from the evidence.
- **Declared returns.** A function's declared return is its `Symbol`'s
  value and wins over its body: narrowing it to what the body returns
  (`: Animal` whose body gives a `Dog`) would be unsound for a method a
  child overrides. The body answers only what the declaration leaves out
  (`ReturnExpr::Filled`, `registry/filled.rs`):
  - a list or map named without its contents (`: array`, `-> dict`) holds
    what the lists and maps the body returns hold;
  - a class that takes type arguments, named without them (`: HasMany`),
    has those the body's object is one under
    (`return $this->hasMany(Dog::class)` is a `HasMany<Dog>`, and under
    `: Relation` a `Relation<Dog>`).

  The arms are minted only for a declaration that may leave something out,
  and read only where the declared type does. Where only another file can
  say whether its class takes type arguments, the question is held with the
  body beside it, and the body is worked out once the class is known to
  (`AskCall::filled`). A body one of whose values
  nothing types, or that gives an empty list alone, adds nothing. A body
  that yields is no evidence: what it returns is not what a call gives. An
  answer that comes back round to the callable adds nothing to it. A stored
  row holds the question where the class, or the body, is another file's.
  The same rule reads `new Box($dog)`: the class is what is said, the
  documented constructor what fills it in.
- **Other evidence.** A plugin's type override still short-circuits
  through `PluginOverrideReducer` and the source-priority axis; its target
  form is a bound with its own evidence. A bound the whole-program engine
  infers must never cap (a bound the fixpoint moves breaks even the
  monotonicity over known values), which is why `Evidence` is a closed
  enum: that kind arrives with its own rule, written in the exhaustive
  matches.
- **Definedness under a decided non-fit.** A `Checked` write that
  decidedly does not fit reads as the bound, `Optional` included, though
  the value is certainly defined.
- **A member declared in another file.** A write to a member whose
  declaration lives in another file (a C struct in its header) lands on
  the writing file's `Member` attachment, not the declared place, so the
  declaration's bound never caps it: a read of `l->head` joins the
  `Numeric` of `l->head = NULL` with the declared `cb *`.
  `TODO(member-bound-across-files)` at `settle_member_writes`.
- **A C string.** The C++ pack's `annot_type` sees the pointee's spelling,
  so `char *s` is bounded by `Numeric` and `s = "x"` reads `Numeric`, as
  an initialized `const char *s = "x"` does. `TODO(cpp-char-pointer-string)`
  in `build/packs/cpp.rs`.
- **A pointer behind a typedef.** Enforcement is read off the declarator,
  so `hisds s` (`typedef char *hisds`) is a value binding and converts.
  Through a class-pointer typedef that drops a fitting subclass to the
  declared class.
- **A write in a branch joins past it.** Past
  `if ($c) { $p = new Derived; }` a `Base $p` reads the branch's join
  (`docs/adr/cfg-tier.md`) of the path through the arm and the path
  around it, each read by the rule above, exactly as an undeclared local
  joins.
- **A class under `callable`.** The lattice places no class under
  `CodeRef`, so whether an object fits a `callable` is undecided: in
  `function f(callable $c) { if ($c instanceof Closure) … }` the guard reads
  as `Closure`, and passing an object no code can call is not reported.
  `TODO(callable-classes)` at `fit`.
