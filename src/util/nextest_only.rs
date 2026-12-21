//! A test binary refuses to start outside nextest. The per-test budget lives
//! in nextest (`.config/nextest.toml`): plain `cargo test` runs every test
//! with no limit, so a test that went slow or quadratic passes quietly and
//! nobody hears about it until CI takes half an hour. Each test binary links
//! this file (the unit tests through `util`, each `tests/*.rs` by `#[path]`,
//! which `layering_tests::every_test_binary_refuses_to_run_unbudgeted` pins).

/// Runs before the test harness parses its arguments, so `--list` is refused
/// too. nextest sets `NEXTEST_EXECUTION_MODE` in every phase it starts a test
/// binary for (listing and running); a plain `cargo test` sets nothing.
#[ctor::ctor(unsafe)]
fn refuse_to_run_unbudgeted() {
    if std::env::var_os("NEXTEST_EXECUTION_MODE").is_some() {
        return;
    }
    eprintln!(
        "\n\x1b[1;31merror: tests run only under nextest.\x1b[0m\n\
         \n\
         Every test has a budget (.config/nextest.toml) and a test that runs past it\n\
         fails. Plain `cargo test` has no budget, so a slow test would pass silently.\n\
         \n\
         Run:   cargo nextest run [--features cpp,php,python] [FILTER]\n\
         Fuzzes (fuzz_*, unbudgeted) run with:   cargo nextest run --profile nightly\n\
         Install:   cargo install cargo-nextest --locked\n"
    );
    std::process::abort();
}
