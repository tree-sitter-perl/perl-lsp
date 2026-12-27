// vars: `use vars qw($x @y)` is the pre-`our` declaration form. Each word
// declares a package global of the current package, at the word itself.

fn id() { "vars" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "vars" } ] }

fn on_use(ctx) {
    if ctx.module_name != "vars" { return []; }
    ctx.args.filter(|a| a.string_value != ())
        .map(|a| #{ PackageVariable: #{ name: a.string_value, span: a.content_span ?? a.span } })
}
