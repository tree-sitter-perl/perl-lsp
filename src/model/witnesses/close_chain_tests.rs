//! Many systems set aside on one name: closing it leaves every one closed,
//! and each is closed inside the close of the one before.

use super::super::solver::engine as eng;
use super::*;

/// Every frame waits on one name and on no other frame, so each is a system
/// of its own. As many as a file has (Math::BigFloat's run is about 200
/// long) close on a stack a few of them would fill.
#[test]
fn many_systems_set_aside_on_one_name_close_on_a_small_stack() {
    const SYSTEMS: u32 = 400;
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            // the state holds the query's tables: it comes first
            let mut state = QueryState::new();
            for k in 1..=SYSTEMS {
                eng::defer_frame(k, InferredType::Optional(Box::new(InferredType::pending(SYSTEMS + 1, None))));
            }
            let closing = Closing { order: &crate::model::file_analysis::Unordered, index: None };
            state.solved(vec![(SYSTEMS + 1, Some(InferredType::String))], &closing);
            let left = (1..=SYSTEMS).filter(|k| eng::is_deferred(*k)).count();
            assert_eq!(left, 0, "systems left set aside");
        })
        .expect("spawn")
        .join()
        .expect("closing them must not overflow the stack");
}
