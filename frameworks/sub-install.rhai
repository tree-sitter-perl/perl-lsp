// sub-install: `install_sub({ code => sub {…}, into => 'My::Class', as => 'x' })`
// writes the sub `x` of My::Class. `into` left out is the package the call is
// in; `as` left out is the name `code` has, which is a sub declared anyway.

fn id() { "sub-install" }

fn api() { 2 }
fn language() { "perl" }

// The call is often written with its full name in a file that never says
// `use Sub::Install` (App::Cmd::Setup), so the name is the whole test.
fn triggers() { [ #{ Always: () } ] }

fn patterns() {
    [
        #{
            name: "install_sub",
            query: `
(function_call_expression
  function: (_) @verb
  arguments: (_) @args
  (#any-of? @verb
    "install_sub" "reinstall_sub"
    "Sub::Install::install_sub" "Sub::Install::reinstall_sub")) @call
`,
            bind_args: #{ of: "args", names: #{ options: #{ from_start: 0 } } },
            projections: #{ options: ["elements"] },
            expect: [
                #{ src: "Sub::Install::install_sub({ code => sub { 1 }, into => 'A', as => 'x' });", matches: 1 },
                #{ src: "install_sub({ code => sub { 1 }, as => 'x' });", matches: 1 },
                #{ src: "$class->install_sub({ x => sub { 1 } });", matches: 0 },
            ],
        },
    ]
}

fn on_match(pattern, m) {
    let options = m.captures.options;
    if options == () { return []; }
    // Each option by its key; a value is what the file says of it, unread.
    let given = #{};
    let elements = options.elements;
    for i in range(0, elements.len() / 2) {
        let key = elements[2 * i].string_value;
        if key != () { given[key] = elements[2 * i + 1]; }
    }
    if given["as"] == () || given["code"] == () { return []; }
    let name = given["as"].string_value;
    if name == () || !is_callable_sub_name(name) { return []; }

    let into = given["into"];
    let cls = if into == () || into.text == "__PACKAGE__" { m["package"] } else { into.string_value };
    if cls == () { return [#{ UnplacedSub: #{ name: name, span: m.span } }]; }

    let at = given["as"].content_span;
    if at == () { at = given["as"].span; }
    let params = as_invocant_params(given["code"].sub_params);
    if params == () { params = []; }
    [#{
        Method: #{
            name: name,
            span: at,
            selection_span: at,
            params: params,
            is_method: true,
            return_type: (),
            doc: (),
            owner: #{ Class: cls },
            display: (),
            hide_in_outline: false,
            opaque_return: false,
            outline_label: (),
            callable: given["code"].span,
            attr: (),
        }
    }]
}
