# ADR: An object holds what its constructor was handed

```perl
package Holder;
sub new { my ($c, $row) = @_; return bless { row => $row }, $c }
sub row { my ($self) = @_; return $self->{row} }

Holder->new(Artist->new)->row;   # Artist
Holder->new(Album->new)->row;    # Album
```

A class answers for its slots as one: what `Holder` keeps under `row` is
whatever any code puts there, so both calls read the same type, and here none,
since `$row` is a parameter. An object says more: `InferredType::Object { on,
inside }` is an object of the class `on` holding `inside`. Who asks for a class
reads `on`; who reads a slot reads `inside` first, and the class for what
`inside` does not say (`PStep::Untold`).

## Which slots an object remembers

`bless` makes an `Object` where it runs in a body a call entered, and only
with the slots that can differ from one object to the next
(`WitnessBag::slot_origins`):

- the body fills the slot with something it was **handed**: an argument, a
  part of one, or a value built out of one, or blesses a hash that came to it
  whole (`{ @_ }`, `bless $class->SUPER::new(@_), $class`);
- **no code of the file replaces the slot** on an object made elsewhere
  (`$self->{row} = …` in a method), nor does the file of another class whose
  code runs on it: a child the object is of, or a parent the constructor's
  class inherits from (`registry::object_made`). Math::BigRat's `copy` fills
  `_a`, and Math::BigFloat's `round` replaces it.

Any other slot is the same for every object, and its class answers. An object
with no such slot is its class alone, at no cost. That is most of them.

The value of a slot is what the constructor's own body writes there, under its
arguments (`WrittenAsCalled { every }`), and all of it: no other code of the
file writes the slot of an object this one makes. Asked as the class's slot,
every other constructor's writes would be read too, for each object made.

## It is fixed when it is blessed

No write and no call changes an `Object`. A slot that is written later is not
remembered at all, which is what makes that sound within the files read.

Following the writes was tried first: an object that each `$self->{k} = …` and
each call it was passed to changed. It read more slots, and Math::BigFloat
went from 37 s to over 200 s (27 Dec 2026), because a number object holds
number objects and every arithmetic step made a new one. Fixed, and with only
the handed slots, it takes the same 37 s.

## A constructor nobody wrote

```perl
class Box { field $item :param; method item { return $item } }

Box->new(item => Cart->new)->item;   # Cart
Box->new(item => Hat->new)->item;    # Hat
```

A core `class` and a `has` framework (Moo, Moose, Mouse) make the constructor
from the declarations, so no `bless` says what the object holds. The
declarations do. Each class states its part once, on what its `new` returns
(`WitnessPayload::Constructs`): the slots it fills, the name `new` takes each
under, and what stands in where the call leaves one out (`=`, `//=` and `||=`
for a field; `default` and `builder` for `has`). A class that writes its own
`new` states none.

No `new` symbol is declared. Whose `new` runs is a question for the object's
class, not the one that declares a field, so the parts are put together where
the call is read (`registry/constructed.rs`): every class of the receiver,
parents first, in whichever file each is written, and a child's `builder`
where it has one. Where a class above writes a `new` of its own, or one
rewrites the arguments (`BUILDARGS`, or a modifier on it), nothing is said and
the class answers.

A field is read by name, so its variable is the read
(`WitnessPayload::Kept`): what the object the method runs on was given, else
what the field starts as, or anything. The slot is named for the class too
(`Box::$item`), since a child's field of the same name is another one. A
field its class writes after it is declared is not remembered; no other code
can write one. A `has` attribute is remembered, unless `coerce` makes
something else of what was passed, under the same check for code that replaces
the slot as a written constructor's.

What a slot starts as is an edge that is no write (`WitnessPayload::Starts`),
so a default never counts as code replacing what the call passed. A default
that reads the object is asked with the slots filled before it; one that does
not is asked without them, or a class of N defaults would copy its slots N
times at every `new`. The options
that say all this are the plugin's (`FillOptions`). A `builder` names a method
and declares none: the class, a child, or whoever takes the role writes it, so
the name is a reference to it, and one nobody wrote is no finding.

## An attribute with a setter

```perl
package Box; use Moo; has item => (is => 'rw');

my $box = Box->new(item => Cart->new);
$box->item;              # Cart|…
$box->item(Hat->new);    # in a file that declares Box
$box->item;              # Cart|Hat|…
```

Whoever holds the object may call the setter, and the object is fixed when it
is made. So the slot holds what `new` was given, or anything (`settable_as`).
A read of a part the object is not sure of asks the class as well, which adds
what the setter calls in the files declaring the class store, and the
attribute's default. No call
is followed: which came last, and on which object, is not known. This is so for `is => 'rw'` and `'rwp'`, a
`writer`, an `accessor`, a `clearer`, every Mojo::Base attribute, and a core
field's `:writer`, by whichever constructor made the object.

An attribute with a setter that `new` was not given one for, or was given
`undef`, is not remembered: its default is the same for every object, so the
class answers, with the default and the setter calls.

A setter is no write that replaces the slot, unlike `$self->{item} = …`: it is
declared with the attribute, so its calls can be read back beside what the
object holds.

## A write that does not say what it leaves

```perl
sub new  { my $c = shift; return bless { @_ }, $c }
sub fill { my ($s) = @_; $s->{$_} = Hat->new for keys %$s }

Box->new(item => Cart->new)->{item};    # Cart|…
```

The object may say a finished type only where every write that can reach the
slot is told of (Lean `MadeOf.lean`). `slot_origins` tells of those that name a
slot and store a value. Every other one leaves the slot open, as a setter does
(`WitnessBag::touches`): a computed key, a slice, `delete`, `undef`, the whole
hash assigned, a loop that writes its own variable over `values %$s`, a write
through a reference to the slot, and a slot handed to a sub that writes its
arguments. One that names no slot opens them all. This holds in the
constructor, in any code of its file, and in every other file of the object's
classes (a second file of the constructor's own among them), which say beside their bag whether they write such a slot
(`FileAnalysis::writes_unnamed_slots`).

A container's one slot (`containers()`, `docs/adr/plugin-system.md`) is not
opened by a write that names no slot in a file of the object's classes:
what a class is a container of is declared, and the `$_[0]->{$name} = …` a
resultset inherits from Class::Accessor::Grouped does not give it other rows.
A write that names the slot still opens it.

They are read off the writes to the place (`PlaceWrites`), the one list every
write is on, and not off its spellings. A hash the file only fills (`my %h`)
or makes and never blesses is no object.

## A constructor in another file

A stored answer (`docs/adr/stored-equations.md`) is solved before its reader's
class is known, so `new` answers "an object of the class you ask on, holding
this": `AuxOp::Blessed`, solved per class as a method call is. The reader's
index says which files declare that class, so the check on a child's file is
made there. A constructor nobody wrote has parts in several files, so the
stored answer of one that states a part is the question itself
(`Question::Constructed`), put together where it is read. It is not the call of
`new`: a file whose answer to that call is the call again knows nothing of it.

What the constructor blesses may wait for the caller too (`bless { @_ },
$class`: which slots it brings is the reader's to know). The object then waits
for that value as for its class (`engine::Taken`), with what the constructor's
file says of each slot it could bring: written beside it, replaced, or settable.
Once the value is known the slots go in, by the same code that runs where it
was known at once (`registry::brought_by`).

A value is read to compute with through `registry::operand::Operand`: known,
or still waited for. A match on it answers for both, so no reader takes "not
yet" for "not a hash". The two ways a rule comes by a value both hand it over
sealed, and the compiler refuses a look at its shape past the seal:

- what a chase answers is a `registry::operand::Read`;
- what the bag holds, and what a chase put there for the reducers, is a
  `BagType`, read as `Said`.

What is only passed on, joined, or asked for its names says so (`handed_on`).
From there it is a plain `InferredType` and nothing stops a look at it: the
solver's own rules look for the names a value holds on purpose, and `Pending`
stays a case of the type because the solver's terms are made of it.

A method called on such an object is one of the stored answer's cases
(`engine::send_receivers`), and the case is asked of the object whole, with
what it holds: `Art->new->one` is `$_[0]->cds->first`, and `first` needs the
box `cds` made. A receiver still being solved is asked by its class alone: it
would hold more at each reading, and its case is asked once.

Which classes a call may be made on, while its receiver is still being solved,
is read off the equations the receiver comes from (`Dispatched`,
`engine::value_terms`). That walk keeps the place it is after
(`solver::reach::Reach`): for `my ($n, $by) = $x->scaled; $n->round` it takes
what stands first in the list, wherever a write or a read moved it from, and
never the class of `$by`. A class met in another place would have `round` asked
of it, and all that calls in turn. The place is kept three steps down, then
everything below it is taken, so a loop that reads a part of itself ends. One
equation is read at 32 such places at most, then whole below each first step
(`reach::MOST_DEEP`): a loop that goes into one of N keys each time round
(`$t = $t->{$k}`, each `$k` written out) has N^3 of them. A class met too often
is asked in vain, and answers nothing.

## What is shown

Hover, completion and warnings show the class, and a class a plugin calls a
container (`containers()`, `docs/adr/plugin-system.md`) with what it holds:
`ResultSet<Artist>`. Two objects of one class that
hold different things are one class to a reader (`Value::classes_alone`), and
join as one object holding either (`Core::with_its_twin`).

## Not covered

- A write to an unnamed slot of an object held by a slot of another
  (`$x->{box}{$k} = …`): whether `$x->{box}` is an object is not asked.
- A slot handed to code nothing here has read, which may write its arguments.
- `delete @$s{qw(item)}`: the slice is recorded as handed on, not as taken out.
- A slot replaced by a file that declares none of the object's classes:
  the object still says what its constructor put there. A setter called there
  adds nothing, but the slot is open already (`Cart|…`).
- A slot a method of the file sets (`sub row { … $self->{row} = $_[1] }`), and
  one a helper fills (`$self->_init(@_)`): the class answers.
- Arrays and code references that were blessed.
- A constructor that hands itself the object it is making
  (`TODO(blessed-in-its-own-system)`): the object and what it is made of are
  one system, and the object says nothing of what it was brought. The answer
  stays open (`Cart|…`).
- An attribute a child changes (`has '+x'`): the class answers.
- A name Mojo::Base's `new` is passed that no `has` declares.
- `$class->SUPER::new(%args)`: a hash passed on as a list loses the names of
  its keys, for every call and not only this one. `SUPER::new(@_)` into another
  file loses the arguments the same way.
