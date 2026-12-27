// mojo-lite: top-level route declarations in Mojolicious::Lite scripts.
//
//   get  '/users' => sub { my $c = shift; ... };
//   post '/login' => sub { ... };
//   any  '/fallback' => sub { ... };
//
// Each route registers a handler keyed by the URL path. Modeling:
//   * Handler symbol named = URL path
//   * owner = Class(current package)  (Lite scripts are usually `main`)
//   * dispatchers = ["url_for"]  (Mojo's route-name-to-URL helper)
//   * params = handler sub's signature (first param is $c:
//     Mojolicious::Controller; the handler sig stripping already
//     collapses invocant-like first args at display time)
//
// Outline surfaces every route as an EVENT symbol with its path +
// handler params. Completion for `url_for('|')` shows every known
// route in the workspace at top priority. The plugin never has to
// wire any of those features — they fall out of `SymKind::Handler`
// machinery.

fn id() { "mojo-lite" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() {
    [
        #{ UsesModule: "Mojolicious::Lite" },
    ]
}

// `use Mojolicious::Lite` monkey-patches a fixed verb set into the
// caller's package at import time. Modeling:
//
//   * Verbs that delegate to a real method elsewhere — `get`, `post`,
//     `helper`, etc. — land as synthetic `Import`s pointing at the real
//     source module (Mojolicious::Routes::Route for route verbs,
//     Mojolicious for helper/hook/plugin). Hover, gd, and sig-help
//     flow through the normal imported-function path to the real sub's
//     POD/signature/return type.
//
//   * `del` is a rename: `del '/x' => sub {}` calls `$routes->delete(...)`.
//     `ImportedSymbol::renamed("del", "delete")` gives the local name
//     the user types + the remote name the LSP looks up cross-file.
//
//   * `app` and `group` are pure closures with nowhere real to point to
//     (`sub { $app }`, a control-flow block). They stay as plugin-emitted
//     Sub symbols — `app` typed as Mojolicious so the `app->routes` chain
//     starts with intelligence; `group` bare.
//
//   * Every verb is also a keyword of Mojolicious::Lite's `use`: the
//     framework reads its arguments, and it binds whether or not the real
//     source module is resolved cross-file yet. That row goes LAST, so the
//     forwarding rows above answer hover and gd first.

// The lite topic-route DSL: file-level verbs whose `->to('#action')`
// partials inherit the controller the nearest `under(...)->to('ctrl#…')`
// set, scoped by `group { }`. Core keeps the generic frame stack; every
// NAME in the mechanism is declared right here. The SetRouteBase write
// itself is emitted by mojo-routes (the plugin that parses to-specs).
fn topic_route_dsl() {
    #{
        "module": "Mojolicious::Lite",
        "verbs": ["get", "post", "put", "delete", "del", "patch", "options",
                  "any", "websocket", "under"],
        "group_fn": "group",
    }
}


// Mojo's `Mojo::Util::camelize` (a plugin name `'foo_bar'` → class tail
// `Foo_Bar`... actually `-`→`::`, `_`→CamelCase): the convention that maps
// a `plugin 'X'` token to its class-name tail. Pure string work, owned
// here; core resolves the resulting key generically by `::`-tail. Mojo
// plugin names are already CamelCase, so this usually passes through.
fn camelize(token) {
    if token == "" { return ""; }
    let first = token[0];
    if first >= 'A' && first <= 'Z' { return token; }
    let segs = [];
    for dash_seg in token.split('-') {
        let parts = [];
        for piece in dash_seg.split('_') {
            if piece == "" { continue; }
            let lower = piece.to_lower();
            parts.push(lower[0].to_upper().to_string() + lower.sub_string(1));
        }
        segs.push(parts.reduce(|a, p| a + p, ""));
    }
    segs.reduce(|a, s| if a == "" { s } else { a + "::" + s }, "")
}

fn on_use(ctx) {
    if ctx.module_name != "Mojolicious::Lite" { return []; }
    let out = [];

    // `app` — no real sub to link to; monkey-patched `sub { $app }`.
    // Typed Sub is the one acknowledged stub; downstream chain flow
    // (`app->routes->get->to`) depends on this return type.
    out += #{
        Symbol: #{
            name: "app",
            kind: "Sub",
            span: ctx.span,
            selection_span: ctx.span,
            detail: #{
                Sub: #{
                    params: [],
                    is_method: false,
                    doc: "The Mojolicious application instance.",
                }
            },
            display: "Function",
            hide_in_outline: true,
            return_type: "Mojolicious->new",
        }
    };

    // `group` — control-flow block. No corresponding method.
    out += #{
        Symbol: #{
            name: "group",
            kind: "Sub",
            span: ctx.span,
            selection_span: ctx.span,
            detail: #{
                Sub: #{
                    params: [],
                    is_method: false,
                    doc: "Group routes so common prefixes/middlewares apply to all of them.",
                }
            },
            display: "Function",
            hide_in_outline: true,
        }
    };

    // Route verbs → Mojolicious::Routes::Route. Each `$routes->$verb(@_)`
    // internally, so the real POD/signature/return type live on Route.
    let route_same_name_verbs = [
        "get", "post", "put", "patch", "options", "any",
        "under", "websocket",
    ];
    let keywords = [#{ local_name: "app", keyword: true }, #{ local_name: "group", keyword: true }];
    let route_imports = [];
    for v in route_same_name_verbs {
        keywords += #{ local_name: v, keyword: true };
        route_imports += #{ local_name: v };
    }
    // `del` is the rename: local `del` → remote `delete` on Route.
    keywords += #{ local_name: "del", keyword: true };
    route_imports += #{ local_name: "del", remote_name: "delete" };

    out += #{
        Import: #{
            module_name: "Mojolicious::Routes::Route",
            imported_symbols: route_imports,
            span: ctx.span,
        }
    };

    // Helper/hook/plugin verbs → Mojolicious. Each `$app->$name(@_)`
    // internally; the real method is on the app class.
    let mojo_verbs = ["helper", "hook", "plugin"];
    let mojo_imports = [];
    for v in mojo_verbs {
        keywords += #{ local_name: v, keyword: true };
        mojo_imports += #{ local_name: v };
    }
    out += #{
        Import: #{
            module_name: "Mojolicious",
            imported_symbols: mojo_imports,
            span: ctx.span,
        }
    };

    out += #{
        Import: #{
            module_name: ctx.module_name,
            imported_symbols: keywords,
            span: ctx.span,
        }
    };

    out
}

// A route verb calls its action with the controller. The action sits
// anywhere among the arguments (`get '/x' => sub {…} => 'name'`,
// `get '/x' => [format => 0] => sub {…}`), so every argument holding a
// callable is one. The target is the Route method `on_use` binds each
// verb to: `del` is `delete` there.
fn callback_contracts() {
    let out = [];
    for verb in ["get", "post", "put", "patch", "options", "any", "under", "websocket", "delete"] {
        out += #{
            slot: #{ target: #{ Sub: #{ "package": "Mojolicious::Routes::Route", name: verb } }, place: #{ any: true } },
            passes: [ "Mojolicious::Controller->new" ],
            when: (),
        };
    }
    out
}

fn patterns() {
    [
        // `plugin 'Thing'` — goto-def on the name lands on the plugin
        // class's `register`. Same machinery as go-to-controller: the
        // MethodCallRef's invocant token camelizes and tail-matches
        // workspace modules, with ownership of the action (`register` —
        // every Mojolicious plugin has one) as the disambiguator.
        // Namespace-agnostic, so app-specific plugin namespaces
        // (GenericCo::App::Plugin::*) resolve the same as Mojolicious::Plugin::*.
        #{
            name: "plugin_load",
            query: `
([
  (function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
  (ambiguous_function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
]
(#eq? @verb "plugin"))
`,
            bind_args: #{ of: "args", names: #{ name: #{ from_start: 0 }, config: #{ from_start: 1 } } },
            projections: #{
                name: ["strs", "content_span"],
            },
            expect: [
                #{ src: "plugin 'Minion';", matches: 1, captures: #{ name: "'Minion'" } },
                #{ src: "plugin Minion => { Pg => $url };", matches: 1 },
                #{ src: "plugin($_) for qw/A B/;", matches: 1 },
                #{ src: "plugins('x');", matches: 0 },
            ],
        },
        // Route-declaration verbs. `under` is a middleware-ish route
        // wrapper; `websocket` registers a WS handler. Both behave like
        // handler registrations for our purposes.
        #{
            name: "route_decl",
            query: `
([
  (function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
  (ambiguous_function_call_expression
    function: (_) @verb
    arguments: (_) @args) @call
]
(#any-of? @verb "get" "post" "put" "del" "patch" "any" "under" "websocket"))
`,
            bind_args: #{ of: "args", names: #{ path: #{ from_start: 0 } } },
            projections: #{
                path: ["strs"],
                args: ["args"],
            },
            expect: [
                #{ src: "get '/users/profile' => sub { my $c = shift; };", matches: 1 },
                #{ src: "under '/admin';", matches: 1 },
                #{ src: "put('/x', sub {});", matches: 1 },
                // Intermediate default-values hash between path and handler:
                // @handler must still bind the trailing sub, not the hash.
                #{ src: "any '/*w' => {w => ''} => sub ($c) { $c->render; };", matches: 1 },
                #{ src: "getter '/x';", matches: 0 },
            ],
        },
        // Dispatchers that take a URL string and resolve to a Lite
        // route. `url_for` generates a URL for a named route;
        // `redirect_to` issues a 302 to the given path. Both make the
        // string argument a real reference to the route's Handler.
        #{
            name: "url_dispatch",
            query: `
(method_call_expression
  method: (_) @verb
  (#any-of? @verb "url_for" "redirect_to")
  arguments: (_) @args
) @call
`,
            bind_args: #{ of: "args", names: #{ path: #{ from_start: 0 } } },
            projections: #{
                path: ["strs", "content_span"],
            },
            expect: [
                #{ src: "$c->redirect_to('/login');", matches: 1 },
                #{ src: "$c->url_for('user_show');", matches: 1 },
                #{ src: "$c->render(text => 'x');", matches: 0 },
            ],
        },
    ]
}

fn on_match(pattern, m) {
    if pattern == "plugin_load" { return plugin_load_emissions(m); }
    if pattern == "url_dispatch" { return url_dispatch_emissions(m); }
    route_decl_emissions(m)
}

fn plugin_load_emissions(m) {
    let out = [];
    let name_cap = m.captures.name;
    if name_cap == () { return out; }
    let span = name_cap.content_span;
    if span == () { span = name_cap.span; }
    // Each load is what the resolver fetches and the entrypoint lint
    // reads: a bare name loads from Mojolicious::Plugin. Multi-value:
    // a lite `plugin($_) for qw/A B/` and a folded constant both
    // surface in `strs`, so record every name.
    let cfg = ();
    let config_cap = m.captures.config;
    if config_cap != () {
        cfg = #{
            at: config_cap.span,
            to: #{ target: #{ Method: #{ class: "Mojolicious::Plugin", name: "register" } }, place: #{ from_start: 1 } },
        };
    }
    for nm in name_cap.strs {
        if nm == "" { continue; }
        out += #{
            MethodCallRef: #{
                method_name: "register",
                receiver: #{ Bridged: #{ token: camelize(nm), match_mode: "tail" } },
                span: span,
            }
        };
        out += #{ "PluginLoad": #{ "name": nm, "config": cfg, "namespace": "Mojolicious::Plugin" }};
    }
    out
}

fn route_decl_emissions(m) {
    let out = [];
    let path_cap = m.captures.path;
    if path_cap == () { return out; }
    // A path the engine can't read gives no route.
    for path in path_cap.strs { out += route_emissions(m, path_cap, path); }
    out
}

fn route_emissions(m, path_cap, path) {
    let out = [];
    let fname = m.captures.verb.text;

    // Owner: the current package is the Lite app's namespace (often
    // `main` for Lite scripts). That's what url_for resolves against
    // at the framework level.
    let owner_class = m["package"];
    if owner_class == () { return out; }

    // The handler is the first argument that is a callable (`get '/x' =>
    // sub {...}`, past an optional defaults hash); a string target
    // (`get '/x' => 'Ctrl#act'`) is mojo-routes'.
    // The route handler's first positional is always the Mojolicious
    // controller; flag it so the call-site display drops it.
    let handler = ();
    let args = m.captures.args;
    if args != () {
        for a in args.args {
            if handler == () && a.is_callable { handler = a; }
        }
    }
    let params = [];
    if handler != () {
        params = as_invocant_params(handler.sub_params);
    }

    // Lite routes are framework-synthesized URL callables. The
    // HTTP verb is the registering `verb` ("get /path", "post /path"),
    // so two handlers on the same URL (the common form+submit pair)
    // don't collapse into two visually-identical outline entries.
    // Dispatch still keys on `name: path` — url_for matches on path,
    // not verb.
    //
    // Owner is `Mojolicious::Controller` (not `main` / the Lite
    // script's package): url_for/redirect_to are Controller methods,
    // and routes should be reachable from any controller in the
    // workspace. Same reasoning as mojo-routes.
    out += #{
        Handler: #{
            name: path,
            owner: #{ Class: "Mojolicious::Controller" },
            dispatchers: ["url_for", "redirect_to"],
            params: params,
            // Extent covers the whole `get '/path' => sub {…}` so the outline
            // node encloses the route body — editor sticky-scroll / breadcrumb
            // pin the route while the cursor is inside it. Selection stays the
            // path string for a precise goto anchor.
            span: m.span,
            selection_span: path_cap.span,
            display: "Route",
            verb: fname,
            hide_in_outline: false,
        }
    };

    // Bridge to Mojolicious::Controller so `for_each_entity_bridged_to(
    // "Mojolicious::Controller", ...)` — the cross-file lookup that
    // powers url_for completion in any controller — finds these route
    // Handlers. Namespace id stays keyed on the declaring package so
    // future app-scoping can still tell Lite scripts apart; the bridge
    // controls visibility.
    out += #{
        PluginNamespace: #{
            id: "mojo-lite:" + owner_class,
            kind: "routes",
            bridges: [ #{ Class: "Mojolicious::Controller" } ],
            entity_names: [path],
            decl_span: path_cap.span,
        }
    };

    out
}

fn url_dispatch_emissions(m) {
    let out = [];
    let path_cap = m.captures.path;
    if path_cap == () { return out; }
    for path in path_cap.strs { out += dispatch_emissions(m, path_cap, path); }
    out
}

fn dispatch_emissions(m, path_cap, path) {
    let out = [];
    let mname = m.captures.verb.text;

    // Owner: routes are registered under the Lite app's own package.
    // The match-site package is usually `main` (Lite) or whichever
    // controller is calling back into url_for — either way, the
    // Handlers we're pointing at live under the calling package.
    let owner_class = m["package"];
    if owner_class == () { return out; }

    // `'users#list'` names the action `list` of controller `users`: the
    // route Handler mojo-routes declares under that action reads its
    // controller at query time, so the dispatch names it as a qualifier
    // and its span covers the action alone. A path (`'/a#b'`) or a route
    // name carries no qualifier.
    let name = path;
    let qualifier = ();
    let span = path_cap.span;
    let parts = path.split("#");
    if parts.len() == 2 && parts[0] != "" && parts[1] != "" && !parts[0].contains("/") {
        let base = path_cap.content_span;
        if base != () {
            name = parts[1];
            qualifier = parts[0];
            let start = parts[0].len() + 1;
            span = subspan_cols(base, start, start + name.len());
        }
    }

    out += #{
        DispatchCall: #{
            name: name,
            dispatcher: mname,
            owner: #{ Class: owner_class },
            span: span,
            qualifier: qualifier,
        }
    };

    out
}
