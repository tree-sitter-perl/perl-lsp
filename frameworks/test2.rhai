// test2: the test tools that take a block first (`lives { … }`,
// `try_ok { … } 'name'`). Their prototypes start with `&`, which no file
// that uses them states, so the grammar reads the block as an anonymous
// hash or an indirect object; declared here, the block reads as the
// anonymous sub Perl makes of it. Each runs its block once, before it
// returns, so what the block writes holds past the call; the exception
// tools catch a death in it and return.

fn id() { "test2" }

fn api() { 2 }
fn language() { "perl" }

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

// The block in argument 0 (argument 1 for `subtest`) runs once, during
// the call. Compare's `filter_items` keeps its block for the comparison,
// so it runs later and is left out.
fn callback_contracts() {
    let out = [];
    let catching = [
        ["Test2::V0", ["dies", "lives", "try_ok"]],
        ["Test2::Tools::Exception", ["dies", "lives", "try_ok"]],
        ["Test::Fatal", ["exception"]],
        ["Test::Exception", ["lives_ok", "dies_ok", "lives_and", "throws_ok"]],
    ];
    let through = [
        ["Test2::V0", ["warns", "warning", "warnings", "no_warnings", "hash", "array", "bag", "object", "meta", "meta_check", "subset"]],
        ["Test2::Tools::Warnings", ["warns", "warning", "warnings", "no_warnings"]],
        ["Test2::Tools::Compare", ["hash", "array", "bag", "object", "meta", "meta_check", "subset"]],
    ];
    for row in catching {
        for name in row[1] {
            out += once(row[0], name, 0, true);
        }
    }
    for row in through {
        for name in row[1] {
            out += once(row[0], name, 0, false);
        }
    }
    // A subtest's death is caught, reported as a failure, and the test
    // file goes on.
    for pkg in ["Test::More", "Test2::V0", "Test2::Tools::Subtest"] {
        out += once(pkg, "subtest", 1, true);
    }
    out
}

fn once(pkg, name, at, catches) {
    #{ slot: #{ target: #{ Sub: #{ "package": pkg, name: name } }, place: #{ from_start: at } },
       passes: [], when: (), runs: "once", catches: catches }
}
