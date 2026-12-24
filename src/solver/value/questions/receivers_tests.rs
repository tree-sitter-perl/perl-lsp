//! What a value answers as a receiver, over a table of three declarations.

use super::{object_of, ClassTable, DispatchTarget};
use crate::model::file_analysis::{InferredType as T, ParametricType, RowSource, UnionArms};

/// `formatter<T>` with a full and a partial specialization, and the source
/// `Artist` registered by one class.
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
    fn source_class(&self, moniker: &str, _: Option<&str>) -> Option<String> {
        (moniker == "Artist").then(|| "Schema::Result::Artist".to_string())
    }
}

fn class(c: &str) -> T {
    object_of(c)
}

fn spelled(s: &str) -> T {
    T::instance_spelled(s).unwrap()
}

fn row(moniker: &str) -> T {
    T::Parametric(ParametricType::Row { moniker: moniker.into(), schema: None })
}

fn result_set(moniker: &str) -> T {
    T::Parametric(ParametricType::ResultSet {
        base: "My::ResultSet".into(),
        row: RowSource::Moniker { moniker: moniker.into(), schema: None },
    })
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
fn a_row_looks_in_the_class_that_registers_its_source() {
    assert_eq!(ladder(&row("Artist")), ["Schema::Result::Artist"]);
    assert!(ladder(&row("Cd")).is_empty());
    assert_eq!(row("Artist").named_by_dispatch(&Table), class("Schema::Result::Artist"));
    assert_eq!(row("Cd").named_by_dispatch(&Table), row("Cd"));
}

#[test]
fn a_set_of_rows_dispatches_on_the_set_and_keys_on_the_row() {
    let set = result_set("Artist");
    assert_eq!(set.dispatch_class(&Table).as_deref(), Some("My::ResultSet"));
    assert_eq!(set.key_class(&Table).as_deref(), Some("Schema::Result::Artist"));
    // A source nobody registers keys on nothing, never on its bare name.
    assert_eq!(result_set("Cd").key_class(&Table), None);
    assert!(set.keys_by_columns());
    assert!(!class("Foo").keys_by_columns());
}

#[test]
fn a_receiver_that_may_be_several_names_each_once() {
    let one = T::Optional(Box::new(class("Foo")));
    assert_eq!(one.classes(&Table).single(), Some("Foo"));

    let two = either(vec![class("Foo"), spelled("formatter<int>"), row("Artist"), class("Foo")]);
    let classes = two.classes(&Table);
    assert_eq!(classes.iter().collect::<Vec<_>>(), ["Foo", "formatter<int>", "Schema::Result::Artist"]);
    assert!(!classes.is_open());
    assert_eq!(classes.single(), None);

    // A path nothing names leaves a hope and no proof.
    let open = T::Open(Box::new(class("Foo"))).classes(&Table);
    assert!(open.is_open());
    assert_eq!((open.single(), open.hoped()), (None, Some("Foo")));
    // So does an arm that says no class.
    assert!(either(vec![class("Foo"), T::HashRef]).classes(&Table).is_open());

    assert!(T::Undef.classes(&Table).is_empty());
}

#[test]
fn the_arm_a_call_runs_on_is_the_one_that_dispatches_there() {
    let two = either(vec![class("Foo"), row("Artist")]);
    assert_eq!(two.arm_in("Schema::Result::Artist", &Table), Some(row("Artist")));
    assert_eq!(two.arm_in("Bar", &Table), None);
    // One arm runs whatever class answers it: an ancestor's method too.
    assert_eq!(class("Foo").arm_in("Base", &Table), Some(class("Foo")));
}
