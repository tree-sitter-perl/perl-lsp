# ADR: `main` belongs to a program, and a program is what files load

## The problem

A Perl package is filled by every file that opens it. For a package with a
name that is harmless: `package Shop::Cart;` in two files is one package,
whoever loads them. `main` is different. Every script fills it, and two
scripts that never load each other share nothing, though both say `main`.

Asking only the file being read makes every function another part of the
program declares an unknown one: FHEM is one program of hundreds of files, all
in `main`, and a Webmin script gets most of what it calls from the library it
`require`s. Asking the whole workspace is worse: a rename in one script
rewrites another, and a call to a function only an unrelated script declares
looks fine.

## The decision

1. **A load is a fact.** `do FILE` and `require FILE` land as
   `FileAnalysis::file_loads`, the path kept as far as the source fixes it
   (`StringPattern`: `"$dir/FHEM/$m.pm"` is a gap, `/FHEM/`, a gap, `.pm`).
   A library call that makes a path (`File::Spec->catfile($dir, 'x.pl')`) is read
   by what a plugin's `path_functions()` says it gives. A
   path that fixes no letter of any file or folder name says nothing and
   records nothing. Module loads are already facts: the imports, and the
   parents a package declares.
2. **The load graph is derived** (`index/module_index/load_graph.rs`), over
   the project's own files, and lives beside the files it is read from
   (`HeldFiles`): a file that comes, goes or changes what it loads drops it,
   and the next asker builds it. Nothing of it is stored.
3. **Two files run together when some starting file reaches both.** A file
   nothing loads starts a program; files that load each other in a circle
   start together. A library two scripts load runs with each of them, and that
   does not make the two scripts run together.
4. **Only `main` is narrowed by it.** `ScopedLookup` keeps the files of a
   package that run with the asker when the package is `main`; a named package
   stays one package, asked nearest first (below). Go to definition, the unknown-function warning, and
   everything else that reads the asker's scope inherit it.
5. **A file with no `package` line is in its loader's package.** Perl compiles
   it there: `package WebminCore; do "web-lib.pl";` puts every sub of
   `web-lib.pl` in `WebminCore`, and what `web-lib.pl` loads in turn too. The
   file is stored under `main`, all that its own text says, and the graph
   (`joined_packages.rs`) keeps which named packages it joins.
6. **References and rename take the tied files.** From a file, the sites of a
   `main` name are the ones a chain of shared programs reaches, each link a
   file that itself holds the name (`Program::tied`). Two scripts calling
   `header()` from one library are tied through the library, because renaming
   it under one breaks the other. Two scripts that each declare `usage()` are
   not, unless a file both load calls `usage()` too, where one spelling
   already serves both.

## PHP's programs

PHP has no `main` to narrow: every file shares one table of functions,
constants and classes, and two files may each declare `__()` because no
program runs both. `require`, `require_once`, `include` and `include_once`
land as the same `file_loads`, with no package on them, and the same graph
says what runs together.

- **The path is read by a document**, `queries/php/paths.scm`, run over the
  one expression after `require` (`build/path_spelling.rs`). `__DIR__` is a
  piece of its own (`Piece::Here`): the directory the load is written in, so
  `__DIR__ . '/x.php'` is one file and not every file so named. A constant or
  a variable (`ABSPATH . 'x.php'`) is a gap.
- **It ranks, it never filters.** Among the files that declare a name, the
  one that most of the asker's programs run comes first
  (`ScopedLookup::nearest_first`). WordPress has a file of empty stand-ins
  for `__()` and forty others, run by two scripts that also reach the real
  library; the library runs under every page.
- **The others stand beside it.** Which of the files a run loads is not known
  (`object-cache.php` where the site has one, else `cache.php`), so go to
  definition, hover and signature help show each that runs with the asker, and
  the others only when none of these declares the name: an autoloader loads
  files no `require` names (`FileAnalysis::other_free_declarations`). A call is
  typed by the same files. Where they disagree the answer is what each says
  with `…` beside it, so nothing is proved by it.
- **Module loads are Perl's.** Only where a name spells a path
  (`FileIdentity::Packages`) does an import load a file in the graph.
- **A dependency's own loads land with it.** `react/promise` hands Composer
  one file, which requires the one that declares its functions; a landed file
  asks for what it runs from beside itself (`thread.rs::descent`).

## Several files that only open a package

`package Bar;` in three scripts fills one package, and nothing says which of
the scripts another file runs with. One of them may define `new` as `die`,
another as a real constructor. Taking the first file's answer called every
line after `Bar->new` dead in a file that never sees that script.

So the files declaring a package come in two kinds (`Declarers`):

- **Copies** of the module, at the module's path. A load finds one of them,
  so the first that answers is the answer.
- **Openers**, which only say `package Bar;`. Those that run with the asker
  are asked first, together, and the others only when these don't have the
  member. A group's answer is the join of what each of its files says; a file
  that defines the member with a body nothing types leaves the answer open.

**What an opener says is proof only where it is sure to run.** A test that
writes `package cron; sub list_jobs { () }` stands in for the real `cron`, and
the loop over `cron::list_jobs()` in the library it tests is not dead. An
answer from openers is closed when one of the files that hold the member is
surely there with the asking file (`always_runs_one_of`, below), and otherwise
says what they say with `…` beside it. The same rule holds for how a call ends
and for what a sub needs of its arguments (`surely_declared`). Hover, go to
definition and completion show the opener's answer either way.

The file asking is the one whose text holds the call (`BagContext::asked_in`),
not the one a reader started from. So what a file's sub returns is one answer,
whoever reads it, and a sweep over the project shares it. Which files a member
is given by is another matter: a helper a framework hands to a class is there
for every asker, and stays proof.

An installed file is in no program, so it counts as sure on both sides.

A package's own copies come before its openers. A helper several files bridge
to a class (`$app->helper(pick => ...)`) is read the same way. How a call ends
(`member_ends`) joins every file that declares the member, whichever program
it is in: it can keep a line alive that this program never reaches.

**A name is shown in every file of the group.** `do "$os-lib.pl"` runs one of
several files that each define `list_jobs`, and a type already joins them, so
go to definition, hover and signature help give each file's declaration too
(`other_declarations`). They stand after the one the call was resolved to, which
stays first. A sub of the asker's own file has the group's others beside it: a
file of site hooks may replace a default. Two things stand alone: a sub the
module's own copy declares, and a lexical `my sub`. The files of another
program are listed only when none that runs with the asker declares the name.

This says which files may answer, not which of them surely does. A test that
loads a library and writes its own `error` is listed beside the library's own,
for a call in the library too, because the library does run it in that test.

In the languages that find a class by a table, each file declaring a name is a
copy (`FileIdentity::loads_from`), so nothing there is joined.

## Surely there

A load line may be passed over: `do './local.pl' if -e './local.pl'`. What
`local.pl` declares is worth showing and proves nothing. So each load says how
it runs (`FileLoad::runs`, `Import::runs`):

| Written as | Runs |
|---|---|
| `use X;`, anywhere, also in a sub or an `eval` block | always |
| `require` or `do` at the top of the file or in `BEGIN` | always |
| one in each arm of an `if`/`else` | one of the arms, always |
| `use if COND, X` | maybe |
| under a condition, in a sub, in an `eval`, after a `return` that may run | maybe |

A **run** is a file someone starts and one outcome for each load that may be
passed over. Files `F` are **surely there** for an asker when every run that
has the asker in it has one of `F`. `SurelyRun` answers it on the load graph in
two steps: `B` is `F` and every file sure to load a file of `B`; then the
asker is surely with one of `F` if it is in `B`, or if no start reaches it on a
path that stays out of `B`. The Lean proof is `surely_iff`
(`Solver/Loads.lean` in the `formalisms` repository). It covers this rule, and
not how a load is sorted into the table above.

- The question is asked of the asker, not of the project: a file a `do` may
  load is surely with its loader, and the loader only maybe with it.
- A load whose file name the source leaves open (`do $file`,
  `do "./$os-lib.pl"`) may run a file that isn't in the project, and that file
  may load any file. It is an edge to every file, as a maybe.
  That is what a proof asks (`Unseen::MayRun`). In a project with one
  `do $file` it leaves most files only maybe there, so what picks the likelier
  of several guesses leaves such files out (`Unseen::LeftOut`).
- A path whose folder the source leaves open is one of those:
  `"$ENV{SITE}/hooks.pl"` may run a site's own `hooks.pl`, not the one the
  project holds. So is `"$FindBin::Bin/hooks.pl"`, whose folder a person can
  read and the path reader can't (`TODO(script-folder)`).
- A plugin's `MayLoad` is a maybe wherever it is written, and is looked for
  only in the folder of the file it is written in: a written `./x.pl` nothing
  has there may be any `x.pl` of the project, since a script is started from a
  folder nobody names, and a plugin's pattern must not reach that far.
- `surely` says the file is in the same run, not that it was loaded before the
  line that asks.
- `last` out of a bare block isn't followed, so a load after one still counts
  as always.
- A program's loads in PHP are all maybe: a namespace is closed, so nobody asks.

What an unsure file says is a hint at most, and the hint names the file: a
reader can weigh it, and a review of one file goes stale when another changes
(`argument-needs.md` §A sub that is only maybe there).

What it answers is kept per set of files asked about, on the graph, and goes
with the graph when a load changes.

## Which file a path names

A complete relative path is looked for beside the loader, then in the loader's
`use lib` directories, the search roots, and each directory above the loader,
nearest first: `users/t/run.t` run from `users/` finds `./save.cgi` there. A
module name is looked for in the `use lib` directories, the search roots, the
workspace root, and beside the loader. The first base that
has the file wins. When none has it, the program is started from a directory
the source does not name, and every file whose path ends that way is taken: a
missed edge is a page of false warnings, a spare one hides a warning. A path
whose folder is a gap (`"$dir/x.pl"`) takes every file that ends that way, and
an absolute one only itself. A gap that begins a name (`"$os-lib.pl"`) is
looked for as a relative path is: each of Webmin's modules has its own
`linux-lib.pl`, and none runs another's.

An open file's unsaved text is what it loads now (`LoadGraph::as_edited`), so
typing the `require` line is enough for its functions to be known.

## Who is checked again

A saved file changes what other files see through its package, not only through
its name. So when a save changes a file's surface, the open files checked again
are the ones that name a package it fills, and for `main` the ones that run in
a program with it, before the save or after: a new `require` line joins two
programs, and a deleted one parts them. Typing alone moves nobody else, because
other files read the copy on disk.

## Who declares it

`ModuleEdgeIndexes::declaring(package, name)` answers which files declare a
callable of a package from the registration records, without reading a file.
The table for a package is built the first time a reader asks and dropped when
a file changes which callables it declares, never written per file added:
filing every name of `main` again for each file that joins it is quadratic in
the size of FHEM (`stress/shapes` `OnePackage`).

`use vars qw(%modules)` declares its variable the same way, for the package in
every file, where `our` declares for its own block alone.

## Who imports it

`use POSIX;` in one file of a package puts `floor` in the package, so every
file filling it can call `floor`. The load graph keeps each package's distinct
`use` statements with the files that write them (`shared_imports.rs`), and
`CrossFileLookup::imported_elsewhere` answers what one of them makes a name:
for `main` a file that runs with the asker, for a named package any project
file. A name is looked up in the file's own `use` lines, then in what the
package declares, then here (`FileAnalysis::package_callable`).

Where the file's own `use` names the module and leaves the name out
(`use Cwd qw(cwd);`, then `getcwd()`), another file that brings it answers
only when it is surely there (`Program::importer`): `fhem.pl` imports
`gettimeofday` and loads every module, so a module may call it. Otherwise the
hint stays and names the files that bring it. The question leaves out files the
project doesn't hold (`Unseen::LeftOut`): the hint guesses at a mistake, and
one `do $file` would else leave every file unsure. A file that only runs
because another did, with no load of it written, still gets the hint.

## One declarer per name

A package can hold a name it does not declare: it imported it, or a file
loaded into it declares it. `declaring_package` follows the name from package
to package until one declares it, and `FileAnalysis::call_package` answers
with that one. So `Core::read_file()`, where `Core` hands on what it imported
from `Files`, is a call of `Files::read_file`: go to definition lands on the
sub, and renaming it rewrites the call, the `use` line and the word in
`Core`'s `@EXPORT`. A name an import renames has two spellings, and the walk
stops there.

A scanned file asks through its own scope (`callee_scope` in
`resolve/collect.rs`), because its `main` and its joined packages are its own.

## A symbol, not a file

A package lives in any number of files and a file holds any number of
packages, so neither says which symbol a name runs: `Two::Inner->make` is not
the first `make` of Two.pm, and `Split->b_one` is not in the first file that
opens `Split`. Whoever finds the symbol hands it on as a `Declared` (the file,
and which of its symbols), and every reader reads that one: go to definition,
hover, signature help, completion, a call's arguments.

- `declaration_of(package, name)` is where a call lands: the package's own
  declaration, one a module it re-exports has, or the one `declaring_package`
  leads to.
- `declared_in_package` asks one package, through the scope of the asker, so a
  test that says `use lib 't/lib'` reads `t/lib/Dup.pm` and an app file reads
  `lib/Dup.pm`. The files come from the (package, name) table, in memory: a
  name nobody declares costs no file read, however many files the package has.
- A name no file declares lands on the package, in every file that opens it.

A sub a typeglob hands a name (`*DateTime::_ymd2rd = \&_ymd2rd`,
`= __PACKAGE__->can('_ymd2rd')`) is that sub under a second name.
`SymbolDetail::Sub` keeps which one (`installs`), and `FileAnalysis::body_of` reads it: its
line, its parameters and its documentation are the name's.

`get_cached(name)`, one file of a package, is the index's own. The readers left
are counted, with why any file of the package will do, by
`layering_tests::a_file_is_never_picked_by_its_package_name`.

## The C++ sibling

A header's include closure (`VisibilityAxis::IncludeClosure`) is the same
idea with another edge: reachability over per-file load facts, asked when a
name is resolved. The two stay apart because C's rule is one-way (a file sees
what it includes) and Perl's is mutual (the loaded file sees its loader's
names). A merge would need the closure to answer both.
