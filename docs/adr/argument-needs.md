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
- a parameter with a default, which the call may leave out;
- the receiver of a method (`$self`, `$class`): the object the method was found
  on is one it was written for.

There are three kinds: used as a reference (`ArgumentUse::Reference`, with what
the use makes of an undef and of a string under the hints in force there), a
method called on it, and handed on to another call as its argument `to`.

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

A method on a value (`$ua->get($url)`) is not followed. Which `get` that is
takes the type of `$ua`, and typing it takes the whole file. Over nine
codebases that is 60 of 4,024 links, and the same warnings (2026-12-29).

## Other files are told

The rows are part of the file's `Surface`, without their places: a caller's
check reads them, so a saved change to them checks the caller again, and an
edit that only moves lines does not. A private sub's rows count too, since a
visible one may hand its argument on to it. So a change to what `_helper` needs
checks the file's readers again though none of them may call it. Storing each
visible sub's needs with the calls inside the file already followed would avoid
that, for more work in every build.

## Not covered

- A `method` of a native class: `TODO(method-params)`.
- A need that turns on another argument's value.
- Callbacks, and subs named by a string.
