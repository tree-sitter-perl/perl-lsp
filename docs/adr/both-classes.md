# ADR: An object that is several classes at once

`InferredType::AllOf` is `A&B`: one object, of `A` and of `B`. It is what two
class tests that both passed say of a value, and what PHP's `A&B` declares
(`StatedType::all_of`, unread where a part of it names no class the build can
read, as `static&A`).

```perl
if ($x->isa('Reader') && $x->DOES('Writer')) {
    $x->fetch;    # Reader's
    $x->put;      # Writer's
    $x->nope;     # 'nope' is not defined in Reader or Writer
}
```

A union is the wrong answer there. `Reader|Writer` says the object is one or
the other, so each call only one of them has reads as a call that may die.

## A choice of sets

A value is a choice of arms, one of which holds; an arm is a set of facts that
all hold (`Value::facts`; one fact for anything but an `A&B`). `Value::both`
combines what two tests say: each arm of one with each arm of the other, the
facts of both kept. Tests combine to one answer in any order (formalisms
`Solver/AllOf.lean`), because leaving out `A&B` beside `A` reads the facts
alone and no class order.

What `Value::all_of` keeps:

- each class once, sorted, two or more;
- an object of *exactly* a class stands alone, since it is nothing below it
  and no other class. Two different exact classes are no object;
- a class another one stands below, where the order at hand says so, is left
  out: `Animal` and `Dog` are `Dog`. A stored value may hold both where its
  file cannot tell, and the reader leaves the wider one out
  (`Value::uncovered`), as with a union's covered arms
  (`docs/adr/exact-classes.md`).

Where no value is both (two exact classes, an object and `undef`) or neither
side names a class, `both` answers nothing and the caller keeps the answer it
had.

## Where tests combine

`FrameworkAwareTypeFold`, over the regions guards prove
(`WitnessPayload::Proof`): guards over one region (`&&`) hold together, and
the narrowest region holds together with every one around it. So one
condition, nested `if`s and successive exits give one answer. A write ends the
regions before it, as it always did, and a write's own region is no proof:
the writes to a member that tie are still arms of a union.

Past an exit (`die unless $x->isa('A') && $x->isa('B')`) one test proves both
on one path, and `Proofs::prove` keeps them as one fact. What a constraint
value admits (`$type->check($x)`) is only known when asked, so of a constraint
and a class test in one such exit the first stands.

A declared type the guard decidedly does not fit is the other producer:
`function f(Sized $c) { if ($c instanceof Logger) … }` reads `Logger&Sized`
(`docs/adr/declared-bounds.md`).

Only a guard that states a type combines (`Proves::States`: `isa`,
`instanceof`, `ref $x eq 'A'`). One that says what is left of the value it read
(`Proves::Narrows`: `defined`, `ref $x eq 'HASH'`, a failed test) read it under
every guard around it, so nothing is missing from it, and what it read may be a
guess: a sub's first argument is guessed to be the package's own object, and
`ref $x eq 'ARRAY'` past `ref $x ne 'HASH'` is still a plain array.

A value's own type does not combine with a test: past `$dog->isa('Animal')`, a
known `Dog` reads as `Animal`. In one condition with a guard that narrows, it
does (`defined $dog && $dog->isa('Animal')` is a `Dog`): the two hold over one
region.

## What a reader asks

- **A method call** asks each class, each with the classes known below it, and
  joins what those that have the method answer
  (`registry.rs::dispatch_on_each_class`). A class without it says nothing. A
  method that returns its own object gives the whole `A&B` back. Which class
  runs where both have it is the method order of a class nobody has named, so
  both answers stand.
- **A missing method** is missing where no class of a value has it. Classes
  come grouped by value (`ReceiverClasses::each_value`), so a union still
  warns for each arm on its own. A method only a known child has still warns.
- **Completion** offers, for each value, what any of its classes offers, and
  over several values what all of them do.
- **References and rename** follow the class that has the member, and all of
  them where none does (`FileAnalysis::classes_answering`).
- **A slot** is any of its classes' to say, and a key's owners are all of them.
- **`isa`** always holds where one of the classes says so.
- `class_name()` answers nothing, as for a union: a reader that wants one
  class has to ask for several.

The solver holds an `A&B` as one atom that is an object of several classes
(`EngineRules::objects_of`).

PHP's own `A&B` declarations are not read into this type yet.
