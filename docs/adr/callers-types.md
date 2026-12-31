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

`$x->new` is written 1,280 times in Bugzilla, and each `$x` has to be typed to
find out whether the call runs the `new` asked about. A question reads
`CALLS_PER_QUESTION` calls: those that name the sub before those on an object,
and in each the sub's own file, then the files that name its package, then the
rest by path. It counts calls and not the work they take. Work depends on what
the server remembers and on files landing meanwhile, so a limit on it gave the
same question two answers.

Each call is read in a session of its own (`ResolutionSession::apart`). A
session keeps answers that a cycle cut short, so in one session for all of them
`$user->can_see_bug($bug->bug_id)` read as nothing after some calls and as a
type after others. The fold memo, which refuses such answers, is shared by the
calls of one file.

## Only what the value turns on is asked

`my $name = $bug->title` in a body waits for `$bug` and for nothing else the
calls pass. So the value is first read once with every argument left free and
every question to another file held (`ReducerRegistry::arguments_read`); the
free names it still reaches are the arguments worth typing. Where it reaches
none, no call is read. The object a method is found on is the body's to say
where the body names it (`$self`), so a value read out of it asks nobody. A
first parameter with another name in a class's file is a guess, and the callers
overrule it.

Before this rule, hover on one variable in Bugzilla's `Bug::update` typed the
object of all 231 calls of `update`: 8.3 s for an answer that was the same
without them, 0.4 s with the rule (2026-12-31).

## Read on every core, kept until something moves

The calls are read in parallel, a file's calls together. What each passes is
kept with the index (`ModuleIndex::kept_calls`) for the name last asked about,
at most a question's calls, and dropped when the next question is about another
name or anything in the index moves. The asker's own calls are kept until the
file is edited.

In 250 parameters each of Bugzilla and Znuny (2026-12-30), no name but `new`
has more than 500 calls. Of 200 random parameters in Bugzilla (2026-12-31, 4
cores), the median first hover is 9 ms, the 95th percentile 0.4 s and the 99th
1.0 s. The slowest is `$bug_id` in `Bugzilla::User::can_see_bug`, 2 to 4 s:
each of its 61 calls is on an object that a circle of methods makes, and the
circle is solved again for each. An argument is solved with all that came before
it in its file, so one script passing the same variable in 480 calls takes
seconds the first time.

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
