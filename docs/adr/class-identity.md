# ADR: Class identity is the fully-qualified name — for every language

## The problem

Perl mints class identity as the FQN: `ClassName("Foo::Bar")`, a method
symbol's `package` is `Foo::Bar`, `PackageSymbol{package: "Foo::Bar"}`.
A use-map pack (PHP) that minted the LEAF instead had every consumer
re-derive the namespace from the origin file's use-map pins — a lossy
projection minted where the extractor had the qualifier in hand, and the
source of a silent wrong answer: `resolve_member_in_ancestors` walked the
leaf's candidates and took the first class declaring the member, so when
the named class lacked it and a same-leaf stranger had it, the answer
landed on the stranger and every lane read Some/None and said nothing.
Real-world code is dirty by design (a class edited half-way, an import not
yet written), so the over-approximation is WANTED — but it has to be loud.

## The decision

1. **Identity is the FQN, spelled with the language's own separator.**
   `ClassName("App\\Support\\Collection")`, method symbols with
   `package = "App\\Support\\Collection"`, `PackageSymbol{package: FQN}`,
   while a class token's ref keeps the spelling as written (a qualified
   one in full, its span on the leaf alone, so a rename rewrites only the
   leaf) and names its identity through `spelled_identity`. The index
   registers the FQN; C's flat linkage is its own identity (the hook
   is the identity function there).
2. **The relational key stays the leaf.** `split_qualified` / `name_match_key`
   know the namespace separator, so SQLite `refs`/`syms` rows and
   `RefTable::by_key` buckets are keyed by the leaf as before — a written
   spelling and its identity land in one bucket, and retrieval is never
   narrower than the matcher.
3. **Resolution narrows on the FQN and widens on the leaf.** A candidate
   whose FQN equals the origin's resolved spelling is exact; when nothing
   indexed declares the FQN, the walk admits the leaf-keyed set and STAMPS
   the answer (`MethodResolution::CrossFile { widened: true }`). The stamp
   is provenance on the value, so every projection inherits it without a
   handler branch. The rule lives in the origin's scope: a pack whose
   class spellings go through a use-map is routed `NameKeyed`
   (`LanguageRegistry::pack_visibility`, read off its `names`), so its
   `ScopedLookup` carries the `UseMap` axis and `use_map_candidates`
   decides. A class target's goto-def (and so hover) lands on the
   stand-ins only after every exact lane missed, labeled `widened: X
   stands in for Y` (`widened_class_stand_ins`); references and rename
   stay exact, so a rename never rewrites a stranger.
4. **The loud half**: the `resolved-by-widening` diagnostics lane
   (`lsp::symbols::checks`, on for every language but Perl)
   fires on each class token whose identity nothing indexed declares and
   a same-leaf class answers for, and on each function or constant token
   the same way (`FileAnalysis::undeclared_references`):
   "nothing indexed declares `A\B`; resolved by its leaf to `X\B`". It
   sits on the reference that names the class — the parent clause, the
   `use` row's leaf — because that is where the fix is written. A member
   found through such a class carries the stamp, but no lane reads it at
   the member site: that would type every receiver on every publish.
5. **Spellings resolve once, in extraction.** A class declaration joins
   its home (`ExtractState::class_identity`, `scopes::home_of`) — the
   class whose own scope it is written in (below), else the section of
   the namespace lane there — so a class is filed under one key whatever
   container it is written in, and its symbol's `package` is that home. A written spelling resolves
   through the pure `UseMap::resolve` ladder
   (`model/file_analysis/use_map.rs`) over the file's `use` rows
   (`PackFacts::use_rows`) at the namespace it was written in, once every
   row and class is in: absolute spelling → itself; head segment → a
   class nested in a class whose body the site sees (below), else its alias,
   else its `use` row (an aliased row binds the alias, never its leaf),
   else the namespace in force at the spelling's site; the rest hangs off
   that.
   A row is minted as the parts the extractor read (`@import.prefix` and
   the name's qualifier as its namespace, the name's last segment as its
   leaf, `@import.alias`)
   and the ladder answers parts too (`QualifiedName`), so the only strings
   it splits are written spellings; the joined FQN is formed only where a
   string key is needed (`QualifiedName::identity`).
   **Rows are lexically scoped.** Each row carries its `reach` — the
   narrower of the scope it was written in and its namespace section
   (`namespace A;` to the next one, `namespace A { … }` its body, the
   global `namespace { … }` too) — minted by the extractor
   (`imports::bind_reach`). A map is built for a site
   (`FileAnalysis::use_map_at`) and sees only the rows that reach it,
   with the namespace in force there (`FileAnalysis::namespace_ranges`,
   `namespace_at`) as its own; so every consumer passes a site — a
   parent its clause, a class token its ref, an invocant its point — and
   two sections of one file never read each other's rows. A language
   whose imports bind from the import onward narrows the reach's start;
   the consumers only ask `UseRow::binds_at`. How a row binds is the
   language's data (`NameSpellings::imports`), read by the extractor as
   it mints the row: PHP's reach their whole section and a leading
   separator is absolute; Python's bind from the import onward and climb
   from the file's package once per leading `.` past the first. A
   language that names modules by path gets its namespace from the
   driver (`FileModule`, gathered in phase 1 from the `__init__.py` chain,
   else the workspace root): one whole-file section, so `pkg/models.py`
   files `class User` as `pkg.models.User`. Which directories hold an
   `__init__.py` is the walk's answer, not a stat per ancestor per build:
   the driver names its module marker (`FileModuleRule::marker`), the
   pack indexer records where its walk saw one (`build/walk_markers.rs`,
   a generation-stamped snapshot of the directories it walked and the
   ones it saw marked), and the gather asks that snapshot. A path no walk
   covers — a file opened before the index, a hidden or ignored
   directory, a CLI file verb — asks the disk. The analysis carries the
   module it was filed under (`PackFacts::file_module`: the one input it
   read from outside its source, per file, and compared by the warm scan,
   so neither a witness nor a convention); a warm row whose path names
   another module now re-analyzes (`LanguageDriver::path_inputs_current`).
   A marker created or deleted reaches the pack invalidator like any
   `.py` change; it notes the marker in the snapshot (bumping its
   generation) before anything re-analyzes, and re-analyzes every file
   under that directory, open documents included, whatever the marker's
   own surface verdict. Parent clauses
   resolve this way (`scopes::resolve_parents`); every other class
   spelling the extractor mints goes through the same ladder — an
   annotation type through
   `InferredType::map_class_names`, so a qualified element inside
   `array<int, \App\User>` resolves like a bare one — with template
   parameter names and the current-class tokens exempt. The query side's
   `leaf_namespace_pins` and `class_spelling_identity` call the same
   ladder, so the pins, the identities and a written receiver's class
   cannot disagree. The capability is `ClassSpelling::UseMap` in
   `LangPack::names`, baked into `PackFacts::names`; a pack without it is
   untouched.
6. **The index registers the identity AND its leaf, in different
   tables.** `collect_linkage_feed` feeds the identity into the candidate
   table and the name slot, the exact key every lookup reads. The leaf of
   each use-map class identity (`widening_leaves`, the row store's
   `name_match_key`) goes into a relation of its own, `IndexCore::leaf_defs`,
   read only through `CrossFileLookup::leaf_def_candidates` by
   `use_map_candidates` once the exact set is empty. A leaf in the
   candidate table would answer every bare-name lookup and compete for
   the name slot, so a same-leaf stranger could win where the identity is
   declared; kept apart, it never competes.
   A `TargetRef`'s `class_ns` is the identity's own namespace
   (`identity_namespace`), the origin's pin only for a bare spelling.
7. **A class token references the target iff it names its identity.** The
   matcher resolves a `PackageRef` / construction-site spelling through the
   file's use-map (`spelled_identity`: a token inside an import row names
   the row's class in full) and compares identities — `use B\Collection; new Collection()`
   reaches `B\Collection` and never the same-leaf stranger. In a
   language where calling a class constructs it — language data,
   `NameSpellings::class_call`, which Python and C++ declare `Constructs`
   — a call-shaped token names a class too when its spelled identity is a
   class declared here or in an indexed file (`class_named_by_call`):
   python's `from pkg.models import User` and `User()` are references to
   `pkg.models.User`, and a token naming no class stays a call. PHP
   declares `FunctionCall`: construction is `new Foo`, so `Foo()` is a
   call of the function `Foo` whatever class shares its name, and is
   neither a reference to the class nor a value of it. The same property
   decides whether a file's own class is a free callee whose call yields
   an instance (C++'s functional cast `Foo(x)`); the reference half reads
   it only through a use-map, so C++, whose spellings are identities, keeps
   its calls calls.

8. **Python files a function under its module too.** A call reads one
   ladder (`FreeNameLookup::Module`): what an import binds the name to, else
   the file's own module, else the bare name. `from slow import loads` names
   `slow.loads` and never `fast.loads`, for goto-def, types, references and
   rename alike. Python has one table for every name, so an import row binds
   in all of them (`UseRow::table` is `None`). A name a package's `__init__`
   imports is followed to the module that declares it (`free_name_files`), a
   function as a class is. Such a function never widens
   (`FreeNameLookup::widens`): the import states the module, so a namesake
   elsewhere is a different function, and `datetime.date(…)` is not Django's
   `date` filter. A module's variables are still filed by bare name
   (`TODO(module-values)`).
9. **`from m import *` makes every name of `m` the module's own.** The file
   records the module (`FileAnalysis::reexport_modules`, the lane Perl's
   re-exports are in), never the names, which are the other file's to say. A
   name the file's own module does not declare is asked of an import that
   binds it, then of each such module, the last import's first
   (`FileAnalysis::member_named`), for the code in the file and for whoever
   imports from it alike. `__all__` and the leading underscore are not read:
   a name they hide is one the code would fail on.
10. **A name imported on a path of a branch may be any of them.** `try: from
   fast import loads` / `except ImportError: from slow import loads`: each row
   carries the innermost path it is written on (`UseRow::arm`). On that path,
   and after an import that always runs, a call names one function. Past the
   branch the name is the module's own, and `MemberNames` says what it may be:
   every import back to the last one that has run for certain, and the
   module's own `def`. Go to definition, hover and signature help show each,
   the call is a use of each, and its type is what each gives, left open
   (`…`), also when only one of them is found. A module that imports it from
   there gets the same answer. A class imported so is still the first one.

## A name nothing declares

`FileAnalysis::undeclared_references` lists each class and function a file
names that no file declares and no same-leaf name stands in for. The
`unresolved-class` and `unresolved-function` checks say it. A missing name is
only said to be missing where it would be known if it were there:

- The language's own names are listed (`Lane::Holds`; PHP's are, Python's are
  not). A name only a newer version has is left alone: code that runs on both
  asks for the version first.
- Its namespace holds some name we know. `Pusher\Pusher` in a project
  without that package is a package that is not installed, no mistake.
- For the global namespace, every package `composer.json` requires is
  installed (`DependencyMap::sees_installed`).
- The file does not ask whether it is there. `class_exists('Lib\Dog')` is a
  reference to `Lib\Dog` with `AccessKind::Test`, so it is found and renamed
  with the others, and it speaks for the whole file: a test in a constructor
  is about the methods too.
- No name differs from it in case alone. PHP runs `new domxpath`.

It is a warning in code. It is information in a comment
(`AccessKind::Mention`), and for a global name that another namespace has too,
which may be an alias made at run time (`class_alias`, Laravel's `\DB`).
Constants are not covered: many are declared under a computed name.

**A free name is its identity too, in its own table.** A bare function
or constant spelling resolves by `UseMap::free_name_ladder(table, …)`:
its `use function` / `use const` row (`UseRow::table`), else the
language's `FreeNameLookup` order — PHP's `NamespaceThenGlobal`, the
namespace in force's name, then the global one — and a `\`-qualified
spelling names one rung. `NameTable::holds` is the one test of which
symbols a table holds (a constant carries `SymbolFlags::CONSTANT`, minted
by `@mark.constant`), so a function and a constant of one name never meet.
Each is filed for linkage under `linkage_identity` (`App\LIMIT`; a
`define('X', …)` def is marked `@def.global` and files as `X`). The
extractor pins a reference to the first rung its own file declares
(`FreeCall`); every other consumer asks `FileAnalysis::free_name_declared`
— the first rung this file or the index declares — so goto-def, hover,
references and rename read one answer: `\f()` in `namespace App` is the
global `f` and a bare `f()` there is `App\f` once anything declares it.
A name nothing declares (a runtime's `PHP_EOL`) answers nothing and is
not renameable. A constant's value is its own binding's — its declaring
symbol's place, held file-wide, never a `Variable` of its name, so `$X`
and `X` in one scope keep their own — and a read the file's own
declaration answers is an edge to that place. A read of one another file
declares carries its ladder (`WitnessPayload::FreeValue`), and the
registry walks it across files the way it walks an unresolved call's
(`free_name_cross_file`), asking the declaration it reaches what its place
holds where a call asks what its callable returns (`FreeAsk`).

**A class is a home, not a namespace.** Whose member a declaration is
and how a name written somewhere resolves are two facts, and the scope
tree carries both; the namespace lane holds real namespaces only (Perl's
packages, PHP's namespaces, a Python module).

*Ownership.* A class's `@scope` is opened by the match whose
`@context.class` names it, so the extractor knows that scope is the
class's own (`scopes::State::class_scopes`). A declaration's home is the
class whose own scope it is written in, through any plain block but
never across a callable — a method's declarations are its locals, not
the class's members — else the namespace in force (`scopes::home_of`).
The callable boundary is one primitive, `callable_reach` (the scopes out
to and including the nearest callable), which `lookup_chain`'s direct
arm reads too.
`class Outer: class Inner:` in `pkg/mod.py` files `Inner` as
`pkg.mod.Outer.Inner`, so Django's per-model `class Meta:` is one class
per model; a class declared in a method of `Outer` is filed under the
module. The class's def mints its identity once (`defs::State::
classes_by_name`); its `@context.class` and its `@parent` matches read
that, never mint it again.

*Lookup.* A bare head walks `lookup_chain` from the scope it is written
in, and each scope on it offers the classes declared directly in it
under its own package (`UseMap::scope_step`, asked through
`ScopeClasses` — the symbol table, never a second list) before the
ladder above. How far a scope's names reach is the scope's rule, and the
document states it: `@scope.direct` marks a scope whose names are in
force only for code written directly in it (Python's class scope),
minted as `Scope::direct`, so the walk drops it once it has come up out
of a callable or out of another direct scope. A method of `Outer`, and a
class nested in it, resolve a bare `Inner` in the module. A pack that
marks nothing keeps the plain chain: its class body reaches its methods,
and PHP's class scope, which declares no class, offers nothing. A
dotted spelling hangs off its head as any qualified spelling does:
`Outer.Inner`, in the file or after `from pkg.mod import Outer`, is
`pkg.mod.Outer.Inner`.

*Headers.* A def's own scope covers its header, but the header runs
where the def is written: a class's bases, a function's parameter
annotations and defaults and its `-> T`. The document marks each region
`@scope.header` (`docs/adr/capture-vocabulary.md`), minted as a scope
whose parent is the def's declaring scope, so a reference written there
carries that scope (`Ref::scope`, which the query side resolves from
through `UseMap::in_scope`), a parent edge resolves from it, and a
positional lookup in it lands there too. `class B(A):` in `Outer`'s body
names the sibling `Outer.A`, even when B declares an `A` of its own; a
method's `x: Inner = Inner()` and `-> Inner` name `Outer.Inner` while
its body reaches the module's `Inner`. The parameter names bind in the
method.

The namespace sections are the namespace lane every language shares,
`FileAnalysis::namespace_ranges` — Perl's packages are written to it by the
same section-closing rule (`OpenSections`) and read by the same lookup
(`Nested::at`). It is neither a witness nor a binding: it types and
resolves nothing, it is the region map a site's resolution reads, the way
`control_regions` is. `namespace_at` reads it for every language; the
enclosing class (`package_at`) reads it only where the language says a
namespace IS the class (`NameSpellings::enclosing_class` —
`NamespaceInForce` for Perl, `ScopeChain` for PHP and Python, whose
classes are the bodies a namespace holds).

## Residuals

- **A Python module's name is only as fresh as the watcher.** The
  snapshot learns of an `__init__.py` created or deleted through
  `didChangeWatchedFiles` (or a save); a client that sends no event for
  it leaves the modules under it filed by the old state until the next
  walk, which re-files them (the warm rows fail `path_inputs_current`).
  An open document's debounced rebuild that named its module before a
  marker flip and lands after the invalidator's refresh keeps the old
  name until its next edit.
- **A class declared in a method is filed under the module**
  (`pkg.mod.Local`), not Python's `Outer.build.<locals>.Local`.
- **A scope opened inside a header keeps the def's chain.** No Python
  construct opens one today (a lambda is no scope), but a document that
  marks one would see the def's own scope through it.
- **The namespace in force inside a class body is the module.**
  `namespace_at` reads the lane, which holds no class; the class a site's
  code belongs to is `package_at`'s answer.
- **`Outer.Inner()` is a member call.** A call through an attribute is a
  `MethodCall` on the receiver `Outer`, and a nested class is no member
  of its enclosing class there, so the call is untyped and goto-def finds
  nothing; the class reference spellings (a parent clause, an annotation)
  resolve.
- **An annotation is a class reference by its spelling alone.** Every
  name in a `type` is a `PackageRef` (`v: Outer.Inner` rewrites `Inner`
  on a rename), so a builtin (`x: int`) is a reference that lands
  nowhere.

- **The visibility pins have no site.** `UseMapPins` is per ORIGIN
  (`VisibilityAxis::for_origin` takes a file, not a position), so it
  folds every section's rows into one leaf table: a leaf two sections
  import from different namespaces conflicts and pins to nothing (the
  full table, unranked), and a file of several namespaces claims no own
  namespace. An over-approximation, never a wrong pin; a class token's
  own resolution (`spelled_identity`) is per-site and exact.
  `qualified_spellings` carries no site either, so the pins resolve it
  over the whole-file view (`UseMap { site: None }`).

- **An anonymous class's identity joins the file namespace, not the
  enclosing class** (`T\class_anonymous_7_20` inside `T\Outer::make`),
  and its symbol's `package` is that namespace. The identity is unique by
  construction (row and column), so nothing collides; it only reads
  oddly in an outline.
- **A global-namespace class never widens.** Widening reads
  a QUALIFIED identity's leaf; a bare identity (a PHP class with no
  namespace, `new \User`) is its own leaf and never widens to `X\User`.
- **The leaf relation is a second candidate table.** One `leaf_defs`
  entry per use-map class, an `Arc` clone beside its `all_defs` one, and
  nothing in the edge indexes; `docs/scaling-limits.md` §7, unmeasured on
  a large corpus.
