// mojo-routes: `$r->get('/path')->to('Controller#action')` binds a URL
// pattern to a controller method. The `'Controller#action'` string is a
// real cross-file method reference hiding inside string data — gd on
// it should jump to Controller::action, gr on Controller::action should
// surface this route as a caller.
//
// This is the first plugin that consumes a string arg as a METHOD
// REFERENCE rather than a Handler name. Two different flavors of
// string-to-semantics — that's why the abstractions stay split:
//   * `->emit('name', ...)` → DispatchCall → Handler (string-dispatched)
//   * `->to('Controller#action')` → MethodCallRef → regular Method
//
// Triggers on any package that looks like a Mojolicious app/controller
// — the route builder is `Mojolicious::Routes::Route` but the call
// site is usually inside the app's startup. For a first pass, fire on
// `use Mojolicious` families and Lite.

fn id() { "mojo-routes" }

fn api() { 1 }

// Mojo's `Mojo::Util::camelize`, the convention that turns a route
// controller TOKEN into a class-name tail: `-` segments become `::`,
// `_` segments CamelCase (`ucfirst lc` each piece). `login` → `Login`,
// `sales_reports` → `SalesReports`, `integrations-ads_api` →
// `Integrations::AdsApi`. Already-CamelCase input passes through. This is
// pure string work, so it lives here in the plugin that owns the
// convention — core never camelizes; it just resolves the resulting
// class key by `::`-tail (the bridge's `match: "tail"`).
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

fn triggers() {
    [
        #{ UsesModule: "Mojolicious::Lite" },
        #{ UsesModule: "Mojolicious" },
        #{ ClassIsa: "Mojolicious" },
        #{ ClassIsa: "Mojolicious::Controller" },
    ]
}

// Static return-type assertions for sub/methods inference can't reach.
// Read once at plugin load, applied at every build's post-pass — see
// `Builder::apply_type_overrides`. Trigger-independent: the override
// for `Mojolicious::Routes::Route::_route` fires whenever the home
// module is built, even though `_route` doesn't appear inside a
// triggered package.
//
// Why `_route`: it returns `$self` via an `@_`-shift / array-slice
// pattern that the inference engine doesn't model. Without this, every
// chained route builder (`$r->_route('GET')->to('...')->name('...')`)
// loses its receiver type after the first hop and the rest of the
// chain stops resolving.
// Every route-builder verb returns a `Mojolicious::Routes::Route` (the
// child route for `get`/`any`/`under`/…, `$self` for the fluent
// `to`/`name`/`over`/…). They're declared here, not inferred, because
// the real bodies live in external Mojolicious (@INC) and route via
// `_route`/`add_child` through @_-shift / array-slice patterns the
// engine doesn't model — so without these the receiver loses its Route
// type after the first hop and a partial `->to('#action')` never gets a
// brand to inherit from. `apply_type_overrides` publishes each as a
// class-keyed `Member` fact, so the chain types even when
// Mojolicious isn't indexed (rule #8: the framework plugin owns the
// rule; core dispatches it generically — no verb name-allowlist in core,
// rule #10). `routes` on the app/controller surface hands back the root
// Route that seeds the whole chain.
fn route_method_override(class, name, return_class, reason) {
    #{
        target: #{ Method: #{ class: class, name: name }},
        return_type: #{ ClassName: return_class },
        reason: reason,
    }
}

fn overrides() {
    let route_verbs = [
        "_route", "route", "any", "get", "post", "put", "patch", "delete",
        "options", "under", "to", "name", "websocket", "bridge", "via",
        "over", "requires", "methods", "add_child",
    ];
    let reason = "Mojolicious route builder returns a Route ($self / child); bodies live in @INC and shift @_";
    let out = [];
    // The verb surface lives on `Mojolicious::Routes::Route` and the
    // router `Mojolicious::Routes` (which `isa` Route in real Mojo).
    // Declared on BOTH so the chain types even when Mojolicious isn't
    // indexed — without an indexed copy there are no inheritance edges
    // to carry the verbs down from Route to the router.
    // On a Route the verbs return the receiver (`$self` for `to`, a child
    // for the rest), marks included: a child inherits its parent's
    // defaults by carrying its brand. The router is the unbranded root,
    // so its verbs hand back a plain Route. `ReceiverOr` keeps the
    // receiver-less call (the lite `under(...)` import) typed as Route.
    for v in route_verbs {
        out += #{
            target: #{ Method: #{ class: "Mojolicious::Routes::Route", name: v }},
            return_type: #{ ReceiverOr: #{ ClassName: "Mojolicious::Routes::Route" } },
            reason: reason,
        };
        out += route_method_override("Mojolicious::Routes", v, "Mojolicious::Routes::Route", reason);
    }
    // The chain root: `$app->routes` / `$c->routes` hand back the
    // top-level router (`Mojolicious::Routes`, NOT an individual Route —
    // forcing Route here would mistype the container). This is what
    // seeds `my $r = $self->routes; $r->any(...)` so the brand chain can
    // start. Real indexed Mojo declares the same; the override makes it
    // hold without a vendored copy.
    out += route_method_override("Mojolicious", "routes", "Mojolicious::Routes",
        "Mojolicious app `routes` accessor returns the top-level router");
    out += route_method_override("Mojolicious::Controller", "routes", "Mojolicious::Routes",
        "Mojolicious controller `routes` accessor returns the top-level router");
    // Framework-assigned attrs: `has [qw(app tx)]` and friends are
    // declared with NO default/isa (the framework assigns them at
    // dispatch), so the synthesized accessors carry no return type and
    // chains die at the first hop. Declared here as overrides — the
    // same trick as the route verbs above — so `$c->app->…`,
    // `$c->tx->…`, `$plugin_app->…` type with or without an indexed
    // Mojo source tree.
    let assigned = [
        ["Mojolicious::Controller", "app", "Mojolicious"],
        ["Mojolicious::Controller", "tx", "Mojo::Transaction::HTTP"],
        ["Mojolicious::Plugin", "app", "Mojolicious"],
        ["Mojo::Server", "app", "Mojolicious"],
        ["Mojolicious", "ua", "Mojo::UserAgent"],
        ["Mojolicious::Controller", "ua", "Mojo::UserAgent"],
        ["Mojo::UserAgent", "transactor", "Mojo::UserAgent::Transactor"],
        // req/res delegate through $tx in real source (`sub req {
        // shift->tx->req }`); declared on BOTH the controller and the
        // transaction (route-verbs pattern) so the chain types without
        // an indexed Mojo tree, and `$tx->req->…` works wherever a
        // transaction shows up (ua callbacks, hooks, proxies).
        ["Mojolicious::Controller", "req", "Mojo::Message::Request"],
        ["Mojolicious::Controller", "res", "Mojo::Message::Response"],
        ["Mojo::Transaction", "req", "Mojo::Message::Request"],
        ["Mojo::Transaction", "res", "Mojo::Message::Response"],
        ["Mojo::Transaction::HTTP", "req", "Mojo::Message::Request"],
        ["Mojo::Transaction::HTTP", "res", "Mojo::Message::Response"],
    ];
    for a in assigned {
        out += route_method_override(a[0], a[1], a[2],
            "framework-assigned attr (has with no default; set at dispatch)");
    }
    out
}

// `register($self, $app, $conf)` — the contract method every
// Mojolicious plugin implements; the framework passes the app. $conf's
// call-site shape is future work (long-distance param typing).
// `$app->plugin('X')` LOADS X — recognized core-side, trigger-
// independently (the cascade is in Mojolicious::Plugin files no Mojo
// trigger matches). receiver_class is the honest app type; the load
// fact is a lint-suppression signal, recorded liberally.
fn load_verbs() {
    [ #{ verb: "plugin", receiver_class: "Mojolicious", name_arg_index: 0 } ]
}

fn param_types() {
    [
        #{ method: "register", in_role: "Mojolicious::Plugin", param: 1,
           type_class: "Mojolicious" },
        // $conf: typed from whatever the loader call passed
        // (`plugin 'X', {...}` — the PluginLoad fact carries the arg
        // span). HashRef is the no-caller static fallback;
        // structure-dominates-rep prefers the gathered shape.
        #{ method: "register", in_role: "Mojolicious::Plugin", param: 2,
           type_class: "HashRef", from_loader_config: true },
    ]
}

// A route is a first-class thing — it has identity (the `Controller#action`
// pair), an owning app/package, and a target method. Emitting only the
// MethodCallRef would make routes "just a ref into Users.pm" which is
// wrong on two counts:
//   * the route has no presence in the outline / workspace symbols
//   * `gr` on Users::list misses route declarations that target it
//     (fixable via the MethodCallRef alone, but only one side of the pair)
//
// So each `->to(...)` emits TWO things:
//   1. MethodCallRef  — the cross-file link into the target method
//      (goto-def, hover, rename on the string argument all compose via
//      the normal method-resolution path).
//   2. Handler        — the route itself, symbolic. `name` is the
//      `Controller#action` identity, `owner` is the current package
//      (where the route is declared), `dispatchers` includes `url_for`
//      so completion offers registered routes. Outline + workspace
//      symbol + workspace rename now see routes as entities.
//
// Mirrors mojo-lite's model where top-level `get '/path' => sub {}` also
// emits a Handler — same abstraction, different syntactic flavor.

// Build and return the two-emission array for a route: the target
// MethodCallRef + the route-as-thing Handler. Called when both the
// controller and action have been resolved from either call shape.
fn route_emissions(controller, action, span, current_package, verb) {
    let items = [];
    if controller == "" || action == "" { return items; }

    // (a) cross-file method reference. The controller is a route TOKEN
    // (`'users'`, `'integrations-ads_api'`), not a Perl receiver. Apply
    // Mojo's camelize convention HERE (the plugin owns it) to get the
    // class-name tail, and mark it `bridged: "tail"` so core stores
    // `Invocant::Bridged` (never frozen as a class) and resolves it
    // generically by `::`-tail at query time. Tail is opt-in: the token
    // drops the controller namespace, so an exact match wouldn't find it.
    items += #{
        MethodCallRef: #{
            method_name: action,
            invocant: camelize(controller),
            span: span,
            invocant_span: (),
            bridged: "tail",
        }
    };

    // (b) route-as-thing Handler, owned by Mojolicious::Controller.
    // Mojo's url_for/redirect_to are Controller methods that resolve
    // against a global routes table — so a controller of ANY subclass
    // reaches the same routes. Owning on Controller (not the declaring
    // package) lets `$c->url_for(...)` inside a sibling controller
    // find routes registered in the app file. Not yet app-scoped —
    // once we distinguish multiple apps in a workspace, owners can
    // narrow to the specific app.
    //
    // Display is `Action`, not `Route` — this emission represents the
    // controller action bound by `->to('Users#list')`, not the route
    // itself. No request body lives at this source site; it's a
    // cross-reference into Users::list. Surfacing as `to
    // Users#list` in the outline keeps it visually distinct from
    // `get /path` entries (mojo-lite terminal handlers), which DO
    // carry a body.
    let owner_class = "Mojolicious::Controller";
    let handler_name = controller + "#" + action;
    items += #{
        Handler: #{
            name: handler_name,
            owner: #{ Class: owner_class },
            dispatchers: ["url_for", "redirect_to"],
            params: [],
            span: span,
            selection_span: span,
            display: "Action",
            verb: verb,
            hide_in_outline: false,
        }
    };

    // Register the route into the Mojolicious::Controller routes
    // namespace. Bridge to Controller so `for_each_entity_bridged_to(
    // "Mojolicious::Controller", ...)` sees every route Handler in the
    // workspace — that's what powers `$c->url_for('|')` completion in
    // ANY controller. Namespace id stays keyed to the declaring
    // package so multi-app workspaces track each app's routes
    // separately for future app-scoping; the bridge is what controls
    // visibility.
    items += #{
        PluginNamespace: #{
            id: "mojo-routes:" + current_package,
            kind: "routes",
            bridges: [ #{ Class: "Mojolicious::Controller" } ],
            entity_names: [handler_name],
            decl_span: span,
        }
    };

    items
}

// `$r->get('/path')->to('Ctrl#act')->name('users_list')` — the
// `->name()` call gives the route a symbolic handle that users then
// pass to `url_for`/`redirect_to`. By the time the plugin sees this
// call the route builder chain has already typed, but we can't
// reliably walk backward to confirm. Pragmatic: in a Mojolicious-ish
// package, treat every `->name('X')` with a single string arg as a
// route-name registration. If the user happens to call `.name()` on
// something that isn't a route, url_for completion will offer an
// extra name — minor false positive, not a regression.
fn emit_route_name(m, name, span) {
    // Handler owned by Mojolicious::Controller (same reasoning as
    // route_emissions): url_for/redirect_to are Controller methods
    // that hit a global routes table, so the Handler belongs on the
    // shared base, not the declaring package.
    let owner_class = "Mojolicious::Controller";
    let decl_pkg = if m["package"] == () { "main" } else { m["package"] };
    let items = [];
    items += #{
        Handler: #{
            name: name,
            owner: #{ Class: owner_class },
            dispatchers: ["url_for", "redirect_to"],
            params: [],
            span: span,
            selection_span: span,
            display: "Route",
            verb: m.captures.verb.text,
            hide_in_outline: false,
        }
    };
    items += #{
        PluginNamespace: #{
            id: "mojo-routes:" + decl_pkg,
            kind: "routes",
            bridges: [ #{ Class: "Mojolicious::Controller" } ],
            entity_names: [name],
            decl_span: span,
        }
    };
    items
}

// Read the inherited controller off the receiver: its brand (the marks
// `to_brand` laid on an ancestor `->to('ctrl#')`), else the replayed
// topic base for a lite verb-call receiver. `()` when neither has one
// (a plain root, or a non-route receiver): a partial on it degrades
// quietly (no controller, no emission).
fn inherited_controller(m) {
    let recv = m.captures.recv;
    if recv == () { return (); }
    for pair in recv.brand {
        if pair[0] == "controller" { return pair[1]; }
    }
    recv.topic_base
}

// The defaults a `->to(...)` call sets, as marks: a leading
// `'ctrl#act'` sets the controller (an empty half inherits it), then the
// `key => value` tail sets `controller` and stash keys. `action` is per
// route and never inherited, so it is not a mark.
fn to_marks(args) {
    let set = [];
    if args.len() < 1 { return set; }
    let start = 0;
    let first = args[0].value_shape.Str;
    if first != () && first.contains("#") {
        let parts = first.split("#");
        if parts[0] != "" { set += [["controller", parts[0]]]; }
        start = 1;
    }
    for p in classified_pairs(args, start) {
        if p.key == "action" || p.value.Str == () { continue; }
        let kept = [];
        for e in set { if e[0] != p.key { kept += [e]; } }
        set = kept;
        set += [[p.key, p.value.Str]];
    }
    set
}

// Pull `controller`/`action` (+ the action's goto-def span) from a route
// keyval tail. `start` is 1 to skip a leading `'ctrl#act'` target string,
// 0 for the pure long form — Mojo lets stash pairs follow the target
// (`->to('a#', action => 'b', section => 'x')`), so the walk MUST begin
// after the head, not swallow it. Stash keys we don't model are ignored;
// `()` for a field that didn't appear so the caller keeps whatever the
// target string already gave it.
fn route_keyvals(args, start) {
    let controller = ();
    let action = ();
    let action_span = ();
    for p in classified_pairs(args, start) {
        if p.key == "controller" {
            if p.value.Str != () { controller = p.value.Str; }
        } else if p.key == "action" {
            if p.value.Str != () {
                action = p.value.Str;
                action_span = if p.value_content_span != () {
                    p.value_content_span
                } else {
                    p.value_span
                };
            }
        }
    }
    #{ controller: controller, action: action, action_span: action_span }
}

// All arms live on the pattern seam. `to_brand`, `plugin` and `name` are
// walk-phase; `to_route` is FOLD-phase: its `brand` projection reads the
// receiver's marks, which only settle with the fold, and its
// `SetRouteBase` emissions feed the replayed topic-route base that later
// matches' `topic_base` projections read (document-order dispatch is the
// fold phase's contract).
fn patterns() {
    [
        #{
            name: "to_brand",
            query: `
(method_call_expression
  method: (_) @verb (#eq? @verb "to")
  arguments: (_) @args
) @site
`,
            projections: #{
                args: ["args"],
            },
            expect: [
                #{ src: "$r->any('/a')->to('a#');", matches: 1 },
                #{ src: "$r->to;", matches: 0 },
            ],
        },
        #{
            name: "to_route",
            phase: "fold",
            query: `
(method_call_expression
  invocant: (_) @recv
  method: (_) @verb (#eq? @verb "to")
  arguments: (_) @args
) @call
`,
            projections: #{
                recv: ["brand", "topic_base", "call_name"],
                args: ["args"],
            },
            expect: [
                #{ src: "$r->get('/users')->to('users#list');", matches: 1 },
                #{ src: "get('/x')->to('#partial');", matches: 1 },
                #{ src: "$r->to(controller => 'Users', action => 'list');", matches: 1 },
                #{ src: "$r->to;", matches: 0 },
            ],
        },
        // `$app->plugin('Thing')` — the OO spelling of the lite
        // `plugin` verb; same register-anchored resolution (mojo-lite
        // owns the bare-DSL spelling).
        #{
            name: "plugin_load",
            query: `
(method_call_expression
  method: (_) @verb (#eq? @verb "plugin")
  arguments: [
    (list_expression . (_) @name)
    (string_literal) @name
    (interpolated_string_literal) @name
    (scalar) @name
    (bareword) @name
  ]
) @call
`,
            projections: #{
                name: ["str", "content_span"],
            },
            expect: [
                #{ src: "$app->plugin('Minion');", matches: 1 },
                #{ src: "$self->plugin(Config => { file => 'app.conf' });", matches: 1 },
                #{ src: "$app->plugins;", matches: 0 },
            ],
        },
        // `->name('users_list')` — a route-name registration. Exactly
        // one arg (the bare alternatives can't match a list), matching
        // the old `args.len() != 1` gate structurally.
        #{
            name: "route_name",
            query: `
(method_call_expression
  method: (_) @verb (#eq? @verb "name")
  arguments: [
    (string_literal) @rname
    (interpolated_string_literal) @rname
    (scalar) @rname
    (bareword) @rname
  ]
) @call
`,
            projections: #{
                rname: ["str", "content_span"],
            },
            expect: [
                #{ src: "$r->get('/x')->name('users_list');", matches: 1 },
                #{ src: "$r->name('a', 'b');", matches: 0 },
            ],
        },
    ]
}

fn on_match(pattern, m) {
    let out = [];

    if pattern == "to_route" { return to_route_emissions(m); }

    if pattern == "to_brand" {
        let args_cap = m.captures.args;
        if args_cap == () { return out; }
        let set = to_marks(args_cap.args);
        if set.len() == 0 { return out; }
        out += #{ Brand: #{
            at: m.captures.site.span,
            on_class: "Mojolicious::Routes::Route",
            set: set,
        }};
        return out;
    }

    if pattern == "plugin_load" {
        let name_cap = m.captures.name;
        if name_cap == () { return out; }
        let name = name_cap.str;
        if name == () || name == "" { return out; }
        let span = name_cap.content_span;
        if span == () { span = name_cap.span; }
        out += #{
            MethodCallRef: #{
                method_name: "register",
                invocant: camelize(name),
                span: span,
                invocant_span: (),
                bridged: "tail",
            }
        };
        // "You loaded it" — same as the lite arm: record the
        // load so the resolver pulls the plugin AND the
        // entrypoint-scan lint sees the load fact. Default
        // namespace guess for short names; the lint
        // tail-matches, so app-custom namespaces
        // (GenericCo::App::Plugin::*) count as loaded too.
        if !name.contains("::") {
            out += #{ "SyntheticUse": #{ "module": "Mojolicious::Plugin::" + name, "args": [], "imports": [], "span": span }};
        } else {
            out += #{ "SyntheticUse": #{ "module": name, "args": [], "imports": [], "span": span }};
        }
        // The load FACT (PluginLoad) is recorded core-side,
        // trigger-independently: the nested-plugin cascade runs
        // in Mojolicious::Plugin files no Mojo trigger sees. See
        // `load_verbs()` + `Builder::record_plugin_loads`.
        return out;
    }

    // route_name
    let name_cap = m.captures.rname;
    if name_cap == () { return out; }
    let name = name_cap.str;
    if name == () || name == "" { return out; }
    // Use the string_content span — captured from the `string_content`
    // tree node, so it's already quote-free regardless of literal
    // flavor (`'x'`, `"x"`, `q{x}`, `qq!x!`, heredoc). `content_span`
    // is `()` when the arg isn't a string literal or is empty; fall
    // back to full span in that case.
    let inner_span = name_cap.content_span;
    if inner_span == () { inner_span = name_cap.span; }
    emit_route_name(m, name, inner_span)
}

fn to_route_emissions(m) {
    let out = [];

    let args_cap = m.captures.args;
    if args_cap == () { return out; }
    let args = args_cap.args;
    if args.len() < 1 { return out; }

    // Short form: `'Controller#action'`. Narrow the MethodCallRef span
    // to just the action-name portion so mid-string completion
    // (core-side) can use `source[span_start..cursor]` as the typed
    // prefix directly, without any `#`-aware logic in the core.
    //
    // We subspan INTO the `content_span` (which excludes quote
    // delimiters), not the outer arg span. Offsets are into the
    // string's content, not the raw literal — so a `q{Users#list}`
    // or heredoc-bodied arg works the same as `'Users#list'`.
    let first = args[0].value_shape.Str;
    if first != () && first.contains("#") {
        let parts = first.split("#");
        if parts.len() == 2 {
            let controller = parts[0];
            let action = parts[1];
            // Span math is into the ORIGINAL literal — the `#` sits
            // right after the literal's controller substring (length 0
            // for a partial `'#action'`), regardless of what the
            // controller is later inherited to be. Capture it before
            // overwriting `controller` with the inherited value.
            let lit_controller_len = controller.len();
            // Partial target `'#action'`: the controller half is empty,
            // inherited from a parent `->to('ctrl#')` down the builder
            // chain. The brand on the receiver value carries it.
            // `route_emissions`
            // still early-returns if BOTH stay empty (unresolvable).
            if controller == "" {
                let inh = inherited_controller(m);
                if inh != () { controller = inh; }
            }
            let base = args[0].content_span;
            if base != () {
                // `#` is right after the literal's controller substring
                // in the content; action starts one column past that.
                let action_start = lit_controller_len + 1;
                let action_end   = action_start + action.len();
                let action_span = subspan_cols(base, action_start, action_end);
                // `->to('ctrl#', action => 'name', …)`: the target string
                // sets the controller but defers the action to a trailing
                // keyval. Pull it (and a controller override) from the
                // pairs that follow the first arg. The string-derived
                // action wins when present; this only fills the gaps.
                if action == "" {
                    let kv = route_keyvals(args, 1);
                    if kv.action != () {
                        action = kv.action;
                        action_span = kv.action_span;
                    }
                    if kv.controller != () { controller = kv.controller; }
                }
                let ems = route_emissions(controller, action, action_span, m["package"], m.captures.verb.text);
                // Lite `under(...)->to('ctrl#…')` also WRITES the topic
                // base following sibling routes inherit. The receiver's
                // call name is a generic core fact; "under" is ours.
                if m.captures.recv.call_name == "under" && controller != "" {
                    ems += #{ "SetRouteBase": #{ "controller": controller } };
                }
                return ems;
            }
        }
    }

    // Long form: `->to(controller => 'Users', action => 'list')`.
    // `content_span` gives us the action string's contents directly —
    // no quote math needed.
    let kv = route_keyvals(args, 0);
    if kv.action_span != () {
        let controller = if kv.controller == () { "" } else { kv.controller };
        // Same inheritance as the short form: a long-form target with
        // an `action` but no `controller` reads the inherited one.
        if controller == "" {
            let inh = inherited_controller(m);
            if inh != () { controller = inh; }
        }
        return route_emissions(controller, kv.action, kv.action_span, m["package"], m.captures.verb.text);
    }

    out
}
