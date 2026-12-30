# ADR: Transitive export surface — re-export edges, walked at query time

A module's export surface can be built *from other modules' surfaces*.
Test::Most re-exports Test::More's `ok`/`is`/`isa_ok`; Moose/Exporter::Tiny
re-export via a declarative `also`. Without modelling this, every re-exported
name flags as unresolved-function and never navigates.

The shape mirrors inheritance exactly: a module carries **edges** to the
modules whose surface it folds in, and the closure is computed at **query
time** through `module_index` — never baked. This is the same OPEN-only /
enrichment asymmetry the inheritance walk avoids: depth must stay a query-time
edge property so workspace-index and dependency files (built without
enrichment) resolve identically to open files.

## Build time: mint edges (four statically-recognized forms)

`FileAnalysis.reexport_modules: Vec<String>` — the re-export edges, serde-cached
(bump `EXTRACT_VERSION`). All minting is in `builder.rs`, recognized by CST
shape (rule #10 — never a module allowlist):

1. **Static splice** — `our @EXPORT = ('own', @Test::More::EXPORT)`. Any `array`
   deref element whose varname is `Pkg::EXPORT` / `Pkg::EXPORT_OK` in an
   `@EXPORT`/`@EXPORT_OK` RHS → edge to `Pkg`. `record_static_splice_reexports`
   recurses the RHS, so the deref is caught even inside a ternary branch (as in
   real Test::Most line 41-44).

2. **Loop-push** — `for my $m (qw(A B)) { push @EXPORT, @{"${m}::EXPORT"} }`.
   Reuses the loop-list constant fold: the list resolves statically (literal
   `qw`/list, or a same-file `my @mods = (...)` chased via the constant table, `build/builder/consts.rs`)
   → edge per module. `body_has_symbolic_export_push` confirms the
   `push @EXPORT, @{"${var}::EXPORT"}` pattern by shape. Dynamic/unresolvable
   list → no edge (honest; real Test::Most line 166 uses `keys %hash` and is
   deliberately skipped — forms 1 already cover the headline case).

3. **Declarative `also`** — `Moose::Exporter->setup_import_methods(also => [...])`
   and the Exporter::Tiny equivalent. The literal module-name list under the
   `also` key → edges. In `detect_exporter_setup_call`, recognized by the key,
   not the invocant class.

4. **An `import` that exports another module's lists** — `Exporter::export
   'Socket', $caller, @_` (IO::Socket) and `Socket->export_to_level(1, @_)` in
   `sub import`. Both name the module whose lists `Exporter` reads, so
   `use IO::Socket qw(:crlf)` brings Socket's `$CRLF`. A class held in a
   variable (`$class->export_to_level`) is the module itself and adds nothing.

**Deferred:** runtime `Mod->import` / `import::into` delegation. It's
control-flow-dependent and we don't model conditionals; Test::Most stays
covered via forms 1+2 so this costs nothing for the headline case.
Regex/negation export selectors also deferred.

## What an `import` installs itself

`*{"${caller}::np"} = \&np` in `sub import` puts `np` in the export list, and the
entry is spelled as `Exporter` would spell it, by what is assigned: `= \%Config`
is `%Config`, `= *all` is `*all`. So a variable a module installs is declared in
the file that `use`s it, and goes to its definition, like one from `@EXPORT`.
The name is what follows the package a gap stands for; a glob whose package is
fixed exports nothing. One installed under a condition goes in the optional list.

## Query time: walk transitively, bounded

`FileAnalysis::export_surface_with_index(module_index)` materializes the
producer's default / optional / tag sets to include every re-exported module's
surface, BFS over `reexport_modules` cross-file. Bounded exactly like the
ancestry walk: a **seen-set** absorbs cycles (A re-exports B re-exports A) and a
**fan-out budget** (`MAX_REEXPORT_MODULES = 256`) caps pathological breadth.
When a module has no edges the result is identical to `export_surface`
(own-only, zero extra storage).

`declaration_of(index, entry, name)` walks the same edges to the sub a name
runs, in the package and the file that declare it, so goto-def, hover and
signature help land on the real def (Test::Most's `ok` → Test::More.pm), not
the re-exporter.

## The consumer evaluator is untouched

`imported_names(import, &surface)` is **unchanged**. It binds whatever the
surface reports; transitivity lives entirely in how the surface is built. The
`reexport_imported_names_evaluator_unchanged` test pins this: the same evaluator
over an own-only surface omits the re-exported name and over an index-walked
surface includes it.

## Resolution must follow the edges

Batch `--check` (`cli_full_startup`) and the live resolver thread both resolve
modules transitively: a re-exporting module enqueues its `reexport_modules` so
the producers (Test::More) get resolved even though no file `use`s them
directly. Without this the edge dangles and the surface walk finds nothing
cached.
