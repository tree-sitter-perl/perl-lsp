// warnings: where a sub may take over a name another sub holds. `no
// warnings`, or a list naming `redefine`, says for the rest of the enclosing
// scope that a second definition is meant; `use warnings` takes it back.

fn id() { "warnings" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "warnings" } ] }

fn on_use(ctx) {
    if ctx.module_name != "warnings" { return []; }
    // `FATAL` and `NONFATAL` name how a warning ends, not which: alone they
    // are every category.
    let named = words(ctx.args).filter(|n| n != "FATAL" && n != "NONFATAL");
    if named.len() > 0 && !("redefine" in named) && !("all" in named) { return []; }
    [ #{ Hint: #{ hint: "RedefinesSubs", on: ctx.negated, span: ctx.span } } ]
}
