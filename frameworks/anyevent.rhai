// anyevent: `AE::cv { … }` takes a callback block. `AnyEvent.pm` declares it,
// in `package AE`, and an installed file is found only by the name it loads
// as, so its prototype is stated here.

fn id() { "anyevent" }

fn api() { 2 }
fn language() { "perl" }

// Manifest hooks are global (consulted by name), so triggers are irrelevant.
fn triggers() { [] }

fn stubs() {
    [`
        package AE;
        sub cv(;&);
    `]
}
