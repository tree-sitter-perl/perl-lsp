//! `FixedState` hashes alike in every process.

use std::hash::BuildHasher;

/// A hasher seeded once per process agrees with itself for as long as one
/// test can watch it, so the hash itself is written here.
#[test]
fn the_fixed_hasher_hashes_alike_in_every_process() {
    assert_eq!(super::FixedState.hash_one("a name"), 0x4ed9965f55c0e2c);
}
