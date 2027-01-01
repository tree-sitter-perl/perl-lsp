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

/// A chain of ten thousand values, each naming the next, stepped from its
/// start: a value taken in is left as it is until it is asked for, and then
/// read through all of them. Read again at each step, the chain would cost its
/// length squared; read from its start by recursion, it would need the stack.
#[test]
fn a_chain_of_stepped_values_is_read_when_it_is_asked_for() {
    use crate::model::file_analysis::Unordered;
    const LINKS: u32 = 10_000;
    let mut stepped = Stepped::default();
    for k in 0..LINKS {
        assert!(stepped.insert(k, InferredType::pending(k + 1), &Unordered));
    }
    assert_eq!(stepped.values.borrow()[&0], InferredType::pending(1));
    assert_eq!(stepped.get(0, &Unordered), Some(InferredType::pending(LINKS)));
    assert!(!stepped.insert(LINKS, InferredType::pending(0), &Unordered), "it would come back round to itself");
    assert!(stepped.insert(LINKS, InferredType::String, &Unordered));
    let values = stepped.into_values(&Unordered);
    assert!((0..=LINKS).all(|k| values[&k] == InferredType::String));
}

/// A value names thirty unknowns, stepped one after another: each is read as
/// its value, once.
#[test]
fn a_value_reads_every_unknown_stepped_after_it() {
    use crate::model::file_analysis::{Held, ListForm, Seq, Unordered};
    const NAMES: u32 = 30;
    let list = |of: &dyn Fn(u32) -> InferredType| Seq::new((1..=NAMES).map(|n| Held::new(of(n))).collect(), Vec::new(), ListForm::Ref, true).into_value();
    let mut stepped = Stepped::default();
    assert!(stepped.insert(0, list(&InferredType::pending), &Unordered));
    for n in 1..=NAMES {
        assert!(stepped.insert(n, InferredType::String, &Unordered));
    }
    assert_eq!(stepped.get(0, &Unordered), Some(list(&|_| InferredType::String)));
}
