# Plugin API 2 guide

perl-lsp 0.11 speaks plugin API 2. A plugin written for API 1 won't load: the editor shows a warning that names it, and `perl-lsp --plugin-check my-plugin.rhai` prints the same reason.

Most plugins need three edits: `fn api() { 2 }`, `fn language() { "perl" }`, and patterns that no longer match inside a call's `arguments:`. The checker is much stricter now, so it finds most of the rest for you.

## What you can do now that you couldn't before

**Write a type as Perl.** A type is the body of a sub that returns it. `"Minion::Job->new"` is a job, `"$_[0]"` is the object the method was called on, and `"$_[0]->logger->debug"` is whatever that call returns.

```rhai
fn overrides() {
    [ #{
        target: #{ Method: #{ class: "Shelf", name: "sorted" } },
        returns: "wantarray ? @x : $_[0]",
        reason: "a list, or the shelf itself in scalar context",
    } ]
}
```

**Say what a framework passes to a callback.** This is all it takes for `$job` to have a type inside every `add_task` callback, whether it's written in place, held in a variable or passed as `\&name` from the same file:

```rhai
fn callback_contracts() {
    [ #{
        slot: #{
            target: #{ Method: #{ class: "Minion", name: "add_task" } },
            place: #{ from_start: 1 },
        },
        passes: ["Minion::Job->new"],
    } ]
}
```

**Say where a class is named.** The string in `load_class('Shop::Row')` is then a reference to `Shop::Row`: go to definition, find references and rename work on it, and it completes to classes.

```rhai
fn class_names() {
    [ #{
        at: #{ "call": #{
            target: #{ Sub: #{ "package": "Class::Load", name: "load_class" } },
            place: #{ from_start: 0 },
        } },
        inherits: false,
    } ]
}
```

**List the keys a method reads.** They complete inside the call's hash, and hovering one shows its doc.

```rhai
fn input_keys() {
    [ #{
        slot: #{
            target: #{ Method: #{ class: "Shelf", name: "fetch" } },
            place: #{ from_start: 0 },
        },
        keys: [ #{ name: "limit", doc: "How many rows to fetch." } ],
    } ]
}
```

**Report warnings people can silence.** Name each one in `checks()` and use that name as the diagnostic's `code`. `# perl-lsp: ignore(todo-left)` on the line turns it off.

```rhai
fn checks() { [ #{ name: "todo-left" } ] }
```

**Say what a class holds.** With this, the DBIC plugin's resultsets show as `DBIx::Class::ResultSet<My::Schema::Result::Artist>` instead of a bare `DBIx::Class::ResultSet`.

```rhai
fn containers() {
    [ #{ class: "DBIx::Class::ResultSet", holds: "row" } ]
}
```

## Moving a plugin from API 1

1. Set `fn api() { 2 }` and add `fn language() { "perl" }`.
2. Run `perl-lsp --plugin-check my-plugin.rhai` and fix what it reports. It reads the functions that return tables, such as `patterns()` and `overrides()`. It also refuses a plugin that still has a function the API dropped, such as `fluent_verbs()`, and says what to write instead. It may not show every problem at once, so run it again after each fix.
3. Run `perl-lsp --plugin-run my-plugin.rhai --on some-file.pl`, with a file your plugin does something for. This runs your hooks, so it finds old spellings inside `on_match` and `on_use` that step 2 can't see.
4. Look for the two changes below that nothing reports.

### Two changes nothing reports

- **`ClassIsa` means that one class now.** It used to match a name prefix too. If you wrote `ClassIsa: "DBIx::Class"` to catch subclasses of `DBIx::Class::Core`, write `ClassUnder: "DBIx::Class"`.
- **`str` is empty when the string isn't fully known.** `"copy_$type"` used to arrive as the text `copy_$type`. Now it's `copy_user` if perl-lsp can work out `$type`, and empty if it can't.

### Every plugin

| API 1 | API 2 |
| --- | --- |
| `on_class: "Minion"` on a `Method` | `owner: #{ Class: "Minion" }` |
| `owner_class: "Minion"` in `ShowHandler` and `dispatch_targets_for` | `owner: #{ Class: "Minion" }` |
| `app_surface_consumers()` | `rails()`: a named place, and the classes that look there. Put a method on it with `owner: #{ Rail: "mojo-app" }` |
| `var_text` on `DispatchCall` and `HashKeyAccess` | Delete it |
| `Diagnostic` with any `code` | List the code in `checks()` |

### Patterns

| API 1 | API 2 |
| --- | --- |
| Captures inside `arguments:` | `arguments: (_) @args`, then `bind_args: #{ of: "args", names: #{ name: #{ from_start: 0 } } }` |
| `str`, when a name may have several values | `strs`, a list to loop over |
| `phase` and `language` keys | Delete them |
| `ty` projection, `args[N].inferred_type` | Gone: no types exist while a file is read. To act on one class's methods only, use `#receiver-isa?` in the query |
| `brand` and `topic_base` projections | A `MethodCallRef` with a `Mark` receiver, or a `Handler`'s `qualifier` |
| `invocant`, `invocant_span` and `bridged` on `MethodCallRef` | `receiver`: one of `Class`, `At`, `Bridged` or `Mark` |

### `use` lines

| API 1 | API 2 |
| --- | --- |
| `ctx.imports`, `ctx.raw_args` | `words(ctx.args)` |
| `ctx.import_words` | `ctx.args`, where each entry has its own `span` |
| `FrameworkImport: #{ keyword: "get" }` | An `Import` for the `use`d module, with the symbol `#{ local_name: "get", keyword: true }` |

### Types

| API 1 | API 2 |
| --- | --- |
| `return_type: #{ ClassName: "Foo" }` on a `Method` | `return_type: "Foo->new"` |
| `return_type` in `overrides()` | `returns: "Foo->new"` |
| `type_class: "Foo", param: 1` in `param_types()` | `type: "Foo->new", param: #{ from_start: 1 }` |
| `return_via_edge` | The call itself, in Perl: `"$_[0]->logger->debug"` |
| `callable_edge`, to return what a callback returns | `callable: cb.span` |
| `fluent_verbs()` | An `overrides()` entry for each method, with `returns: "$_[0]"` |
| `receiver_type` in the cursor hooks | `receiver_isa`, a list of class names: `"Minion" in call.receiver_isa` |

### Callbacks and dispatch

| API 1 | API 2 |
| --- | --- |
| `VarType`, `NamedSubParamType` | A `callback_contracts()` entry |
| `dispatch_verbs()` with `verb`, `target_class`, `owner_class`, `name_arg_index` | `slot: #{ target: #{ Method: #{ class, name } }, place: #{ from_start: 0 } }` and `owner: #{ Class: … }` |
| `load_verbs()` with `verb`, `receiver_class`, `name_arg_index` | The same `slot`, and `namespace` |
| `column_keyed_verbs()` as a list of names | A list of slots |
| `from_loader_config` in `param_types()` | `config_to` on the load verb: the slot its config lands in |

## One plugin, before and after

`MyApp::Jobs` has an `add` that takes a name and a callback. The callback gets a `MyApp::Job`, and the name becomes a method:

```perl
$jobs->add(greet => sub {
    my ($job, $who) = @_;
    $job->finish;
});
my $run = $jobs->greet;
```

In API 1:

```rhai
fn id() { "my-jobs" }
fn api() { 1 }

fn triggers() { [ #{ UsesModule: "MyApp::Jobs" } ] }

fn patterns() {
    [ #{
        name: "add_job",
        query: `
(method_call_expression
  method: (_) @verb
  arguments: (list_expression . (_) @name . (_) @callback)
  (#eq? @verb "add")) @call
`,
        projections: #{ name: ["str"], callback: ["sub_params"] },
        expect: [
            #{ src: "$jobs->add(greet => sub { my ($job) = @_; });", matches: 1 },
            #{ src: "$jobs->remove('greet');", matches: 0 },
        ],
    } ]
}

fn on_match(pattern, m) {
    let name = m.captures.name.str;
    if name == () { return []; }
    let out = [ #{ Method: #{
        name: name,
        on_class: "MyApp::Jobs",
        span: m.span,
        selection_span: m.captures.name.span,
        params: [],
        is_method: true,
        return_type: #{ ClassName: "MyApp::Job" },
    } } ];
    let params = m.captures.callback.sub_params;
    if params.len() > 0 {
        out += #{ VarType: #{
            variable: params[0].name,
            at: m.captures.callback.span,
            inferred_type: #{ ClassName: "MyApp::Job" },
        } };
    }
    out
}
```

In API 2:

```rhai
fn id() { "my-jobs" }
fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "MyApp::Jobs" } ] }

fn patterns() {
    [ #{
        name: "add_job",
        query: `
(method_call_expression
  method: (_) @verb
  arguments: (_) @args
  (#eq? @verb "add")) @call
`,
        bind_args: #{ of: "args", names: #{ name: #{ from_start: 0 } } },
        projections: #{ name: ["strs"] },
        expect: [
            #{ src: "$jobs->add(greet => sub { my ($job) = @_; });", matches: 1 },
            #{ src: "$jobs->remove('greet');", matches: 0 },
        ],
    } ]
}

fn on_match(pattern, m) {
    let out = [];
    for name in m.captures.name.strs {
        out += #{ Method: #{
            name: name,
            owner: #{ Class: "MyApp::Jobs" },
            span: m.span,
            selection_span: m.captures.name.span,
            params: [],
            is_method: true,
            return_type: "MyApp::Job->new",
        } };
    }
    out
}

fn callback_contracts() {
    [ #{
        slot: #{
            target: #{ Method: #{ class: "MyApp::Jobs", name: "add" } },
            place: #{ from_start: 1 },
        },
        passes: ["MyApp::Job->new"],
    } ]
}
```

Three things changed besides the two lines at the top:

- The pattern captures the arguments whole, and `bind_args` picks the name out by position.
- The return type is Perl.
- Typing `$job` moved out of `on_match`. It's one entry in `callback_contracts()` now, and it also covers a callback held in a variable or passed as `\&name` from the same file.

## Typing `$c->db` in your own app

perl-lsp used to treat any `->resultset('Artist')` as DBIC's. It doesn't guess any more: the object has to be known to be your schema.

Often it already is. A Mojolicious helper that connects in its body needs nothing from you:

```perl
$app->helper(db => sub ($c) { state $schema = Shop::Schema->connect($dsn) });
```

If perl-lsp can't see where the schema comes from, say it in a small plugin. Save this as `.perl-lsp/shop.rhai` in your project, and restart the server:

```rhai
fn id() { "shop" }
fn api() { 2 }
fn language() { "perl" }
fn triggers() { [ "Always" ] }

fn overrides() {
    [ #{
        target: #{ Method: #{ class: "Mojolicious::Controller", name: "db" } },
        returns: "Shop::Schema->connect",
        reason: "the shop's schema",
    } ]
}
```

`class` is the class of whatever you call `db` on. In a Mojolicious controller that's `Mojolicious::Controller`, and in a Catalyst action it's `Catalyst`. The class has to be installed, or be in your project.

Everything after it follows:

| Code | Type |
| --- | --- |
| `$c->db` | `Shop::Schema` |
| `$c->db->resultset('Artist')` | `DBIx::Class::ResultSet<Shop::Schema::Result::Artist>` |
| `$c->db->resultset('Artist')->first` | `Shop::Schema::Result::Artist` |

`--plugin-check` warns that this plugin has no hook function. That's fine here: `overrides()` is all it needs.

## Things that will trip you up

- **There are two ways to count arguments.** `from_start` counts what the call writes. `$_[N]` counts what the sub receives, object included. So for a method call, `from_start: 1` and `$_[2]` are the same argument. `param_types()` is the exception: its `param` counts the way `$_[N]` does.
- **An argument after an array has no position.** In `f(@list, $x)` nobody knows where `$x` lands, so `bind_args` leaves it out.
- **You can pass a type on, but you can't look inside it.** `t.ClassName` is an error.
- **Class names are full names.** Write `"My::App::Worker"`, never `"Worker"`.
- **Rail names are shared by every plugin.** Two plugins that say `"mojo-app"` mean the same place.
- **Don't use `m` inside a closure you call on `m`'s own data.** `m.captures.name.strs.map(|name| … m.span …)` fails with "Data race detected". Use a `for` loop.

The full reference is in [PLUGIN_AUTHORING.md](PLUGIN_AUTHORING.md).
