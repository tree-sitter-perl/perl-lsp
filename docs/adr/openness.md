# Openness: is every sub of this package known?

`get_x()` with no `sub get_x` anywhere is a typo in one package and fine in
another:

```perl
for my $f (qw(x y)) { *{"get_$f"} = sub { ... } }      # some of these exist
sub AUTOLOAD { ... }                                   # all of them do
```

So a missing name is reported only where every sub the package could hold is
known, and each way a package gains a name the source does not spell is a
stated cause (`OpenCause`, `model/file_analysis/openness.rs`).

## One question

`function_may_exist(scope, name)` and `method_may_exist(class, name)` answer
with the cause, or `None` where the name is really missing. The function form
takes the file and package the call is in, because what an import brings is
the file's own. The method form walks the class's MRO, because an ancestor's computed sub is inherited like
any other. Three readers ask, and none of them knows a cause:

- the unknown-function hint;
- the unknown-method hint;
- a role's `requires`, through `can_may_find`: composition checks with `can`,
  which an `AUTOLOAD` does not answer.

`--dump-package` lists a package's causes under `open`, and
`PERL_LSP_GHOST_JSON` counts what each one kept quiet
(`diag.open_function.*`, `diag.open_method.*`).

## Causes

| cause | what it covers |
|---|---|
| `CatchAll` | any name: the package or an ancestor declares the method its language runs for a missing one (`NameSpellings::called_missing`: `AUTOLOAD`, php's `__call` and `__callStatic`) |
| `Computed` by a glob | the names the glob's spelling may be: `*{"get_$f"}` covers `get_x`, not `put_x` |
| `Computed` by an eval | a sub declared in a string `eval`, whole (`eval 'sub x {}'`) or with gaps (`eval "sub get_$f {}"`) |
| `UnseenParent` | any method: a parent is in no file, or is computed |
| `Below` | one name: a class below declares it, and the value may be that class; a trait or role nothing uses is covered whole, unless it states what it `requires` |
| `LaterVersion` | one name: only a newer version of the language than the project's has it |
| `MissingImport` | any function or variable, in a file that takes the defaults or a tag from a module no file provides |
| `UnreadImport` | any function, in a file that asks for a part of an export list the analysis can't read |
| `Guarded` | one name, in code that runs only where a test found it |
| `UnloadedModule` | any function, in the `main` of a `.pm` no program loads |

A call reported missing is a warning where the receiver surely lacks the
method, and a hint where it may be another value: one arm of a union, an open
value, the object of the method around a closure, which whoever takes the
closure may rebind, or a value known by its declared class alone where some
other class has a method of that name (a mock is of a class nobody wrote)
or that class is an installed package's, whose children are read only as they
are asked for.

A computed sub is a fact of its own (`ComputedSub`), not a symbol: there is no
declaration to jump to, and a rename that took an eval's `sub x` for a
declaration would rewrite the inside of a string.

## What a computed name fills

The name is read with the builder's one string reader (`string_patterns`), so
`"${pkg}::get_$f"` splits at its last `::`. Where the package part is fixed
the sub fills that package. Where it is not (`*{"${caller}::foo"} = ...`) the
code is a helper that adds subs for its callers, and it fills the package it
is written in; what it adds to a file that `use`s it is that import's to say.
It may also be any class's own version of a method that class inherits
(`docs/adr/exact-classes.md` §Which classes a call asks).

A glob takes data as often as code. `*{$name} = \$x` and `*$name = 'text'`
make no sub and are not recorded; a value that could be either
(`*$name = make($name)`) is.

`eval $code` with nothing readable in it opens nothing. It would silence every
package with a plugin loader, and says nothing about any name.

## What an import may bring

An export list is read as far as it can be, and what is left over is a fact on
the exporting module (`UnreadExports`): its default list, its optional list,
or some of its tags. The list is open only for a `use` that asks for that part:

```perl
our @EXPORT_OK   = qw(plain);
our %EXPORT_TAGS = (all => \@{ names() });

use M qw(plain);     # both names known: closed
use M qw(:all);      # asks for the unread tag: open
use M ();            # brings nothing: closed
```

The verdict stays with the file that has the `use` line. Another file of the
same package keeps its warnings: a package is quiet where its cause is
written, and spreading it would silence a whole program for one `use`. For
the same reason a module that computes the package it installs into
(`*{caller() . "::$name"} = ...`) opens the files that `use` it, for the names
its spelling fits. A spelling with no fixed part (`*{"${to}::$name"}`) opens
nothing there: it is how `constant`, `vars` and Exporter install what the
`use` line or an export list names, so it says nothing about a missing one.

A module no file provides quiets functions and undeclared variables for a
`use` that takes its defaults or a tag, in that file and package. The gap is
said once, where it is: `module-not-installed`, a hint at the `use` line.

```perl
use CGI;             # hint: 'CGI' isn't installed; 'header' may come from it
print header();      # quiet: CGI may bring it

use CGI qw(param);   # says what it brings: no hint, and `header()` is reported
```

A missing module that explains nothing in the file is not said: `use DBI;`
brings methods, and those are asked of the class.

A sub put into a package is a method of it, so what a `use` line may bring is
asked for a method too, over every class it is looked for in:

```perl
package Email::Abstract;
use Module::Pluggable;       # puts a `plugins` here
__PACKAGE__->plugins;        # quiet
```

What this misses is a module that gives its caller a parent
(`push @{"${caller}::ISA"}, __PACKAGE__`), and a module that isn't installed
whose `use` line has a list (`use Class::Tiny qw(a b)`): the list reads as all
it brings. `new` is asked for like any other method, so both show as a false
hint on `Foo->new`.

The hint waits for a settled answer (`ModuleIndex::is_not_installed`): the
module was looked for under the current map and is nowhere. Where there is no
`perl` to say where installed modules are, as in the browser, there is no
hint, since the module may well be installed.

The cost is real: in a project whose modules aren't installed nearly every
file has such a `use`, and its real misspelled calls go quiet with the rest.

## Where a test found it

```perl
if (defined &get_x) { get_x() }          # quiet inside
$dev->reset if $dev->can('reset');       # quiet in the guarded call
return unless defined &get_x; get_x();   # quiet after the return
get_x() unless defined &get_x;           # reported
```

`defined &f`, `exists &f` and `->can('m')` are guards like `defined $x`, read
by the same recognizer over the same regions (`flow-narrowing.md`): `&&`,
`||`, `!`, the ternary and an early exit work as they do for a value. What
the guard says is a `NameGuard`: a name, the package or invocant it was
asked of, and a region. A region past an early exit counts only where the
exit does not come back (`die`, `return`, a sub that never returns), which is
asked when the name is, with the index.

`&f` inside `defined &f` is a question and not a call, so it is never
reported. Where the test failed, nothing is said: `f` is still reported
there, as code that makes it (`eval 'sub f {...}' unless defined &f`) states
it by its own cause.

A pattern that matched the class's name says the same of every method: past
`ref($x) =~ /^My::/` (or `blessed`) `$x` may be a child nobody told us of, so
no method called on it is missing. What was known of `$x` stands, and where
the pattern failed nothing is said. The tag kept in a variable first
(`my $r = ref $x; $r =~ …`) is not read yet (`TODO(kept-tag-pattern)`).

An invocant is matched as written, so `$self->can('m')` covers `$self->m` and
no other holder of the same object.

## A module nothing loads

A `.pm` whose code sits in `main` is written to be loaded into some script's
`main`. With no load edge to it, the script is unknown and so is every sub it
would share. A `.pl` or a file with a shebang is a program of its own and
stays closed.

## Where it is kept

`FileAnalysis::computed_subs`, in the file that installs them and never
evicted. The load graph keeps which project files fill each package this way,
beside the packages' shared imports, so the question for one name reads those
files alone. `main` is one program's: a script's computed subs open the `main`
of the files that run with it (`program-boundaries.md`).
