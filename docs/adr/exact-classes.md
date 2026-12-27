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
A person is shown the topmost classes alone (`Value::topmost`): a hover over
`Kid|Lib` reads `Lib`.

## Which classes a call asks

`registry.rs::with_overrides` and `receiver_ends`: an exact entry asks the
class and what it inherits; any other also asks each child the file or the
index knows (`class_family`, 64 classes, past which the answer is open). The
method's own body runs under the same object: `self_receiver` hands an exact
entry on as it is where the class has children, so `$self->mk` inside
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
