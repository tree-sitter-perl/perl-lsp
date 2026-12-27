//! Many systems set aside on one name: closing it leaves every one closed,
//! and each is closed inside the close of the one before.

use super::super::solver::engine as eng;
use super::*;

/// Every frame waits on one name and on no other frame, so each is a system
/// of its own. Closing one inside another overflows this stack at about 80
/// of them unless each close asks for headroom.
#[test]
fn many_systems_set_aside_on_one_name_close_on_a_small_stack() {
    const SYSTEMS: u32 = 100;
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            // the state holds the query's tables: it comes first
            let mut state = QueryState::new(None);
            for k in 1..=SYSTEMS {
                eng::defer_frame(k, InferredType::Optional(Box::new(InferredType::pending(SYSTEMS + 1))));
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

/// A value names thirty unknowns, stepped one after another. It is put in
/// again at each step, and stays listed once under each unknown it still
/// names: listed again each time, the last step would read it 2^29 times.
#[test]
fn a_value_put_in_again_is_listed_once_under_each_name() {
    use crate::model::file_analysis::{Held, ListForm, Seq, Unordered};
    const NAMES: u32 = 30;
    let list = |of: &dyn Fn(u32) -> InferredType| Seq::new((1..=NAMES).map(|n| Held::new(of(n))).collect(), Vec::new(), ListForm::Ref).into_value();
    let mut stepped = Stepped::default();
    assert!(stepped.insert(0, list(&InferredType::pending), &Unordered));
    for n in 1..=4 {
        assert!(stepped.insert(n, InferredType::String, &Unordered));
    }
    assert_eq!(stepped.naming[&5].iter().copied().collect::<Vec<_>>(), [0]);
    for n in 5..=NAMES {
        assert!(stepped.insert(n, InferredType::String, &Unordered));
    }
    assert_eq!(stepped.values[&0], list(&|_| InferredType::String));
}
