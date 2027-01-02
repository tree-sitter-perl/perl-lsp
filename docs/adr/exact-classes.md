# ADR: A value keeps every class it met, and says which are exact

`InferredType::ClassName` holds an `ObjectOf`: a class, and whether the
object is of **exactly** that class or of the class **or a child**.

```perl
package Lib;  sub new { bless {}, shift }  sub mk { 'x' }
package Kid;  our @ISA = 'Lib';            sub mk { [1] }

Lib->new->mk;                        # exactly Lib: asks Lib, a string
if ($y->isa('Lib')) { $y->mk }       # Lib or a child: a string or a list
($c ? Kid->new : Lib->new)->mk;      # one of each: asks both
```

## What is exact

Exact is what the code states outright: an object just built (`Lib->new`,
`bless {}, 'Lib'`, PHP `new Lib`, Python `Lib()`), a class name written as
one (`Lib->`, `Lib::class`), and a test of the class itself
(`ref $x eq 'Lib'`, `blessed($x) eq 'Lib'`). A constructor that blesses into
the class it was handed is exact when that class is.

Everything else is "or a child": `isa` and `instanceof`, a declared
parameter, return or property, a method's own invocant, and whatever a
plugin's Perl states, since a plugin writes `Foo->new` for "a Foo". A place
nobody thought to mark is "or a child" too, so a forgotten mark asks more
classes than it had to and never misses one.

## The class a constructor was called on

A constructor's body may leave part of its answer unknown:

```perl
package Kid; sub new { my $class = shift; return Meta->new->mk($class) }
# mk returns a Meta, or something nothing types
Kid->new;    # Kid|Meta|…
```

The unknown part may be an object of the class `new` was called on, so that
class goes in beside what is known (`ReducerRegistry::constructed_on`), and
the answer stays open. It goes in at every call, one the body makes of itself
included, and where the body's answer is still being solved it goes in as an
equation (`Holds::Untyped`), so no reading order loses it. A finished answer
gets no class. `Kid` alone, with nothing open, is the answer only where no
file writes a `new`: that is a fact of the index, never "the body came out
empty" (formalisms `Solver/HalfKnown.lean`: `fill_mono`, `fill_late`,
`none_yet_wrong`).

The entry is marked `ObjectOf::supposed`, because no code states it. "Not
defined" is raised only for a class the code states, and only where no class
of such an answer has the method (`ReceiverClasses::values_that_lack`,
`warn_no_more`). An entry the code does state covers a supposed one of the
same class and no other: beside `Lib or a child`, the supposed `Kid` below it
is what says that `Kid`'s own methods may be there (formalisms
`Solver/CalledOn.lean`: `warn_drop_wrong`). A supposed one covers none.

It is also the one entry a join drops: `Kid` supposed beside the same entry
stated is the stated one (`ObjectOf::states`), and a call asks one question for
both. That needs no class order, so a stored value may do it. Math::BigInt's
methods answer objects of three classes, each met both ways, and every question
about them was asked for each spelling of each. An object that says what it
holds may, beside its supposed twin, hold anything more.

A class with a parent nobody can see (`use parent 'Not::There'`) is still a
finished answer of `new`: "no file writes one" is taken from the files there
are. What reads a class to warn asks for unseen parents itself
(`openness.rs`).

## The join keeps them all

`Kid|Lib` is not folded into `Lib`. Folding asks the class order, and which
order a reader knows depends on when it asks and what is indexed by then, so
a folded value held whatever its first reader knew. Now no join, and no
solver value, asks how two classes stand. What follows:

- a stored answer holds the classes as its file states them; the reader's
  index says how they stand;
- the classes of a value are one kind for the union's width cap, and have
  their own: `OBJECT_CAP` (16). The cap counts every entry held, a covered
  one too, or a value would shrink as it grew (formalisms
  `Solver/Entries.lean`);
- a `ref $x` string stays beside the class it names.

## Covered entries are left out at the exit

`Value::uncovered` drops what another entry covers: `exactly Kid` beside
`Lib or a child`, or a `ref` string whose class stands beside it. A question
gives the same answer with and without them (`drop_same`), so the registry's
answer leaves them out (`Value::for_reader`) and nothing inside a solve does.
It leaves them out of what a list or a hash holds too: a call still being
solved asks `Lib or a child` alone (`Filling::answered_for`) where one whose
receiver is known asks every entry, so a covered entry kept in a part says only
which of the two came first.
A person is shown the topmost classes alone (`Value::topmost`): a hover over
`Kid|Lib` reads `Lib`.

## Which classes a call asks

`registry.rs::versions_below`, for every method call (`dispatch_invoke`), and
`receiver_ends`: an exact entry asks the class and what it inherits; any other
also asks each class below it the file or the index knows (`class_family`).
How, by the number of classes in the family (proofs: formalisms
`Solver/EachClass.lean`):

- **2 to 8: one by one**, each on an object of exactly that class, one that
  only inherits the method too. This reads what the one entry reads
  (`each_same`), and what a body calls on itself is that class's alone.
  An interface in the family is asked as "it or a child": no object is of an
  interface itself, and the class below it need not be one anybody wrote (a
  test double's is made as it runs). Its methods have no bodies, so nothing in
  them asks the versions again.
- **9 to 64: once per version** of the method: the class itself, and each below
  it that defines the method or has a parent outside the family to get it from.
  A version is asked on exactly its class where every direct child has its own,
  else on "it or a child". No class is missed (`versions_cover`); an answer may
  be wider than one by one.
- **Past 64** the answer is open.

A class can have a method no file writes in it. App::Cmd::Setup puts
`_plugin_plugins` into the class that says `use App::Cmd::Setup -app`, over the
`sub _plugin_plugins { return }` its base has:

```perl
*{"${into}::parts"} = sub { @list };
Sub::Install::install_sub({ into => $into, as => 'parts', code => sub { @list } });
```

Which class gets it is only known as the code runs (`ComputedSub::is_unplaced`),
so where a project file does this for a name, a call of that name on "it or
a child" also gives the unknown value, and its ends are unknown
(`may_run_unseen_version`). The file has to name the class, or one above it up to
the one that declares the method: whoever writes an override knows what it
overrides. Without that, one generator that puts a `new` into the classes it
makes would open every `->new` of the project. What this misses is an installer
that names no class at all and is handed everything as it runs. An exact object is not asked: its class is a file's
to say, and `docs/adr/openness.md` covers a name that class misses.

Asking a version on "it or a child" where the class could be named asks every
version again at each call the body makes on itself, and once more for each
kind of argument. In classes whose methods all call each other that never thins
out: three classes with four methods took 6.5 million solver steps and take
177 thousand one by one (stress family `override-circle`). Math::BigInt's first
check went from 45 s to 29 s (28 Dec 2026). One by one at any size is no
answer either: a family of 23 controllers walks one inherited `new` 23 times,
17% of Conch's CPU.

A method that returns its own object, or builds one of its class, gives an
object of any class that runs that version: `Lib`'s gives the caller's own,
one only `Kid` has gives a `Kid`. The call says so as it takes the answer
(`Asked::object`). Folding "exactly each class of the family" into "C or a
child" afterwards would let a larger answer hold fewer entries, and the cap
would then depend on the order (`replace_wrong`).

The method's own body runs under the same object: `self_receiver` hands an
exact entry on as it is where the class has children, so `$self->mk` inside
`Lib::go` asks `Lib` alone when `go` was called on `Lib->new`. A class with
no children is entered as its own invocant, which asks the same and shares
one answer between callers inside and out.

"Or a child" alone would be too slow to ship: without exact marks every
constructor chain asks every child, and Math::BigFloat with no time limit
went from 27 s to 131 s (27 Dec 2026).

## A string that names a receiver

`ref($p) || $p` handed up through `SUPER::new` is the object or the name of
its class. A known value is read as the classes it names
(`into_invocant`). One the solver still holds by name goes on as a term over
it (`ProjectionStep::Invocant`), so a stored constructor hands its parent the
class and not a string.
