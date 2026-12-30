//! What two class tests of one value say together, over a farm where `Dog`
//! and `Cat` are each an `Animal` and nothing else is related.

use crate::model::file_analysis::{format_inferred_type, Ancestry, InferredType as T, Subsumption, TypeOrder};
use crate::solver::object::ObjectOf;
use crate::solver::value::join::join_all;

struct Farm;

impl TypeOrder for Farm {
    fn ancestry(&self, class: &str) -> Ancestry {
        Ancestry::of(class, matches!(class, "Dog" | "Cat").then(|| "Animal".to_string()))
    }

    fn holds(&self, _: Subsumption) -> bool {
        false
    }
}

fn a(class: &str) -> T {
    T::ClassName(class.into())
}

fn exactly(class: &str) -> T {
    T::ClassName(ObjectOf::exactly(class))
}

fn or(arms: &[T]) -> T {
    join_all(arms, &Farm).unwrap()
}

/// `one` and `other`, as a person reads it.
fn both(one: &T, other: &T) -> Option<String> {
    one.both(other, &Farm).as_ref().map(format_inferred_type)
}

#[test]
fn two_unrelated_classes_are_both() {
    assert_eq!(both(&a("Reader"), &a("Writer")).as_deref(), Some("Reader&Writer"));
    assert_eq!(both(&a("Writer"), &a("Reader")).as_deref(), Some("Reader&Writer"));
}

#[test]
fn a_third_class_joins_the_two() {
    let two = a("Reader").both(&a("Writer"), &Farm).unwrap();
    assert_eq!(both(&two, &a("Closer")).as_deref(), Some("Closer&Reader&Writer"));
    assert_eq!(both(&two, &a("Reader")).as_deref(), Some("Reader&Writer"));
}

#[test]
fn a_class_and_one_above_it_are_the_lower_one() {
    assert_eq!(a("Animal").both(&a("Dog"), &Farm), Some(a("Dog")));
    assert_eq!(a("Dog").both(&a("Animal"), &Farm), Some(a("Dog")));
}

#[test]
fn an_object_of_exactly_one_class_is_no_other() {
    assert_eq!(exactly("Dog").both(&a("Animal"), &Farm), Some(exactly("Dog")));
    assert_eq!(exactly("Dog").both(&a("Dog"), &Farm), Some(exactly("Dog")));
    assert_eq!(exactly("Dog").both(&exactly("Cat"), &Farm), None);
}

#[test]
fn each_choice_meets_the_test() {
    let either = or(&[a("Reader"), a("Dog")]);
    assert_eq!(both(&either, &a("Writer")).as_deref(), Some("(Dog&Writer)|(Reader&Writer)"));
    // A reader already, or a dog that reads: a reader.
    assert_eq!(either.both(&a("Reader"), &Farm), Some(a("Reader")));
}

#[test]
fn an_undef_or_a_string_is_no_object() {
    assert_eq!(T::Optional(Box::new(a("Reader"))).both(&a("Writer"), &Farm), a("Reader").both(&a("Writer"), &Farm));
    assert_eq!(or(&[T::String, a("Reader")]).both(&a("Reader"), &Farm), Some(a("Reader")));
}

#[test]
fn values_that_name_no_class_say_nothing_together() {
    assert_eq!(T::HashRef.both(&T::ArrayRef, &Farm), None);
    assert_eq!(T::String.both(&T::Numeric, &Farm), None);
}

#[test]
fn a_class_covers_an_object_that_is_it_and_more() {
    let two = a("Reader").both(&a("Writer"), &Farm).unwrap();
    assert_eq!(or(&[two.clone(), a("Reader")]).uncovered(&Farm), a("Reader"));
    let shown = or(&[two, a("Closer")]).uncovered(&Farm);
    assert_eq!(format_inferred_type(&shown), "Closer|(Reader&Writer)");
}
