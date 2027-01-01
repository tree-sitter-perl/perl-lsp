//! What a question hands the solver, and how its answer is told back.

use crate::solver::graph::Beside;
use super::*;
use crate::model::file_analysis::InferredType;

fn class(i: usize) -> InferredType {
    InferredType::ClassName(format!("C{i}").into())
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

/// What may be no list has no place a shorter list could name: undef written
/// at 10 is a new list that long, so each place up to it is asked for, and a
/// list read beside the empty one undef is may give any of its slots.
#[test]
fn a_list_that_may_be_undef_is_asked_place_by_place() {
    let base = InferredType::Optional(Box::new(list((0..20).map(class))));
    let slots_of = |v: &InferredType| {
        let InferredType::Optional(v) = v else { panic!("a list or undef: {v:?}") };
        slots(v).len()
    };
    let write = vec![Step::W(Hop::Index(10)), Step::W(Hop::Replaces)];
    written(&base, write.clone(), Some(&InferredType::String), false, &mut |v, path, _| {
        // 0 to 10, and a name for the rest.
        assert_eq!((slots_of(v), path), (12, write.as_slice()));
        Some(InferredType::String)
    });
    let path = [Step::P(PStep::Deref(false)), Step::P(PStep::ArrayIndex(10))];
    read(&base, &path, false, &mut |v, asked| {
        assert_eq!((slots_of(v), asked), (20, path.as_slice()));
        Some(InferredType::String)
    });
}

/// Two lists of different lengths are asked as two of different lengths, with
/// one name for the places both have and one for those only the longer has,
/// and each is told back at its own length.
#[test]
fn lists_of_two_lengths_stay_two_lengths() {
    let of = |n: usize| list((0..n).map(class));
    let base = InferredType::union_of(vec![of(0), of(20), of(40)]);
    let path = [Step::P(PStep::ArrayIndex(30))];
    let told = read(&base, &path, false, &mut |v, asked| {
        let InferredType::Union(arms) = v else { panic!("a union: {v:?}") };
        let held: Vec<Vec<InferredType>> = arms.iter().map(slots).collect();
        assert_eq!(held.iter().map(Vec::len).collect::<Vec<_>>(), [0, 1, 4]);
        assert_eq!(held[1][0], held[2][0]);
        assert_eq!(asked, [Step::P(PStep::ArrayIndex(2))]);
        assert_eq!(held[2][2], class(30));
        Some(v.clone())
    });
    assert_eq!(told, Some(base));
}

/// Five lengths are more than a union holds: the lists join into one whose
/// every slot is any of theirs, and none of the names comes back.
#[test]
fn a_join_of_more_lengths_than_a_union_holds_is_asked_whole() {
    let values: Vec<InferredType> = (2..7).map(|n| list((0..n * 10).map(class))).collect();
    let mut sizes = vec![];
    let told = joined(&values.iter().collect::<Vec<_>>(), &crate::solver::order::Unordered, false, UNION_WIDTH_CAP, &mut |vs| {
        sizes.push(vs.iter().map(|v| slots(v).len()).collect::<Vec<_>>());
        Some(InferredType::ArrayRef)
    });
    assert_eq!(sizes, [[1, 2, 3, 4, 5], [20, 30, 40, 50, 60]]);
    assert_eq!(told, Some(InferredType::ArrayRef));
}

/// Typing the key of `$h{$k}` can read many files (`$k` a slot of an object
/// they all write), so a hash whose parts all read alike never asks it.
#[test]
fn a_key_is_asked_for_only_where_it_picks_the_part() {
    use InferredType as T;
    let hash = |named: &[&str], key: T, value: T| T::HashWithKeys {
        keys: SharedKeys::in_order(named.iter().map(|k| ((*k).into(), Some(Held::new(T::String)))).collect()),
        rest: Some(KeyRest { key: Held::new(key), value: Held::new(value) }),
        form: ListForm::Values, made: false,
    };
    for (held, asked) in [
        (hash(&[], T::Unknown, T::Unknown), 0),
        (hash(&[], T::Unknown, T::Numeric), 0),
        (T::Open(Box::new(hash(&[], T::Unknown, T::Unknown)), Beside::Anything), 0),
        (hash(&["a"], T::Unknown, T::Unknown), 1),
        (hash(&[], T::Numeric, T::Unknown), 1),
    ] {
        let mut asks = 0;
        let _ = held.clone().at_key(|| {
            asks += 1;
            None
        });
        assert_eq!(asks, asked, "{held:?}");
    }
}

/// A hash two of the values hold is named in one place of the question and
/// spelled in another, where the two meet: they are one kind, and with a
/// number, a string and an object four, which is no union to cut.
#[test]
fn a_part_left_out_is_no_kind_beside_itself() {
    use crate::model::file_analysis::{join, join_all, Unordered};
    let hash = |held: InferredType| InferredType::HashWithKeys {
        keys: SharedKeys::in_order(["a", "b", "c", "d", "e", "f"].map(|k| (k.to_string(), Some(Held::new(held.clone())))).to_vec()),
        rest: Some(KeyRest { key: Held::new(InferredType::Unknown), value: Held::new(InferredType::Unknown) }),
        form: ListForm::Ref, made: false,
    };
    let of = |held: InferredType| join_all(&[InferredType::Numeric, InferredType::String, class(0), hash(held)], &Unordered).expect("some arm");
    let values = |fixed: Vec<InferredType>, rest: Vec<InferredType>| {
        InferredType::Sequence(Seq::new(fixed.into_iter().map(Held::new).collect(), rest.into_iter().map(Held::new).collect(), ListForm::Values, false))
    };
    let met = InferredType::CodeRef { return_edge: None };
    let one = values(vec![met.clone(), class(0), of(met.clone())], vec![]);
    let other = values(vec![of(InferredType::Undef), of(met.clone())], vec![of(met.clone())]);
    let InferredType::Sequence(joined) = join(&one, &other, &Unordered) else { panic!("two lists are a list") };
    assert_eq!(*joined.slots()[2].term(), of(met));
}
