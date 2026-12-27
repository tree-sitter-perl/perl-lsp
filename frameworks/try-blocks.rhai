// Error provides `try` as a sub taking blocks: each block is an anonymous
// sub with an `@_` of its own, holding what was thrown in a `with`. It
// exports subs of another package through a tag its own `import` reads, so
// their prototypes are stated here.

fn id() { "try-blocks" }

fn api() { 2 }
fn language() { "perl" }

// Manifest hooks are global (consulted by name), so triggers are irrelevant.
fn triggers() { [] }

fn stubs() {
    [`
        package Error;
        sub try(&;$);
        sub with(&;$);
        sub except(&;$);
        sub otherwise(&;$);
        sub finally(&);
    `]
}
