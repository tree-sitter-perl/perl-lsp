// rex: `share qw($x @y)` of Rex::Shared::Var ties each variable it names in
// the calling package, which is all the declaration they get:
//
//   BEGIN { use Rex::Shared::Var; share qw(@SUMMARY); }

fn id() { "rex" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "Rex::Shared::Var" } ] }

fn patterns() {
    [
        #{
            name: "share_call",
            query: `
([
  (ambiguous_function_call_expression
    function: (_) @verb
    arguments: (_) @args) @site
  (function_call_expression
    function: (_) @verb
    arguments: (_) @args) @site
]
(#eq? @verb "share"))
`,
            projections: #{ args: ["list"], site: [] },
            expect: [
                #{ src: "share qw($x @y);", matches: 1 },
                #{ src: "share('$x', '@y');", matches: 1 },
                #{ src: "$o->share('$x');", matches: 0 },
            ],
        },
    ]
}

fn on_match(pattern, m) {
    let names = m.captures.args.list;
    if names == () { return []; }
    names.map(|word| #{ PackageVariable: #{ name: word[0], span: word[1] } })
}
