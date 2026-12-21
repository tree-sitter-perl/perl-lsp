// test2: the test tools that take a block first (`lives { … }`,
// `try_ok { … } 'name'`). Their prototypes start with `&`, which no file
// that uses them states, so the grammar reads the block as an anonymous
// hash or an indirect object; declared here, the block reads as the
// anonymous sub Perl makes of it.

fn id() { "test2" }

fn api() { 2 }

// Manifest hooks are global (consulted by name), so triggers are irrelevant.
fn triggers() { [] }

fn prototypes() {
    let exception = ["dies", "lives"];
    let warnings = ["warns", "warning", "warnings", "no_warnings"];
    let compare = ["hash", "array", "bag", "object", "meta", "meta_check", "subset", "filter_items"];
    let v0 = [];
    v0 += exception;
    v0 += warnings;
    v0 += compare;
    [
        #{ "module": "Test2::V0", prototype: "&", names: v0 },
        #{ "module": "Test2::V0", prototype: "&;$", names: ["try_ok"] },
        #{ "module": "Test2::Tools::Exception", prototype: "&", names: exception },
        #{ "module": "Test2::Tools::Exception", prototype: "&;$", names: ["try_ok"] },
        #{ "module": "Test2::Tools::Warnings", prototype: "&", names: warnings },
        #{ "module": "Test2::Tools::Compare", prototype: "&", names: compare },
        #{ "module": "Test::Fatal", prototype: "&", names: ["exception"] },
        #{ "module": "Test::Exception", prototype: "&;$", names: ["lives_ok", "dies_ok", "lives_and"] },
        #{ "module": "Test::Exception", prototype: "&$;$", names: ["throws_ok"] },
    ]
}
