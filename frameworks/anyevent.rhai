// anyevent: the AnyEvent functions that take a callback block first
// (`AE::cv { … }`, `fork_call { … } @args, sub { … }`). Their prototypes
// start with `&`, which no file that uses them states, so the grammar reads
// the block as an anonymous hash or an indirect object; declared here, it
// reads as the anonymous sub Perl makes of it. Each keeps its block and runs
// it later.

fn id() { "anyevent" }

fn api() { 2 }
fn language() { "perl" }

// Manifest hooks are global (consulted by name), so triggers are irrelevant.
fn triggers() { [] }

fn stubs() {
    [`
        package AE;
        sub cv(;&);

        package AnyEvent;
        sub postpone(&);
        sub post_detect(&);

        package AnyEvent::Util;
        sub fork_call(&@);
    `]
}
