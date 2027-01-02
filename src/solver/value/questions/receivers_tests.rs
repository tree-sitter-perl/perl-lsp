//! What a value answers as a receiver, over a table of two declarations.

use crate::solver::graph::Beside;
use super::{object_of, ClassTable, DispatchTarget};
use crate::model::file_analysis::{InferredType as T, UnionArms};

/// `formatter<T>` with a full and a partial specialization.
struct Table;

impl ClassTable for Table {
    fn declares(&self, class: &str) -> bool {
        class == "formatter<int>"
    }
    fn partial_specs(&self, base: &str) -> Vec<(String, Vec<String>)> {
        match base {
            "formatter" => vec![("formatter<vector<T>>".into(), vec!["T".into()])],
            _ => Vec::new(),
        }
    }
    fn template_params(&self, class: &str) -> Vec<String> {
        match class {
            "formatter" | "formatter<vector<T>>" => vec!["T".into()],
            _ => Vec::new(),
        }
    }
}

fn class(c: &str) -> T {
    object_of(c)
}

fn spelled(s: &str) -> T {
    T::instance_spelled(s).unwrap()
}

fn either(arms: Vec<T>) -> T {
    T::Union(UnionArms::unjoined(arms))
}

fn ladder(t: &T) -> Vec<String> {
    t.dispatch_ladder(&Table).into_iter().map(|t| t.class).collect()
}

#[test]
fn a_template_looks_in_its_specializations_first() {
    assert_eq!(ladder(&spelled("formatter<int>")), ["formatter<int>", "formatter"]);
    assert_eq!(ladder(&spelled("formatter<char>")), ["formatter"]);
    assert_eq!(ladder(&spelled("formatter<vector<int>>")), ["formatter<vector<T>>", "formatter"]);
}

#[test]
fn a_member_of_a_partial_specialization_reads_its_own_parameters() {
    let targets = spelled("formatter<vector<int>>").dispatch_ladder(&Table);
    let read = |t: &DispatchTarget<_>| t.member_value(class("T"), &Table);
    // `T` is `int` in `formatter<vector<T>>`, `vector<int>` in the primary.
    assert_eq!(read(&targets[0]), class("int"));
    assert_eq!(read(&targets[1]), spelled("vector<int>"));
    assert_eq!(read(&DispatchTarget::named("formatter")), class("T"));
}

#[test]
fn a_receiver_that_may_be_several_names_each_once() {
    let one = T::Optional(Box::new(class("Foo")));
    assert_eq!(one.classes(&Table).single(), Some("Foo"));

    let two = either(vec![class("Foo"), spelled("formatter<int>"), class("Bar"), class("Foo")]);
    let classes = two.classes(&Table);
    assert_eq!(classes.anywhere().collect::<Vec<_>>(), ["Bar", "Foo", "formatter<int>"]);
    assert!(!classes.is_open());
    assert_eq!(classes.single(), None);

    // A path nothing names leaves a hope and no proof.
    let open = T::Open(Box::new(class("Foo")), Beside::Anything).classes(&Table);
    assert!(open.is_open());
    assert_eq!((open.single(), open.hoped()), (None, Some("Foo")));
    // So does an arm that says no class.
    assert!(either(vec![class("Foo"), T::HashRef]).classes(&Table).is_open());

    assert!(T::Undef.classes(&Table).is_empty());
}

#[test]
fn the_arm_a_call_runs_on_is_the_one_that_dispatches_there() {
    let two = either(vec![class("Foo"), class("Bar")]);
    assert_eq!(two.arm_in("Bar", &Table), Some(class("Bar")));
    assert_eq!(two.arm_in("Baz", &Table), None);
    // One arm runs whatever class answers it: an ancestor's method too.
    assert_eq!(class("Foo").arm_in("Base", &Table), Some(class("Foo")));
}
