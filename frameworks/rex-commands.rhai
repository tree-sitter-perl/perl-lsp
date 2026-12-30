// rex-commands: Rex::Exporter leaves out the names a `-no` lists, so a class
// can have a method of that name: `use Rex::Commands -no => ['auth'];`.

fn id() { "rex-commands" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "Rex::Commands" } ] }

fn on_use(ctx) {
    if ctx.negated { return []; }
    let option = "";
    let left_out = [];
    for w in words(ctx.args) {
        if w.starts_with("-") { option = w; } else if option == "-no" { left_out.push(w); }
    }
    if left_out.len() == 0 { return []; }
    [
        // Every other name comes, as a `use` listing `!auth` brings them.
        #{ Import: #{ module_name: ctx.module_name, imported_symbols: left_out.map(|n| #{ local_name: "!" + n }), span: ctx.span } },
        // The `use` as written names the word, which Exporter would bring.
        #{ CleanImports: #{ reach: "all", names: #{ Only: left_out }, span: ctx.span } },
    ]
}
