# perl-lsp

A Perl language server with deep semantic intelligence. Built on [tree-sitter-perl](https://github.com/tree-sitter-perl/tree-sitter-perl) and tower-lsp.

**[Try it in your browser](https://tree-sitter-perl.github.io/perl-lsp/)**: the real server, compiled to WebAssembly, on a small project with Moo, Mojolicious and DBIx::Class. Nothing to install, and what you type stays in the tab.

[![crates.io](https://img.shields.io/crates/v/perl-lsp.svg)](https://crates.io/crates/perl-lsp) [![CI](https://img.shields.io/github/actions/workflow/status/tree-sitter-perl/perl-lsp/ci.yml?branch=main)](https://github.com/tree-sitter-perl/perl-lsp/actions/workflows/ci.yml) [![VS Code](https://img.shields.io/badge/VS%20Code-Marketplace-blue)](https://marketplace.visualstudio.com/items?itemName=tree-sitter-perl.vscode-perl-lsp) [![License](https://img.shields.io/crates/l/perl-lsp.svg)](LICENSE)

![perl-lsp: cross-file type inference, completion, goto-def and rename](demo/perl-lsp.gif)

*Hover infers `$acct` is an `Account` through the imported `make_account()`; goto-def jumps into `Bank.pm`; completion lists the class's methods; renaming the accessor cascades across files. ([demo/](demo/))*

## Install

```bash
cargo install perl-lsp
```

C/C++ support is **beta** and opt-in at build time — default builds serve Perl
only, and the prebuilt binaries below are Perl-only. To get it, build with the
feature:

```bash
cargo install perl-lsp --features cpp
```

## Editor Setup

### VS Code

Install **[Perl (perl-lsp)](https://marketplace.visualstudio.com/items?itemName=tree-sitter-perl.vscode-perl-lsp)** from the Marketplace (or search `perl-lsp` in the Extensions view). The extension fetches the matching `perl-lsp` binary automatically — no separate `cargo install` needed. To point it at your own build instead, set `perl-lsp.path` in settings.

> The `cargo install` above is only needed for the other editors below, or if you prefer to manage the binary yourself.

### Neovim (0.11+)

```lua
vim.lsp.config["perl-lsp"] = {
  cmd = { "perl-lsp" },
  filetypes = { "perl" },
  root_markers = { "cpanfile", "Makefile.PL", "Build.PL", ".git" },
}
vim.lsp.enable("perl-lsp")
```

### Neovim (0.10 or earlier)

```lua
vim.api.nvim_create_autocmd("FileType", {
  pattern = "perl",
  callback = function()
    vim.lsp.start({
      name = "perl-lsp",
      cmd = { "perl-lsp" },
      root_dir = vim.fs.root(0, { "cpanfile", "Makefile.PL", "Build.PL", ".git" }),
    })
  end,
})
```

### Helix

Add to `~/.config/helix/languages.toml`:

```toml
[language-server.perl-lsp]
command = "perl-lsp"

[[language]]
name = "perl"
language-servers = ["perl-lsp"]
```

### Emacs (eglot)

```elisp
(add-to-list 'eglot-server-programs '(perl-mode . ("perl-lsp")))
```

### Claude Code

perl-lsp is published to the [Piebald LSP marketplace](https://github.com/Piebald-AI/claude-code-lsps), giving Claude Code real-time Perl intelligence (type inference, navigation, framework awareness). With `perl-lsp` on your `PATH`, add the marketplace and install the plugin:

```
/plugin marketplace add Piebald-AI/claude-code-lsps
/plugin install perl-lsp@claude-code-lsps
```

The server starts automatically when you open a Perl file. The plugin is configuration only — it speaks to the `perl-lsp` you installed above and downloads nothing on its own.

### Semantic Token Colors (Neovim)

perl-lsp emits rich semantic tokens. Add these to your config for the best experience:

```lua
vim.api.nvim_set_hl(0, "@lsp.type.macro.perl", { link = "Keyword" })      -- has, with, extends
vim.api.nvim_set_hl(0, "@lsp.type.property.perl", { link = "Identifier" }) -- hash keys
vim.api.nvim_set_hl(0, "@lsp.type.namespace.perl", { link = "Type" })     -- Foo::Bar
vim.api.nvim_set_hl(0, "@lsp.type.parameter.perl", { link = "Special" })  -- sub params
vim.api.nvim_set_hl(0, "@lsp.type.keyword.perl", { link = "Constant" })   -- $self/$class
vim.api.nvim_set_hl(0, "@lsp.mod.scalar.perl", { fg = "#61afef" })        -- $ blue
vim.api.nvim_set_hl(0, "@lsp.mod.array.perl", { fg = "#c678dd" })         -- @ purple
vim.api.nvim_set_hl(0, "@lsp.mod.hash.perl", { fg = "#e5c07b" })          -- % gold
vim.api.nvim_set_hl(0, "@lsp.mod.modification.perl", { fg = "#e06c75" })  -- writes in red
vim.api.nvim_set_hl(0, "@lsp.mod.declaration.perl", { bold = true })
vim.api.nvim_set_hl(0, "@lsp.mod.readonly.perl", { italic = true })
vim.api.nvim_set_hl(0, "@lsp.mod.defaultLibrary.perl", { italic = true }) -- imported functions
```

## Features

### Type Inference

No annotations needed. perl-lsp infers types from how your code uses values:

- `Foo->new()` → `$obj` is `ClassName(Foo)`
- `$obj->{key}` → `$obj` is HashRef
- `$x + 1` → `$x` is Numeric
- Method chains propagate: `$self->get_config()->{host}` resolves through return types
- Cross-file: return types and parameter types flow across module boundaries

[Reading and writing types](docs/TYPES.md) explains the types you see in hover and how to give perl-lsp one.

### Framework Intelligence

| Framework | What perl-lsp understands |
|-----------|--------------------------|
| **Moo/Moose** | `has` accessor synthesis with `is`/`isa` type mapping, getter/setter arity, `extends`/`with` for inheritance and roles |
| **Mojo::Base** | Accessor synthesis with default value type inference, fluent setter chaining, parent class detection |
| **DBIC** | `add_columns` column accessors, `has_many`/`belongs_to`/`has_one` relationship accessors, `load_components` mixin resolution |
| **Perl 5.38 `class`** | `field` with `:param`/`:reader`/`:writer`, `:isa(Parent)`, `:does(Role)`, implicit `$self` |

Framework DSL keywords (`has`, `with`, `extends`, `around`, etc.) are recognized and won't trigger unresolved-function diagnostics.

### Constant Folding + Dynamic Dispatch

```perl
my $method = "get_$field";
$self->$method();          # goto-def works — resolves through the constant
```

perl-lsp folds `use constant`, package-scope variables, string interpolation, and loop variables. Dynamic method calls via `$self->$var()` resolve to their targets.

### Cross-File Intelligence

- Module resolution from `@INC` + cpanfile dependencies
- **Auto-discovers `lib/` and `local/lib/perl5/`** relative to workspace root — no `PERL5LIB` needed for standard project layouts (cpm, carton, plain `lib/`)
- Inheritance chain walking (DFS, roles, mixins, `load_components`)
- Return type and parameter type propagation across files
- Cross-file rename: 289 edits across 56 files in Mojolicious in <1 second
- SQLite cache for instant repeat resolution
- Workspace indexing via Rayon: 274-file Mojolicious in 204ms

### Module Discovery

perl-lsp finds your modules automatically:

1. **`lib/`** and **`local/lib/perl5/`** in your project root (auto-discovered)
2. **`@INC`** from your Perl installation (via `perl -e 'print join "\n", @INC'`)
3. **`PERL5LIB`** if set in your environment
4. **cpanfile** dependencies pre-resolved at startup

For non-standard layouts, set `PERL5LIB` before launching your editor:

```bash
PERL5LIB=./my-libs/perl5 nvim lib/MyApp.pm
```

### C/C++ — beta (`--features cpp`)

Each perl-lsp process serves one language; C/C++ is a second server from the
same binary, started with `--lang cpp`:

```lua
vim.lsp.config["cpp-lsp"] = {
  cmd = { "perl-lsp", "--lang", "cpp" },
  filetypes = { "c", "cpp" },
  root_markers = { ".git", "compile_commands.json", "CMakeLists.txt" },
}
vim.lsp.enable("cpp-lsp")
```

It goes through the same query-driven extraction seam as Perl: goto-definition (reaching the out-of-line definition, not just
the header prototype), cross-translation-unit references, inheritance-aware
member completion, hover, outline, semantic tokens, `#include` navigation,
template instantiation typing with partial-specialization selection, a
config-variant macro model, `dynamic_cast` / `std::optional` narrowing, and a
zero-false-positive use-after-move diagnostic.

**Beta is a promise about the answers, not the scale.** Small and mid-size
projects work well; very large trees don't finish indexing yet, dominated by a
few huge vendored headers. `perl-lsp --languages` reports each language's tier
(the same seam hosts alpha-tier Python, R, and CMake packs behind their own
features). Details and the measured scaling limit: [`docs/cpp-status.md`](docs/cpp-status.md).

### LSP Capabilities

| Capability | Highlights |
|-----------|-----------|
| **Completion** | Variables, methods (type-inferred), hash keys, auto-import (functions, and the `use` line of a class), module names and versions on `use` lines, import lists in `qw()`, a pragma's own words (`use feature '…'`, `no warnings '…'`), loop labels, POD commands |
| **Go-to-definition** | Scope-aware variables, cross-file methods via inheritance, hash keys through expression chains |
| **Go to type definition** | `$obj` jumps to the definition of its inferred class; answers nothing rather than guessing when nothing infers |
| **Find references** | Scope-aware variables, cross-file functions/methods/packages |
| **Call hierarchy** | Incoming and outgoing calls, each resolved to its definition |
| **Type hierarchy** | Supertypes and subtypes, one inheritance level per request |
| **Rename** | Variables (scope-aware), functions/methods/packages (cross-file via workspace index) |
| **Hover** | Types, POD docs (tree-sitter-pod AST), signatures, class provenance |
| **Signature help** | Parameter names with inferred types, cross-file parameter types, Perl's built-ins, and calls without parentheses |
| **Semantic tokens** | 10 types (variable, parameter, `$self`, function, method, macro, property, namespace, regexp, constant), 9 modifiers |
| **Inlay hints** | Variable type annotations, sub return types |
| **Diagnostics** | Unresolved function/method hints with framework awareness (low-severity by design — dynamic Perl is common) |
| **Code actions** | Auto-import for unresolved functions |
| **Workspace symbol** | Search across all indexed project files |
| **Document symbols** | Nested outline with packages, subs, classes, fields |
| **Document links** | POD `L<>` links, URLs in comments and POD, existence-checked `require "path"` / `use lib` paths |
| **Formatting** | perltidy (full document + range) |
| **Highlights** | Read/write distinction |
| **Selection range** | Tree-sitter node hierarchy |
| **Folding** | Blocks, subs, classes, POD |

### POD Documentation

POD is rendered via tree-sitter-pod — proper AST walk, not regex. Handles nested lists, `=begin`/`=end` data regions, multi-angle-bracket formatting (`C<<<  $hash->{key}  >>>`), bold-italic nesting, `L<>` links to metacpan, and `=item`-based method documentation.

## CLI Tools

perl-lsp doubles as a command-line analysis toolkit:

```bash
# Batch diagnostics (CI-ready — resolves imports, uses SQLite cache)
perl-lsp --check [<root>] [--severity error|warning] [--format json|human]
#   Opt-in flow-narrowing lints (default off; LSP: initializationOptions.diagnostics):
#     --optional-deref               unguarded Optional<T> dereference  (optionalDeref)
#     --redundant-guard              always-true / always-false guard   (redundantGuard)
#     --misspelled-class             class test naming no class, beside a near name (misspelledClass)
#     --deref-shape                  hash deref on a guarded array/code ref (derefShape)
#     --override-breaks-parent       a child returns what its parent's own code dies on (overrideBreaksParent)
#     --argument-may-break-sub       an argument a sub dies on for some of its values (argumentMayBreakSub)
#     --unchecked-index              unguarded deref of a value an index may not reach (uncheckedIndex)
#     --unchecked-key                unguarded deref of a value a key may lack (uncheckedKey)
#     --unresolved-method-cross-file extend unresolved-method cross-file (unresolvedMethodCrossFile)
#   Opt-out of a default-on lint:
#     --disable-missing-declaration  no missing-declaration warnings    (disableMissingDeclaration)
#     --disable-sub-defined-again    no sub-defined-again warnings      (disableSubDefinedAgain)
#     --disable-argument-breaks-sub  no argument-breaks-sub warnings    (disableArgumentBreaksSub)

# Code exploration
perl-lsp --outline <root> <file>
perl-lsp --hover <root> <file> <line> <col>
perl-lsp --type-at <root> <file> <line> <col>
perl-lsp --definition <root> <file> <line> <col>
perl-lsp --references <root> <file> <line> <col>

# Refactoring
perl-lsp --rename <root> <file> <line> <col> <new_name>
#     --override-scope dispatch  only the calls that reach the method at the cursor,
#                                not its overrides  (rename.overrideScope)
perl-lsp --workspace-symbol <root> <query>
```

`--check` resolves modules from `@INC`, uses the per-project SQLite cache, and exits with code 1 if issues are found. Integrate into CI with:

```bash
perl-lsp --check . --severity warning
```

## Ignoring a warning

Name the check in a comment. The name is what the editor and `--check` print
beside the warning; the rest of the comment is yours.

```perl
# perl-lsp: ignore(unresolved-method) kids are always nodes here
push @atoms, @{ $kids[0]->query_atoms },
    @{ $kids[1]->query_atoms };

return $kids[0]->query_atoms;    # perl-lsp: ignore(unresolved-method)
```

On its own line the comment covers the next statement, however many lines it
takes; after code, the statement it follows; beside one item of a list, that
item. On a `sub`, an `if` or a loop it covers the opening part, not the lines
inside. `# perl-lsp: ignore-file(unresolved-function)` above the first
statement covers the file, and `ignore(one, two)` names two checks. PHP, Python
and C++ comments work the same way.

Your editor's quick fix "Ignore `unresolved-method` here" writes the comment for
you.

A name that is no check is a warning. An ignore with nothing left to hide is a
hint, which `--check` does not report by default.

## Server Options

Editor-agnostic settings, passed to the server via LSP `initializationOptions`
(every editor has its own syntax for this — see the per-editor setup above).

| Option | Default | Description |
|--------|---------|-------------|
| `rename.overrideScope` | `"hierarchy"` | How a method that participates in an inheritance hierarchy is scoped for rename (and the references that share its resolution). `"hierarchy"` is the standard IDE refactor: rename the whole override family — the base declaration, every override, and all call sites that dispatch into it. `"dispatch"` is the precise mode: rename only the cursor's own definition plus the call sites that dispatch to *that* definition (including `SUPER::` calls that target it), leaving sibling overrides untouched. Scope is gathered over proven `@ISA`/`use parent`/role edges, never name matches. |
| `diagnostics.unresolvedDispatch` | `false` | Enables the `unresolved-dispatch` diagnostic — flags string-dispatched calls (Mojo events, etc.) whose handler can't be resolved. A QA / plugin-author channel. |
| `diagnostics.optionalDeref` | `false` | `optional-deref` (D2) — a method/key/index deref on a receiver that's `Optional<T>` at an unguarded point (the strictNullChecks analog). Comes with a guard-insertion quick-fix. "May be undef", so opt-in. |
| `diagnostics.redundantGuard` | `false` | `redundant-guard` / `contradictory-guard` (D3/D4) — a `defined`/`isa` guard whose outcome is constant given the subject's already-known type. Needs confident prior types + MRO relatedness, so it earns trust before default-on. |
| `diagnostics.misspelledClass` | `false` | `misspelled-class` — a class test (`$x->isa('PPI::Token::Subscript')`, `ref $x eq '...'`, `$x isa ...`) naming a class nothing declares while one with nearly its name exists (`PPI::Structure::Subscript`): the test can only fail. The object's type is not needed. |
| `diagnostics.derefShape` | `false` | `deref-shape-mismatch` (D6) — a deref whose form demands one container rep while a `ref … eq` guard proved another (`$x->{k}` on an array/code ref, etc.) — a guaranteed runtime die. So does a method called on a plain reference or number (`my $r = [1, 2]; $r->title`). |
| `diagnostics.overrideBreaksParent` | `false` | `override-breaks-parent` — (Perl) a method returns something its parent class's own code dies on (`$self->render->{html}` in the parent, `return []` in the child). Shown on the child's `return` |
| `diagnostics.argumentMayBreakSub` | `false` | `argument-may-break-sub` — (Perl) the sub's body dies on some of the values an argument may be: `save($r, "by " . $who)` where `save` uses it as a hash, and `$who` may be an object whose class overloads `.`. Where it dies on every value, `argument-breaks-sub` says so without this. |
| `diagnostics.uncheckedIndex` | `false` | `unchecked-index` — a deref of a value read at an index the list may not reach (`Hopefully<T>`: past a list's known prefix), with no `defined` guard. The guard-insertion quick-fix applies. Hover prints `Hopefully<T>` whether or not this is on. |
| `diagnostics.uncheckedKey` | `false` | `unchecked-key` — a deref of a value read at a key the hash may lack (through a map's rest, or a key only some paths write), with no `defined` guard. Same quick-fix. |
| `diagnostics.unresolvedMethodCrossFile` | `false` | Extends `unresolved-method` (D8) past locally-defined classes to any cross-file-resolvable class with a complete ancestor chain. Cross-file classes carry codegen/XS methods the static walker can't see, so it's opt-in. |
| `diagnostics.disableMissingDeclaration` | `false` | Turns off `missing-declaration`, the default-on warning on each use of a variable nothing declares where `strict 'vars'` is in force (`use strict`, `use v5.12`+, or a module that turns strict on, until a `no strict` block). `$a`/`$b`, special variables, qualified names and imported variables never fire. |
| `diagnostics.disableSubDefinedAgain` | `false` | Turns off `sub-defined-again`, the default-on warning on a named sub that never runs because the same package defines it again further down the file. Perl keeps the last definition even when each sits in its own branch of an `if`. A later definition under `no warnings` or `no warnings 'redefine'` never fires, and neither do generated methods. |
| `diagnostics.disableArgumentBreaksSub` | `false` | Turns off `argument-breaks-sub`, the default-on warning (Perl and PHP) on an argument the sub's body dies on every time (`show('ann')` where `show` does `$h->{name}`), also when the sub hands it on to another one. It is a hint that names the file where that sub may not be loaded (`do "./$site-hooks.pl"`). In PHP, on an argument that can't be of the type the parameter declares (`names('ann')` where `names` takes an `array`). |

The provably-`undef` deref lint (D1) is always on — it's a definite bug, not a
lint that needs trust. All the toggles above default off (the `disable…` ones are opt-outs); flip them per project
as each earns its keep. (CLI batch mode mirrors them as `--optional-deref` etc.,
see `--help`.)

Example (Neovim `lspconfig`):

```lua
require('lspconfig').perl_lsp.setup({
  init_options = {
    rename = { overrideScope = 'dispatch' },
    diagnostics = { optionalDeref = true, derefShape = true },
  },
})
```

## Plugins

Framework intelligence (Mojolicious, Minion, …) ships as bundled
[Rhai](https://rhai.rs) plugins. You can add your own: drop any
`*.rhai` file into your project's `.perl-lsp/` directory — auto-discovered
at the workspace root, no configuration needed — and restart the server.
For a personal collection you want loaded across every project, point
`$PERL_LSP_PLUGIN_DIR` at it instead; both directories are searched.
Plugin sources are fingerprinted, so editing one invalidates the
cross-file cache automatically.

### Generating a plugin for an `Import::Base` kit

Most Perl shops centralize their import boilerplate behind a kit
(`use Co::Base -Class;`). `perl-gen/` is a Perl script that reads such
a kit's `@IMPORT_MODULES` / `%IMPORT_BUNDLES` tables and emits a
ready-to-commit `.rhai` plugin so the LSP understands what the kit
imports:

```bash
perl-gen/bin/perl-lsp-gen-importbase Co::Base::Local \
  --lib /path/to/project/lib \
  --alias Co::Base \
  --out "$PERL_LSP_PLUGIN_DIR/co-base.rhai"
```

See `perl-gen/README.md` for full usage and
`docs/adr/importbase-plugin-gen.md` for the design rationale.

## Building from Source

```bash
git clone https://github.com/tree-sitter-perl/perl-lsp
cd perl-lsp
cargo build --release                  # Perl only (the default)
cargo build --release --features cpp   # + C/C++ (beta)
```

## Testing

```bash
cargo nextest run --features cpp              # unit tests, each under a budget (cargo test refuses)
cargo build --release --features cpp
./e2e/run.sh                                  # 11 nvim-driven Perl suites (121 tests)
./e2e/run-cpp.sh                              # 8 pack-language suites (24 tests)
perl gold-corpus/run.pl                       # 520-row gold regression corpus
```

Build with `--features cpp` throughout: a plain build serves Perl only, so the
pack half goes unchecked while the run still reports green — and gold reports
its C/C++ rows as lang-*skips* rather than failures. Check `lang-skip 0` in the
gold summary. The gold harness also needs its pinned CPAN substrate
(`gold-corpus/README.md`).

The e2e harness needs **nvim 0.10+** (it calls `vim.lsp.get_clients`); CI pins
v0.11.0. Distro packages are often older — Ubuntu 24.04 ships 0.9.5, which fails
at harness startup rather than as a test failure. Prefer the release tarball:

```bash
curl -sSL -o nvim.tar.gz \
  https://github.com/neovim/neovim/releases/download/v0.11.0/nvim-linux-x86_64.tar.gz
tar xzf nvim.tar.gz && export PATH="$PWD/nvim-linux-x86_64/bin:$PATH"
```

## License

[MIT](LICENSE)
