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

Where a language checks the type a parameter is declared of and refuses the
call for any other (PHP; `Enforcement::Checked`), the declaration is the need
(`ArgumentUse::Declared`), whatever the body does. Python checks nothing and
C++ converts, so their declarations are none. A type only a comment says is
none either: the call goes through. A name declared twice in one file has no
row, since either may run.

`FileAnalysis::sub_needs` holds one row per body that needs anything. The row
names the body by where it starts, which is how a callee finds it
(`FileAnalysis::body_of`), and by every name a call may run it by, a
typeglob's included.

## Why it is a lane of its own

A witness goes with the bag, and a symbol with the symbol table, once a file is
stored. A caller's check must not read the file back: doing so took 24% more
memory over nine codebases (2026-12-29). So the rows stay on the stripped copy,
as the exports do. They conclude nothing about a call, and hold no type but
the one a parameter is declared of.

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

## A sub that is only maybe there

`do "./$ENV{SITE}-hooks.pl"; need('ten')` finds `acme-hooks.pl` here, whose
`need` dies on a string. Another site brings its own. So a call is held to each
body it may run (`Declared::may_run`), and it warns only where it is sure to run
one of them (`program-boundaries.md` §Surely there) and all of them die on the
argument. Where only some do, or none is sure to be there, the finding is a hint
that names the files: "'need' dies on it in acme-hooks.pl".

A use reached through a hand-on that is only maybe there carries that file
(`Solved::only_in`) up to every caller. The same use reached another way that
holds in every run is told instead. A body whose file no program runs with the
call is not one of them: a test's stand-in gives no hint.

Where one of the files is there in every run of the project's own files, only
such files count (`Unseen::LeftOut`). A
file that may be there could put its own sub in the place of theirs, and that is
left unsaid: every Webmin module brings its own `choice_input` into `main`, and
`apache/core.pl` runs with `apache-lib.pl`'s. A sub the calling file defines
itself is held to that body alone for the same reason.

## Another file is saved

The rows are not part of the file's `Surface`. What a caller depends on is not a
row but what the rows it reaches add up to, and a rename of `$h` or a new
`_helper` moves rows without moving that.

So the reader compares answers. A check of an open file leaves one number: what
each of its calls was held to (`needs_read`). When another file is saved, each
open file not already due for a check works its number out again, and is
checked if it differs (`ModuleIndex::needs_moved`). That solves the bodies its
calls reach and types none of its arguments.

## Checking a call

`argument-breaks-sub` (on by default; `--disable-argument-breaks-sub`,
`disableArgumentBreaksSub`) warns on an argument every value of which dies on some use the sub makes of it
(`index/sub_needs.rs`). It says nothing of:

- an open value, one with an arm the use takes, or one no type is known of;
- a method on an object that may be of a class below, where some class below
  answers with another method (`FileAnalysis::method_run`): `$self->show(5)` is
  held to `show` only while no class the index holds replaces or wraps it.
  With 500 calls of Foswiki broken on purpose, this caught 49 where exact
  classes alone caught 32, and it added no warning to seven codebases as
  written (2026-12-29);
- a sub that a wrapper (`around`) runs in the place of, which may pass on
  something else;
- an argument written after a list, or after a call that may give more values
  than one or none, whose place is not known;
- a method called on a value that may be an object: a string, which may name a
  class, or a reference known only by its uses (`$x->{k}`, `$x->()`). One the
  code makes (`{ a => 1 }`, `[@l]`, `\@found`, `sub { … }`) is unblessed,
  whatever it holds, until it is handed on, since whoever has it may bless it.
  `Reads::Unblessed` is that question, and `FileAnalysis::method_verdict` the
  one rule: `deref-shape-mismatch` (`$r->title`) and `override-breaks-parent`
  read it too;
- a method every class has (`can`, a `sub UNIVERSAL::dump`) called on a number,
  which perl looks up as a class name;
- a method call under `use autobox` (`LexicalHint::MethodsOnPlainValues`).

`argument-may-break-sub` (Perl, a hint, off by default;
`--argument-may-break-sub`, `argumentMayBreakSub`) says where the sub dies on
some of those values: one arm of several, or what an operator gives where a
class may overload it (`"by " . $who`). It reads `where_it_dies`, as
`deref-may-die` does, so undef, which every reader tells apart, and a value
beside which anything may stand say nothing here either.

Of a declared type, a warning needs every value the argument may be to be
refused (`Value::is_refused`). So it says nothing of:

- a scalar for another, or null for a scalar: PHP converts it, or refuses it
  only under `strict_types` or for a function a project declares;
- an object for a string: it may have a `__toString`;
- a string, a list or an object for a `callable`;
- an object of a class or one below it, unless both classes are known down to
  the root, neither is an interface and neither is above the other
  (`FileAnalysis::classes_apart`): in a language where a class extends one
  other at most (`Subsumption::OneParent`), no object is of both.

What a sub needs, with every sub it hands the argument on to followed, is the
least answer of the bodies it reaches, so subs that call each other settle. Each
body is visited once and each use travels each edge once. A use reached two
ways is told of the first call that leads to it, so the message does not turn
on which sub was asked about first.

Most calls are of names no needy sub has, and are never resolved: the names
are gathered once from the rows.

## What is kept, and what frees it

`ModuleIndex::needs_memo` holds the solved rows of the index's files and those
names, under one `enrichment_epoch`. When the epoch moves, the whole memo goes
and what is asked is solved again, in milliseconds: nothing has to be told
which rows a change reaches. The rows of the file being checked are never
kept, as its buffer may be ahead of the index.

Types are asked under the lookup the diagnostics pass keeps answers for. The
file's own view (`ScopedLookup`) only finds which sub a plain call runs, since
it alone knows whose `main` that is; asked for types, it keeps no answers
and doubles the pass. The two have types of their own, so one can't be passed
for the other.

## Not covered

- A need that turns on another argument's value.
- A reference to a scalar (`\1`, `\$x`): `TODO(scalar-references)`.
- An operator over what may be an object (`$date + 1`): a class may overload
  it, so its result is a guess (`Composite::Operator`) and breaks no sub, a
  true number that would included: `TODO(overloaded-operators)`. Over operands
  known to be text or numbers it is no guess.
- A method called on a container a sub hands back with open contents
  (`show(found())` of `return \@found`): `TODO(returned-containers)`.
- Of the declared ones: a rest parameter, an argument given by name, and a call
  through a variable.
- A call through a value (`TODO(needs-through-values)`), so callbacks too, and
  subs named by a string.
