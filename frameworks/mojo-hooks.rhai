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
fn language() { "perl" }

// A manifest alone: core binds the callbacks, so nothing is matched here.
fn triggers() { [] }

// Hook name → the class at each param position, from Mojolicious's HOOKS
// documentation. A position with no class (`$next`, `$args`, `$action`)
// is `()`.
fn hook_passes() {
    let c = #{ ClassName: "Mojolicious::Controller" };
    let app = #{ ClassName: "Mojolicious" };
    #{
        before_command:      [ #{ ClassName: "Mojolicious::Command" } ],
        before_server_start: [ #{ ClassName: "Mojo::Server::Daemon" }, app ],
        after_build_tx:      [ #{ ClassName: "Mojo::Transaction::HTTP" }, app ],
        around_dispatch:     [ (), c ],
        before_dispatch:     [ c ],
        after_static:        [ c ],
        before_routes:       [ c ],
        around_action:       [ (), c ],
        before_render:       [ c ],
        after_render:        [ c ],
        after_dispatch:      [ c ],
    }
}

// One contract per hook name, for the method (`$app->hook(...)`) and for
// the Lite verb, which mojo-lite's import binds to the same method as a
// function. The name is the literal the call writes first.
fn callback_contracts() {
    let out = [];
    let table = hook_passes();
    for name in table.keys() {
        let targets = [
            #{ Method: #{ class: "Mojolicious", name: "hook" } },
            #{ Sub: #{ "package": "Mojolicious", name: "hook" } },
        ];
        for target in targets {
            out += #{
                slot: #{ target: target, place: #{ from_start: 1 } },
                passes: table[name],
                when: #{ place: #{ from_start: 0 }, "is": name },
            };
        }
    }
    out
}
