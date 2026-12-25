// re: under `use re 'eval'`, a pattern runs the code blocks held in the
// variables it interpolates, for the rest of the enclosing scope; `no re
// 'eval'` turns that off again. The pragma's other words change no outcome.

fn id() { "re" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "re" } ] }

fn on_use(ctx) {
    if ctx.module_name != "re" || !("eval" in ctx.imports) { return []; }
    [ #{ Hint: #{ hint: "PatternsRunText", on: !ctx.negated, span: ctx.span } } ]
}
