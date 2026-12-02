// mojo-hooks: `$app->hook(NAME => sub {...})` registers a callback that
// Mojolicious calls with arguments fixed by the hook's name. The table
// below says what each hook passes, so the callback's params are typed:
//
//   $app->hook(before_dispatch => sub ($c) {...})        # $c: Mojolicious::Controller
//   $app->hook(around_dispatch => sub ($next, $c) {...}) # $c, not $next
//   $app->hook(after_build_tx  => sub ($tx, $app) {...})
//
// A hook the table doesn't list (an app's own `emit_hook` names) passes
// whatever its emitter passes, so its params stay untyped.

fn id() { "mojo-hooks" }

fn api() { 2 }

fn triggers() {
    [
        #{ UsesModule: "Mojolicious::Lite" },
        #{ UsesModule: "Mojolicious" },
        #{ ClassIsa: "Mojolicious" },
        // Plugins register hooks from `register ($self, $app, $conf)`.
        #{ ClassIsa: "Mojolicious::Plugin" },
    ]
}

// Hook name → the class of each param position, from Mojolicious's
// HOOKS documentation. A position with no class (`$next`, `$args`,
// `$action`) is left out.
fn hook_params() {
    let c = "Mojolicious::Controller";
    #{
        before_command:      #{ "0": "Mojolicious::Command" },
        before_server_start: #{ "0": "Mojo::Server::Daemon", "1": "Mojolicious" },
        after_build_tx:      #{ "0": "Mojo::Transaction::HTTP", "1": "Mojolicious" },
        around_dispatch:     #{ "1": c },
        before_dispatch:     #{ "0": c },
        after_static:        #{ "0": c },
        before_routes:       #{ "0": c },
        around_action:       #{ "1": c },
        before_render:       #{ "0": c },
        after_render:        #{ "0": c },
        after_dispatch:      #{ "0": c },
    }
}

// The method call (`$app->hook(...)`), the Lite DSL verb (`hook NAME =>
// sub {...}`) and the parenthesized function form.
fn patterns() {
    [
        #{
            name: "hook_reg",
            query: `
([
  (method_call_expression
    method: (_) @verb
    arguments: (_) @args) @call
  (function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
  (ambiguous_function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
]
(#eq? @verb "hook"))
`,
            bind_args: #{ of: "args", names: ["name", "callback"] },
            projections: #{
                name: ["str"],
                callback: ["sub_params", "ref_sub_name"],
            },
            expect: [
                #{ src: "$app->hook(before_dispatch => sub ($c) { 1 });", matches: 1,
                   captures: #{ verb: "hook" } },
                #{ src: "hook before_dispatch => sub { my $c = shift; };", matches: 1 },
                #{ src: "$app->hook(after_dispatch => \\&_log);", matches: 1 },
                #{ src: "$app->hooks;", matches: 0 },
            ],
        },
    ]
}

fn on_match(pattern, m) {
    let out = [];
    let name_cap = m.captures.name;
    let cb = m.captures.callback;
    if name_cap == () || cb == () { return out; }
    let name = name_cap.str;
    if name == () { return out; }
    let table = hook_params();
    if !(name in table) { return out; }
    let classes = table[name];

    let params = cb.sub_params;
    if params == () { params = []; }
    for i in 0..params.len() {
        let key = `${i}`;
        if key in classes {
            out += #{
                VarType: #{
                    variable: params[i].name,
                    at: cb.span,
                    inferred_type: #{ ClassName: classes[key] },
                }
            };
        }
    }
    // `$app->hook(after_dispatch => \&_log)`: the named sub's params.
    if cb.ref_sub_name != () {
        for key in classes.keys() {
            out += #{
                NamedSubParamType: #{
                    sub_name: cb.ref_sub_name,
                    param_index: parse_int(key),
                    inferred_type: #{ ClassName: classes[key] },
                }
            };
        }
    }
    out
}
