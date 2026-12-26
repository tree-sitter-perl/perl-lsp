// The modules that provide `try` as a sub taking blocks: each block is an
// anonymous sub with an `@_` of its own, holding what was thrown in a
// `catch` or a `with`.

fn id() { "try-blocks" }

fn api() { 2 }
fn language() { "perl" }

// Manifest hooks are global (consulted by name), so triggers are irrelevant.
fn triggers() { [] }

fn stubs() {
    [`
        package Try::Tiny;
        sub try(&;@);
        sub catch(&;@);
        sub finally(&;@);

        package Error;
        sub try(&;$);
        sub with(&;$);
        sub except(&;$);
        sub otherwise(&;$);
        sub finally(&);
    `]
}
