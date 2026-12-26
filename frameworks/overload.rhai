// overload: `use overload '-' => \&minus` gives the class a method the
// operator runs. Perl keeps it as a method named `(-`, inherited and
// overridden like any other; the engine looks it up under that name where
// an operand is an object.

fn id() { "overload" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "overload" } ] }

fn patterns() {
    [
        #{
            name: "use_overload",
            query: `
(use_statement
  module: (_) @module
  (_) @args
  (#eq? @module "overload"))
`,
            projections: #{ args: ["args"] },
            expect: [
                #{ src: "use overload '-' => sub { 1 }, '+' => \\&add;", matches: 1 },
                #{ src: "use overload;", matches: 0 },
                #{ src: "use overloading '-' => 1;", matches: 0 },
            ],
        },
    ]
}

fn on_match(pattern, m) {
    let args = m.captures.args;
    if args == () || args.args == () { return []; }
    args = args.args;
    let out = [];
    let i = 0;
    while i + 1 < args.len() {
        let key = args[i];
        let method = args[i + 1];
        i += 2;
        // `fallback` says what Perl does with no overload; it is no method.
        if key.string_value == () || key.string_value == "fallback" { continue; }
        // A string names the method that runs.
        let named = ();
        if method.string_value != () && !method.is_callable && m["package"] != () {
            named = #{ Member: #{ owner: m["package"], name: method.string_value } };
        }
        out.push(#{ Method: #{
            name: "(" + key.string_value,
            span: key.span,
            selection_span: key.span,
            params: [],
            is_method: true,
            return_type: (),
            doc: (),
            hide_in_outline: true,
            callable: method.span,
            return_via_edge: named,
        } });
    }
    out
}
