// strict: where every variable must be declared, and where a string may
// stand for a reference. `use strict` with no list or a list naming `vars`
// turns declarations on for the rest of the enclosing scope, one naming
// `refs` turns symbolic references off, `no strict` likewise turns them
// the other way, and a module that imports strict into its caller does
// both at its `use`.

fn id() { "strict" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "strict" } ] }

// Modules whose `import` turns strict on in the importing scope.
fn strict_importers() {
    [
        "Moo", "Moo::Role", "Moose", "Moose::Role", "Mouse", "Mouse::Role",
        "Role::Tiny", "Mojo::Base", "Mojolicious::Lite", "Dancer", "Dancer2",
        "common::sense", "Modern::Perl", "strictures", "Test2::V0",
    ]
}

fn rule(required, span) {
    #{ RequireDeclaration: #{ required: required, span: span } }
}

fn symbolic(on, span) {
    #{ Hint: #{ hint: "SymbolicRefs", on: on, span: span } }
}

fn on_use(ctx) {
    if ctx.module_name == "strict" {
        let asked = words(ctx.args);
        let all = asked.len() == 0;
        let out = [];
        if all || "vars" in asked {
            out.push(rule(!ctx.negated, ctx.span));
        }
        if all || "refs" in asked {
            out.push(symbolic(ctx.negated, ctx.span));
        }
        return out;
    }
    if !ctx.negated && ctx.module_name in strict_importers() {
        return [rule(true, ctx.span), symbolic(false, ctx.span)];
    }
    []
}
