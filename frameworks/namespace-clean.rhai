// namespace::autoclean, namespace::clean: the subs a class imported are for
// its own code, so they are removed once the file is compiled and no method
// call finds them. autoclean removes every import of the package, wherever
// it is written; clean the ones written above it.

fn id() { "namespace-clean" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() {
    [ #{ UsesModule: "namespace::autoclean" }, #{ UsesModule: "namespace::clean" } ]
}

// `-except => 'a'` and `-except => [qw(a b)]` keep names; a list with no
// option is the names clean removes; the other options say nothing of what
// is kept.
fn cleaned(words) {
    let option = "";
    let kept = [];
    let named = [];
    for w in words {
        if w.starts_with("-") {
            option = w;
        } else if option == "-except" {
            kept.push(w);
        } else if option == "" {
            named.push(w);
        }
    }
    if named.len() > 0 { #{ Only: named } } else { #{ AllBut: kept } }
}

fn on_use(ctx) {
    let reach = switch ctx.module_name {
        "namespace::autoclean" => "all",
        "namespace::clean" => "above",
        _ => (),
    };
    // `no namespace::clean` spares what is written so far from a later one.
    if reach == () || ctx.negated { return []; }
    [#{ CleanImports: #{ reach: reach, names: cleaned(words(ctx.args)), span: ctx.span } }]
}
