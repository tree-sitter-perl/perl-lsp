// test-more: tests that load what they test. `use_ok('My::Util', @names)`
// and `use ok 'My::Util'` run `use My::Util @names` in the test's own
// package, so what the module exports is there for the rest of the file.

fn id() { "test-more" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() {
    [ #{ UsesModule: "Test::More" }, #{ UsesModule: "Test::Most" }, #{ UsesModule: "ok" } ]
}

fn patterns() {
    [
        #{
            name: "use_ok_call",
            query: `
([
  (ambiguous_function_call_expression
    function: (_) @verb
    arguments: (_) @args) @site
  (function_call_expression
    function: (_) @verb
    arguments: (_) @args) @site
]
(#eq? @verb "use_ok"))
`,
            projections: #{ args: ["args", "list"], site: [] },
            expect: [
                #{ src: "use_ok('My::Util');", matches: 1 },
                #{ src: "use_ok 'My::Util', qw(a b);", matches: 1 },
                #{ src: "$t->use_ok('My::Util');", matches: 0 },
            ],
        },
    ]
}

fn import_row(loaded, names, span) {
    let symbols = [];
    for name in names {
        symbols.push(#{ local_name: name });
    }
    #{ Import: #{ module_name: loaded, imported_symbols: symbols, span: span } }
}

fn on_match(pattern, m) {
    let args = m.captures.args.args;
    if args == () || args.len() == 0 { return []; }
    // The names are every string after the module, `qw(...)` spread out.
    let names = [];
    if m.captures.args.list != () {
        for word in m.captures.args.list {
            if after(word[1], args[0].span) { names.push(word[0]); }
        }
    }
    // One call per value the fold knows: `use_ok($_) for qw(A B)`.
    args[0].string_values.map(|loaded| import_row(loaded, names, m.captures.site.span))
}

fn after(span, other) {
    span.start.row > other.end.row
        || (span.start.row == other.end.row && span.start.column >= other.end.column)
}

fn on_use(ctx) {
    if ctx.module_name != "ok" || ctx.negated { return []; }
    let names = words(ctx.args);
    if names.len() == 0 { return []; }
    let loaded = names.shift();
    [import_row(loaded, names, ctx.span)]
}
