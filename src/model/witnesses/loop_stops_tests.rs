//! The rule that ends a pass's rounds (`QueryState::round_stops`), on
//! values handed to it: which stop it names, and where it names none.

use super::registry::QueryState;
use super::*;
use crate::model::file_analysis::{pass_ends, round_begins, ListForm, Unordered};

fn list(slots: &[InferredType]) -> InferredType {
    InferredType::tuple_of(slots.to_vec(), None, ListForm::Ref)
}

#[test]
fn a_round_that_leaves_a_value_read_before_ends_the_passes() {
    let state = QueryState::new();
    let (name, order) = (3, &Unordered);
    let read = list(&[InferredType::String]);
    let left = list(&[InferredType::String, InferredType::Numeric]);
    let earlier = list(&[InferredType::Numeric]);

    // The round opened its value, and the one it leaves shows otherwise.
    let round = round_begins(name);
    assert_eq!(*InferredType::pending(name, Some(read.clone())).so_far(), read);
    let stops = |seen: &[Option<InferredType>]| state.round_stops(name, round, Some(&read), Some(&left), &[], seen, order);
    // No round has read that value: the next one runs.
    assert_eq!(stops(&[]), None);
    assert_eq!(stops(&[Some(earlier.clone()), None]), None);
    // An earlier round read it: the next would answer what that one did.
    assert_eq!(stops(&[Some(earlier), Some(left.clone())]), Some(Stop::Revisit));

    // A round that opened nothing ends them whatever it leaves.
    let round = round_begins(name);
    assert_eq!(state.round_stops(name, round, Some(&read), Some(&left), &[], &[], order), Some(Stop::AskedNothing));
    pass_ends(name);
}
