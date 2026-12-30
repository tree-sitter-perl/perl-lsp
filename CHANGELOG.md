# Changelog

All notable changes to perl-lsp are documented here. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/); versions are the published
crate / VS Code extension versions.

## v0.11.2 — 2026-12-30

The Linux download is several times faster, perl-lsp warns when a call
passes something the sub dies on, and signature help works in every
call.

**The [demo](https://tree-sitter-perl.github.io/perl-lsp/) has eight new
scenes**, so you can try most of what's below in your browser. (#1400)

### Performance

- **The Linux download is several times faster.** It's the build that
  runs on any distro, and the one the VS Code extension installs on
  Linux. It now comes with jemalloc, so Bugzilla (785 Perl files) takes
  50 seconds the first time and 16 after that on four cloud cores. The
  0.11.1 download took over three minutes, then over a minute and a half.
  Building it yourself on Alpine now needs `make`. (#1399, #1407)
- **No more endless checks.** Two shapes of ordinary code kept a check
  running forever, and both now finish in seconds: RT's whole `lib`, and
  xCAT's `esx.pm`. One of them was a method that starts with
  `my %args = (a => undef, @_)` and calls itself with `%args`.
  (#1370, #1375)
- **All of Bugzilla checks in 22 seconds, and in 8 after that.** That's
  785 Perl files on a laptop, built from source. Znuny's 3,096 take 28
  seconds, then 11. In 0.11.1 Bugzilla took 21 and 7, and Znuny 27 and
  11.

### Warnings

- **A call that will die gets a warning.** With
  `sub show { my ($h) = @_; return $h->{name} }`, calling `show('ann')`
  says "argument 1 is 'ann', and 'show' dies on it, using it as a hash
  reference". It follows the argument through other subs and other
  files. The check is `argument-breaks-sub`, on by default. Turn it off
  with `--disable-argument-breaks-sub`. (#1288, #1291, #1299)
- **Plugins can write checks about values.** A plugin can ask if an
  argument may be undef, which class it is, which strings it can hold,
  or whether the code runs at all. The
  [plugin guide](docs/PLUGIN_AUTHORING.md) shows how. (#1293, #1307)

### Types

- **Objects remember their constructor's arguments.** When `new` ends in
  `bless { @_ }, $class`, `Rest->new(row => Cart->new)->{row}` is a
  `Cart`. It works through `SUPER::new` and across files. (#1314)
- **`if ($mode eq 'read')` tells you what `$mode` is.** Inside it,
  `$class_for{$mode}->new` is a `Reader`, not a `Reader|Writer`. `ne`,
  `next if` and `return unless` work the same way. (#1281)
- **Constants have values.** After `use constant READER => 'Reader'`,
  `READER->new` is a `Reader`. A constant list takes as many places in a
  call as it has values. (#1286)
- **A table of subs can be called.** With
  `my %cb = (read => sub { Reader->new }, write => sub { Writer->new })`,
  `$cb{$mode}->()` is a `Reader|Writer`. (#1290)
- **Slices take keys from variables.** After `my $k = 'b'`, `@h{$k}` has
  the type of `$h{b}`. (#1287)
- **PHP, Python and R look things up by variable too.** `$o[$mode]` in
  PHP and `items[i]` in Python have the types of what they can give you.
  In PHP, so does `new $c()` when `$c` came from a table of classes.
  (#1295, #1298)

### Editor

- **Signature help works without parentheses**, and while you're still
  typing: `shop_total 1, ` lights up the second parameter. If you pass
  more than the sub takes, it says so. (#1322)
- **Signature help covers Perl's built-ins**, from `substr` to `map`,
  with the form that fits what you've written. (#1323)
- **Signature help for PHP and Python**: functions, methods,
  constructors and named arguments. (#1324)
- **Completing a class adds its `use` line.** Accept `Data::Printer` and
  `use Data::Printer;` appears with your other `use` lines. In a big
  namespace the list now narrows as you type. (#1319)

### Fixes

- **Fixed: hovering `substr`, `open`, `lc` and other built-ins with more
  than one form showed no text.** (#1325)
- **Fixed: `f(new Foo, $x)` was read as one argument**, and the object
  could get the wrong class. (#1335)
- **Fixed: methods were called "not defined" when only part of a
  constructor was understood.** The object now keeps the class you
  called `new` on. (#1310)
- **Fixed: `if (ref($x) =~ /Reader$/)` didn't count as a test**, so good
  calls inside it were flagged. (#1302)
- **Fixed: a block after a sub made with `*name = sub (&) {...}` was
  read as a hash.** (#1316)
- **Fixed: after `push @names, 'x'`, a global `@names` was taken for an
  array reference.** (#1328)
- **Fixed: `$h->@{qw(a b)}` didn't show that `$h` is a hash reference**,
  though `@{$h}{qw(a b)}` did. (#1321)
- **Fixed: an imported or inherited sub wrapped with `around` still had
  the type of the unwrapped one.** (#1280)
- **Fixed: some types depended on what you looked at first**, for
  example in Math::BigRat, Math::BigFloat and Locale::Maketext. (#1262,
  #1283, #1312, #1313, #1328, #1330, #1338)
- **Fixed: a plugin whose check had the same name as another one didn't
  load at all.** Both now run. (#1289)
- **Fixed: a plugin's warning about calls on a class never showed when
  the class's parent was in another file.** (#1306)

## v0.11.1 — 2026-12-29

Objects keep their type through constructors you didn't write, a class
picked from a hash is a class, and slices have types.

**Every scene in the [demo](https://tree-sitter-perl.github.io/perl-lsp/)
has its own link**, so you can send someone the exact example you mean.
Two new scenes follow a value into a `Box` and back out. (#1246, #1248)

### Types

- **What you pass to `new` keeps its type.** With core `class`, Moo or
  Moose, after `my $box = Box->new(item => Cart->new)`, `$box->item` is
  a `Cart`. It works for `:param` fields, `:reader`, defaults and `has`
  attributes, where only a hand-written `bless` worked before. If
  anyone can set the attribute later (`is => 'rw'`, Mojo::Base), it's
  `Cart|…`. An attribute filled by a named builder has the builder's
  type. (#1264, #1275, #1282)
- **A class looked up in a hash has a type.** After
  `my %class_for = (read => 'Reader', write => 'Writer')`,
  `$class_for{$mode}->new` is a `Reader|Writer`. When perl-lsp knows
  what `$mode` is, you get the one class. It works for tables of up to
  sixteen classes. (#1244, #1265)
- **Slices have types.** `my ($cart, $dog) = @h{qw(cart dog)}` gives
  each variable its own type, and so do `@list[0, 1]`, `%h{'cart'}` and
  `(two())[1]`. `delete $h{cart}` gives you the `Cart` it took out.
  (#1269)
- **An object that passes two class tests is both classes.** After
  `$x->isa('Reader') && $x->isa('Writer')`, `$x` is `Reader&Writer`, and
  you can call the methods of either. PHP's `instanceof` works the same
  way. (#1260)
- **`around` changes what a method returns.** A call to a wrapped Moo or
  Moose method gives what the wrapper returns, whether the wrapper is in
  the class, a subclass or a role. (#1259)

### Editor

- **Nothing waits for signature help.** On a big Math::BigFloat object,
  other requests waited 11 seconds behind it. Now they wait 1 ms.
  (#1250)

### Performance

- **A full check of a big project still takes seconds.** On a laptop,
  Bugzilla (785 Perl files) takes 19.9 seconds the first time and 6.6
  after that, and Znuny (3,096) takes 25.8 and 10.8. In 0.11.0 it was
  19.0 and 6.2, and 23.9 and 9.3.
- **`--heatmap` is a third faster on Webmin**, 10 seconds instead of 15.
  (#1254)
- **Long `&&` conditions in PHP and Python are quick to check.** 800
  tests in one condition take 0.8 seconds instead of 5.9. (#1261)

### Fixes

- **Fixed: hovering a variable where it's assigned showed the old
  value.** In `$x = Cart->new`, hovering `$x` now says `Cart`, not what
  it held on the line before. (#1247)
- **Fixed: a string changed in place kept its old text.** After
  `my $s = 'abc'; $s =~ s/a/b/`, 0.11.0 still said `$s` was exactly
  `'abc'`. `tr` had the same bug. It could also pick the wrong branch of
  a test on that string. (#1272)
- **Fixed: hover and go to definition could pick a sub of the same name
  in another package.** On `Two::Inner->make` they showed `Two`'s
  `make`, and `use lib 't/lib'` could find the file in `lib` instead.
  (#1263)
- **Fixed: `defined &$name` said the code after it never runs** when
  `$name` held a string. (#1251)
- **Fixed: an array passed through a `(\@)` prototype lost its type.**
  (#1252)
- **Fixed: values in `my (%args) = @_` were taken for the object the
  method was called on**, so good calls on `$args{controller}` were
  flagged as not defined. (#1285)

## v0.11.0 — 2026-12-29

The headline is types that follow the value. Put an object in a list,
pass it through a call or store it in another object, and it comes out
the other side with its type. Underneath is a new type engine, which
works out concrete types for a lot more of your code. And the editor
stays interactive.

### Docs and demo

- **[Reading and writing
  types](https://github.com/tree-sitter-perl/perl-lsp/blob/main/docs/TYPES.md)**
  is a new guide to the types you'll see in hover and inlay hints, such
  as `Hopefully<Cart>` and `{ unit?: String }`. It also shows how to
  write code so perl-lsp can work out more of them. The rest of these
  notes use the same types.
- **[Try it in your
  browser](https://tree-sitter-perl.github.io/perl-lsp/).** The demo
  runs the real server on a small shop project, with nothing to install.
  Its scenes walk you through types, guards, unions and more.

### Lists and hashes

- **Lists know what's in them.** `my @carts = (Cart->new, Cart->new)`
  types the loop variable, `shift @carts`, `$carts[0]`, and `$a` and
  `$b` in a `sort`. `map` and `grep` give typed lists back. (#704–#718,
  #726)
- **A `grep` proves its list.** `grep { $_->isa('Cart') } @things` keeps
  only Carts, and after `die if grep { !$_->isa('Cart') } @things` the
  whole list is Carts. (#1114, #1138)
- **List and scalar calls are told apart.** `my ($x) = f()` and
  `my $x = f()` each get their own type, including through `wantarray`.
  This also fixes `my $n = @list`, which got the list's type and is now
  a number. (#713, #718)
- **Hover says when a value may not be there.** The first item of a
  `grep` that may have found nothing reads `Hopefully<Cart>`, and a hash
  key only some paths write reads `{ unit?: String }`. (#704, #1219)
- **Fixed: a deleted key stayed in the hash's type** after `delete`.
  (#785)
- **Trees have names.** A hash that holds more of itself reads
  `{ depth: Numeric, kid?: tree() }` instead of plain `HashRef`. (#693)

### Calls and objects

- **A sub that returns its argument returns your argument.** With
  `sub same { my ($x) = @_; return $x }`, `same(Cart->new)` is a Cart.
  (#691)
- **Objects remember what you gave them.** After
  `Holder->new(Cart->new)`, `->row` is a Cart if that's where the
  constructor put it. This works across files too. (#1205, #1211)
- **A string is its own type.** `my $mode = 'read'` hovers as `'read'`,
  and `open_it('read')` gives only what the `'read'` branch returns.
  `$obj->$name` finds the method when the name is known. (#1163, #1165,
  #1171, #1173, #1177, #1230–#1233)
- **Fixed: a call used directly could lose its type.** `mk->go` was read
  as a method on a class called `mk`, even when `mk` was a sub you'd
  imported. Other calls found their method only if you stored the result
  in a variable first. (#1038, #1040, #1044, #1050, #1149)
- **Methods that return their object say so.** The inlay hint is
  `→ $self`, or `→ Self` for a new object of the same class. (#601)
- **Tests narrow more.** A test kept in a variable
  (`my $ok = $x->isa('Cart')`) proves as much as one written in the
  `if`, and every way of writing an isa test counts. (#1119, #1139)
- **Fixed: calls that went to the wrong sub, or to none.**
  `next::method` gave back the object instead of what the next method
  returns. With two subs of one name, a call went to the first; Perl
  runs the last. A sub your class imported was "not defined" when called
  as a method, and so was a method installed in a loop over a hash's
  keys. (#973, #1116, #1117, #1125)
- **Signature defaults have types**, and so do 44 more builtins. (#903,
  #1151)

### Fewer false warnings

- **Files that `require` or `do` each other share their subs**, so a
  script split over several files no longer reports its own functions.
  (#931–#933, #935, #947)
- **Export lists are read when they're built from other lists**, tags
  included. (#940, #941, #950, #1179)
- **A missing module is mentioned once**, on its `use` line, and calls
  it may explain stay quiet. (#960)
- **`defined &f` and `->can('m')` count as checks**, so the call they
  guard isn't reported. (#951)
- **Prototypes from the modules you use are read**, so
  `isa => ArrayRef[Str], default => ...` and friends parse the way Perl
  parses them. (#1175, #1187)
- **`try` blocks from Error and Try::Tiny**, and a type library's
  `where { ... }`, are read as the subs they are. (#1104, #1113)

### New warnings, and how to turn them off

- **Ignore comments.** Name the check and say why. Your editor's quick
  fix writes the comment for you, and another removes one that hides
  nothing. `ignore-file(...)` at the top covers the whole file. A
  misspelled check name is itself a warning. (#1134–#1136, #1167)

  ```perl
  # perl-lsp: ignore(unresolved-method) kids are always nodes here
  push @atoms, $kids[0]->query_atoms;
  ```

- **On by default:**
  - `never-runs`: no value gets to this branch.
  - `sub-defined-again`: a later sub with the same name replaces this
    one. `disableSubDefinedAgain` turns it off. (#1116)
  - `list-in-pairs`: in `Foo->new(name => two(), age => 3)`, `two()`
    returns two values, so `age` isn't a key any more.
  - `import-hides-method`: an imported sub hides an inherited method.
    (#1127)
  - `module-not-installed`, a hint. (#960)
- **Off by default**, each with a setting and a `--check` flag:
  `uncheckedIndex`, `uncheckedKey`, `misspelledClass` (#982) and
  `overrideBreaksParent` (#970).

### Editor

- **Completion offers more:** the keywords Moo and Moose give you, `has`
  options with their docs, Perl's special variables, and `CORE::` and
  `builtin::`. (#727, #742, #752, #754, #756)
- **Hover on Perl's own syntax** shows the perldoc section for it.
  (#757)
- **Package names work wherever they're written.** Go to definition,
  references and rename all work on the `Foo` in `Foo::bar()` and
  `$Foo::x`, and on `__PACKAGE__`. (#745)
- **Class names in inlay hints are links.** (#694)
- **Fixed: hover in VS Code dropped part of a type.**
  `DBIx::Class::ResultSet<Product>` showed as `DBIx::Class::ResultSet`.
  (#586)
- **Fixed: references and rename on `has x` missed the calls in other
  files.** (#1059)
- **Fixed: rename could leave places out** while dependencies were still
  loading. It now waits for them, and refuses if it still can't see
  every place. References say when their list is incomplete. (#1045)
- **Fixed: one slow file held back every open file's warnings.** Each
  file's warnings now show up as soon as they're ready. (#1019, #1237)
- **Outline names start with the call you wrote:**
  `helper current_user`, not `<helper> current_user`. (#597)

### Frameworks and plugins

- **Mojolicious:** hook callbacks get typed arguments, and a helper's
  parameters take what it's called with. (#657, #1160)
- **Minion:** hover and go to definition work on `enqueue` options.
  (#654)
- **New bundled plugins:** AnyEvent, Mojolicious hooks,
  namespace::clean, re, Test::More, Test2, try blocks and warnings.
- **Plugin API 2.** A plugin can now write a type as Perl, say what a
  callback is passed, list the keys a method reads, and report warnings
  people can ignore. API 1 plugins need changes; see the
  [guide](https://github.com/tree-sitter-perl/perl-lsp/blob/main/docs/PLUGIN_API_2.md).

### Parser and crashes

- **tree-sitter-perl 2.1.4** (via 2.1.3). These now parse: `1..10`, more
  numbers and v-strings, `$s x10`, package names with a segment that
  starts with a digit, and `CONST < 5`.
- **Very deeply nested source no longer crashes the server**, such as
  one string joined from 20,000 parts. (#1208)

### PHP, Python and C++ (feature builds only)

- Array types, narrowing and the new type engine work in these languages
  too, and PHP and Python parameters take the types they're called with.
  The release binaries are still Perl only. (#1037)

### Performance

- **The editor stays interactive.** In Mojolicious and Bugzilla, hover
  and go to definition take about a millisecond, and completion
  typically lands in under 0.2 seconds (0.10.0: under 0.05).
- **A full check of a big project takes seconds.** That's
  `perl-lsp --check` on a laptop:

  | Project | Perl files | First run, 0.10.0 | First run, 0.11.0 | Next run, 0.10.0 | Next run, 0.11.0 |
  |---|---|---|---|---|---|
  | WeBWorK | 226 | 2.8 s | 12.0 s | 0.6 s | 3.3 s |
  | Conch | 228 | 2.6 s | 15.6 s | 0.5 s | 6.0 s |
  | Bugzilla (Mozilla's) | 785 | 5.5 s | 20.5 s | 1.0 s | 6.6 s |
  | Webmin | 1,399 | 4.9 s | 13.3 s | 1.1 s | 4.8 s |
  | Znuny | 3,096 | 11.4 s | 25.2 s | 2.7 s | 9.9 s |

- **The new engine keeps more in memory:** a peak of 790 MB with
  Mojolicious open (0.10.0: 326 MB) and 1.7 GB with Bugzilla (0.10.0:
  639 MB).
- **Fixed: methods that call each other in a circle, passing an argument
  along, could take very long to check.** A test file with 24 of them
  went from 21 seconds to 2.5. (#1228, #1238)
- **Slow files get named.** Any file that takes over 5 seconds is
  reported while it runs, with a list at the end.
  `PERL_LSP_STALL_WARN_SECONDS` changes the limit. If one of yours shows
  up, don't be shy: [open an
  issue](https://github.com/tree-sitter-perl/perl-lsp/issues). (#1236)

### Upgrading

- The first start after upgrading re-indexes the project once.
- **Plugins written for API 1 won't load.** You'll get a warning that
  names the plugin, and `perl-lsp --plugin-check my-plugin.rhai` gives
  the reason.
- **`--check` in CI may find new things.** The checks that are on by
  default can fail a build that used to pass. Fix them or ignore them by
  name.
- **`--outline`, `--hover` and `--type-at` always take the project root
  first now:** `perl-lsp --hover <root> <file> <line> <col>`. The short
  forms without it are gone.
- **DBIC resultsets need a schema perl-lsp can see.**
  `$schema->resultset('Artist')` is typed when `$schema` is known to be
  your schema class and DBIx::Class is installed.

### Thanks

- **[@vvovgonik](https://github.com/vvovgonik)** sent eleven PRs: most
  of the new completion, hover on Perl's own syntax, package names that
  work everywhere, constants declared in quotes or `qw`, and bare calls
  to subs a plugin declares. They also reported the deep nesting crash.
  (#742, #745–#748, #752–#757, #1199)
- **[@pmb0](https://github.com/pmb0)** wrote most of the parser fixes in
  tree-sitter-perl 2.1.4. (tree-sitter-perl #316, #317)

## v0.10.0 — 2026-11-20

The headline is control flow. Types now follow the paths a program can
take: through branches, loops, early exits, closures and `try`/`catch`,
in Perl and in every pack language. PHP gets its dependency tier, so
classes from Composer's `vendor/` resolve.

### Control flow (every language)

- **Branches and loops join.** After an `if`/`else`, a ternary or a
  loop, a variable reads as every value that can reach it,
  not only the last write. A loop's body sees what the previous
  iteration left, iterated to a fixed point. (#447, #469, #472, #483,
  #492)
- **A path that leaves is no path.** An arm that returns, dies, `next`s
  or `last`s does not reach the code after it, and what a test proves
  holds past a block that always exits. A loop narrows after it unless
  a `break`/`last` aimed at it leaves. (#462, #463, #465, #473, #474,
  #501, #505)
- **Calls say how they end.** A sub whose every path `die`s or
  `exit`s ends the path that calls it, whether it is in the same file,
  in another file, or an override a method call can reach. Code after
  it is not read as reachable for narrowing. (#452, #457, #458, #460,
  #484–#488, #518, #519)
- **Closures and later-running bodies.** A sub, closure or lambda reads
  outer variables as they can be when it runs, and its writes reach the
  variable outside it. A capture says how it binds (`use`, `use (&$x)`,
  Python `nonlocal`). (#490, #491, #493)
- **`try`, `catch`, `finally` and `eval`.** A tried body unwinds only
  where it may raise, and only paths that complete go on past a
  `finally`. Python `del` and an `except … as e` name unbind it. (#496,
  #499, #504)
- **`delete`, `undef` and `local`** write `undef` to the place they act
  on. (#503)
- **Open unions.** Where one path is typed and another isn't, hover and
  completion offer the typed part as `Foo | …` instead of nothing.
  Diagnostics never treat an open union as proof. (#510, #511)
- **`null` is a value.** The null literal types as no value in PHP,
  Python, C++ and R, so `?Foo` and `Foo|null` behave like Perl's
  `undef` checks. (#500)
- **New `readonly-write` case:** a `readonly` member the constructor
  already set is reported where it is set again. (#494)

### Perl

- **Declared types bound a variable** instead of outranking its writes,
  and a statement modifier's condition reads before its statement.
  (#443, #444)
- **Type::Tiny check functions narrow.** `is_Int($x)`, `Str->check($x)`
  and the checks a type library declares guard their operand. (#449,
  #450, #475)
- `__SUB__`, `__FILE__`, `__LINE__` and `__PACKAGE__` type where they are
  written; `shift @_` reads like a bare `shift`; a quoted hash key reads
  its content in any quote flavour; `ref`/`blessed` strings name their
  operand's class. (#453, #454, #456, #459, #466, #467, #471)
- **Dependencies are registered by file.** Every file `@INC` provides
  for a module name is indexed, the project's own copy shadows an
  installed one, and carton's `local/` is read as dependencies, not
  project code. An inherited `import` (Data::Printer via DDP) answers
  its exports at query time. (#512, #513, #515, #516, #517, #521)
- **Parser: tree-sitter-perl 2.1.2** (via 2.0.6 and 2.1.0). New node
  `unterminated_quote`: a half-typed quote no longer turns the rest of
  the file inside out. A multi-line `"…"` whose closer is glued to `:`
  (`$c ? "a\nb":"c\nd"`) closes again, which 2.1.0 had broken.
  (#466, #495, #544)

### PHP, Python and C++ (feature builds only)

**PHP** (`--features php`, `perl-lsp --lang php`):

- **Composer dependencies resolve.** The classmap, PSR-4, PSR-0 and
  `files` autoload entries are read into a dependency map, kept between
  runs while `composer.json`, `installed.json` and the classmap hold,
  and every class a file names is landed from `vendor/`. Classes that
  used to resolve only by their short name (`resolved-by-widening`) now
  resolve exactly. (#522, #525, #537, #538)
- **`use` paths complete** from the dependency map, including a line
  typed before its semicolon. (#540, #542)

**Python**: virtual environments (any `pyvenv.cfg` under the root) are
read for `site-packages`; `from pkg import Member` reaches the class in
the module that defines it; import paths complete. (#523, #525, #540,
#542)

**C++**: a redis stack overflow in the effect walk is fixed. (#518)

### Performance

- `--check` runs every language through one parallel sweep, compiles
  each query document once per process, and decodes stored blobs on one
  zstd context per thread. A warm PHP check of firefly-iii goes from
  1.04 s / 345 MB to 0.35 s / 75 MB. (#506–#509, #526, #527, #533,
  #534, #536)
- Dependencies are parsed ahead in parallel and landed in order. (#535)
- Grammar fields and node kinds are read by id. (#529–#531)
- On the nine Perl corpora, `--check` is 9–37% faster cold and flat to
  32% faster warm than 0.9.2, and peak memory is 6–53% lower on eight of
  them (Webmin and Znuny about half). FHEM, with 31k dependency modules,
  uses 14–18% more memory.

### Upgrading

- The analysis cache format changed. The first start after upgrading
  re-indexes the project once.
- **A cache write that fails now stops the server** with one message
  naming the store, the error and the remedy (exit status 74), instead
  of silently answering less. A full disk under `~/.cache/perl-lsp` is
  the usual cause. (#539)

## v0.9.2 — 2026-11-12

### Perl

- **Long reassignment chains are linear.** Repeating `$x = $x->m` N
  times no longer costs quadratic time, and neither do subs with
  thousands of `$self->{k}` writes. A 1600-link chain checks in 0.67 s
  instead of 4.75 s, at 59 MB instead of 196 MB, and the diagnostics for
  po4a's Docbook.pm take half the time. Calls past about 170 links used
  to lose their receiver; every call now keeps it. (#425, #426, #428,
  #432)
- **A chain receiver is the hop it follows.** `$self->req->headers->header`
  no longer types `->headers` as the first hop's class. This removes 23
  false method hints in Conch. (#407)
- **A `defined` / `blessed` guard strips undef at query time.** An imported
  `Optional<Foo>` now reads as `Foo` past the guard, and in
  `blessed($x) && $x->isa('Foo')` the `isa` class is no longer dropped.
  (#441)
- **A write through a computed key** (`$meta->{$name} = …`) types the
  member as a hash or array. (#418)
- **Narrowing holds after a block that always exits.** (#434)
- **Parser: tree-sitter-perl 2.0.5.** These now parse: a `$`-delimited
  pattern, a label before `}`, `while ()`, a prototype before attributes,
  and `@#` inside interpolation. Five FHEM files and Znuny's bundled
  YAML::Loader used to hold ERROR nodes and now have none, so their real
  diagnostics show. (tree-sitter-perl #279–#283)
- **Hover no longer panics next to a multi-byte character.** (#437)

### C/C++, PHP and Python (feature builds only)

**PHP preview** (`--features php`, `perl-lsp --lang php`). PHP goes from
an outline to navigable, typed code. Composer `vendor/` isn't indexed
yet, so classes from dependencies stay unresolved.

- **Properties, parameters and locals exist.** Every property is a member
  of its class, including ones promoted from the constructor. Parameters
  are typed locals. A variable is declared by its first write and scoped
  to its function, so it no longer binds to a property of the same
  name. (#404, #405, #409)
- **Calls resolve.** `->`, `?->`, `::`, `self::`, `static::`, `parent::`,
  free functions and property reads all support goto-def, references,
  rename and hover, across files and up `extends`. (#406, #410)
- **Chains type hop by hop.** Declared returns type the call, including
  unions, `self` and `static`. A method with no declared return is what
  its body returns. `static::`, `new static` and a `: static` return
  follow the class the call is made on. (#407, #422, #439)
- **`new Foo` types as `Foo` and reaches its constructor**, so a
  constructor's references list its constructions. (#410)
- **Functions and constants by namespaced identity.** `use function` and
  `use const` are read, a bare call tries the namespace and then the
  global function, and `$this` hovers as its class. (#421, #438)
- **Members by namespace.** Constants, static properties, properties and
  methods are separate members. Literals and defaults type the member
  they flow into. (#417, #418, #419)
- **Narrowing.** `instanceof`, `isset`, `=== null` and `is_null` narrow
  variables, properties and `$this->x`. This works with `!`, `&&`, `||`,
  else arms and early exits, and a passing null test strips the null.
  (#412, #413, #433, #434, #435)
- **Completion after `->`, `?->` and `::`** offers members by visibility.
  Locals are offered only below their first write. (#423, #431, #440)
- **Hover** shows `$`-spelled locals, the value at a write, the
  constructor at `new`, and the owner, return type and docblock. (#430)
- **New diagnostic `readonly-write`** covers writes to `readonly` and
  `private(set)` / `protected(set)` members. A guarded lazy init isn't
  reported. (#411, #414)

**C++ and Python**

- C++ qualified calls are named by their spelling, member writes are
  writes, and `x = x.next()` reads the old `x`. A 1600-link chain now
  checks in 1.8 s instead of 260 s. (#401, #402, #428, #429)
- C++ `this` names its class, and a static body has no object. (#436)
- Python and C++ guards narrow the same way PHP's do. For example,
  `if not isinstance(x, T): return` narrows, and `isinstance(y, str)`
  narrows to a string. (#415)
- A method a subclass overrides no longer answers with its parent's
  return type. (#422)

### Releases

- Merging a version bump to main now tags and publishes the release, and
  CI checks that every version string agrees. (#400)
- Cache versions come from epoch files under `cache-epochs/`. (#398)

### Upgrading

- The analysis cache format changed. The first start after upgrading
  re-indexes the project once.
- Peak memory is 2–6% higher on the Perl corpora. Every reference and
  call now carries the facts the PHP work needed. Wall time is flat or
  faster.

## v0.9.1 — 2026-11-04

### Perl: inheritance and declarations

- **Moo, Moose and Mouse classes inherit their object base.** `Foo->new` on
  a Moo class resolves to `Moo::Object::new` when that file is on `@INC`,
  instead of resolving nowhere. When it isn't installed the call stays
  silent, as with any unresolved parent. (#372)
- **Every `@ISA` write is a parent.** `push @ISA, …`, `unshift`, `splice`,
  `@Pkg::ISA = …`, `our`/`local @ISA` and `@ISA = (@ISA, …)` all add
  parents. A computed value marks the package's parents as dynamic, so
  "not defined" checks no longer fire on an ancestry the file can't spell.
  This removed false `'new' is not defined in JSON` hints in FHEM. (#372)
- **`sub Foo::bar { … }` belongs to `Foo`.** It used to be filed under the
  enclosing package, so `$foo->bar` had no definition, `--dump-package Foo`
  missed it, references found only the declaration and rename dropped the
  qualifier. (#372)
- **Code inside `s///e` is read like any other code.** In
  `s/x/$o->cfg->{host}/e`, references on `host` now find the use, and an
  assignment inside the replacement (`($err = $1)`) types and flows like
  one outside it. (#373)

- **Imports bind only in the package that imports them**, and glob
  aliases (`*a = *Pkg::b`, `*a = \&b`) bind to what their source binds.
  (#391)
- **Files that aren't valid UTF-8 are indexed.** A Latin-1 file used to be
  skipped silently; it is now read, so its real diagnostics appear (FHEM
  has ~3,300 such hints, Webmin 55). `--batch` answers the remaining rows
  when one row fails. (#395)

### Perl: variables and narrowing

- **A variable's facts belong to that variable, not its name.** (#375,
  #377, #378)
  - An inner `my $x` that shadows an outer one no longer reads the outer
    variable's type, and a same-scope redeclaration starts fresh.
  - A write in an `if` arm no longer leaks into the `else` arm or past the
    `if`; after both arms write, the value is what they agree on.
  - Rebinding a shadowing variable no longer ends the outer variable's
    narrowing, and a qualified spelling (`$Pkg::x`) reads the package
    variable.
  - A lexical comes into force after its declaring statement, so
    `my $x = $x` reads the outer `$x`, as Perl does. (#382)
  - A guard or use holds over the whole region it controls; `for my $o
    (@{$ref})` used to be clipped to the loop body.
- **Narrowing follows the place, however it is spelled.** `$h{a}{b}` and
  `$h{a}->{b}`, `{'a'}` and `{a}`, `our %h` and `%P::h` are each one place,
  and a slice no longer disturbs the whole hash. A `defined` guard on
  `$self->{cb}` now covers `$self->{cb}->()`, `$self->{cb}->[0]` and
  `$self->{cb}{k}`. (#355, #356)
- **`delete $x->{k}`, `undef $x->{k}` and `local $x->{k}` end a narrowing
  of that slot.** (#374)
- **undef-deref warns only where undef dies.** `->{}` and `->[]` on undef
  autovivify, so the warning is now limited to `->()` and method calls,
  except under `no autovivification`, which a new bundled plugin models
  lexically the way `strict 'vars'` is (bare `no autovivification`,
  `'strict'`, and the per-category forms). (#356, #360)

- **Package variables no longer draw unknown-key hints.** A bare `our
  %config;` (or any `our`, undeclared or `%Pkg::name` hash) is filled by
  other files, so its keys are never this file's whole story. This removes
  about 2,100 false hints on Webmin alone. Lexical hashes still report a
  key their literal lacks. (#384)

- **Combined getter/setter accessors type per call.** In `if (@_) {
  $self->{k} = shift; return $self } return $self->{k}`, the getter call
  is no longer typed as the class (a bare `if @_` / `unless !@_` is an
  arity test), and an `unless (…) { return … }` block is read as
  `unless`. This removes 40 false method hints in Znuny's SOAP client.
  (#385)

- **A reference to a hash element creates that key.** After
  `GetOptions('help' => \$opt{'help'})` or `open STDOUT, '>',
  \$Result{STDOUT}`, the key no longer draws an unknown-key hint; other
  keys of the hash are still checked. (#386)

- **`qq{$h{k}}` reads the hash element.** A subscript inside a braced
  `qq{}` was parsed as the scalar `$h`, which drew a false
  missing-declaration warning under `strict`. Fixed by ts-parser-perl 2.0.4.
  (#387)

### Editor

- **Hover agrees with goto-def.** Hover renders the same definition
  goto-def jumps to, and no longer guesses a method's documentation when
  the receiver's type is unknown. (#390)

- **Cross-file signature help shows `$x: Foo`**, not `$x: Object:Foo`.
  (#362)
- **A workspace under a symlinked root** no longer treats the same file
  as two files when it arrives once as a URL and once as a path, and a
  deleted file is resolved through its parent directory everywhere, not
  only in the Perl file watcher. (#350)

### Reliability

- **Plugins declare their API version** with `fn api()`. A plugin built for
  a different version is refused with a warning instead of misbehaving; a
  plugin without `api()` is treated as version 1. (#394)

- **A rare startup deadlock is fixed.** The first caller of the plugin
  registry could deadlock under Rayon while warming the pattern queries.
  (#371)
- **The analysis cache survives concurrent and failed writes.** (#353,
  #379, #376)
  - Two processes opening a fresh cache share one file instead of one
    deleting the other's. The file is replaced only when SQLite reports it
    corrupt, and no other open can race the replacement.
  - A file's save is all or nothing: a failed save keeps the previous
    entry intact, so a warm start can't trust half-written rows and
    silently miss that file's names. Save failures are logged as errors.

### Performance

- **Webmin's cold `--check` is ~7% faster** (build CPU −11%): build-time
  parent climbs over the syntax tree are now array loads (#361), and call
  sites and local-sub lookups read the same tree, a further ~12% off the
  build's instruction count on Webmin's heaviest files (#373).
- **Hashes written many times no longer cost quadratic time and memory.**
  Each key write is now a small delta that is folded when the hash is
  read, instead of a full copy of the grown shape. FHEM's `73_km200.pm`
  whole-analysis dump goes from 64 s / 7.6 GB to 3.1 s / 559 MB, and
  `10_MQTT_GENERIC_BRIDGE.pm`'s type fold now converges instead of
  stopping at its iteration cap. (#383)
- **`--heatmap` peak RSS −37%** on warm FHEM (3.68 → 2.33 GB), with sys
  time halved; it no longer decodes every file twice. (#370, #350)

### C/C++, PHP and Python (feature builds only)

- **C/C++ macro delegation follows each file's own preprocessor view.**
  A `#define` chain is credited only through headers the file includes,
  and a function-like macro's name without call parens (`int invert`) is
  no longer a use of the macro. In perl5's sources, `Perl_invert` goes
  from 48 false references to 0. (#246)
- **Narrowing and use-after-move work on members by place.**
  `isinstance(self.pet, Foo)` and `dynamic_cast<D*>(h.b)` narrow the
  member; reading `p.id` after `std::move(p.msg)` is not flagged, reading
  `p` is; `std::move(name_)` in a member function is flagged again. C++
  `this->x` is the member's place. Python's `+=` and `del` end a variable
  or member narrowing. (#356, #374)

### Upgrading

- The analysis cache format changed (extract version 291 → 315). The first
  start after upgrading re-indexes the project once.
- One bundled plugin was added (`autovivification`).

## v0.9.0 — 2026-10-31

### Union types

- **A value that can be one of several types is now `A|B`.** When the
  arms of a return, ternary, `||` / `//` or slot write share no common
  type, the answer is a union (up to four arms; hover and inlay hints show
  `Cat|Bird`) instead of nothing. Where they do share one, the arms join to
  it: a class and its ancestor give the ancestor, `Optional<T>` with `U`
  gives `Optional<T|U>`, and differently keyed hash literals merge their
  keys. `A|B|undef` reads as an optional union.
- **Every feature reads every arm.** `$pet->sound` on `Cat|Bird` dispatches
  on each class and joins the answers; goto-def offers both `Cat::sound`
  and `Bird::sound`, references and rename from the call reach both,
  `Cat::sound`'s references include the call, and completion offers the
  methods both arms have. Hash and array drills on a union read each arm.
- **`$pet->purr` warns per arm**: "'purr' is not defined in Bird, which
  $pet may be". Renaming `Cat::sound` from its declaration refuses when a
  union call would end up naming a method the other arm lacks, and points
  at the call to rename from instead.
- Each language states which cross-family folds its join allows (Perl lets
  an object absorb a hashref and a Bool fold into Numeric; C++, Python and
  R only the latter).

### Type inference

- **`\%h` and `\@a` are a HashRef and an ArrayRef, not a CodeRef.** A sub
  returning `\%requested` (BMO's `Bugzilla::fields`) used to type as a code
  reference. `\&name` is still a CodeRef.
- **Indirect-object `new Foo(...)` is a constructor call.** `new
  Bugzilla::Product({...})` used to read as a call to the enclosing class's
  own `new`, so methods on the result were flagged as missing. It now types,
  navigates and diagnoses exactly like `Bugzilla::Product->new({...})`.
  Following Perl's own rule, this only applies when the file has declared,
  `use`d or `require`d that package and no sub of that name is declared
  above the call, so `ok Foo::bar()` in tests stays a function call.
- **Inherited constructors keep the caller's class.** `Daemon->new` read as
  `Server` when `Server::new` did `$class->SUPER::new(@_)`, and `B->wrap`
  read as `A`. Calls on the invocant now follow whoever called the method,
  through every level of inheritance.
- **Hash keys written in place count as keys.** `push @{$h->{list}}, …`,
  `$h->{n}++`, `($h->{o}) = …`, `@{$h->{arr}} = ()` and nested writes like
  `$h->{a}{y} = …` or `$self->{s}{z} = …` now add their key to the hash's
  shape. Later reads of those keys no longer draw an unknown-key hint, and a
  typo beside them still does (`$h->{lisst}` → "keys: a, list, n, o").
- **A helper's first parameter is not the class.** In a class, a sub the
  file only ever calls as a plain function (`_check_requestee($flag)`) no
  longer types its first parameter as the enclosing package, which flagged
  every method called on it. Subs called as methods, `method`s, and subs
  whose first parameter is `$self` / `$class` / `$this` / `$proto` keep
  their invocant. Only a sub's first `shift` is ever its invocant.
- **Guards narrow every arm they control.** `STMT if G` narrows STMT itself
  (`return $x->{k} if ref($x) eq 'HASH'`), and so do a ternary branch, the
  right side of `&&` / `||` / `and` / `or`, a `while` / `until` / C-style
  `for` body and `STMT while G`. `do {...} while G` does not, since its
  block runs before the first test.
- **`ref`, `reftype` and `blessed` results guard their subject**, inline or
  through a variable: `my $r = ref $x; ... return $x if $r eq 'HASH'` types
  `$x` in that return. `blessed($x) eq 'Foo'` is a class guard. The tag is
  still a string everywhere else.
- **A use inside a conditional arm only speaks for that arm.** A deref,
  numeric / string / regex operator or builtin argument under a postfix
  modifier, ternary branch or short-circuit no longer types the variable
  for the rest of the sub, and a use never overrides a value the variable
  was assigned.
- **Every deref spelling is a use of its operand.** `$x` in `$$x[0]`,
  `${$x}[0]`, `@$x[...]`, `$#{$x}` and `$$h{k}` is found by references and
  renamed with the variable (rename used to skip these), and types it as an
  array or hash reference. `${Class->method}[0]` no longer warns that
  `@{Class->method}` is undeclared.
- **Parameters past unrelated statements.** `my $target = caller; my $class
  = shift;` still makes `$class` the first parameter: statements that don't
  touch `@_` no longer end the parameter scan.
- **Escapes and reassignments are per variable, not per name.** Passing
  `$param` to a call in one sub no longer stops another sub's `$param` from
  opening its hash shape, and `$q = ...` in one sub no longer silences the
  key-typo check on every other `$q` in the file.
- **Narrowing reads `&&`, `||`, `!`, `and`, `or` and `not`.** A failed
  `A && B` no longer narrows both sides as if each had failed:
  `return if (defined($x) && $y)` used to type `$x` as undef for the rest
  of the block. A failed `A || B` proves both sides false.
- **Key writes in a nested block open the outer variable's shape.**
  `my $d = {}; { $d->{$k} = 1; } print $d->{Name};` no longer hints that
  `Name` is missing (also writes in loops, `if`, `eval` and closures).
- **A `// {}` or `|| {}` floor is an open hash** when nothing types the
  left side, so keys read off it don't hint.
- **Qualified and special globals are tracked per variable.** Writes to
  `%Foswiki::cfg` or `%ENV` count as reassignments, so their literal shape
  no longer claims to be complete.
- On the eight-project corpus these remove about 1,800 false
  `unresolved-method`, `unresolved-function` and `unknown-hash-key` hints
  (Foswiki −550, Znuny −451, BMO −319).

### Undeclared variables (#116)

- **An undeclared variable is tracked as the package global it is.**
  `$x = 1` with no `my`/`our` now shows in the outline (detail `global`),
  and references, rename and highlight find every use, including
  `$main::x` and `${x}`. `use vars qw($x @y)` now declares like `our`.
- **`${name}` is the same variable as `$name`** for every feature, and
  renaming a variable rewrites inside the braces (`"${x}s"` used to be
  left behind).
- **New default-on `missing-declaration` warning** on each use of a variable
  nothing declares, wherever `strict 'vars'` is in force: after `use strict`
  (bare or naming `vars`), `use v5.12` or later, or a module that turns
  strict on (Moo, Moose, Mojo::Base, Modern::Perl, ...), to the end of the
  enclosing block; a `no strict` / `no strict 'vars'` block switches it
  off. Code without strict never fires. `$a`/`$b`, Perl's
  special variables and qualified names are exempt; a variable an import
  brings in (`use FindBin qw($Bin)`, an exported `*glob`) counts as
  declared. A file with a bare `use` whose module isn't resolved yet stays
  silent until it is. Opt out with `diagnostics.disableMissingDeclaration`
  (CLI `--disable-missing-declaration`).
- **`use English` variables are declared.** English builds its export list
  at runtime; a bundled `english` plugin states it, so `$ERRNO` and friends
  count as declared (match variables only without `-no_match_vars`).
- **`use Env` and Log4perl's tags declare their variables.** Both build
  their exports at runtime, so bundled `env` and `log4perl` plugins state
  them: each word of `use Env qw(HOME @PATH)` is a package variable (a bare
  word a scalar), and `use Log::Log4perl qw(:levels)` / `qw(:easy)` bring in
  `$DEBUG`, `$WARN`, ... (`:easy` also `DEBUG(...)`, `LOGDIE(...)` and
  friends), as does a bare `use Log::Log4perl::Level`.
- **Symbolic references to a constant name are the variable they name.**
  `${"abel"}`, `@{"Foo::q"}`, and `${$n}` where `$n` holds one string
  literal reach the package variable — never a lexical of the same name —
  so references and rename include them (rename rewrites the literal).
  A qualified name likewise never binds a `my` that shares it.
- **Plugins can declare package variables.** The new `PackageVariable`
  action declares a global the way `our` does, and `on_use` sees each
  use-list word with its span (`ctx.import_words`). `use vars` is now a
  bundled plugin built on it, so an in-house module that declares globals
  can get the same treatment from `PERL_LSP_PLUGIN_DIR`.

### Parsing

- **ts-parser-perl 2.0.3.** `f( $h{k} )` is a hash element again, not an
  indirect-object call that read `$h` as a scalar, and a line starting with
  `=` inside a multi-line string (`print "\n====…`) no longer opens a POD
  block that swallowed the rest of the file. A `->` inside a string that
  doesn't start a subscript (`"a $x->"`, `"$h{K}->Word"`) is plain text
  instead of a parse error that hid the rest of the sub.
- **The code side of `s{...}{...}e` is read as code.** Its `my` declares,
  its calls and methods are seen, and `$Param{k}` in it reads `%Param`.

### Editor

- **Plugin-made accessors in closed files work in the editor.** A DBIC
  result class whose base is in another file (its columns and
  relationships), and mojo-events handlers in the same position, now answer
  completion, goto-def, hover and references from closed files too; before,
  only the CLI saw them.
- **Faster method completion and dispatch completion.** Completion after
  `->` walks each ancestor once (a diamond used to be walked once per path;
  Foswiki −7%), and Minion task-name completion after `enqueue(` reads the
  handler index instead of decoding every cached file (p50 682 → 141 ms on
  WeBWorK).
- **No more hang on projects where hundreds of files share one package.**
  Opening FHEM's `70_Jabber.pm` (534 files in `package main`) never
  finished; the cross-file fallback for methods, hash slots, parameters
  and type names is now one bounded walk, and every enrichment runs under
  the 30 s resolution budget. FHEM `--check` peak memory drops about 14%.
- **Faster checks and diagnostics on large files.** Narrowing and
  expression typing index their lookups once per file instead of scanning
  per query (Znuny's `scripts/test/PDF.t` no longer takes two minutes to
  build), and the unresolved-method lints read the receiver answers the
  enrichment pass already computed instead of resolving each call again.
- **Closing a buffer with unsaved edits no longer leaves those edits in the
  index.** After close, the file answers from its saved text on disk, as
  every other unopened file does.
- The workspace-index progress token is now `perl-lsp/workspace-index`.

### One language per process (C/C++, Python, R, CMake, PHP builds only)

The released binaries and the VS Code extension are Perl-only, so nothing in
this section changes for them. It matters if you build with language
features (`cargo install perl-lsp --features cpp`).

- **A perl-lsp process now serves exactly one language.** `perl-lsp --lang
  cpp` starts a C/C++ server; with no `--lang` it serves Perl. An editor with
  Perl and C++ open runs two servers. **Editor configs for a pack language
  must add `--lang <id>`.** CLI verbs that name a file pick its language
  themselves; `--batch`, `--check`, `--heatmap` and `--workspace-symbol`
  take `--lang`. A file of another compiled language is refused with a
  message naming the `--lang` to use, rather than read in the wrong one.
- `--check` / `--heatmap` on a Perl tree no longer index the C/XS files
  beside it, so their wall time, memory and file counts drop on mixed trees.
- A C/C++ server no longer starts the Perl `@INC` resolver.
- `--parse <file> <lang>` is now `--parse <file> --lang <lang>`.
- The `all-langs` build feature is gone; enable the languages you want
  (`--features cpp,python`).
- References and rename in a pack language treat project files as editable
  and anything else the index holds as read-only dependencies, the same rule
  Perl uses.
- CLI `--workspace-symbol` and `--dump-package` now cover pack-language
  files too.

### PHP (early, `--features php` only)

- **A new `php` build feature** (`--lang php`). It declares namespaces,
  classes, interfaces, traits, functions and methods, with their flags
  (static, abstract, non-public, constructor). `extends`, `implements`,
  trait `use` and imported class names are class references, so goto-def,
  references and rename reach them across files.
- **`use` rows bind in the namespace section they are written in**, so one
  section's imports no longer leak into another's.
- An interface, trait or abstract class is a role: a class that composes one
  and misses a required method is warned on the clause that names it.
- Method calls, properties and variable types are not resolved yet.

### Python (`--features python` only)

- **Classes are named by their module path** (`pkg.models.User`), found from
  the `__init__.py` chain. `from pkg.models import User`, `import a.b as c`
  and relative imports resolve class names, so two `User` classes in
  different modules no longer merge for goto-def, references and rename.
- Calling a class constructs it: `User()` renames with the class.
- **A class body is a namespace for its own code.** `class Outer: class
  Inner:` is `pkg.mod.Outer.Inner`, so Django's per-model `class Meta:`
  classes stay apart for goto-def, references, rename and members. A bare
  name in the class body (or a nested class's base list) finds the nested
  class; a method, as in Python, does not see its class body's names.
- **A def's header resolves where the def is written.** Parameter
  annotations, defaults and `-> T` see the enclosing class body's names;
  typed and defaulted parameters are parameters, and every name in an
  annotation is a class reference that renames with its class.
- **Class attributes and `self` writes are members.** `count = 0`,
  `a: int` and `b: int = 5` in a class body, and `self.n = 1` (or a write
  through any receiver typed as the class) in a method, are fields:
  goto-def, references, rename, hover and completion after `obj.` reach
  them. A write declares a field only when the class and its parents don't
  already have one.
- **Modules are named from the indexed package directories.** Adding or
  removing an `__init__.py` re-files the modules under it, and stale cache
  rows re-index instead of keeping their old name.

- **Calls are typed.** A call has its callee's `-> T` (spelled through the
  callee's own imports) or the type its `return`s agree on, in the defining
  file and from other files, and calling a class imported from another
  file constructs it (`Holder()`, `Widget().spin()`).
- **Assignments write what their left side names.** `self.made = Widget()`,
  `h.kept = ...` through a typed parameter and nested `self.inner.deep = ...`
  give the member a value, so `self.made.spin()` resolves, in subclasses
  and other files too.
- **A class attribute renames as one thing** from `count`, `Counter.count`
  or `self.count`, in any file, and a member read that ends a body
  (`return self.count`) is found by goto-def, references and rename.

### C/C++, PHP and Python

- **A receiver is something the language states, not a Perl name.** A
  Python or PHP variable called `$self` / `$class` / `$this` is no longer
  treated as a receiver in semantic tokens, inlay hints and completion;
  PHP's `$this` and C++'s `this->m()` dispatch on the enclosing class.
- **Guards narrow and uses observe within their arm**, on the same rules
  as Perl.

### Python and PHP: unindexed classes

- **A class imported from a module nothing indexes resolves to a same-named
  class in another namespace, and says so.** Goto-def and hover land on the
  stand-in, labelled `widened: A\Model stands in for Vendor\Model`, and an
  information diagnostic `resolved-by-widening` sits on the class reference.
  Once the real module is indexed, it takes over and the diagnostic goes.
  References and rename never widen.

### Upgrading

- The analysis cache format changed (extract version 235 → 291, reference
  rows v9, stubs v11), and six bundled plugins were added. The first start
  after upgrading re-indexes the project once.

## v0.8.0 — 2026-10-19

### Heatmap

- **`--heatmap` is 4–14× faster and uses every core.** BMO (739 files)
  111 s → 8 s, Webmin ~35 s → 2.6 s, `--include-deps` on BMO 158 s → 9 s,
  abseil (C++) 527 s → ~2 min. The report is byte-identical to before;
  `RAYON_NUM_THREADS` bounds the workers when memory matters more than
  wall. The same work makes `references` and `rename` cheaper in the
  editor.
- **A heatmap run sizes its cache to the project** and says so on stderr
  (`Rehydration cache: N MiB for the sweep`). `PERL_LSP_BAG_CACHE_MB` still
  pins it.

### Type inference

- **Constant folds follow scope.** `my $m = 'process'` in one sub no
  longer names `$self->$m` in another sub, an inner `my` shadows an outer
  fold, a loop variable's values end with its loop, and a write the fold
  can't name (`$m = $self->pick`) clears it. `our @ISA` and
  `use constant` are per package, so in a file with several packages each
  one gets its own parents instead of every earlier package's.
- **An assignment's left side is not part of its value.** `our @ISA =
  (...)` listed the package itself among its parents, so method lookup
  could reach a sibling's definition ahead of the real parent;
  `@Other::EXPORT_OK = qw(x)` recorded a re-export from `Other`; and
  `@names = qw(alpha); @names = qw(beta)` folded to both lists, so a glob
  loop over it installed both sets of subs. Each now reads only the
  right-hand side.
- **A very long fluent chain no longer crashes the server.**
  `P->new->step->step->…` with a few hundred steps could overflow the
  stack; past the depth limit it now just gets no type.
- **`shift` consumes `@_`; only the first read is the invocant.** A second
  `shift`, a `$_[0]` after shifts, a `shift` inside a callback, and
  `my $x = shift` in a plain helper all used to type as the enclosing
  class, and subs returning them followed. They answer correctly now.
- **Method-ness comes from class evidence** (parents, a framework, a
  `bless` in the package), so the `use Mojo::Base -strict` opt-out is no
  longer needed and the two-flag form `-base, -strict` now records its
  parent, which it previously dropped.
- Signature help no longer shows a slurpy hash (`my ($self, %attrs) = @_`)
  typed as a sequence of the class.
- **A reassignment nothing can type no longer leaves the old belief
  standing.** `my $ct = undef; $ct = f(); defined $ct` read `$ct` as
  still-undef and flagged the guard as one that can never pass; the
  write now lands as an unknown value that retires the prior belief. A
  write that may not run — under a statement modifier, or inside a block
  the following code cannot assume ran — is treated the same way. On the
  CPAN substrate this removes 24 `redundant-guard` and 33
  `unresolved-method` false positives with no new sites.
- **A later plain assignment retires an earlier class identity.**
  `my $x = Foo->new; $x = 'str'` read `$x` as `Foo` forever, because the
  class axis of the type fold was never cleared by a later write.
- **Every way out of a sub is a return arm.** A guard clause plus an
  implicit final `$self` (`sub new { … or return undef; …; $self }`) —
  the most common Perl constructor shape — could not be typed at all;
  such constructors now type as `Maybe<Class>`, and an all-undef sub
  says `Undef` instead of nothing.
- **A sub that ends in `if`, `unless` or a loop returns what Perl
  returns.** `sub f { my $self = shift; if (…) {…} }` used to type as its
  invocant, and `sub f { if ($x) { return } }` as always `undef`. A
  trailing `if (C) {B} else {E}` now returns either branch's value, a
  lone `if` can also return the false condition, and a trailing loop
  returns `undef`, as `perl` compiles them.
- **A function call types through its own arguments.** `f(...)` picks the
  arm of an arity-dispatched sub by the number of arguments it was
  called with, and an imported function's return types the call without
  waiting for the cross-file refresh.
- **A comment inside a list no longer shifts what follows it.** `has x =>
  (is => 'rw',  # note` followed by `isa => …` lost its `isa`, a hash
  literal lost every key after a commented pair, and a sub whose body
  opens with a comment before `my $str = shift;` lost that parameter in
  hover and signature help.
- **`isa => Maybe[T]` is `Optional<T>`** rather than a bare `T`, so the
  deref lints see the declared nullability. Bare `isa => Int` and the
  quoted spelling reach the same type. Type::Tiny constraint names are
  recognized only when imported, so a package's own `sub Str` is never
  mistaken for the constraint.
- **Moose registered types are no longer read as user classes.** `isa =>
  'Object'`, `Item`, `Defined`, `Bool`, `ClassName`, `FileHandle` and
  the rest typed accessors as classes nothing declares; core no longer
  keeps its own copy of the type vocabulary, and a union such as
  `'Str|Undef'` declines rather than becoming a class with a pipe in its
  name.
- **A method a class defines itself answers for that class.** The
  inherited definition used to be consulted first, so an override's
  return type was its parent's.
- **An assignment is worth the value it stores.** `return $h->{k} ||=
  Foo->new`, `$s //= …` and `$x = …` as a sub's last statement type as
  the stored value; `.=` / `x=` are strings and the arithmetic and bitwise
  forms are numbers, whatever the right side was. The memoized-accessor
  idiom `$cache->{user} ||= User->new` now types its sub.
- **A short-circuit fallback counts.** `$x || $default`, `//` and their
  `||=` / `//=` forms join both sides instead of assuming an object can
  never be false, so a guarded default is no longer ignored. On openQA
  this removes 15 undefined-deref false positives.
- **A method call is typed on the receiver it was made on.** An inherited
  method that returns `$self` (or `$_[0]`, or a fluent `has` writer) types
  as the caller's subclass, not the class that declared it; a call picks
  the getter or the writer by its own argument count; and `__PACKAGE__->m`,
  `$obj->$method` with a constant method name, and a coderef called on an
  object (`$cb->($obj)`) all type.
- **A variable holds the value its assignment produced.** A variable
  assigned from a call is typed through the call itself, so
  `my $self = shift->SUPER::new` types as the class even when its parent
  is not indexed, and a dereference no longer erases a value's
  nullability (`my $r = maybe(); $r->[0]` still warns).
- **Parenthesized spellings are read like bare ones.** `Class::Tiny`
  attribute lists, `use constant ({ … })`, export lists, `-as` aliases and
  hash or array literals wrapped in parentheses were dropped or mistyped.

### Plugins

- **`monkey_patch $class => $name => sub {…}` synthesizes methods**, so
  goto-def, completion and the unresolved-method lint see them. Literal
  registrations only; names built by an expression are declined rather
  than guessed.
- **Hash-pair options keep their alignment.** A non-string value in a
  pair list (`handles => { inc => ['add', 1], dec => 'remove' }`) used to
  vanish and slide every following pair one slot, losing `dec` and
  binding `inc` to its target. An arrayref value now contributes its
  first string, which is Sub::HandlesVia's curried shape.
- `has parent => undef` in Mojo::Base is a mutable slot's initial value,
  not a promise that the getter returns undef, so `$self->parent->…` is
  no longer flagged as a guaranteed die.
- **Plugins can brand a value.** `EmitAction::Brand` sets or drops
  namespaced marks on the value a call returns, and a type override may
  return a `ReturnExpr` (`ReceiverOr`) instead of a fixed type. The Mojo
  routes plugin uses it: a route's `->to('alerts#')` and its section
  defaults flow to nested routes, so goto-def on `->to('#list')` reaches
  the inherited controller's action, and hover shows
  `Mojolicious::Routes::Route<controller=alerts, section=admin>`.

### Diagnostics

- **`AUTOLOAD` no longer satisfies a role's `requires`.** Role::Tiny and
  Moose check `requires` with `can()`, which an `AUTOLOAD` never answers,
  so a composer that relies on one fails at load time;
  `role-requires-unfulfilled` now says so instead of staying silent.

### Performance

- **`--check` and `--heatmap` scale across cores on large projects.**
  FHEM `--check` on 20 threads: 58 s → 22 s, with the same diagnostics;
  heatmap reports are unchanged.
- **Files with long fluent chains or many `return`s build faster.** A
  chain of calls no longer costs time quadratic in its length.

### C++, Python, R and CMake

- **Folding.** Class bodies, function bodies and blocks fold in every
  pack language; they used to return no folding ranges.
- **C++ data members are fields, not calls.** `o.count` without an
  argument list reads a field, so goto-def, hover and references land on
  the data member, and a method and a field of the same name stay apart.
- **C++ function-pointer members resolve.** `int (*read)(char *buf);`
  is a field, and `d->read(buf)` reaches it.
- **C++ chains type hop by hop.** `auto x = w.get().spin();` types
  without an intermediate variable, and a template field reads through
  its argument: `b.item_` on a `Box<int>` is `int`.
- **C++ bare names in a method reach inherited members in other files.**
  A bare call or field read inside a method body types through the
  class's own or inherited member wherever it is declared. Goto-def on
  one still covers members in the same file only.
- **C++ call arity ignores comments.** `f(a, /* c */ b)` counted three
  arguments, so overload selection could pick the wrong candidate.
- **C++ bare member names inside a method keep their links.** A bare
  field or sibling call in a method body (implicit `this`) used to lose
  its resolution after the first cross-file refresh in the editor, and a
  function's second `return` didn't count toward its return type.
- **Python goto-def on `obj.m()` reaches the method.** A method call
  through a receiver used to find nothing; `obj.m` without a call stays a
  value read.

### Scoping

- **A bare block is a lexical scope.** A `my` inside `{ ... }` used to
  shadow the outer declaration past the closing brace, so goto-def,
  rename, and references on the outer variable followed the wrong one.
- **`$::x` is `$main::x`.** A root-qualified read now binds to `main`'s
  `our $x`, and goto-def on it looks in `main` rather than an empty package.

### Completion

- **Hash-key completion offers the keys a hash was written with.** Keys
  set in a hash literal (`my %h = (alpha => 1)`) or by an assignment
  (`$h{beta} = 2`, `$self->{tz} = …` in a constructor) were never
  offered, because only declared keys were; `$h{` and `$self->{` now
  list them. On DateTime, `$self->{` used to offer 2 keys and now
  offers the slots its constructor writes.
- **A key already written with a plain comma isn't offered again.**
  Key completion skipped keys spelled `host => 1` but offered `host`
  again after `'host', 1`; both spellings count now.
- **Lexical methods complete after `->`.** A `my method hidden` in scope
  is offered as `&hidden`, the only spelling that dispatches to it.

## v0.7.0 — 2026-08-31

A large accumulation: a full second language (C/C++ in beta, plus alpha-tier
Python/R/CMake packs) now serves alongside Perl, cross-file analysis persists
to disk with bounded memory, and a long tail of hangs, crashes, and
stale/partial answers closed — surfaced by dogfooding against real corpora
(curl, redis, re2, Bugzilla, Mojolicious, DBIx::Class, abseil, a 138k-file
synthetic monorepo).

### C/C++ support — beta (opt-in build feature `cpp`)

perl-lsp now serves C/C++ alongside Perl from one server. Default builds
stay Perl-only; `cargo build --release --features cpp` turns the rest on.
The same query-driven extraction seam hosts alpha-tier Python, R, and CMake
packs. `perl-lsp --languages` reports each language's maturity tier
(Stable / beta / alpha), so a lightly-tested pack isn't mistaken for Perl's
coverage.

**Beta means the answers are covered, not the scale.** Small and mid-size
projects work well. Very large ones don't finish indexing yet — a few huge
vendored headers dominate, and excluding `thirdparty/` avoids most of it.
See `docs/cpp-status.md`.

- **Navigation.** Goto-definition, references (cross-translation-unit),
  hover, outline, semantic tokens, and `#include` navigation. Goto-def
  reaches the actual out-of-line definition — not just the header
  prototype — for both free functions and class members.
- **Templates.** Lazy instantiation typing and a partial-specialization
  selection ladder; overload resolution by argument count.
- **Macros.** Function-like macros type from their argument, `#ifdef`-guarded
  config variants are modeled, and goto-def prefers a `#define` over a
  same-named symbol; include-guard `#define`s no longer pollute
  outline/workspace-symbol.
- **Type narrowing.** `dynamic_cast` guards and `std::optional`
  engaged-state checks narrow, the same way Perl's `defined`/`blessed`
  guards do.
- **New diagnostic: use-after-move** — a decidable, zero-false-positive
  subset of the check.
- **Completion.** Member completion is inheritance-aware; qualified-path
  completion (`ns::`, `Class::`) filters by owner; member-receiver chains
  (`this->`, `field_->`) narrow correctly.

### Storage engine — warm starts, bounded memory

The on-disk cache (`~/.cache/perl-lsp`) now covers your whole workspace, not
just installed modules:

- **Warm starts.** Unchanged files are never re-parsed at startup, and each
  language's index loads on demand, so opening a C++ file doesn't wait on
  the rest of the tree.
- **Bounded memory.** Analyses live on disk and are pulled in as needed
  rather than all held in RAM, so a big workspace costs a fraction of what
  it used to and stays steady while you work in it.
- **References and rename** resolve through the index rather than sweeping
  the whole workspace.
- **Edits propagate.** Saving a file refreshes the open files that depend on
  it, and an edit that changes nothing other files can see no longer
  triggers a re-analysis of them.
- `perl-lsp --clear-cache [<root>]` wipes a project's cache (or all of it);
  `--gc-cache <root>` reclaims space from deleted files.

### Query-declared plugins

Framework plugins (`.rhai`) declare the syntax they care about as
tree-sitter query patterns with `on_match` handlers, and can publish their
own diagnostics. Editing a plugin invalidates the affected cache.
`--plugin-check` validates a bundle; older hook styles are rejected with a
porting hint.

### Usage heatmap

- `--heatmap` now covers C/C++ and the other pack languages, not just Perl.
- New dead-exports queue: exported subs no other file references.

### Cross-file type inference

Closed files now answer type queries with their imports applied
(previously only open documents did), and that enrichment is transitive
across module chains (A → B → C). Inheritance-aware method resolution,
receiver-gated dispatch, and structural hash-shape typing all ride the
same witness engine.

- **A Perl package is a set of files, not one "winner."** Perl lets one
  package be declared or reopened across multiple files; goto-def/hover/
  completion on a symbol living in a non-"winning" file used to silently
  answer from the wrong file (or nothing), and which file won was racy
  across cold starts. Package lookups now resolve to the full set.
- **Per-asker module resolution.** A module name can mean different files
  to different files asking about it (Perl's `@INC`/`use lib` search-path
  semantics) — goto-def/references/hover now resolve it relative to the
  asking file's own search path (longest-prefix ranking), not one global
  answer for everyone.
- Mojo helpers whose names come from a structural enumeration (a `for`
  loop over a list of names) now resolve, matching the hardcoded-list case.

### Reliability — hangs and crashes closed

- **One expensive file can no longer freeze the server.** Its analysis used
  to block hover, goto-def, and completion for every other file too.
- **`references` stays bounded on huge workspaces** — it returns instead of
  running away, and warns you when the answer had to be capped.
- A handler panic degrades one answer instead of crashing the server. POD
  containing non-English text could take out a whole file's analysis; fixed.
- Fixed several ways the process could hang instead of starting or exiting:
  client attach, teardown on EOF, and a malformed CLI flag.
- Diagnostics on a just-opened file no longer report false positives while
  the workspace is still loading.
- **A deeply nested file no longer takes the server down.** Generated files
  with thousands of nesting levels could overflow the stack — an abort
  nothing could catch. They get analyzed now; anything past a very high
  ceiling degrades with a `cst-too-deep` diagnostic instead of dying.

### Answer honesty

References, rename, and outline could return a quietly incomplete answer
while the workspace was still loading. They now wait for the full index,
and show "Waiting for workspace index…" if that wait is long enough to
notice.

### Performance & responsiveness

- Cross-file return-type resolution no longer blows up exponentially on
  deep call chains.
- `references` on a warm workspace returns in milliseconds.
- Repeat CLI runs start warm — module resolution comes from cache.
- The `--check` diagnostics sweep runs in parallel.
- A request that arrives while a file is still doing its first analysis now
  tells the client to retry, instead of returning an empty answer it might
  cache as the real one.
- A warm server sitting idle stays idle — it no longer burns CPU in the
  background re-checking dependencies nothing asked about.
- Startup indexing scales linearly with file count, and only indexes the
  languages a query can actually consult.

### Builds are reproducible

Building the same file twice could produce different cached output,
churning cache writes for files that never changed. Fixed.

### Four new LSP verbs

- **Go to type definition** — `$obj` jumps to the definition of its inferred
  class. When nothing infers, it answers nothing rather than guessing.
  CLI: `--type-definition`.
- **Type hierarchy** — supertypes and subtypes, one inheritance level per
  request. CLI: `--type-hierarchy`.
- **Call hierarchy** — incoming and outgoing calls, each resolved to its
  definition. CLI: `--call-hierarchy`.
- **Document links** — POD `L<...>` links, URLs in comments and POD, and
  file paths that actually exist (`require "path.pl"`, `use lib 'lib'`).
  Module names stay goto-def's job. CLI: `--document-link`.

### Completion

- Bare-cursor variable completion no longer drops the sigil (`self`
  instead of `$self`).
- Completion ordering is stable run-to-run.
- An empty result while the server is still warming up no longer gets cached
  by the client as the real answer.
- In-scope local variables could rank below unrelated workspace symbols;
  fixed.

### CLI

- **`--at <line>:<col>`** takes editor-native cursor input, and every verb's
  output now matches its input convention — no more 0-based/1-based mixups.
- **`--languages`** lists every supported language with its maturity tier.
- The workspace-index startup spinner now reports incremental percentage
  instead of sitting at an opaque "indexing…".

### Correctness — goto-def / references / hover / rename agreement

A long tail of cases where these verbs disagreed with each other on the
same target, found by dogfooding against real corpora (curl, redis, re2,
Bugzilla, Mojolicious, DBIx::Class):

- Qualified calls (`CORE::stat()`, `Other::Pkg::stat()`) no longer resolve
  to an unrelated same-named local sub.
- `map { BLOCK }` (not just `map EXPR, LIST`) folds for role-list goto-def;
  bareword `require Foo::Bar` is navigable.
- Rename no longer over-fans a synthesized DBIC column / Moo accessor
  rename into unrelated sibling classes.
- `--implementations` surfaces sibling/mixin overrides assembled via
  multiple inheritance, not just direct descendants; C/C++ base-class
  edges feed it too.
- References agrees with `--implementations` on a sibling-role target it
  previously missed; references no longer misses a package's own
  qualified declaration.
- Hover, goto-def, and references agreed to disagree on a handful of
  targets — an inherited hash key, a template method defined only in a
  subclass, a module name, the qualifier segment of `SUPER::name`/
  `Foo::Bar::name` — all now resolve the same way everywhere.
- Builtin calls (`shift`, `uc`, `time`, …) mint their own reference bound
  to a `CORE` namespace, fixing goto-def on `shift->SUPER::new`'s
  invocant position.
- Several DBIC / Mojolicious / receiver-polymorphic-constructor
  type-inference gaps closed.

### Non-ASCII files

The server now negotiates UTF-8 position encoding with clients that
support it (LSP 3.17) — previously every position on a line with a
non-ASCII character before the cursor was silently misaligned.

## v0.6.1 - 2026-07-20

### No linked-editing

- linked editing is no longer a capability advertised by the server; turns out the DX is
  bad since the feature is far too agressive when on by default (prevents having variables
  with shared prefixes). 

## v0.6.0 — 2026-07-05

### Type narrowing

The flow-sensitive type narrowing begun in v0.5.2 is now complete. A `defined`
/ `blessed` / `isa` guard refines a value to its concrete type inside the branch
it guards, and `Optional<T>` tracks maybe-undef values. That refined type flows
through hover, completion, and goto — and, new this release, into the
diagnostics below.

- **Reassignment clears narrowing.** A narrowed type is dropped the moment its
  scalar is rebound, so a later use never inherits a stale type.
- **Completion peels `Optional<T>`.** Members complete on a maybe-undef value;
  the optional-deref lint below then offers the guard that makes the access safe.
- **Optional receivers dispatch leniently** — no spurious unresolved-method
  warning on a call through a maybe-undef value.

### Diagnostics (new)

Lints that catch runtime errors by reading a value's inferred type at the point
of use. Undef-deref is always on; the rest are opt-in, each a
key under `initializationOptions.diagnostics` or a `--<kebab>` CLI flag.

- **Undef dereference** (always on). Warns when you dereference a value the
  flow analysis proves is `undef` — a `->method`, `->{k}`, `->[i]`, or `->()`
  on the failing side of a `defined` guard — each a guaranteed runtime die.
- **Unguarded optional dereference** (`optionalDeref`). Flags a deref of a
  maybe-undef `Optional<T>` that no `defined`/`blessed` guard covers, with a
  one-click "add `return unless defined …`" quick-fix.
- **Redundant / contradictory guards** (`redundantGuard`). Flags a
  `defined`/`isa`/`DOES` check whose outcome the value's known type already
  decides — always true (dead `else`) or always false (dead branch).
- **Dereference-shape mismatch** (`derefShape`). Flags a `->{k}` / `->[i]` /
  `->()` whose form contradicts a rep a `ref … eq` guard just proved.
- **Cross-file unresolved method** (`unresolvedMethodCrossFile`). Extends the
  unresolved-method warning to narrowed and imported receivers.

### Rename

- **Cross-file symmetry.** Renaming a sub or method updates every importing
  and calling file, in both directions across the boundary.
- **Configurable method-override scope.** Renaming an overridden method renames
  the whole override family by default — the base declaration, every override
  up and down the hierarchy, and all call sites (matched over proven `@ISA` /
  role edges, never by name). Set `rename.overrideScope: "dispatch"` to rename
  only the definition under the cursor and the calls that dispatch to *it*
  (including `SUPER::`), leaving sibling overrides untouched.
- **`our` package variables** rename across their package, with UX guards.
- **Lexical hash keys** — `my %h = (k => …); $h{k}` renames the key everywhere.
- **Framework-aware groups.** Moo/Moose accessor groups (inheritance-aware),
  Corinna field privacy, and DBIC column-keyed verbs each rename as a unit.

### Heatmap (new)

- **`perl-lsp --heatmap <root>`** — a per-symbol fan-in / fan-out and
  dead-code view over the whole reference graph. JSON by default, `--csv` for
  a flat table, `--html` for a self-contained offline viewer (treemap heat,
  fan-in/out butterfly, dead-code queue).

### Type inference

- **DBIC**: result sources type their rows; `search` / `find` return typed
  result sets and columns resolve as keys.
- **Moo**: a constant array-ref of names expands into individual `has`
  attributes.
- **Mojolicious**: plugin-supplied route invocants resolve generically, so
  goto and hover follow routes built through helper / plugin verbs.

### Fixes

- Skip the unresolved-method warning when `AUTOLOAD` is in the MRO.

## v0.5.3 - 2026-06-23

### Licensing

- Switched to MIT instead of Artistic license (more permissive)

## v0.5.2 — 2026-06-22

### Type narrowing

- **Flow-sensitive guards.** A `defined $x` or `blessed $x` test narrows `$x`
  to its concrete type inside the branch — hover, completion, and goto follow
  the guard. The negative side narrows too (a failed `defined` ⇒ undef).
- **Nested slots, not just variables.** Guards narrow places like
  `$self->{a}{b}`, which hold their narrowed type through the branch.

### Optional types

- **`Optional<T>`.** A maybe-undef value is tracked as `Optional<T>` instead of
  collapsing to unknown. Sources: Type::Tiny `Maybe[T]` / `Optional[T]`, a bare
  `return;`, an `undef` or empty-list (`()`) ternary arm, and mixed undef/value
  return joins.
- A `defined` / `blessed` guard **strips** `Optional<T>` back to `T` inside the
  branch.

### Performance

- Tail POD docs parse each block once instead of re-parsing per sub.

## v0.5.1 - 2026-06-20

### Perltidy

- bugfix for a deadlock between perltidy + internal change handling

## v0.5.0 — 2026-06-18

### Mojolicious

- Multi-arg `->to(...)` route targets resolve — goto-def / references / hover
  land on the action even with trailing stash key/value pairs, and when the
  action is supplied as a keyval (`->to('Ctrl#', action => 'x')`).
- Route values from Mojolicious::Lite *function* verbs (`under` / `get` /
  `any`) now brand the same way the `$r->under(...)` method form does, so a
  partial `->to('#action')` on a downstream route variable resolves.

### Outline

- Mojo helpers, Minion tasks, Mojo::EventEmitter handlers, and Lite routes pin
  in editor sticky-scroll and breadcrumbs while the cursor is inside their
  body (the outline extent now encloses the callback).

### Plugin authoring (`.perl-lsp` / `perl-gen`)

- New per-arg `value_shape` classification and a shared `classified_pairs`
  host fn for keyval / argument-shape-polymorphic verbs. Arg lists reach
  plugins fully flattened.
- `CallContext.arg_pairs` is removed (breaking for external plugins that read
  it) — pair the args with `classified_pairs` over `value_shape` instead.

### Distribution

- Static binaries: Linux musl (x86_64 + aarch64) and static-CRT Windows.

## v0.4.2 — 2026-06-17

The crate and the VS Code extension are republished together at this version.
(0.4.1 was a vscode extension-only republish and as such is skipped.)

### Frameworks & plugins

- **tree-sitter-perl 1.1.3.** Fat-comma keys on continuation lines of a
  multi-line list (`add_columns(\n  name => …,\n  status => …,\n)`, including
  keyword-like names) now parse as literal keys, so those columns resolve.
- DBIC support has moved out of core and into a bundled plugin.
- **New plugin-manifest hooks** (for `.perl-lsp` / `perl-gen` plugins):
  - `arg_name_verbs()` + `arg_pairs` / `receiver_is_package` — a generic keyval
    surface, so list/DSL plugins read their columns / options / names without
    any DSL verb hardcoded in core.
  - `load_verbs()` — declares which method names load a module (Mojo's
    `plugin`), so load tracking is trigger-independent: every `$app->plugin(…)`
    in a nested-plugin cascade is seen, including `for qw/A B C/` loops.
  - `role_makers()` — declares modules whose `use` makes the consumer a role,
    so a house role engine is one manifest line in a `.perl-lsp` plugin away.

### Helper-load & cross-file lint

- **`helper-not-loaded` lint** (hint). A method call whose only resolution is a
  plugin bridge from a workspace module that *no workspace file loads* — the
  helper exists but nothing pulls it in. Honest-quiet: exact-or-tail load
  matching (a default-namespace guess never suppresses an app-custom provider),
  installed CPAN plugins exempt ("downloaded = intended").
- **Loader-config param typing.** `plugin 'X', { … }` types module `X`'s
  `register` config param from the config shapes at every call site
  (agreement-folded across callers; keyed disagreement opens the shape).
- **Cross-file slot typing.** `$self->{k}` reads narrow through `$self->{k} = …`
  writes in *other* files and up the ancestry chain.
- **Extensionless entrypoints indexed.** A shallow shebang scan over the repo
  root + `bin/` + `script/` finds Perl entrypoint scripts with no `.pl`
  extension (Mojo::Lite apps), so `plugin 'X'` loads wired only through them are
  visible.

### Navigation & outline

- **package goto-def.** The module name in `use Foo::Bar;` now jumps to its `.pm`
  (or the in-file package).
- **Outline nests under packages.** `documentSymbol` folds each file-scope sub
  under its owning `package`/`class`, so the outline, sticky-scroll, and
  breadcrumb nest correctly. Plain scripts stay flat.
- **Regex semantic token dropped.** `qr//` / regex literals no longer emit a
  `regexp` token, letting the editor's TextMate `string.regexp` scope keep
  escape-sequence highlighting.

### Role contracts, part 2 — long-distance intelligence

- **Go-to-implementation** (`textDocument/implementation`, new capability).
  On a role's `requires 'name'` marker — or on `$self->name` inside the role
  body — fans out to every transitive composer's definition of the contract.
  Goto-def stays on the contract; references stay call sites. On a plain
  class method it returns subclass overrides. CLI mirror:
  `perl-lsp --implementations <root> <file> <line> <col>`.
- **Composer-mismatch diagnostic** (`role-requires-unfulfilled`, WARNING).
  A package composing a role must provide every `requires`d name — local
  sub, inherited method, `has` accessor, or a sibling role's def. Anchored
  on the `with 'Role'` ref. Honest-silent when it can't know: roles defer
  obligations to their class composers, AUTOLOAD satisfies anything, an
  unresolved ancestor may provide anything. A role that both requires AND
  defines a name (the default-implementation pattern) counts as providing
  it. Calibrated to zero false positives on the 2,293-module substrate and
  on a large production codebase.
- **Runtime-generated parents recorded as incomplete ancestry.** `with
  ParametricRole(type => ...)` — a parent edge that doesn't fold to a literal
  name — now marks the package's ancestry incomplete, suppressing
  inheritance-dependent diagnostics on it (removed 41 false
  `unresolved-method` hints on the calibration codebase).
- **`children_index`** — new reverse edge in the module index (parent
  class/role → composing/inheriting modules), the shared primitive for the
  long-distance family. All reverse maps now live in one bundle fed
  atomically by every registration path (insert, warm rebuild, workspace
  scan), making cold/warm index divergence unrepresentable.

## v0.4.0

A large release: cross-file intelligence everywhere, framework and exporter
awareness, an extensible plugin system, and a reproducible regression net.
Robustness-swept clean across 2,293 real CPAN modules (no crashes, panics, or
hangs).

### Highlights

- **Cross-file everything.** Go-to-definition, references, rename, hover,
  completion, and signature help follow imports, inheritance, re-exported
  surfaces, and dynamic dispatch across files — not just the open buffer.
- **Type inference.** A witness-bag engine infers variable types, method-call
  return types, and chained-expression types — through constructors, accessors,
  fluent setters, and cross-file calls.
- **Framework intelligence.** Moo, Moose, Mojolicious (Mojo::Base), DBIx::Class,
  Class::Tiny, and MooX::Options: `has`/`extends`/`with`/`use parent`
  inheritance, generated accessors with typed returns, and constructors.
- **Field & attribute groups.** A `has` attr or Corinna field and ALL its
  spellings — decl, accessor calls, constructor keys, `$self->{slot}` pokes,
  even derived names like `has_size` — rename and find-references as one
  entity, across files.
- **Structural shapes.** Hash and array literals carry their keys/slots in the
  type — drills narrow per key, mutation extends or opens the shape, and the
  `unknown-hash-key` hint catches key typos at **zero false positives** across
  the 2,293-module substrate.
- **Role contracts.** `requires` declares what a role demands: calls on those
  methods resolve inside the role, and a method a role uses WITHOUT declaring
  it gets a hint — surfacing years-old undeclared contracts in real codebases.
- **Bundled plugins + a plugin system.** Ships plugins for Catalyst, Dancer2,
  Mojolicious (helpers, events, Minion tasks), and DBIx::Class ResultDDL; you can
  drop your own `.rhai` plugins in a repo-local `.perl-lsp/`, or generate one from
  an `Import::Base` kit with `perl-gen`.

### Navigation & references

- Cross-file go-to-definition / references / rename for functions, methods, and
  packages (workspace-indexed), inheritance- and role-aware.
- Fully-qualified calls (`Foo::Bar::baz()`), `goto &Foo::bar` / `&Foo::bar()`,
  and imported functions resolve to their defining sub.
- Fully-qualified and SUPER method dispatch: `$obj->Foo::Bar::m`, `SUPER::m`
  (resolved over the full parent MRO, lazily and cross-file), and the `->::m`
  `main::` shorthand work across goto-def, references, rename, hover, and
  signature help.
- **Re-export surfaces:** goto-def through a module that re-exports another's
  `@EXPORT` (static-splice and loop-push forms) lands on the original sub.
- Dynamic dispatch & events resolve cross-file: Mojo helpers / plugin app
  surface, event emitters (`->on` / `->emit`), and Minion tasks.
- Refs reach into more places: chained hash-ref keys at any depth, `use constant`
  usages, `s///e` replacement code, forward-reference calls (call above its sub),
  and sigil-deref spellings.
- **Roles connect both ways**: references from a role method find every
  composing class's call sites, and map-built role lists
  (`with map "My::Roles::$_", qw/CSV DB/`) fold statically — goto-def lands on
  each role from its own qw word.
- **Barewords naming an in-scope sub are calls** (Perl's own reading): hover,
  goto-def, references, rename, and semantic tokens all work on
  `my $x = get_config;` and the `get_config->{host}` base — and `sub INFINITY ()`
  prototype constants link their usages.
- Interpolated code is code: `${\ $self->filetype }` inside a string OR a
  regex pattern carries real refs — rename and references reach into
  `s/_to_${\ $self->filetype }$//`.
- **Mojolicious plugin names** goto-def: `plugin 'Thing'` lands on the plugin
  class's `register`, whatever namespace it lives in (`Mojolicious::Plugin::*`
  and app-specific trees both work).

### Field & attribute projection groups

- **Moo/Moose/Mojo::Base** `has` attrs tie the decl token, accessor calls,
  constructor keys (`Widget->new(size => …)`), and internal `$self->{size}`
  slot pokes into one rename/references entity — subclasses reaching into the
  parent's hashref included (ancestry-aware, while unrelated same-named arg
  keys stay out).
- **Corinna** (`use v5.38; class`): `field $x :param :reader` ties the field
  variable, constructor key, and reader calls; `:param` fields synthesize
  constructor keys so goto-def from `Point->new(x => …)` lands on the field.
- **Derived accessor names re-derive on rename**: `predicate => 1`'s
  `has_size` becomes `has_extent` when the attr renames — at call sites, in
  consumer files, and on user-written `sub _build_size` definitions. Plugins
  enroll synthesized methods with a single `attr:` field.
- Constructor keys in files that only `use` the class are indexed (the
  build-time gate defers to query time), so cross-file references, rename,
  and goto-def see them.

### Type inference

- Constructors via `bless` (including the `bless { %{ $_[0] } }, ref $_[0]` clone
  idiom) type to the right class; fluent setters (`return $self`) chain.
- Receiver-polymorphic constructors (`bless {}, ref($class) || $class`,
  including through `SUPER::new`) type as the call-site receiver, cross-file.
- Constant-folded invocants dispatch: `my $c = 'Counter'; $c->bump` resolves
  to `Counter::bump` — the same fold dynamic method names get.
- Type::Tiny / Types::Standard / Types::Common `isa` constraints map to types
  (`InstanceOf['X']`, `Maybe[...]` unwrapping).
- `$self` / `$c` controller typing for Mojolicious and Catalyst actions.
- Parameters declared as `my ($self, $name) = (shift, shift)` are recognized for
  signature help
- **Framework-assigned Mojo attrs type**: `$c->app`, `$c->tx`, `$c->ua`,
  `$c->req`/`res` (and the `$tx->req`/`res` delegations) chain without an
  indexed Mojo tree, and a plugin's `register($self, $app, $conf)` knows
  `$app` is the application.

### Mojolicious routing & helpers

- **Lite apps inherit route targets**: `under('/notifications')->to('notifications#under')`
  sets the controller the following `get(...)->to('#action')` partials use,
  `group { }` scopes it — goto-def works on nested route groups, and the
  base restores after the group.
- **Default helpers are discovered from source** — no hardcoded list:
  DefaultHelpers/TagHelpers' own registration loops
  (`$app->helper($_ => …) for qw(...)`) expand, so all ~50 built-in helpers
  resolve, including dotted chains (`$c->proxy->get_p`). Framework-loaded
  plugins resolve unconditionally; `plugin 'X'` pulls X in — "you loaded it".
- Helpers registered the lite way (`helper name => sub {…}`, no `$app->`)
  resolve like the method spelling.

### Structural hash & array shapes

- **Hash literals carry their keys in the type.** `{ host => 'x', port => 5432 }`
  is a shape, not a bare HashRef: `->{key}` narrows to the per-key type through
  assignment hops, double-drills (`$config->{db}{host}` → String), sub-return
  literals, and imports (cross-file drill hops included). Array literals type as
  per-index tuples — the mixed drill `$obj->{users}[0]{name}` chains end-to-end,
  and hover shows `Sequence<…>`.
- **`$row->{name}` on a typed row** (DBIC and friends) resolves to the column
  def — goto-def, references, hover.
- **Both spellings.** `my %h = (k => v)` types through the same shape builder
  as the hashref literal; `$h{k}` reads check against `%h`'s shape. Spreads —
  hash and array (`my %opts = (default => 1, @_)`) — mark the shape open.
- **Mutation is modeled, not guessed.** An unconditional `$v->{k} = …` write
  extends the shape (the read drills back typed); a conditional, dynamic-key,
  closure, or slice write (every slice spelling: `@h{…}`, `%h{k}`, `@$h{…}`,
  `$h->@{…}`, `$h->%{…}`) switches it open.
- **New diagnostic: `unknown-hash-key`** (hint severity). A read of a key a
  CLOSED literal shape doesn't define — the typo catcher — naming the known
  keys. Covers variables in both spellings AND expression bases
  (`cfg()->{kye}`, `$obj->get_config->{kye}`); calibrated to **zero false
  positives across the 2,293-module substrate**. Design:
  `docs/adr/structural-shapes.md`.
- **Escapes widen temporally instead of suppressing.** Passing `$config` to a
  call opens its shape AT that point — a typo read *before* the escape still
  hints, instead of the whole variable going dark. Sequence tuples learn from
  direct index writes too (slot retype, append at len).
- **Batch/CI diagnostics match the editor.** `--check` and `--batch`
  diagnostics now run the same cross-file enrichment as open buffers
  (memoized per process), so imported shapes hint there too.

### Exporters & imports

- Models `Exporter`, `Exporter::Tiny`, `Sub::Exporter`, `Exporter::Extensible`,
  and `Importer` / `Exporter::Declare`, plus `%EXPORT_TAGS`, `@EXPORT_OK`, and
  runtime-exporter setups — so imported names resolve and unimported-but-exported
  names get an actionable hint.
- One import-binding evaluator backs diagnostics and navigation, so "what does
  this `use` bring into scope" is answered the same way everywhere.

### Completion, outline & tokens

- `$self->` completion offers inherited methods (cross-file via `use parent` /
  `use Mojo::Base -base`), plus hash keys, imported subs, module names on `use`
  lines, and `qw()` import lists. Auto-import code action for unresolved calls.
- Outline collapses each Moo/Mojo `has` accessor to a single entry, hides
  sub-body lexicals, drops `use` statements, and de-dupes forward declarations.
- Semantic tokens: `use constant` names emit as enum members; `qr//` literals as
  regexp.

### Codegen & dynamic Perl

- Recognizes typeglob-assigned subs (`*name = \&x`, `*name = $cond ? \&a : sub
  {…}`), `AutoLoader`/`SelfLoader` `__DATA__` subs, and accessor codegen
  (`mk_classdata`, `mk_group_accessors`, Class::Tiny).

### Parser

- Adopted **ts-parser-perl 1.1.0 → 1.1.2**: many more valid Perl constructs parse
  cleanly — braced variable declarations (`my ${foo}`), sub/method forward
  declarations (`sub NAME;`), bare dotted versions (`use 5.14.0`), glued
  `x`-repetition, the `not` operator, `\&subname` refgen, arrow-chained subscripts
  in interpolated strings, and correct hashref-vs-block disambiguation
  (`bless {@_}, $class`). Fixes the long-standing `s{}{}` external-scanner abort
  on large modules; 1.1.2 parses `return bless {…}, CLASS` with both args under
  the call, retiring the last bless workaround in the builder.

### Diagnostics

- Framework-aware false-positive suppression (incomplete ISA chains,
  `@EXPORT_OK` on a bare `use`, runtime exporters, XS/typeglob installs).
- Quieter by design: unresolved-function/method are emitted at **hint**
  severity, since dynamic Perl (AUTOLOAD, runtime glob installs, uninstalled
  deps) is common and shouldn't flood the Problems panel. This is frequently
  solvable by using a custom plugin.
- **Role-contract hints**: a role calling `$self->fetch_raw` without
  `requires 'fetch_raw'` keeps its hint — the diagnostic teaches the contract
  the role should declare (declared requirements resolve silently).

### Editors & CLI

- **VS Code extension** auto-downloads the matching binary (config path → cached
  → `PATH` → GitHub Release), so install-and-go works with no separate setup.
- New CLI query modes for scripting/CI: `--batch` (one startup, many queries on
  stdin), plus `--completion`, `--signature-help`, `--semantic-tokens`,
  `--document-highlight`, `--linked-editing`, and `--timings`.
- **One-shot CLI sessions resolve @INC modules themselves** (headless
  resolver: same scan, project-local libs, and SQLite cache as the editor) —
  CLI answers match the editor instead of depending on what an editor session
  happened to cache. Workspace-symbol search no longer lists anonymous subs.

### Under the hood

- One cursor→target resolution entry point shared by every LSP handler and CLI
  mode — references and rename can no longer disagree on what the cursor means.
- A typed CST layer and a Perl-conventions module encode each grammar trap and
  name rule once (qualified method tokens, invocant shapes, canonical variable
  spellings — `${ sner }` ≡ `$sner`).
- Lazy tree resolution is gone: every query answers from build-time facts.
- Cold-start and hot-path performance: memoized witness-bag edge chases, indexed
  fold loops, and a memoized per-pass export surface.
- The four-layer architecture is enforced by tests: imports flow down only,
  the data model's tree-sitter surface is `Point`-only, and the grammar has a
  single entry point (`builder::create_parser`).
- A CI-gated **gold corpus** — exact-assertion LSP checks (179 gold rows + 12
  pinned known gaps) against a version-pinned CPAN substrate — guards every
  release, and every suite run ends with a **cost report** (per-capability
  timing, startup latency, CPU, peak RSS; `METRICS_OUT=` for run-over-run
  comparison) so feature work sees what it costs as it lands.

### Known gaps

A handful of inference edge cases degrade gracefully (a plain symbol instead of
a typed one), tracked in
[`gold-corpus/KNOWN-GAPS.md`](gold-corpus/KNOWN-GAPS.md) — notably
first-param-self over-reach for helpers/callbacks inside OO classes.
