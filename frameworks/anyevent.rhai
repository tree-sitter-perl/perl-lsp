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

fn prototypes() {
    let later = ["AnyEvent::postpone", "AnyEvent::post_detect"];
    [
        // Loading either module declares both packages' functions.
        #{ "module": "AnyEvent", prototype: ";&", names: ["AE::cv"] },
        #{ "module": "AE", prototype: ";&", names: ["AE::cv"] },
        #{ "module": "AnyEvent", prototype: "&", names: later },
        #{ "module": "AE", prototype: "&", names: later },
        #{ "module": "AnyEvent::Util", prototype: "&@", names: ["fork_call", "AnyEvent::Util::fork_call"] },
    ]
}
