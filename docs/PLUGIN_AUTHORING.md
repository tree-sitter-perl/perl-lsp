# Authoring perl-lsp plugins

> Audience: someone who wants their custom Perl framework to get the same
> editor intelligence the LSP gives Mojolicious, Moo, or DBIC — without
> learning Rust or rebuilding the binary.

## What a plugin is

A plugin is a single `.rhai` file. The LSP loads it at startup, and at
parse time it gets called with a context describing each Perl function
call, method call, or `use` statement. The plugin returns a list of
**emissions** (symbols, refs, hash-key defs, …) that flow through the
exact same pipeline as the LSP's native analysis. Completion, goto-def,
hover, rename, and inheritance walks all compose over plugin emissions
for free.

Plugins are pure functions: they observe context, they don't mutate
builder state. That's how they stay testable as ordinary Rhai functions
and how a broken plugin fails its own emissions without breaking the
host.

For the design rationale (why Rhai, namespace tagging, query vs. emit
hooks), read [`adr/plugin-system.md`](adr/plugin-system.md).
This doc is the **author's** view: write, validate, snapshot, ship.

## Your first plugin in 30 lines

`my-helpers.rhai`:

```rhai
// Required: identifier the LSP stamps on every emission this plugin produces.
fn id() { "my-helpers" }

// The plugin API this file is written for (see "API versions").
fn api() { 2 }

// Required: the language of the code this plugin is about. Its hooks run
// only when perl-lsp serves that language.
fn language() { "perl" }

// Required: when does this plugin fire?
//   - UsesModule(M) — current package has `use M`
//   - ClassIsa(C)   — current package inherits class C
//   - ClassUnder(N) — current package inherits N or a class named N::…
//   - Flavor(F)     — a module it uses makes it a "Moo" or "Moose" package
//   - Always        — every package; filter inside on_match
fn triggers() {
    [ #{ UsesModule: "MyApp::Helpers" } ]
}

// Declare the shapes you care about as tree-sitter queries. Core
// compiles them once, runs one pass per file, gates each match by your
// triggers at the match site, computes the projections you declared,
// and calls `on_match`. The query is the filter (the `#eq?` on the verb
// replaces a hand-written name check); `projections` is the view you
// want per capture; `on_match` is the brain.
fn patterns() {
    [
        #{
            name: "register_widget",
            query: `
(function_call_expression
  function: (_) @fname
  arguments: (_) @args
  (#eq? @fname "register_widget")) @call
`,
            // The call's arguments by place: the first is @name. A pattern
            // never matches inside `arguments:` — whether the call wrote one
            // argument or a list, `=>` or `,`, or a paren around a value is
            // core's to read, and a pattern that tries fails to load.
            // `from_end` counts from the last argument instead.
            bind_args: #{ of: "args", names: #{ name: #{ from_start: 0 } } },
            // Ask core for the strings @name may be, constants folded.
            projections: #{ name: ["strs"] },
            // Self-verification — `--plugin-check` parses these against
            // the real grammar and asserts the match counts. Without
            // expects, a wrong query silently matches nothing.
            expect: [
                #{ src: "register_widget('gadget');", matches: 1, captures: #{ name: "'gadget'" } },
                #{ src: "register_other('gadget');", matches: 0 },
            ],
        }
    ]
}

// Called once per (pattern, match), with only the projections you
// declared. Returns an array of emissions — `[]` means "nothing here".
fn on_match(pattern, m) {
    if pattern != "register_widget" { return []; }
    // Synthesize a method on the current package for each name the first
    // arg may be: one for `'gadget'` or `"${type}_gadget"`, several in a loop
    // over a list, none for a name core can't read. After this,
    // `$obj->name(...)` completes, hovers, and gotos-def back to the match's
    // span.
    let out = [];
    for name in m.captures.name.strs {
        out += #{
            Method: #{
                name: name,
                span: m.span,
                selection_span: m.captures.name.span,
                params: [],
                is_method: true,
                return_type: (),
                doc: (),
                owner: (),
                display: (),
                hide_in_outline: false,
                opaque_return: false,
                outline_label: (),
                verb: (),
            }
        };
    }
    out
}
```

Drop it in your plugin directory (see below), restart the LSP — done.

## Distribution & discovery

The LSP loads plugins from three sources:

1. **Bundled plugins** — `frameworks/*.rhai` in this repo, compiled into
   the binary. Use these as worked examples.
2. **User plugins** — every `.rhai` file in the directory pointed to by
   `$PERL_LSP_PLUGIN_DIR`.
3. **Repo-local plugins** — every `.rhai` file in `<workspace-root>/.perl-lsp/`,
   for a project that wants to ship plugins for its own kits without
   global config. Loaded alongside `$PERL_LSP_PLUGIN_DIR`, not instead
   of it.

```bash
export PERL_LSP_PLUGIN_DIR=~/.config/perl-lsp/plugins
mkdir -p "$PERL_LSP_PLUGIN_DIR"
cp my-helpers.rhai "$PERL_LSP_PLUGIN_DIR"/
```

The plugin directory is scanned **once** on the first build of the
process. In LSP mode that's effectively startup; in CLI mode it's the
first file processed. **Adding or modifying a plugin requires the LSP
to be restarted.** Use `--plugin-run` (below) to iterate without that
loop.

Plugins are loose `.rhai` scripts — no manifest and no per-plugin
enable/disable. If you publish a plugin, ship the single file plus a
README; users drop it into their plugin dir.

### API versions

`fn api()` names the plugin API a file is written for. perl-lsp
refuses a plugin whose version differs from its own, and says so: the
editor shows a warning listing each plugin that didn't load and why,
and `--plugin-check` prints the same reason. A plugin with no `api()`
is read as version 1, which this perl-lsp no longer speaks.

The version moves when a hook context, an emission or a manifest entry
changes in a way that would make an old plugin quietly wrong rather
than fail — comparing a map to a string in Rhai is `false`, not an
error, so a field that changes shape breaks nothing loudly on its own.

| Version | What changed |
|---|---|
| 1 | The first versioned API: everything this guide describes. |
| 2 | How to move a plugin: [Plugin API 2 guide](PLUGIN_API_2.md). Every change: [below](#everything-that-changed-in-version-2). |

#### Everything that changed in version 2

- A `Method` or `Handler` names the callback it runs by the callback's span,
  `callable: cb.span`: a method then returns what calling it returns, and an
  anonymous callback's keys are its named inputs. `returns_value: <span>` is
  for a method that returns the value written at a span. These replace
  `return_via_call` and the `callable_edge` projection; `args[N].is_callable`
  says whether an argument is a callable as written (`sub {…}`, `\&name`, or a
  scalar holding one), and replaces `args[N].callable_return_edge`.
- `ClassIsa` asks whether the package inherits that one class. It used to
  match a name prefix too; `ClassUnder` is the trigger for that
  (`#{ ClassUnder: "DBIx::Class" }` fires on a `DBIx::Class::Core` subclass).
- `dispatch_verbs()`, `load_verbs()` and `column_keyed_verbs()` name their
  argument with the slot `input_keys()` and `callback_contracts()` use:
  `#{ slot: #{ target: #{ Method: #{ class: "Minion", name: "enqueue" } }, place: #{ from_start: 0 } }, owner: #{ Class: "Minion" } }`
  for a dispatch verb, a `slot` and a `namespace` for a load verb, and a list
  of slots for the column-keyed ones, which used to be bare names and now hold
  on a receiver of the slot's class only.
- An argument's position is a place everywhere, counted over the values a call
  passes: `bind_args` names map to places
  (`#{ event: #{ from_start: 0 }, callback: #{ from_end: 0 } }`), and
  `param_types()`'s `param` is `#{ from_start: N }`. An argument after an
  array of unknown length has no place from the start, and is left unbound.
- `HashKeyAccess` takes no `var_text`: the access names its `owner`, and the
  text of a receiver said nothing more.
- A manifest entry core cannot read refuses the plugin and says which entry
  (it used to be left out with a log line). So is a plugin that still defines
  a function the API no longer has, such as `fluent_verbs()`: the refusal says
  what to write instead. That covers a key core does not know: "unknown key
  projction". In what a hook returns, such a key drops that one action, with
  an error in the log. So is a name or place that could never hold anything: a
  `receiver`, a `bind_args.of` or a projected capture the query does not make,
  a place written `any: false`, `names_after` on a `Method`, and a hook that
  never runs for the plugin's language.
- The words a pattern's `projections` may name and a `Diagnostic`'s `severity`
  are fixed: a misspelt projection refuses the plugin, a misspelt severity
  drops that diagnostic with an error in the log, and `"hint"` is now a
  severity you write.
- New manifest `checks()` (`[ #{ name: "todo-left" } ]`): the names a plugin's
  diagnostics report. A `Diagnostic` whose `code` is not in it is dropped with
  an error in the log. A name perl-lsp or another plugin uses too is allowed:
  an ignore of it covers both, and `--plugin-check` warns about it.
- `fn language()` is required: a plugin names the language it is for
  (`"perl"`), is left out when perl-lsp serves another one, and is refused
  when it names none or one this build does not serve. A pattern's own
  `language` key is gone; `attribute_macros()` is for plugins of the other
  languages, every other hook for Perl ones.
- Patterns all run with the walk: the `phase` key, the fold phase and its
  `brand` / `topic_base` projections are gone: marks are read off values at
  query time.
- `SetRouteBase` names the base VALUE (`at`, `on_class`); a `MethodCallRef`
  names its `receiver` as one of `Class`, `At`, `Bridged` or `Mark` (the
  `invocant` text, `invocant_span` and `bridged` are gone); a `Mark` receiver
  and a `Handler`'s `qualifier` are read off a value's marks at query time; a
  `DispatchCall` may carry a `qualifier`.
- A pattern never matches inside a call's `arguments:`; it captures them whole
  (`arguments: (_) @args`) and names them by place with
  `bind_args: #{ of: "args", names: #{ name: #{ from_start: 0 } } }`. Core
  reads how the call wrote them (one argument or a list, `=>` or `,`, a
  redundant paren). New projections `elements` (a `{…}`/`[…]` literal's
  elements) and `call_args` (a call's arguments).
- `DispatchCall` takes no `var_text`: a dispatch on a function call has no
  receiver to name.
- New manifest `input_keys()`
  (`[#{ slot: #{ target, place }, keys: [#{ name, doc }] }]`): the keys a
  method reads from the hash in a slot, installed with their docs in the file
  that declares the method. A slot's `place` is `#{ from_start: N }`,
  `#{ from_end: N }` or `#{ any: true }`, counted over the call's values with
  the receiver left out; `#{ names_after: N }` on a `Sub` target names a
  keyword the package's `import` installs with no sub any source declares
  (Moo's `has`): it takes names from its Nth value, its keys sit on the
  package's line, and a call of the keyword in a package whose `use` granted
  it binds to that package.
- New manifest `callback_contracts()`
  (`[#{ slot: #{ target, place }, passes: [<Perl or ()>, ...], when: () | #{ place, "is": "<literal>" } }]`):
  what the callee passes, by parameter position, to whatever callable reaches
  the slot (`sub {…}`, `\&name`, a variable holding one), read at query time;
  a `Method` target is the slot for every class that inherits it, a `Sub`
  target for a call the file binds to that package (write `"package"` and
  `"is"` quoted: they are Rhai keywords). A contract's
  `runs: "once" | "maybe" | "many"` says the callee runs a `sub {…}` written
  in the slot before it returns (once, at most once, any number of times), so
  what its body writes holds past the call and a `return` in it comes out
  there; left out, the callable runs at some later call. `catches: true` says
  a death in that body ends there and the call goes on, as an `eval` block's
  does. Neither applies to a callable held by a name.
- New manifest `class_names()` (`[#{ at: <place>, inherits: <how> }]`):
  where a framework takes the name of a class. Each word written there is a
  reference to that class, so it is found, renamed and jumped from as the one
  in `use parent` is, and the cursor there completes to classes. A place is an
  import list, `#{ import_list: #{ "module": "Mojo::Base" } }`, or an argument
  of a call, `#{ "call": #{ target, place } }`, a slot as above (`call` and
  `module` are Rhai keywords, so both are quoted). A word of an
  import list that starts with `-` is a flag; `loads_nothing: "-norequire"`
  names the first word after which the module loads no file, and completion
  then offers the file's own packages. `inherits` says what the class
  becomes to the package the words are written in, and has no default: `"no"`
  names it and nothing more, `"adds"` makes it one more parent, `"replaces"`
  makes the classes named the parents in place of those the package had, as
  Moo's `extends` does, and `"composes"` puts a role into the package, which a
  later `"replaces"` leaves there. A `Method`
  row takes only `"no"`: whose method a call runs is known once every file is
  read, and a package's parents before that. A `Sub` row for `"Moo"` or `"Moose"` holds of every
  module `framework_mode_makers()` gives that flavor.
- The actions `VarType` and `NamedSubParamType` are gone: a callback's
  parameter types are a contract. `param_types()` counts `param` as `passes`
  does, the first value the sub receives first.
- A handler owner can be `#{ Receiver: #{ at: <recv span> } }`: the class of
  the call's receiver, read where the file is read with the index in hand, so
  a plugin never guesses an owner from the enclosing package.
- Core types no value while a file is read: the `ty` projection and
  `args[N].inferred_type` are gone, and a receiver's class is a gate
  (`#receiver-isa?`) settled at query time. `sub_params` is set only for a
  callable as written, in the slot or in the write a scalar's constant fold
  reaches (`my $h = sub {…}; get '/x' => $h`).
- `classified_pairs` no longer carries `value_return_edge`. A constraint
  constructor's nested param is folded from its spelling: `Maybe[$T]` is a
  constraint with no inner.
- The manifests `fluent_verbs()` and `list_fluent_verbs()` are gone: an
  `overrides()` entry on a `Method` target says what the method returns,
  `wantarray` telling the caller's context.
- A type a plugin states is Perl, written as the body of a sub that returns
  it: `return_type` of a `Method` or `Symbol`, `returns` of an `overrides()`
  entry, each of a contract's `passes`, and `type` of a `param_types()` entry
  (which was `type_class`). `"Minion::Job->new"` is an instance, `"'red'"`
  that very string, `"\"$_[0]\""` some string, `"0"` a number,
  `"\\%Some::name"` any hash, `"$_[0]"` the object the method is called on,
  `"$_[0]->logger->debug"` what that call returns, `"wantarray ? @x : $_[0]"`
  one answer for each context. A text that isn't a whole sub body refuses the
  plugin. `return_via_edge` is gone: the method it named is a call in that
  Perl.
- Whatever names an owner says which kind: `#{ Class: "Minion" }`, or
  `#{ Rail: "mojo-app" }` for a rail, a place that is no class. That is
  `owner` on a `Method` (which was `on_class`), a dispatch verb and the cursor
  answers `ShowHandler` and `dispatch_targets_for` (which were plain strings,
  `owner_class` in the last two), and `Rail` beside `Class` in `bridges` and
  in a `MethodCallRef`'s `receiver`.
- New manifest `rails()`
  (`[#{ name: "mojo-app", reached_from: ["Mojolicious::Controller", "Mojolicious"] }]`):
  the classes, and their subclasses, that look on the rail after their own
  ancestors. Rail names are shared by every plugin; one no class reaches
  refuses the plugin. It replaces `app_surface_consumers()`, and the class
  `Mojolicious::_AppSurface` is gone.
- `on_use` is handed the list of the `use` as `args`, the way a pattern's
  `args` projection hands a call's: `imports`, `raw_args` and `import_words`
  are gone, and `words(ctx.args)` gives the texts they gave. A word of a `qw`
  is an entry with its own span, and a sub or a hash in the list is the entry
  a call would have. `SyntheticUse` takes `args` alone. `use Foo ();` runs no
  `import`, so `on_use` is not called for it.
- `prototypes()` is gone: `stubs()` says what a module's source leaves out in
  Perl, ``[`package List::Util; sub first(&@);`]``. A stub holds
  `package NAME;` and `sub NAME(PROTOTYPE);`; anything else refuses the
  plugin.
- The action `FrameworkImport` is gone: a keyword a `use` installs is an
  `Import` symbol with `keyword: true` on a row for the `use`d module, emitted
  from `on_use`.
- New action `CleanImports`
  (`#{ reach: "all" | "above", names: #{ AllBut: [...] } | #{ Only: [...] }, span }`):
  the `use` removes names the package imported, so no method call finds them
  (`namespace::autoclean`, `namespace::clean`).
- New action `WrapMethod` (`#{ name, span, callable, around }`): a callable
  that runs in a method's place, or beside it. Added in 0.11.1: 0.11.0 drops
  the emission with a logged error and keeps the plugin's others.
- New trigger `Flavor` (`#{ Flavor: "Moo" }`), for the packages a
  `framework_mode_makers()` entry of any plugin makes. Added in 0.11.1: 0.11.0
  refuses a plugin that uses it.
- A string handed to a plugin is one core knows whole: escapes read, constants
  folded (`my $type = 'user'; … "copy_$type"` is `copy_user`). `strs` (a
  capture's, or `args[N].string_values`) has every string the value may be,
  and `str` / `args[N].string_value` is set only where there is one. Where any
  part is unknown both are empty; the source as written is in `text` only.
  `content_span` is unset for a string that interpolates.
- A load verb whose call passes a config says where it goes,
  `config_to: #{ target: #{ Method: #{ class: "Mojolicious::Plugin", name: "register" } }, place: #{ from_start: 1 } }`,
  and a `PluginLoad` says the same beside the value's span
  (`config: #{ at: <span>, to: <slot> }`, for a slot some load verb names):
  the parameter there has the type of what every load passes. This replaces
  `param_types()`'s `from_loader_config` and `PluginLoad`'s `config_span`.
- A type is closed: a script holds one, nests it with the `type_*` helpers and
  hands it back, and reading into it (`t.ClassName`) is an error.
- The call a cursor answer is asked about says `receiver_isa`, every class its
  receiver may be with every class each inherits
  (`"Minion" in call.receiver_isa`), in place of `receiver_type`.
- The `isa` projection is gone: core types an accessor by its `isa` itself.
- An `overrides()` entry has no `return_type`; `returns` says it in Perl.
- New manifest `containers()`
  (`[#{ class: "DBIx::Class::ResultSet", holds: "row" }]`): a class that is
  there for what it holds in the slot `holds`. It is shown with it
  (`ResultSet<Artist>`), and the keys its `column_keyed_verbs()` take are the
  held object's.
- New manifest `path_functions()`
  (`[#{ "module": "File::Spec", name: "catfile", gives: "Joined" }]`): a
  function or class method that makes a path of its arguments (`"Joined"`), or
  gives its first one from the root (`"Absolute"`), so a file it names is
  found. Added in 0.11.3: 0.11.2 loads the plugin and ignores the entry.
- A pattern may carry `triggers` of its own, which replace the plugin's for
  it, and a match says where its package is named, `m.package_span`.

### Cache invalidation

The LSP keeps a per-workspace SQLite cache of analyzed dependency
modules at `$XDG_CACHE_HOME/perl-lsp/<hash>/modules.db` (defaults to
`~/.cache/perl-lsp/...`). Cached `FileAnalysis` blobs include
plugin-emitted symbols, so the LSP fingerprints the plugin set on
every startup and clears the cache when the fingerprint changes:

- **Bundled plugin edit** (you rebuilt the binary after touching a
  `frameworks/*.rhai`) → source hash changes → cache clears.
- **User plugin edit / add / remove / rename** in
  `$PERL_LSP_PLUGIN_DIR` or `<workspace-root>/.perl-lsp/` → cache
  clears.

This is what makes plugin QA actually work: edit your plugin, restart
the LSP, and the next build re-runs your plugin against every
workspace + dependency module instead of serving the previous build's
analysis. You'll see one slow startup (full re-resolution), then the
cache rewarms under the new fingerprint.

If you suspect cached state is interfering during deeper debugging:
delete the cache dir manually (`rm -rf ~/.cache/perl-lsp`) — the
fingerprint guard is meant to be invisible, not a thing you opt into.

## The reserved-keyword footgun

Rhai treats some words as reserved. If you write `ctx.call` (the
innermost call frame inside a query hook context), Rhai parses it as
`ctx.call(...)` — a method call — and fails at runtime, **silently**
on the LSP side. The fix is bracket-access:

```rhai
// WRONG — Rhai parse error / silent runtime fail
let frame = ctx.call;

// RIGHT
let frame = ctx["call"];
```

`call` is the only context field today that hits this. If you add new
fields whose names collide with `package`, `fn`, `let`, `if`, `for`,
`while`, `return`, `try`, `throw`, `import`, `export`, `as`, `in`,
`is`, `this`, `const`, `private`, `public`, `loop`, `break`,
`continue`, or `switch` — same workaround.

`perl-lsp --plugin-check` warns on `ctx.call` specifically. Anything
Rhai itself can flag at compile time (typos, syntax) is reported by
the compile step.

## Trigger model

Triggers are filters: the LSP only invokes your hooks for packages
that match. Five shapes:

| Trigger | Fires when… |
|---|---|
| `#{ UsesModule: "M" }` | the current package has `use M` |
| `#{ ClassIsa: "C" }` | the current package inherits the class `C`, directly or through others |
| `#{ ClassUnder: "N" }` | a class it inherits is `N` or is named `N::…`: a framework's shipped bases count even where the framework is not installed |
| `#{ Flavor: "Moo" }` | a module it uses gives it that flavor (`"Moo"` or `"Moose"`), whichever plugin's `framework_mode_makers()` declared the module |
| `#{ Always: () }` | every package; gate inside the hook |

`on_use` is the exception — it runs for **every** package regardless of
triggers, because the `UsesModule(X)` filter is false until `use X` has
been processed. Filter on `ctx.module_name` inside the hook.

## Hooks

### Emit hooks (parse time)

Both return `Vec<EmitAction>` — see `frameworks/*.rhai` for real-world
shapes, and `src/plugin/mod.rs::EmitAction` for the full enum.

| Hook | Fires on |
|---|---|
| `patterns()` + `on_match(pattern, m)` | any shape you declare as a tree-sitter query — call verbs (`bar(...)`, `$x->bar(...)`), declarations, hash literals, chained receivers. The query is the filter; `on_match` returns the emissions. See `docs/adr/plugin-system.md`. |
| `on_use(ctx)` | `use Foo qw(...)`: `ctx.module_name`, and `ctx.args`, the list as a call's arguments are given, with an entry for each word of a `qw` |

`patterns()` replaces the old per-call `on_function_call` / `on_method_call`
hooks: instead of core pre-capturing a `CallContext` for every call and
your hook string-comparing the verb, you declare the call shape as a
query with `#eq?`/`#any-of?` on the verb and the arg positions as
captures. Core computes only the projections you name, only for actual
matches. `on_use` stays a hook because kit expansion must precede the
walk's framework-gated native behavior.

The most common emissions:

- **`Method`** — synthesizes a method symbol on the current package
  (or on its `owner`: `#{ Class: "Foo::Bar" }`, a full name, or
  `#{ Rail: "mojo-app" }`, a place `rails()` declares and several classes
  look in). After emission,
  `$obj->name` completes and goto-defs to your span.
- **`Handler`** — a string-dispatched callable (event names, route
  names, task names). `dispatchers` lists the method names that
  route to it (`["emit", "subscribe"]` for events). `params`
  carries the handler's signature for sig help.

  Both take `verb`: the call that registered the symbol, as the user
  wrote it (`m.captures.verb.text`). The outline shows `verb name`
  (`helper current_user`, `on ready`, `get /login`) with the params in
  `detail`; leave it `()` and the outline shows the bare name.
  `outline_label` replaces the name part only.
- **`HashKeyDef`** — synthesizes a hash-key definition. Use for
  named option keys (`enqueue` options, `connect` config keys).
- **`MethodCallRef`** — emit a method-call ref at an arbitrary span,
  letting goto-def/rename treat string DSL like
  `->to('Users#list')` as if the user had typed `Users->list()`.
  `receiver` is one of `#{ Class: "Users" }` (that class),
  `#{ At: span }` (whatever the expression at `span` would be as a
  method call's receiver: an object's class, or the class `Worker`
  names), `#{ Bridged: #{ token, match_mode } }` (a key you made from the
  framework's own spelling: `"tail"` matches any class ending in it,
  `"exact"` the whole name) or `#{ Mark: #{ at, key, match_mode } }`
  (such a key, read off your mark on the value at `at`).
- **`PackageParent`** — register an inheritance edge.
- **`Import`** — `#{ module_name, imported_symbols, span }`: names a
  `use` brings in, as if written in its list (`ctx.span` for the
  statement's). Each symbol is `#{ local_name }`, with `remote_name`
  when the name it is declared under differs (Mojolicious::Lite's `del`
  is Route's `delete`). A keyword the `use` installs with no producer
  sub behind it (Dancer2's `get`, `use Moose`'s `has`) is a symbol with
  `keyword: true` on a row for the `use`d module: it binds, completes
  and never reads as an unresolved function, and where its names begin
  is `input_keys()`'s `names_after`. Emit it from `on_use`, so the
  module is the one the `use` names.
- **`PackageVariable`** — declare a package global of the current
  package at a span, as `our` would (`frameworks/vars.rhai`). Anchor it
  on the word that names it: each entry of `ctx.args` has a `span`, and
  a `content_span` inside its quotes.
- **`MayLoad`** — `#{ path, span }`: the files a run may load at `span`,
  where only the framework knows which: Webmin's `do "$m.pl"` runs
  `./mod_*.pl`. `path` starts from the folder of the file it is written in
  and is looked for nowhere else; `*` is any part of one name. The files found join the
  program as a `do` would bring them, so each sees the subs of the others,
  and what they declare is only maybe there: no warning rests on it. Emit
  one per pattern.
- **`UnplacedSub`** — `#{ name, span }`: the code at `span` puts a sub
  `name` into a package it computes (`install_sub({ into => $class, … })`,
  `frameworks/sub-install.rhai`). It may be the version a class below one
  this file names runs, so a method call of `name` on what may be of such a
  class also gives an unknown value. Where the package is named, emit a `Method`
  with that `owner`.
- **`RequireDeclaration`** — `#{ required, span }`: from the end of
  `span` to the end of its enclosing block, undeclared variables are
  (or, with `required: false`, are no longer) an error — what
  `strict 'vars'` does (`frameworks/strict.rhai`). `ctx.negated` is true
  on `no Module LIST`, so a plugin can tell `no strict` from `use strict`.
- **`Hint`** — `#{ hint, on, span }`: the same lexical switch for any
  pragma bit. `hint` is `"RequireDeclaration"`, `"RedefinesSubs"` (a second
  definition of a sub is meant, `frameworks/warnings.rhai`),
  `"MethodsOnPlainValues"` (a method called on a value that is no object
  runs instead of dying, `frameworks/autobox.rhai`), `"VivifyStrict"`, or
  `#{ NoVivify: "Fetch" | "Store" | "Exists" | "Delete" }` — the
  `autovivification` categories (`frameworks/autovivification.rhai`).
- **`Diagnostic`** — `#{ message, span, severity, code }`: a warning of
  your own, from how the code is written; one that turns on a value is an
  `on_check` (below). `code` is a name your `checks()` lists
  (`fn checks() { [ #{ name: "todo-left" } ] }`); it is what a person
  writes to silence it, `# perl-lsp: ignore(todo-left)`. `frameworks/data-printer.rhai`
  is a worked example.
- **`CleanImports`** — `#{ reach, names, span }`: names the current
  package imported are gone from it once the file is compiled, so a plain
  call still runs them and a method call does not find them
  (`frameworks/namespace-clean.rhai`). `reach` is `"all"` for every import
  of the package, or `"above"` for the ones written above `span`. `names`
  is `#{ AllBut: ["import"] }` for every name but those, or
  `#{ Only: ["croak"] }` for just those.

- **`WrapMethod`** — `#{ name, span, callable, around }`: the callable
  written at `callable` wraps method `name` of the current package. With
  `around: true` it runs in the method's place, handed the method as it was,
  the object and the call's arguments, so a call answers what it returns; the
  one emitted last runs outermost, and a role's run for each class that
  composes it. With `around: false` it runs beside the method: it is handed
  the object and the arguments, and what it returns is dropped.
  `frameworks/moo.rhai` emits it for `around`, `before` and `after`.

### Saying what an object of your app is

A framework plugin knows its own classes, not which of yours an accessor
hands back. `$c->db->resultset('Artist')` means something once `$c->db` is
known to be your schema, and the bundled DBIC plugin does not guess that from
the word `resultset`. Say it in a plugin of your own:

```rhai
fn id() { "my-app" }
fn api() { 2 }
fn language() { "perl" }
fn triggers() { [ "Always" ] }
fn overrides() {
    [ #{
        target: #{ Method: #{ class: "Mojolicious::Controller", name: "db" } },
        returns: "My::Schema->connect",
        reason: "the application's schema",
    } ]
}
```

`class` is the class of whatever you call `db` on: in a Catalyst action it is
`Catalyst`. It need not declare a `db`, but perl-lsp must find the file that
declares it. Everything after it follows:
`$c->db->resultset('Artist')->first` is a `My::Schema::Result::Artist`.

### A check that asks about values (perl-lsp 0.11.2 and later)

`on_match` runs while the file is read, so it sees how code is written and not
what a value is. A check that needs that names a pattern and what to ask about
its captures, and decides in `on_check`:

```rhai
fn checks() {
    [ #{ name: "mail-to-undef", on: "send", asks: #{ to: ["undef"] } } ]
}

fn on_check(name, site) {
    if site.to.undef != "maybe" { return []; }
    [ #{ span: site.to.span, severity: "warning", message: "this address may be undef" } ]
}
```

`on` is the `name` of one of your `patterns()`. `asks` maps a capture (or a
`bind_args` name) to what you want to know:

| Ask | Answer |
|---|---|
| `"undef"` | `"yes"`, `"maybe"`, `"no"`, `"unknown"`, or `"unproven"`: read from a place nothing shows was filled, such as a hash key |
| `#{ isa: ["Mail::Address"] }` | `site.to.isa["Mail::Address"]` is `"yes"`, `"no"` or `"unknown"`; subclasses count |
| `"strs"` | the strings it may be; empty when not all of them are known |
| `"runs"` | `false` where the types rule the code out |

A capture named with one of Rhai's own words needs quotes (`#{ "call": ["undef"] }`,
`site["call"]`). An empty list hands over the capture's `span` alone. A capture that repeats in
its pattern is a list of answers, and an optional one that matched nothing is
`()`.

`on_check` returns warnings as `#{ span, severity, message }`; the check's name
is their code, so an ignore comment works on them. It is called once per match
each time warnings are shown, with the whole project loaded, so keep it short:
`--check --timings` lists the time of each check as `<plugin>/<check>`. The
pattern's triggers and `#receiver-isa?` decide first, so a match on another
class never reaches it.

### Query hooks (cursor time)

Run after the native pipeline, used for shape-dependent answers that
data emission can't express. Each is optional.

- `on_signature_help(ctx)` — return `PluginSigHelpAnswer::Show`,
  `Silent`, `ShowHandler`, or `ShowCallSig`.
- `on_completion(ctx)` — return `PluginCompletionAnswer { items,
  exclusive, dispatch_targets_for }`. `exclusive: true` claims the
  slot (suppresses native completion).

The query context exposes the innermost call frame as `ctx["call"]`
(reserved-keyword workaround required), the cursor's nested container
(array/hash literal), and `current_use_module` for use-line option
completion.

## Rules that are easy to get wrong

- **A class is written in full.** `#{ Class: "My::App::Worker" }`, never
  `"Worker"`. `m.package` is the package the match is in, as a full name; a
  name read off the user's code may be short for something, so hand it on by
  its span (`receiver: #{ At: span }`) and let core resolve it.
- **A rail's name belongs to everyone.** `rails()` names are shared by all
  plugins: two that say `"mojo-app"` mean the same place. That is how a plugin
  adds helpers to a framework another plugin describes, so pick a name no
  other framework would.
- **A string that picks from what many files declare is a rail.** Say
  `$store->row('Artist')` answers the class some file registered as `Artist`.
  Each registration emits a `Method` named `Artist` on a rail (and a
  `PluginNamespace` that bridges to it), `rails()` lets a class of your own
  name reach the rail, and `row` calls the method it is given:

  ```rhai
  fn rails() { [ #{ name: "shelf", reached_from: ["Shelf"] } ] }
  fn overrides() {
      [ #{ target: #{ Method: #{ class: "Store", name: "row" } },
           returns: "my ($self, $name) = @_; return Shelf->$name",
           reason: "the class registered under that name" } ]
  }
  ```
- **Places count what the call writes; `$_[N]` counts what the sub receives.**
  In `$minion->add_task(greet => sub {...})` the callback is `from_start: 1`.
  Inside `add_task` it is `$_[2]`, because `$_[0]` is the object. For a plain
  function the two numbers are the same. `param_types()` types a parameter, so
  its `param` counts as `$_[N]` does.
- **What a framework passes on comes after what it passes itself.**
  `$minion->enqueue(greet => ['Ann'])` reaches the task
  `sub { my ($job, $who) = @_ }` as `$who`: the job is first, and the
  forwarded values follow.
- **A stub or a contract says what happens, never what doesn't.** Core reads
  nothing into what you leave out. A callback contract says what the callback
  is given when it runs, not that it always runs; a stub that says nothing of
  a stored callback doesn't promise it isn't stored. If something matters,
  such as a callback that only runs when it was passed, say it.

## Helper functions

Registered on the engine; available in every plugin without import.

| Helper | Purpose |
|---|---|
| `owner_sub(pkg, name)` | `HashKeyOwner::Sub` — keys owned by `Pkg::name` |
| `owner_sub_unscoped(name)` | `HashKeyOwner::Sub` with `package: None` |
| `owner_class(class)` | `HashKeyOwner::Class` — keys owned by a class |
| `type_string()`, `type_numeric()`, `type_bool()`, `type_undef()`, `type_hashref()`, `type_arrayref()`, `type_coderef()`, `type_regexp()` | the type of that name, for a `type_constraint_inner` fold |
| `type_class("Foo")` | an instance of `Foo` |
| `type_list(t)`, `type_map(k, v)`, `type_tuple([…])`, `type_shape([[key, t], …])`, `type_values(t)` | a container of types; `()` for a part is anything |
| `type_optional(t)`, `type_hoped(t)` | `t` or undef (`Maybe`); a slot that may be missing (`Optional`) |
| `type_constraint(t)`, `constrained_inner(t)` | the constraint that checks for `t` (`()`: for nothing a type says); what a constraint checks for |
| `as_invocant_params(params)` | mark first param as the implicit invocant (drops it from sig help) |
| `subspan_cols(base, start_delta, end_delta)` | narrow a span to a column range — useful for picking the method-name half of `"Ctrl#action"` |
| `words(args)` | the texts of an argument list in order, an array literal's among them: `-except => [qw(a b)]` gives `-except`, `a`, `b` |
| `classified_pairs(args, start)` | pair a flat arg list into `[#{ key, value, key_span, value_span, value_content_span }, …]` from `args[start]` on (separator-agnostic); each `value` is a `value_shape`. `start` skips a leading positional head (route target / attr name) |

A type is a value to hold, nest and hand back. It has nothing inside a script
can read (`t.ClassName` is an error), so a change to how the engine stores one
can't make a plugin quietly wrong.

A capture with the `args` projection yields an array of arg views, each
carrying `value_shape` — the arg classified one level deep as `#{ Str }`
/ `#{ Num }` / `#{ HashPairs }` / `#{ ArrayItems }` / `#{ Other }`. Branch
on it for argument-shape-polymorphic slots (a value written as a hashref
vs arrayref vs string vs pair list); `()` on a variant that doesn't match.
The `shape` projection surfaces the same classification for a single
captured node.

## CLI authoring tools

Three subcommands, all standalone (no LSP restart, no Rust toolchain).

### `--plugin-check <file.rhai>`

Compile, surface errors, lint footguns. Use as the first step when a
plugin "isn't doing anything" — most loading failures show up here.

```bash
perl-lsp --plugin-check my-helpers.rhai
# my-helpers.rhai
#   id:        my-helpers
#   language:  perl
#   triggers:  UsesModule("MyApp::Helpers")
#   hooks:     on_match
#   ok
```

Add `--format json` for CI use.

### `--plugin-run <file.rhai> --on <fixture.pl>`

Apply your plugin (and **only** your plugin) to one Perl file, dump the
emissions as JSON. The output is a diff against a baseline build with
no plugins, so you see exactly what your plugin contributes.

```bash
perl-lsp --plugin-run my-helpers.rhai --on lib/My/Widgets.pm
```

Use during iteration: edit the plugin, re-run, eyeball emissions,
repeat. No LSP restart, no editor in the loop.

### `--plugin-test <plugin-dir> [--update]`

Snapshot harness. Layout:

```
plugin-dir/
  my-helpers.rhai
  tests/
    widgets.pl
    widgets.expected.json   ← captured snapshot
    nested.pl
    nested.expected.json
```

For each `.pl` fixture, the harness runs the plugin, compares to
`<name>.expected.json`, and reports pass/fail.

```bash
# First run: capture snapshots from current behavior
perl-lsp --plugin-test ./plugin-dir --update

# Subsequent runs: assert no drift
perl-lsp --plugin-test ./plugin-dir
# PASS  ./plugin-dir/my-helpers.rhai on ./plugin-dir/tests/widgets.pl
# 1 pass, 0 fail, 0 updated, 0 captured, 0 load-error
```

Diff is line-based — a single insertion early in the snapshot will
look like a wide divergence (every later line shifts). When that
happens, eyeball the emissions, then `--update`.

## Snapshot testing recipe

1. Author the plugin against a fixture using `--plugin-run`.
2. When emissions look right, lay out the directory with the plugin
   plus `tests/<case>.pl` files covering the edge cases (no-arg call,
   nested call, multi-package file, the case that motivated the
   plugin in the first place).
3. `perl-lsp --plugin-test <dir> --update` to capture initial
   `.expected.json`.
4. Commit `.rhai` + `.pl` + `.expected.json` together.
5. CI: `perl-lsp --plugin-test <dir>` (exits non-zero on drift).

This is exactly how the bundled plugins are tested — the
`tests/<case>.expected.json` files double as readable specs ("what
does this plugin emit on this input").

## Debugging

- **Plugin produces no emissions but compiles fine.** Check
  `RUST_LOG=warn perl-lsp --plugin-run …` — Rhai runtime errors get
  logged at WARN/ERROR. They include the offending function name and
  the underlying Rhai message.
- **`already_emitted` returning early.** `Method` emissions dedup on
  `(name, package, namespace)`. Two emissions with the same name in
  the same package collapse to one. If your plugin should produce
  multiple per call, vary the name (e.g. derive from a string arg).
- **Span out of bounds.** No bounds check today — a plugin emitting
  `row: 999999` will silently corrupt downstream queries. Always
  build spans from `m.span` / a capture's `.span` /
  `subspan_cols(...)`, never hand-roll row/col numbers.
- **Kill switch tripped.** Default Rhai operation budget is 1M ops
  per call. Heavy plugins can raise it with `PERL_LSP_RHAI_MAX_OPS` (a
  value under the default is ignored); a run with another limit rebuilds
  every stored file.
  If you're hitting it accidentally, you probably have an infinite
  loop — Rhai's error message names the function.

## What you can't do (yet)

- **Mutate builder state.** Plugins observe context and emit; they
  can't poke the symbol table, rewrite refs, or read other plugins'
  emissions.
- **Plugin-to-plugin coordination.** No event bus, no ordering
  guarantees. If two plugins need to share state, they both read
  the resulting `FileAnalysis` after the build, not from each
  other.
- **Cross-file plugin state.** Plugins are invoked per file. Need
  to remember what module X exported? Read `FileAnalysis` like the
  LSP does.
- **Hot reload.** Editing a plugin requires an LSP restart. Use
  `--plugin-run` for the fast iteration loop.

## Reading list

- `frameworks/data-printer.rhai` — small (~200 lines), exercises
  `on_use`, `on_completion`, and use-line option completion. Best
  starter example.
- `frameworks/mojo-events.rhai` — `Handler` + `DispatchCall`
  emissions, the canonical event-emitter pattern.
- `frameworks/minion.rhai` — most complex bundled plugin: emit hooks
  + query hooks + the `ctx["call"]` workaround in action.
- `docs/adr/plugin-system.md` — design rationale, namespace
  semantics, what's intentionally out of scope.
- `src/plugin/mod.rs` — authoritative type definitions for
  `EmitAction`, `PatternSpec` / `MatchContext`, query-hook answer shapes.
