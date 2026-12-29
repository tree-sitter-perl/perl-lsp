# Argument needs: what a sub's body asks of what it is passed

`sub show { my ($h) = @_; $h->{name} }` dies on `show("ann")`, and nothing at
the call says so. The body does: every run of it that comes back has used its
first argument as a hash reference. Each file states that of its own subs,
so a call can be held against the sub it runs.

## What a need is

A need is stated only where every run of the body that comes back makes the
use on the value the call passed. That leaves out:

- a use under a condition, in a loop that may make no pass, or past an exit
  (`return unless ref $h`), unless the exit is what makes the use
  (`return $h->{x}`);
- a use in an `eval`, a `try` or a nested `sub`, which the body outlives or may
  never run;
- a variable written since it was bound, one handed to a call that may write
  it, and a `$_[0]` read after something moved `@_` along;
- a parameter whose default may replace what the call passed (`$h //= {}`,
  `shift || {}`); one that only fills in for a missing argument (`$h = {}`)
  keeps its need;
- the receiver of a method (`$self`, `$class`): the object the method was found
  on is one it was written for.

A body uses an argument itself (`SubNeeds::uses`) as a reference
(`ArgumentUse::Reference`, with what the use makes of an undef and of a string
under the hints in force there) or by calling a method on it. Or it hands
arguments on to another call (`SubNeeds::hands`), one entry per call, with
where each of its own arguments lands among the callee's.

`FileAnalysis::sub_needs` holds one row per body that needs anything. The row
names the body by where it starts, which is how a callee finds it
(`FileAnalysis::body_of`), and by every name a call may run it by, a
typeglob's included.

## Why it is a lane of its own

A witness goes with the bag, and a symbol with the symbol table, once a file is
stored. A caller's check must not read the file back: doing so took 24% more
memory over nine codebases (2026-12-29). So the rows stay on the stripped copy,
as the exports do. They hold no type and conclude nothing about a call.

## Which sub an argument is handed on to

`HandedTo` is what the call site says: a body of this file by its row, a plain
call's name with the package it is written in, or a class and a method.
Finding the sub is left to the reader, with the index.

A method on a value names the value (`HandedTo::OnArgument`,
`HandedTo::OnValue`), and there are three:

- *the object the method was found on* (`$self->show($h)`). The caller knows its
  class, so the body is solved once per class it is run on, and only where it
  makes such a call.
- *another argument* (`sub f { my ($o, $h) = @_; $o->show($h) }`). Which `show`
  that is differs from call to call, so the body's answer holds the question:
  "`$h`, as the first argument of `show` on argument 1". It travels to callers
  like a use does, and the call that passes an object of a known class answers
  it. The call's arguments travel together, so `f($a, $b)` and `f($b, $a)` in
  one body stay two questions.
- *a value the file makes* (`my $ua = Agent->new; $ua->get($url)`). Its type is
  a row of the file's stored equations, `ConclusionKey::Written` for the place
  it is written at, like the row of a sub's return. It is solved once, when
  first asked, and kept with the others (`stored-equations.md`); the reader
  puts its own index in. The file is not read back.

A body keeps at most 32 questions about other arguments: subs that pass their
arguments round in another order make one per order. Past that a warning is
missed, never made up.

## Another file is saved

The rows are not part of the file's `Surface`. What a caller depends on is not a
row but what the rows it reaches add up to, and a rename of `$h` or a new
`_helper` moves rows without moving that.

So whoever reads them compares what they add up to.

## Not covered

- A `method` of a native class: `TODO(method-params)`.
- A need that turns on another argument's value.
- Callbacks, and subs named by a string.
