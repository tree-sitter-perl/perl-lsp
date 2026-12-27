// env: `use Env qw(HOME @PATH)` ties package variables of the caller to
// %ENV. Env has its own `import` and no export list, so each word declares
// a package global of the current package, at the word itself. A word
// without a sigil is a scalar.
//
// A bare `use Env` ties every %ENV key present at runtime; that set is not
// knowable statically, so the plugin speaks only for an explicit list.

fn id() { "env" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "Env" } ] }

fn on_use(ctx) {
    if ctx.module_name != "Env" || ctx.negated { return []; }
    let out = [];
    for a in ctx.args {
        let name = a.string_value;
        if name == () { continue; }
        if !name.starts_with("$") && !name.starts_with("@") { name = "$" + name; }
        out.push(#{ PackageVariable: #{ name: name, span: a.content_span ?? a.span } });
    }
    out
}
