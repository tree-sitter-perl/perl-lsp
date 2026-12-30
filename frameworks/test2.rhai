// test2: the test tools that take a block first (`lives { … }`,
// `try_ok { … } 'name'`). Each runs its block once, before it returns, so
// what the block writes holds past the call; the exception tools catch a
// death in it and return.
//
// And the class a test is about: `use Test2::Tools::Target 'My::Class'` puts
// it in the caller as `$CLASS` and `CLASS()`, or under the names given
// (`pkg => 'My::Class'`). The bundles take the same after `-target`.

fn id() { "test2" }

fn api() { 2 }
fn language() { "perl" }

// `callback_contracts` is global (consulted by name); these are for `on_use`.
fn triggers() {
    ["Test2::Tools::Target", "Test2::V0", "Test2::V1", "Test2::Bundle::Extended"].map(|m| #{ UsesModule: m })
}

fn on_use(ctx) {
    if ctx.negated { return []; }
    let given = words(ctx.args);
    let targets = [];
    if ctx.module_name == "Test2::Tools::Target" {
        if given.len() == 1 { targets.push("CLASS"); }
        if given.len() > 1 {
            for i in range(0, given.len(), 2) { targets.push(given[i]); }
        }
    } else if "-target" in given {
        targets.push("CLASS");
    }
    if targets.len() == 0 { return []; }
    let names = [];
    for t in targets { names += [#{ local_name: "$" + t }, #{ local_name: t }]; }
    [#{ Import: #{ module_name: "Test2::Tools::Target", imported_symbols: names, span: ctx.span } }]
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
