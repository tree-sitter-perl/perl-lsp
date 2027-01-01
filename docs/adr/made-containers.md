# ADR: A container says whether the code made it

perl dies on a method called on a reference nobody blessed:

```perl
sub titled { my ($bug) = @_; return $bug->title }
sub found  { my @found = glob('*.bug'); return \@found }
titled(found());        # Can't call method "title" on unblessed reference
```

An array or hash value carries `made` (`Value::HashWithKeys`, `Seq`): the code
made this container, and nobody who held the whole of it may have blessed it.
It is part of the value, so it goes wherever the value goes: through a
variable, a second sub, a method, a stored row, another file. What the
container holds has no part in it: `[@l]` of an unknown `@l` is made.

`InferredType::takes(Method)` and `ref $x` (`Value::unblessed_kind`) read it,
and every check of a method call reads `takes` (`argument-breaks-sub`,
`deref-shape-mismatch`, `override-breaks-parent`). No check asks how the
container was written.

## Where it is set, kept and lost

- **Set** by what makes a container: `[…]`, `{…}`, a list operator, a write
  that vivifies undef.
- **Unset** where a value is known only by its uses (`$x->{k}` says hash, not
  whose), by a declared type that leaves its length open, and for what an
  object holds.
- **Lost** where code out of sight may hold the whole container: it was passed
  on, stored, captured or given a second name (`WriteKey::Unknown`). A reader
  that is itself that use sees it as it was before (`WriteKey::Opened`:
  anything may be inside, the container is as unblessed as it was). So does a
  part read out of a container other code may have written to, as long as that
  container is still made.
- **Kept** by every write to a part, and by emptying it: `%$s = ()` leaves an
  object an object.
- **A join** has it where every side has it.

`\@x` and `\%h` take their answer from the variable (`Maker`). A variable of
the callable that takes the reference, not handed on before, is the code's
own. One declared outside it (a file's `my @list`, a package variable) may
have been blessed by another sub, so it is not. `\@$x` is the container `$x`
held, and says what `$x` says.

## Why it is no part of "how many slots"

Reading it off a list of known length is wrong both ways. `[@l]` has no known
length and is unblessed. `sub wipe { my ($s) = @_; %$s = (); $s->go }` has a
known length, none, and works, since `$s` is the caller's object.

Proved in the formalisms repository (`Solver/Unblessed.lean`): the join stays
commutative, associative, idempotent and a least upper bound; losing it is one
step up, so a solve still ends; and the steps that keep, set or clear it are
monotone, so the order questions are asked in changes nothing. The proofs are
of the rules. That each step of `graph.rs` is one of those rules is tested,
not proved.

## What it costs

A value that held itself may take one more turn to close where the copy it
holds was handed on and the one returned was not: they are two values now.

## Not covered

- Two references to one variable, the second one blessed: `my $r = \@x;
  my $t = \@x; bless $t, 'M'; $r->go` is flagged, and works.
- `return \@list` of an array declared outside the sub says nothing, even
  where no sub blesses it.
