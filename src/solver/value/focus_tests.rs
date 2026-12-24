//! What a question hands the solver, and how its answer is told back.

use super::*;
use crate::model::file_analysis::InferredType;

fn class(i: usize) -> InferredType {
    InferredType::ClassName(format!("C{i}"))
}

fn list(of: impl Iterator<Item = InferredType>) -> InferredType {
    InferredType::Sequence(Seq::tuple(SharedSeq::new(of.map(Held::new).collect()), ListForm::Ref))
}

fn slots(v: &InferredType) -> Vec<InferredType> {
    let InferredType::Sequence(s) = v else { panic!("a list: {v:?}") };
    s.slots().iter().map(|h| h.term().clone()).collect()
}

/// A write to one place of twenty hands over that place and a name for what
/// stands before and after it, the place named by where it stands then, and
/// is told as the twenty with one replaced.
#[test]
fn a_write_to_one_place_is_asked_of_that_place() {
    let base = list((0..20).map(class));
    let mut asks = 0;
    let told = written(&base, vec![Step::W(Hop::Index(10)), Step::W(Hop::Replaces)], Some(&InferredType::String), false, &mut |v, path, new| {
        asks += 1;
        let mut held = slots(v);
        assert_eq!(held.len(), 3, "{held:?}");
        assert_eq!(path[0], Step::W(Hop::Index(1)));
        assert_eq!(held[1], class(10));
        held[1] = new.expect("the value written").clone();
        Some(list(held.into_iter()))
    });
    assert_eq!(asks, 1);
    assert_eq!(told, Some(list((0..20).map(|i| if i == 10 { InferredType::String } else { class(i) }))));
}

/// An answer with a left-out stretch anywhere but in its place said something
/// of what stands there: the question is asked again, of every place.
#[test]
fn an_answer_that_moves_what_was_left_out_is_asked_whole() {
    let base = list((0..20).map(class));
    let mut sizes = vec![];
    let told = read(&base, &[Step::P(PStep::ArrayIndex(10))], false, &mut |v, _| {
        let held = slots(v);
        sizes.push(held.len());
        held.first().cloned()
    });
    assert_eq!(sizes, [3, 20]);
    assert_eq!(told, Some(class(0)));
}
