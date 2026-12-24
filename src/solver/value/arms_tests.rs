//! What the arms of one join are weighed against (`Arms`).

use super::*;
use crate::model::file_analysis::InferredType;
use crate::solver::order::Unordered;

fn weighed(arms: Vec<InferredType>) -> (InferredType, u64) {
    let _query = crate::util::query_budget::enter();
    let (joined, cost) = crate::util::query_budget::measure(|| from_arms(Vec::new(), arms, Absence::Proven, &Unordered, &mut |_| {}));
    (joined, cost.work)
}

/// A value still to come joins nothing but a copy of itself: N calls
/// under way are weighed against no other arm, and one asked for twice
/// against its first copy alone.
#[test]
fn values_still_to_come_are_weighed_against_copies_alone() {
    let calls = |n: u32| (0..n).map(|pass| InferredType::pending(pass, None));
    let (joined, work) = weighed(calls(50).chain(calls(50)).chain([InferredType::String]).collect());
    assert_eq!(joined, Value::Union(v::UnionArms::unjoined(calls(50).chain([InferredType::String]).collect())));
    assert_eq!(work, 50);
}
