//! `FixedState` hashes alike in every process.

use std::hash::BuildHasher;

const SAY: &str = "PERL_LSP_TEST_SAY_HASH";

/// Two processes, since a hasher seeded once per process agrees with itself
/// for as long as one test can watch it.
#[test]
fn the_fixed_hasher_hashes_alike_in_every_process() {
    let here = super::FixedState.hash_one("a name");
    if std::env::var_os(SAY).is_some() {
        println!("hash={here};");
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "solver::fixed_state_tests::the_fixed_hasher_hashes_alike_in_every_process", "--nocapture"])
        .env(SAY, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains(&format!("hash={here};")), "this process hashed to {here}, another said: {said}");
}
