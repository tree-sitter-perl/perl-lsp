# ADR: Framework plugin system

Framework intelligence (Mojo, Moo, Minion, DBIC, …) is open-ended. Hardcoding
each in the builder is a losing battle, and shipping a new framework would
otherwise need a Rust rebuild per author. Plugins live in `frameworks/*.rhai`
(bundled, `include_str!`'d into the binary) and `$PERL_LSP_PLUGIN_DIR/*.rhai`
(user). Plugin emissions are indistinguishable from native ones — completion,
goto-def, hover, rename, inheritance walks compose for free.

## Decisions worth keeping

### Pure-function plugin model

A plugin is `CallContext → Vec<EmitAction>`. **No `&mut Builder` ever crosses
the script boundary.** Scripts inspect context and return emissions; they
can't poke scope stacks, rewrite type constraints, or read other plugins'
state. Consequences:

- Plugins are unit-testable as plain functions.
- A broken script fails its own emissions; it can't break the host.
- Plugin-to-plugin coordination has exactly one channel: the resulting
  `FileAnalysis`. No event bus, no ordering guarantees.

When a plugin needs something `EmitAction` doesn't expose, **grow the enum**
— don't hand out raw builder access.

### Why Rhai (not TOML, not a custom DSL)

Evaluated TOML, embedded Rhai, hybrid TOML+compiled-Rust. TOML lost on
expressivity (every escape hatch grows into a mini-language). Hybrid lost on
split-brain UX. Rhai won on:

- Rust-native, no FFI, no sandbox worries.
- Familiar enough to Perl developers.
- Turing-complete — any framework shape we haven't foreseen is expressible.
- Pure-function model means scripts unit-test without mocking the builder.

### Namespace tagging on every emission

`Symbol.namespace: Namespace` (`Language` for native, `Framework { id }` for
plugins). Default behavior is blind to it; provenance-sensitive features
(completion bucketing, diagnostic attribution, coordinated rename) read it.
The enum is intentionally small so it can grow without migration.

### A plugin names its language

`fn language()` is required. A process serves one language
(`LanguageRegistry::served`), and `plugin_registry(language)` holds only the
plugins written for it, so a name that means one thing in Perl and another in
C++ never reaches the wrong plugin. A plugin that names no language, or one
this build does not serve, is refused with the reason shown in the editor:
running nowhere in silence is what a typo would otherwise do. A plugin for
another language the build does serve is left out without a word.
`patterns()` belongs to Perl plugins, the one grammar the dispatcher matches
against; a plugin for another language that declares some is refused.

### One way to say which argument

`SlotPlace` is the only spelling of an argument's position: a pattern's
bound arguments, a manifest's slot, a verb's name, a sub's parameter. It
counts the values a call passes (`ArgPlace`), not the nodes it is written
with, so a grouped list, a hash's pairs and an array of unknown length mean
the same thing to every reader, and an argument whose place the call does not
say is left alone rather than guessed. A manifest that speaks of an argument
names it with a `Slot`, the callable and the place together, whatever the
manifest says about it (a callback, keys, a handler's name, a module to
load, a hash of columns); a verb's slot is a `Method`'s, and holds on a
receiver of that class or a subclass. Where a declaration must name one
argument, a place that names several is refused at load.

### Triggers are filters, not logic

Five shapes: `UsesModule(M)`, `ClassIsa(C)`, `ClassUnder(N)`, `Flavor(F)`,
`Always`. `Flavor` asks what the modules a package uses make of it, so a rule
about Moo's words holds for a house module another plugin declares Moo-like.
`ClassIsa` is inheritance and nothing else; `ClassUnder` asks a class the
package inherits for its name, so a framework that ships a family of bases
(`DBIx::Class::Core`, `Catalyst::View::TT`) is recognised where its own files
are not indexed. Both are asked of every ancestor, in the file and across the
project (`AncestorTest`). Receiver type / arg
shape / fold-success decisions live **inside** the plugin's own callbacks
(`on_match`, the query-hooks). The tradeoff is simplicity: triggers are one
index lookup per call-site.

`on_use` is the exception — it runs for every package regardless, because the
`UsesModule(X)` filter is false until `use X` has been processed.

### Query-declared capture (`patterns()` / `on_match`)

A plugin declares the shapes it cares about as tree-sitter queries
(`patterns() → [PatternSpec]`) instead of receiving an eagerly pre-built
`CallContext` for every call site in every file. Every spec that compiles
across every plugin is concatenated into **one** tree-sitter `Query`; the
tree is traversed once per round,
and `pattern_index` (offset by each spec's own pattern count) routes each
match back to its owning plugin. A spec whose own query fails to compile is
dropped before concatenation, so one malformed `.rhai` cannot take dispatch
out for the rest. Nothing downstream remaps: capture indices are read
through `query.capture_names()` and quantifiers through
`capture_quantifiers(pattern_index)`, so the combined query and its combined
index are the whole translation.

Each match hands the plugin a `MatchContext` built from a closed,
core-owned **projection vocabulary** — exactly the decision-ready data that
match's captures named, not a flattened everything (`ArgInfo` for every
argument, transitive parents, package uses, receiver type) computed whether
or not any plugin matches. This is the load-bearing efficiency move: capture
cost is now proportional to what plugins actually ask for, not to every call
site in every file.

**A string is handed over whole or not at all.** Every string in the context
is a `KnownText`, which only `cst::known_text` makes: a literal with its
escapes read, constants folded, each text of a value that may be several. A
plugin never sees `copy_$type` where it asked for the string, so none has to
look for a `$` in one. What is written is `text`.

**One phase.** Patterns dispatch with the walk and participate in a
gating fixed point (an emission from one match can grow what a later
match's trigger sees, so the walk round settles before moving on). Nothing
a pattern emits waits on the fold: a fact that depends on a value's type is
recorded as an edge or a read the query resolves (a `MarksFrom` witness, a
`Mark` receiver, a `Handler` qualifier), never answered while building.

Diagnostics ride the identical seam as a new `EmitAction` variant
(`Diagnostic { message, span, severity, code }`), not a parallel mechanism:
a pattern matches, `on_match` decides, the plugin id is stamped on at
application and surfaces as the LSP diagnostic source
(`perl-lsp/<plugin>`). `FileAnalysis.plugin.diagnostics` rides the cache
blob like any other plugin fact, so workspace `--check` sees plugin lints
on cached files with no publish-path special-casing.

A diagnostic's `code` is a name from the plugin's `checks()` manifest. An
ignore comment names checks (`ignore-comments.md`), and it can be told from a
typo only if every name is known before anything is found. The list is
checked where each fact is in hand: a name no comment can write, or one listed
twice, when the plugin loads; a code that is not listed, where the emission is
decoded.

A finding that turns on a value can't be decided by `on_match`, which runs at
the build. Such a check names its pattern and its questions in `checks()` and
decides in `on_check` (`checks-declare-inputs.md`).

A name is shared, not owned. Core or a bundled plugin may take one in a later
release that a project's plugin has used for a year, and refusing that plugin
would take its types with it. So both load, both report, and an ignore of the
name covers both. A diagnostic's source says whose it is, so a quick fix of
core's is never offered on a plugin's finding. `--plugin-check` warns about a
shared name, while it is still cheap to pick another.

### Presentation: the outline name leads with the registering verb

A plugin-made symbol is listed as `verb name` — `helper current_user`,
`on ready`, `feature_flag new_checkout` — with the visible params in
`detail` and kind `Function`. The verb is the plugin's `verb` field, the
call as written; core never derives it.

- **Name is the only field every client shows.** Helix, Zed, Eglot,
  aerial, stock nvim and Telescope drop `detail`; most clients show kind
  as an icon only. A cue anywhere but the name is lost on half of them.
- **Not `Event`.** aerial's default kind filter hides Event symbols and
  their children, and Kate drops an Event nested in a function. Function
  is shown everywhere.
- **The user's own word, not ours.** Other servers put the DSL keyword in
  the name the same way (ruby-lsp-rails `has_many :posts`, PerlNavigator
  `get /login`); none uses an invented `<word>` prefix, and `<x>` reads
  as "anonymous" elsewhere.

Completion item kinds are a different surface and keep `Event`.

### Type overrides are priority witnesses, not field writes

A plugin's `overrides()` manifest asserts return types inference can't reach
(motivating case: `Mojolicious::Routes::Route::_route` returns `$self` via an
`@_`-shift / array-slice idiom we don't model).

Application semantics:

- **Trigger-independent.** Overrides apply at every build's post-pass
  regardless of which packages the file uses, so the home module picks them
  up even when it doesn't `use Mojolicious` itself.
- **Read once at compile time.** No runtime call cost; cached on the plugin
  struct.
- **Priority short-circuit.** `WitnessSource::priority()` returns 100 for
  `Plugin`, 10 for everything else. The `PluginOverrideReducer` runs first in
  the registry and dominates per-arm folds. There is **no** `if
  is_plugin_override { skip }` branch in the writeback — priority handles it.
- **A cut, not a winner.** An attachment that states a callable's contract
  (`Symbol`, a member's `Returns` or `Effects`) and carries an override reads
  the override alone when it answers: the body is never materialized, so a
  declared method costs no solving however its body is written.
- **Provenance recorded.** `FileAnalysis.type_provenance` keyed by `SymbolId`
  carries `PluginOverride { plugin_id, reason }`. Surfaces via
  `--dump-package`. The free-form `reason` is how a future reader answers
  "why does the LSP think `_route` returns X?" without re-running the build.

An override lives where its class does: it is installed in the file that
declares the class, and read through the receiver's class and its MRO. Another
class's `all` answers for itself, and a subclass that redefines `search` states
its own. A class whose source is nowhere in reach (a dependency that is not
installed) has no file to hold its overrides, and they answer nothing.

### Declarative manifests (the `overrides()` family)

`overrides()` is the first of a family of **static, trigger-independent
manifests** a plugin declares once (read at load, no per-call cost) and the
*core* applies. They share a shape: the plugin owns the *vocabulary* (which
names/verbs/types mean what); the core owns the *mechanism* (it walks the CST —
rule #1 — and applies the rule). Use a manifest, not an imperative hook, when
the rule is pure data and a plugin couldn't do the work anyway (it can't walk
nodes). The registry unions each manifest across all plugins.

Members today:

- **`overrides()` → `[TypeOverride]`** — priority return-type assertions (above).
- **`dispatch_verbs()` → `[DispatchVerb]`** — "the method in `slot`, on a
  receiver that isa the slot's class, dispatches the handler its argument
  names into `owner`'s registry"
  (`enqueue`→Minion tasks). The builder records a per-call candidate as a
  `ReceiverGated<DispatchCandidate>` (ungated, per-file, rides the cache); the
  receiver isa-check runs at **query time** in
  `FileAnalysis::applicable_dispatches` (which has the module index) — resolved
  by *receiver type*, cross-file, not by the file's `use`s. That's why a
  `Minion` subclass (`GenericCo::Minion`) or a helper-returned receiver
  (`$c->minion->enqueue`) lights up where a file-level trigger never would, and
  why a call site in a non-open workspace/dependency file surfaces the same as
  an open one. The `ReceiverGated` type makes the inner handler payload
  unreadable without the isa filter (drift = compile error). See
  `docs/adr/receiver-gated-dispatch.md`.
- **`type_constraint_names()` / `type_constraint_inner(name, params)`** — the
  Type::Tiny `isa` vocabulary. Names gate which call expressions are constraint
  constructors; the core extracts each constructor's params (rule #1) into a
  `[ConstraintParam]` and the plugin *folds* them into the constrained inner
  type. The core wraps the result as `TypeConstraintOf(inner)` and the `has`
  isa path projects the inner onto the accessor. Arity lives in the fold, not
  the core, so a constructor can take 0/1/N params. A type a script is handed
  is bytes (`StatedType`'s serde): it nests one and hands it back, and has no
  shape to match on, so the engine's type can change without an API version. (`frameworks/type-tiny.rhai`:
  `InstanceOf`/`ConsumerOf`.)
- **`stubs()` → `[Stub]`** — what a module's own source leaves unsaid,
  written as that source would say it: `package Types::Standard;
  sub ArrayRef(;$);` for the subs Type::Library builds at import, or for
  Scalar::Util's, written in C. The reparse phase reads the prototypes before
  the walk: in a file that `use`s the module, a parenless call of the sub
  parses by its prototype unless the file declares a sub of that name
  (`docs/adr/reparse-stratification.md`). A stub holds `package NAME;` and
  `sub NAME(PROTOTYPE);` and nothing else today: a body, an export list or a
  plain `sub name;` refuses the plugin, so that each can gain its meaning
  later without changing what a loaded plugin says.
- **`param_types()` → `[ParamType]`** — type the parameter of a sub the
  framework calls because a class declares it (`$app` in `sub run_upgrade
  ($self, $app)` for a doer of `GenericCo::Upgrade::OneTime`). A manifest (not
  an `on_sub` hook) because a plugin can't walk nodes (rule #1) and the
  selector is pure data; the core does the single sub-declaration observation
  and applies every plugin's rules at the declaration walk. `param` counts as
  a contract's `passes` does, from the first value the sub receives; `type`
  is code.
- **`callback_contracts()` → `[CallbackContract]`** — what a callable passes
  to a callback it is handed: `#{ slot: #{ target, place }, passes: [...],
  when }`. The plugin names the callee's argument, never a variable, a site
  or a sub. The build records each argument a call writes in the slot
  (`WitnessAttachment::CallableArgs`, a `PassedIn` payload) and each callable
  parameter's position (`WitnessPayload::Receives`), and types nothing; a
  read of a parameter opens `Receives` against the file's sites
  (`ReducerRegistry::received`): the argument's value holds this callable
  (`sub {...}`, `\&name`, a variable, through any number of copies), and a
  member call's receiver is an instance of the target's class, both asked
  with the reader's index; a receiver with no type binds nothing. Only a
  callable the file takes as a value (`sub {...}`, `\&name`, `__SUB__`) states its
  positions, and an argument that names one is filed under it: each other
  argument is read once for each callable that may be handed on, so a file of
  many of both costs their product. A free
  call is the target's where the build binds its name to the target's
  package: a qualifier, this file's sub, or the `use` that names it. `slot.place` is `from_start` / `from_end` as an
  `ArgPlace` counts, or `any` for a callee that takes its callback wherever
  it is written (route verbs). An argument whose shape holds no callable (a
  string, a hash) files no site. `when` narrows a contract to calls that
  write a literal at a place (one contract per hook name). `input_keys()`
  addresses its hash by the same `slot`, plus `names_after` for a keyword a
  module's `import` installs with no sub to declare it (Moo's `has`): its
  keys sit on the module's package line, the keyword records the module that
  granted it and where its names begin, and a call of it binds there
  (`CalleeAt::Installed`).
- **`class_names()` → `[ClassNames]`** — the places whose words name classes:
  an import list (`use Mojo::Base 'Shop::Base'`) or a `slot` of a call
  (`with 'Role'`). Perl's own rows (`parent`, `base`, `UNIVERSAL`'s `isa` and
  `DOES`) are the same type in `LanguageConventions`, and one table holds both
  (`PluginRegistry::class_table`), read by three: the walk, which mints the
  references and, where the row `inherits`, the parent edges; a query, for a
  `Method` row; and the cursor (`docs/adr/cursor-slots.md`). Parent edges are
  read with the file, so which sub a free call runs is asked of the `use`s
  before it (`ImportTable::callees`), and a
  `Method` row takes only `inherits: "no"`. `extends` assigns `@ISA`
  (`"replaces"`) where `with` composes a role (`"composes"`), so the order the
  two are written in decides nothing about the roles.
  Which class's method a member call runs is the index's to say, so the walk
  leaves a `RefKind::ClassArg` bound to its call, and
  `FileAnalysis::resolved_kind` reads it as a `PackageRef` where the receiver
  is of the row's class; one nothing types names nothing. `UNIVERSAL`'s rows
  hold of any receiver, so theirs are `PackageRef`s from the start.
- **`rails()` → `[Rail]`** — the places that are no class, and the classes
  that look there: `#{ name: "mojo-app", reached_from:
  ["Mojolicious::Controller", "Mojolicious"] }`. A Mojo helper belongs to the
  *app*: `$app->h`, any `$c->h` and `$job->app->h` all reach it, no one class
  is an ancestor of them all, and any plugin may add another. So both sides
  are open: any plugin puts things on the rail, by its name, and any plugin
  adds classes that reach it. Each class in `reached_from` looks on the rail
  after its own ancestors (`file_analysis::parents_of`, over the one speller
  of the edge, `rails_reached_from`), and its subclasses with it. A rail is no
  parent: no isa gate counts it. Everything that names an owner says which
  kind it is, `#{ Class: "Minion" }` or `#{ Rail: "mojo-app" }`: a `Method`'s,
  a `Handler`'s and a dispatch verb's `owner`, a namespace's `bridges`, a
  `MethodCallRef`'s `receiver`, and the cursor hooks' `owner`. In the class
  graph and the by-class indexes a rail is the node `rail_node` spells
  (`mojo-app rail`), which no class name can be; hover and the outline show
  it as it stands. Rail names are shared by every plugin and by the packs'
  own rails (`route`, `view`). The rails a file was built with are stored on
  `FileAnalysis.plugin.rails`. A rail is one for the workspace: two apps in
  one workspace see each other's helpers. A rail is also how a plugin says
  that a string names something many files each declare one of: each file puts
  a method of that name on the rail, and the call that takes the string is an
  `overrides()` entry that calls the method it names (`returns: "my ($self,
  $name) = @_; return Shelf->$name"`). A name no file put there answers
  nothing.
- **`containers()` → `[Container]`** — classes that are there for what they
  hold: `#{ class: "DBIx::Class::ResultSet", holds: "row" }` names the slot
  their constructor puts it in (§A container and what it holds).

The recurring rule: **a manifest entry is the plugin naming a property; the core
asks the value the question** (rule #10). Adding a member is a trait method
defaulting to empty + a registry union + a Rhai reader (mirror `overrides`),
plus the one core application site.

### Return types read from a value

Plugins synthesize callables (`mojo-helpers` for `$app->helper(name => sub
{ ... })`, similar shapes elsewhere) whose return type lives inside the
callback. The plugin names the callback VALUE by its span
(`callable: cb.span`) and the builder pushes
`Symbol(sid) → Invoke{ callee: Runs(Expr(span)) }`: at query time the
registry reads what the value holds — an anonymous sub written in place, a
variable bound to one, a `\&Foo::bar` reference — and the method returns
what it returns for the call the method got, receiver and arguments as
passed. Nothing about the value is typed at build. The same
span says whose keys the method's named inputs are: where the value is an
anonymous sub as written, its keys become the method's.

A method a string names (`handles => 'minus'` in some framework) is a call in Perl,
`return_type: "my $object = shift; $object->minus(@_)"`: looked up on the
object the call got, so a child class's own runs. Core states a `use overload
'-' => 'minus'` handler the same way (`build/builder/overloads.rs`).

`returns_value: <span>` is the other question, the value itself rather than
what calling it gives (type-tiny's `declare X, as PARENT`: calling `X` yields
the parent constraint).

A plugin holds spans, never bag attachments: a span is something it was
handed, and what a reader asks of the expression there is core's. Class-scoped
synth gets the edge mirrored to `Member{owner, name}` by
`write_back_sub_return_types` so cross-file `find_method_return_type`
queries reach it via the class-keyed attachment.

### Types a plugin states are code

A type the plugin itself knows, rather than one it read off the file, is
written in the language the plugin is for: the body of a sub that returns it
(`plugin::Code`). It is the one spelling in a method's or symbol's
`return_type`, an override's `returns`, a contract's `passes` and a
`param_types()` entry's `type`:

```rhai
returns: "Mojolicious::Controller->new"     // an instance
type:    "\\%Mojolicious::config"           // any hash
passes:  ["$_[0]"]                          // the object the call is made on
return_type: "$_[0]->logger->debug"         // what Moo's `handles` runs
```

Perl already says a union, a list against a scalar and "whatever it was called
on", so none of them needs a word of ours, and a new kind of type in the engine
is no change to a plugin. Types the USER's code spells (`isa => Maybe[Str]`)
are read by the constraint vocabulary and never pass through this.
A cursor answer that turns on a receiver's class is given the class names
(`receiver_isa`), not its type.

- **What it is.** The texts a file's plugins state are analysed once, at the
  end of its build, by the same builder with no plugins, a sub each, and the
  analysis is stored with the file (`PluginCode`). The fact holds the text's
  number (`WitnessPayload::Code`). Every file carries only the texts said of
  it, and equal texts are one sub.
- **How it is asked.** As a sub of another file is: with the call's receiver,
  arguments and demand (`ReducerRegistry::plugin_code`), so the answer is the
  sub's own and there is no second typer. `$_[0]` is the object the method is
  called on; where a method is asked about with no call, an instance of its
  class. A contract's `passes` reads the call it is about.
- **Where it stands.** The code declares no class, so a question about one is
  asked of the file it is said of, which then goes on to the index
  (`BagContext::stands_in`). A class the file declares beside the call is seen
  with no index at all. Its answers read that file, so its bag is named after
  the file's (`WitnessBag::settle_beside`) and never shared between two.
- **What is refused.** A text that is not the whole body of a sub refuses the
  plugin at load. The grammar closes an open bracket itself, so a closer of no
  width counts as unfinished too.

Every expression an emission points at gets its `Expr` witness at the match
(`EmitAction::named_exprs`, an arm per action), so a reader finds it whether or
not anything else in the file reads it. One in receiver position (`At`, a
handler owner's `Receiver`) is typed as a method call's receiver is: `Worker`
there is the class.

Anonymous subs push a Sub scope so `Expr(body_last)` gets its return-
arm witness; the scope exists for return-arm semantics only — anon
subs remain values, not symbols.

The mechanism composes cross-file with no special case. The synthesized
Method's `Member` edge resolves through the cached producer's
bag and edge-chases into the body's `Expr(span)`; the bag's existing
cross-file primary lookup carries the chain through.

### A container and what it holds

A resultset is an ordinary object to the engine: `bless { row => $row },
$class` holds the row it was made with (`docs/adr/object-insides.md`), and
dbic.rhai's verbs read it back in Perl (`find` is `$_[0]->{row}`, `search` is
`wantarray ? map { $_[0]->{row} } … : $_[0]`). Core has no resultset, no row
and no list of verbs.

What Perl cannot say is that such a class is *about* what it holds. A plugin
says so with `containers()`, and three readers ask:

- **What is shown.** `DBIx::Class::ResultSet<My::Schema::Result::Artist>`,
  where any other object shows as its class.
- **Whose keys an argument's are.** A `column_keyed_verbs()` slot on a
  container's class names the columns of what the container holds
  (`KeyOwners::each`: of each of them, where it may hold several); on any other
  class, its own. This is goto-definition, rename and completion inside
  `search({ … })`.
- **What leaves the solver.** An answer handed to a reader keeps the class of
  an object and drops its insides, except a container's one slot
  (`registry::containers_told`).

The slot is one because a container is shown with one argument. A class with
two (a map) would name them in order.

### A name many files declare

`$schema->resultset('Artist')` picks a class by a name that some other file
gives itself. dbic.rhai says it with a rail and an override: each result class
puts a method of its source name on the rail `dbic-sources`, and `resultset` is
`$self->_sources->$name`. A schema has a class of its own that looks among its
own sources first, then among those of a namespace nested in its own
(`Big::Main::Auth::Result::User` is a `User` of `Big::Main`), so two schemas may
each have an `Artist`.

`resultset` is a method of `DBIx::Class::Schema` and of nothing else. On an
object whose class is unknown it answers nothing, and core never guesses a
schema from the name of the call. Another plugin, or the project's own, says
what the object is: `overrides()` on `#{ Method: #{ class: "MyApp", name: "db"
} }` with `returns: "My::Schema->connect"` types every chain that starts at
`$c->db`.

### Reserved-keyword footgun (Rhai)

Rhai parses `ctx.call` as a method call, not a field read. Reads that collide
with reserved keywords use bracket access: `ctx["call"]`. Map literals with
reserved keys use bracket-insert: `m["package"] = …`. `--plugin-check`
warns on `ctx.call`; other collisions surface as cryptic Rhai parse errors.

### Failure mode: refused at load, dropped at run

What a plugin declares is read once, at load, and an entry that does not
parse refuses the whole plugin with the entry named: half a plugin is harder
to notice than none. Words with a fixed vocabulary (`projections`, a
diagnostic's `severity`) are enums on the API type, so a misspelling is a
parse failure; a word whose vocabulary belongs to plugins (an attribute
macro's `signal`) stays a string. A key nothing reads is refused the same way
(`rhai_host::decode`, the one door a script's values come in by): left alone, a
misspelt optional key is a default taken in silence. A plugin for a newer API
never gets that far, since its `api()` is checked first.

A declaration that parses but could never do anything is refused too: a
capture the query does not make (`PatternSpec::check`), a place no argument is
at (`Slot::check`), a hook core does not call for the plugin's language
(`hook_runs_for`), a project's pattern whose query the grammar rejects
(`pattern_dispatch::patterns_compile`; a bundled plugin's queries are held by
a test). A refusal names the function, the entry and the key, in the plugin's
own words, because a plugin is written with an editor open on it.

`RhaiPlugin::dispatch` logs failures at `log::error!` and returns empty
results. A plugin bug (bad emission shape, parse error, kill-switch trigger)
drops the emission — the user sees "my plugin isn't doing anything." Diagnose
with `RUST_LOG=error`.

Kill switch: `make_engine()` sets `max_operations = 1_000_000` (overridable
via `PERL_LSP_RHAI_MAX_OPS`). Third-party plugins get the same limit — no
trust boundary between bundled and user scripts.

## What's intentionally out of scope

- **Full builder API exposure.** Plugins emit through `EmitAction`. Period.
- **Plugin-to-plugin communication.** No event bus. Read each other's results
  from `FileAnalysis` after the build, or don't.
- **Cross-file plugin state.** Plugins are invoked per file; no persistent DB.
  If a plugin needs to remember module X's exports, it reads `FileAnalysis`
  the same way the LSP does.
- **Hot reload.** Editing a plugin requires an LSP restart. Plugin
  fingerprint hashing clears the SQLite module cache on startup when it
  changes, so cache doesn't serve stale plugin output.

## Deferred

- Per-pattern trigger overrides (a `when:` clause on one `PatternSpec`) —
  wanted for plugins whose patterns each want a different trigger (a
  two-trigger split within one plugin); v1 keeps gating at the plugin
  level to stay small.
- Migrating native `has` synthesis (`visit_has_call`) fully onto the moo
  plugin's patterns — the prerequisite for ever moving `on_use` off its
  native post-walk path.
- A `#in-package-using?` predicate, if per-pattern gating (above) ends up
  wanting pattern-local expression power.

## Reading list

- `src/plugin/mod.rs` — authoritative type definitions for `EmitAction`,
  `PatternSpec`, `MatchContext`, `Trigger`, query-hook answer shapes.
- `frameworks/*.rhai` — bundled examples; `mojo-routes.rhai` exercises
  `MethodCallRef` + `overrides()`, `minion.rhai` exercises `on_completion` +
  `on_signature_help` + the `ctx["call"]` workaround.
- `docs/PLUGIN_AUTHORING.md` — author-facing reference (write, validate,
  snapshot, ship).
