// log-contextual: Log::Contextual makes its exports when it is imported, one
// per function and level, from closures that take a block first.

fn id() { "log-contextual" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { modules().map(|module| #{ UsesModule: module }) }

// The modules it ships that a file imports the same subs from.
fn modules() { ["Log::Contextual", "Log::Contextual::Easy::Default", "Log::Contextual::Easy::Package"] }

// A name ending in `S` takes one value after the block and returns it.
fn stubs() {
    modules().map(|module| {
        let text = `package ${module};`;
        for level in ["trace", "debug", "info", "warn", "error", "fatal"] {
            for f in ["log", "Dlog"] {
                text += ` sub ${f}_${level}(&@); sub ${f}S_${level}(&$);`;
            }
        }
        text
    })
}
