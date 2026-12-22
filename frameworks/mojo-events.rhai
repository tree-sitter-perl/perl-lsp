// mojo-events: first-class Mojo::EventEmitter wire-ups / emit sites.
//
//   * ->on / ->once / ->subscribe   emit a Handler symbol for the event
//     name (stacked — each wire-up is its own registration) AND a
//     DispatchCall ref so `references` on the name reaches here.
//   * ->emit / ->unsubscribe / ->has_subscribers / ->catch  emit a
//     DispatchCall ref only. Cursor on the event name → goto-def jumps
//     to the nearest Handler, references shows every wire-up + emit.
//
// The Handler/DispatchCall types are part of the core file-analysis
// model (not HashKey-overloaded), so every downstream LSP feature
// (hover, sig help, ref, rename, workspace symbol) composes without
// any mojo-events-specific branching.
//
// The verb set and the arg shape live in the `patterns()` query
// (docs/prompt-plugin-queries.md); the core only computes the
// projections this pattern declares, and only for actual matches.
// `on_match` owns the semantics — no verb if-chain, no positional
// arg digging.

fn id() { "mojo-events" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() {
    [
        #{ ClassIsa: "Mojo::EventEmitter" },
        // Event wire-ups also happen inside Mojo plugins subscribing to an
        // emitter they hold (`$app->minion->on(worker => ...)` in a plugin's
        // `register`). The plugin package isn't itself an EventEmitter, so
        // this trigger opens the door there. The handler's owner is the
        // receiver's class, read where the file is read; a receiver nothing
        // types owns its handlers under no class, so a stray `$x->on('e',
        // sub)` matches no `emit`.
        #{ ClassUnder: "Mojolicious::Plugin" },
    ]
}

fn patterns() {
    [
        #{
            name: "event_call",
            // A single-arg call carries the literal directly under
            // `arguments:`; multi-arg calls wrap a `list_expression` —
            // hence the alternation. The bare-arg alternatives
            // enumerate name-shaped kinds only, so `->catch(sub {…})`
            // stays unmatched (same decline as the old hook's
            // string_value check).
            query: `
(method_call_expression
  invocant: (_) @recv
  method: (_) @verb
  (#any-of? @verb "on" "once" "subscribe"
                  "emit" "unsubscribe" "has_subscribers" "catch")
  arguments: (_) @args
) @call
`,
            bind_args: #{ of: "args", names: #{ event: #{ from_start: 0 }, callback: #{ from_start: 1 } } },
            receiver: "recv",
            projections: #{
                event: ["str", "content_span"],
                callback: ["sub_params", "callable_edge"],
            },
            expect: [
                #{ src: "$e->on('ready', sub { my ($s) = @_; });", matches: 1 },
                #{ src: "$e->emit('ready');", matches: 1 },
                #{ src: "$e->emit(ready => 1);", matches: 1 },
                #{ src: "$e->off('x');", matches: 0 },
            ],
        },
    ]
}

// Shared resolver: name + owner + tight span around the name argument.
// Returns () when the call isn't eligible (dynamic name). The owner is
// the class of the call's receiver, which core reads with the index in
// hand: the emitter is often another file's (`$app->minion`).
fn resolve_event(m) {
    let ev = m.captures.event;
    if ev == () { return (); }

    let name = ev.str;
    if name == () { return (); }

    // Prefer the string-content span (inside the quotes) so rename rewrites
    // just `connect`, not `'connect'` (a bareword replacement would strip the
    // quotes). A const-folded name (`$evt`) has no content span; its capture
    // span is the variable token — `refs_to` flags that site non-rewritable so
    // rename skips it (no literal to rewrite) while references still sees it.
    let nspan = ev.content_span;
    if nspan == () { nspan = ev.span; }

    #{
        name: name,
        owner: #{ Receiver: #{ at: m.captures.recv.span } },
        name_span: nspan,
    }
}

fn on_match(pattern, m) {
    let out = [];
    let verb = m.captures.verb.text;

    let is_register = verb == "on" || verb == "once" || verb == "subscribe";

    let ev = resolve_event(m);
    if ev == () { return out; }

    // Every call-site is a reference — emit and unsubscribe sites as well
    // as wire-ups. References on the handler name return all of them.
    out += #{
        DispatchCall: #{
            name: ev.name,
            dispatcher: verb,
            owner: ev.owner,
            span: ev.name_span,
            // An emit passes its handlers the arguments after the event.
            args: if verb == "emit" { #{ After: m.captures.event.span } } else { () },
        }
    };

    // Registering verbs stamp a Handler def. Handler params come from
    // the handler sub's signature (the `sub_params` projection on the
    // callback capture — sig syntax or `my (...) = @_`).
    if is_register {
        let params = [];
        let cb = m.captures.callback;
        if cb != () {
            // Mojo::EventEmitter passes the emitter as the callback's
            // first positional. The param list is otherwise verbatim
            // from the handler sub; `as_invocant_params` flags just
            // position 0 so sig help drops it at display time.
            params = as_invocant_params(cb.sub_params);
        }

        out += #{
            Handler: #{
                name: ev.name,
                owner: ev.owner,
                dispatchers: ["emit"],
                params: params,
                callable: if cb == () { () } else { cb.callable_edge },
                // Extent covers the whole `on(name => sub {…})` so the outline
                // node encloses the handler body — editor sticky-scroll /
                // breadcrumb pin the event while the cursor is inside it.
                span: m.span,
                selection_span: ev.name_span,
                verb: verb,
            }
        };

        // Mojo::EventEmitter passes the emitter as the callback's first
        // positional: it holds the receiver's value, typed where asked.
        if params.len() >= 1 && cb != () {
            out += #{
                VarHolds: #{
                    variable: params[0].name,
                    at: cb.span,
                    value: m.captures.recv.span,
                }
            };
        }
    }

    out
}
