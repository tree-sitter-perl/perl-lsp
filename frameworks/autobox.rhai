// autobox: for the rest of the enclosing scope, a method called on a value
// that is no object (`[1, 2]->sum`, `'x'->length`) runs a class picked for its
// kind. `no autobox` turns that off again. Which methods those classes have is
// theirs to say; this only stops a warning that the call dies.

fn id() { "autobox" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { boxing_modules().map(|m| #{ UsesModule: m }) }

// autobox, and the modules whose `import` turns it on in the importing scope.
fn boxing_modules() {
    ["autobox", "autobox::Core", "autobox::List::Util", "autobox::JSON", "Moose::Autobox", "perl5i::2", "perl5i::latest"]
}

fn on_use(ctx) {
    if !(ctx.module_name in boxing_modules()) { return []; }
    [ #{ Hint: #{ hint: "MethodsOnPlainValues", on: !ctx.negated, span: ctx.span } } ]
}
