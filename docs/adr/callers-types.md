# Callers' types: what the project's calls pass a sub

`sub show { my ($bug) = @_; $bug->| }` says nothing of `$bug`. The calls of
`show` do: with `View::show(Bug->new(1))` in the project, hover shows `Bug|…`
and completion offers a bug's methods. A hash the callers pass completes its
keys the same way.

It is a question for a person reading the body, asked by hover and completion
alone, and only where the body itself leaves the value open
(`callers_may_say_more`).

## Always open, and out of a check's reach

Other code may call the sub too, so what callers pass is joined with
"anything": the answer always carries `…`. `$bug->nope` is no finding on the
strength of one caller, so no check may read these types. That is the
compiler's to hold: `FromCallers` hands out a shown label or completion items
and has no way to a type or a class, and `EnteredBy`, which carries the types
into a read of the body, is made by it alone.

## The calls are stored

Each file's calls are syntax facts (`FileAnalysis::call_sites`): the name
called, how the site says which sub that is (`CallRuns`), and where each
argument is written. They go in the `calls` table with the file's other rows,
by name, for the project's own files. So who calls `show` is one indexed read,
and saving a file replaces its own calls and nothing else.

What an argument *is* turns on other files, so it is not stored with the call.
The file's stored equations answer it (`ReducerRegistry::written_in`,
`stored-equations.md`): the first question about an argument solves the row,
later ones read it, and the caller's file is not walked again.

Solving every argument's row as the files are indexed was measured on Bugzilla
(785 files, 48,711 arguments, 4 cores, 2026-12-30): 11.6 s and 7 MB of store,
on a cold index of 29 s, for answers most of which nobody asks for. So a row is
solved when it is first asked.

## One answer from all calls at once

A sub is entered as one call would enter it, with the join of what all calls
pass in each place. The join takes every value together: joined two at a time,
a union past its width starts over, and the answer would turn on the order of
the calls (formalisms `Solver/Callers.lean`). An argument nothing types adds
"anything". What the sub states of its arguments (the object a method is found
on) stands over what callers pass.

Only direct callers are asked. An argument that is itself an untyped parameter
of the caller adds nothing.

## The limit

`$config->update` is called on 179 objects in Bugzilla that may or may not be
a config, and each has to be typed to find out. A question stops once it has
had `ANSWERS_PER_QUESTION` answers worked out of other files. It asks in a
session of its own (`ResolutionSession::apart`), so what was asked before
neither pays for it nor counts against it, and it stops at the same call every
time. Calls that name the sub are read before calls on an object, and the
files that name the package before the rest. The count
starts again when the index moves under the question (a file landing), because
what it remembered is dropped then: a question asked while files land hears no
fewer calls than one asked after.

On Bugzilla (400 parameters, editor server, 2026-12-30) 1,000 answers keep
every parameter typed that no limit types, four of them narrower, and take the
slowest of them from 3.1 s to 1.4 s.

## Not counted

- A call a framework makes (`TODO(framework-callers)`): nothing in the project
  writes it.
- Named arguments (`show(colour => 'red')`) for the keys of `my (%o) = @_`:
  places are joined one by one, so no pair is left to read. A hash reference
  is one value and keeps its keys.
- In a file other than the sub's own, an argument that a plugin types because
  it is a callback's parameter, where which class takes the callback is another
  file's to say (`TODO(callback-parameters-in-rows)`): the row holds no
  question for it yet.
- The pack languages, whose calls fill declared parameters.
