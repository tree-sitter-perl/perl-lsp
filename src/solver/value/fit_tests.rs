//! How a value fits a bound, each case with its answer.

use super::*;
use crate::model::file_analysis::InferredType as T;
use crate::solver::order::Ancestry;
use crate::solver::value::join::join_all;

/// `Dog` and `Cat` are under `Animal`, every class but `Stray` is seen
/// whole, and a list is a map where the language says so.
struct Farm {
    list_into_map: bool,
}

const PERL: Farm = Farm { list_into_map: false };
const PHP: Farm = Farm { list_into_map: true };

impl TypeOrder for Farm {
    fn ancestry(&self, class: &str) -> Ancestry {
        Ancestry::of(class, ["Dog", "Cat"].contains(&class).then(|| "Animal".to_string()))
    }
    fn holds(&self, rule: Subsumption) -> bool {
        rule == Subsumption::ListIntoMap && self.list_into_map
    }
    fn ancestry_closed(&self, class: &str) -> bool {
        class != "Stray"
    }
}

fn class(c: &str) -> T {
    T::ClassName(c.into())
}
fn any_of(ts: &[T]) -> T {
    join_all(ts, &PERL).expect("a choice")
}
fn maybe(t: T) -> T {
    any_of(&[t, T::Undef])
}
fn hash(keys: &[(&str, T)]) -> T {
    T::shape_of(keys.iter().map(|(k, t)| (k.to_string(), t.clone())).collect(), None, ListForm::Ref)
}
fn map(key: T, value: T) -> T {
    T::map_of(key, value, ListForm::Ref)
}
fn tuple(slots: &[T]) -> T {
    T::tuple_of(slots.to_vec(), None, ListForm::Ref)
}
fn list(of: T) -> T {
    T::tuple_of(Vec::new(), Some(of), ListForm::Ref)
}
fn generic(base: &str, arg: T) -> T {
    T::Parametric(v::ParametricType::Instance { base: base.into(), args: vec![arg] })
}

fn check(order: &Farm, rows: &[(T, T, Fit)]) {
    for (i, (value, bound, want)) in rows.iter().enumerate() {
        assert_eq!(fit(value, bound, order), *want, "row {i}: {value:?} under {bound:?}");
    }
}

#[test]
fn a_bound_is_read_choice_by_choice() {
    let a = hash(&[("a", T::Numeric)]);
    check(&PERL, &[
        (a.clone(), maybe(T::HashRef), Fit::Yes),
        (hash(&[]), maybe(T::HashRef), Fit::Yes),
        (T::Undef, maybe(T::HashRef), Fit::Yes),
        (maybe(a.clone()), maybe(T::HashRef), Fit::Yes),
        (maybe(a.clone()), T::HashRef, Fit::No),
        (T::String, maybe(T::HashRef), Fit::No),
        (a.clone(), any_of(&[T::HashRef, T::String]), Fit::Yes),
        (tuple(&[class("Dog")]), any_of(&[T::ArrayRef, T::String]), Fit::Yes),
        (tuple(&[class("Dog")]), maybe(list(class("Animal"))), Fit::Yes),
        (T::CodeRef { return_edge: None }, maybe(T::HashRef), Fit::No),
        // one choice of the value is outside
        (any_of(&[a.clone(), T::String]), maybe(T::HashRef), Fit::No),
        // a class that may be under either
        (class("Stray"), any_of(&[class("Animal"), T::String]), Fit::Undecided),
        (class("Stray"), any_of(&[T::HashRef, T::String]), Fit::No),
        (class("Dog"), maybe(class("Animal")), Fit::Yes),
    ]);
}

#[test]
fn what_is_not_known_inside_a_container_decides_nothing() {
    let animals = list(class("Animal"));
    check(&PERL, &[
        (tuple(&[class("Stray")]), animals.clone(), Fit::Undecided),
        (tuple(&[T::Unknown]), animals.clone(), Fit::Undecided),
        (tuple(&[T::Unknown, T::String]), animals.clone(), Fit::No),
        (T::ArrayRef, animals.clone(), Fit::Undecided),
        (tuple(&[class("Dog"), class("Cat")]), animals.clone(), Fit::Yes),
        (T::HashRef, map(T::String, class("Animal")), Fit::Undecided),
        (hash(&[("a", T::Unknown)]), map(T::String, class("Animal")), Fit::Undecided),
        (hash(&[("a", tuple(&[class("Stray")]))]), map(T::String, animals.clone()), Fit::Undecided),
        (generic("Box", T::Unknown), generic("Box", class("Dog")), Fit::Undecided),
        (generic("Box", class("Dog")), generic("Box", class("Animal")), Fit::No),
        // what the bound leaves unsaid takes anything
        (tuple(&[T::Unknown]), T::ArrayRef, Fit::Yes),
        (class("Dog"), T::Unknown, Fit::Yes),
    ]);
}

/// `HashRef|Dict[d => Str]` is one map, with a key `d` it may lack beside a
/// rest that takes any key: every hash `HashRef` takes still fits.
#[test]
fn choices_the_join_merged_take_what_each_took() {
    let merged = any_of(&[T::HashRef, hash(&[("d", T::String)])]);
    check(&PERL, &[
        (hash(&[("a", T::Numeric)]), merged.clone(), Fit::Yes),
        (hash(&[("d", T::Numeric)]), merged.clone(), Fit::Yes),
        (T::HashRef, merged, Fit::Yes),
        // `ArrayRef[Str]|Tuple[Int, Int]`
        (tuple(&[T::Numeric, T::Numeric]), any_of(&[list(T::String), tuple(&[T::Numeric, T::Numeric])]), Fit::Yes),
    ]);
}

#[test]
fn named_keys_and_places_are_read_one_by_one() {
    let dict = hash(&[("n", class("Animal")), ("o", T::HashRef)]);
    let pair = tuple(&[class("Animal"), T::HashRef]);
    check(&PERL, &[
        (hash(&[("n", class("Dog")), ("o", hash(&[("a", T::Numeric)]))]), dict.clone(), Fit::Yes),
        (hash(&[("n", class("Dog"))]), dict.clone(), Fit::No),
        (hash(&[("n", class("Dog")), ("o", T::HashRef), ("p", T::Undef)]), dict.clone(), Fit::No),
        (T::HashRef, dict, Fit::Undecided),
        (tuple(&[class("Dog"), hash(&[("a", T::Numeric)])]), pair.clone(), Fit::Yes),
        (tuple(&[class("Dog")]), pair.clone(), Fit::No),
        (tuple(&[class("Dog"), T::HashRef, T::Numeric]), pair.clone(), Fit::No),
        (list(T::HashRef), pair.clone(), Fit::No),
        (T::ArrayRef, pair, Fit::Undecided),
    ]);
}

#[test]
fn a_list_is_a_map_only_where_the_language_says() {
    let any = map(T::Unknown, T::Unknown);
    check(&PHP, &[
        (tuple(&[T::Numeric]), maybe(any.clone()), Fit::Yes),
        (T::ArrayRef, maybe(any.clone()), Fit::Yes),
        (tuple(&[T::String]), map(T::Numeric, class("Dog")), Fit::No),
        // a map nothing is known of may be a list
        (T::HashRef, list(class("Dog")), Fit::Undecided),
        (hash(&[("a", class("Dog"))]), list(class("Dog")), Fit::No),
    ]);
    check(&PERL, &[(tuple(&[T::Numeric]), any, Fit::No), (T::HashRef, T::ArrayRef, Fit::No)]);
}

/// A write that lands on the hash choice shows its keys, as it does under a
/// bare `HashRef`, and says nothing of a choice it does not land on.
#[test]
fn a_write_sharpens_the_choice_it_lands_on() {
    let a = hash(&[("a", T::Numeric)]);
    let open = |t: T| T::Open(Box::new(t), Beside::Anything);
    assert_eq!(written_under(&a, &T::HashRef, &PHP), open(a.clone()));
    assert_eq!(written_under(&a, &maybe(T::HashRef), &PHP), open(a.clone()));
    assert_eq!(written_under(&a, &any_of(&[T::HashRef, T::String]), &PHP), open(any_of(&[a, T::String])));
    assert_eq!(written_under(&T::Undef, &maybe(T::HashRef), &PHP), maybe(T::HashRef));
}

#[test]
fn an_instance_of_a_generic_class_is_one_of_that_class() {
    let dogs = |base: &str| generic(base, class("Dog"));
    check(&PERL, &[
        (dogs("Dog"), class("Dog"), Fit::Yes),
        (dogs("Dog"), maybe(class("Animal")), Fit::Yes),
        (dogs("Dog"), class("Cat"), Fit::No),
        (dogs("Stray"), class("Cat"), Fit::Undecided),
        // the arguments unwritten, of the class itself or one below it
        (class("Dog"), dogs("Animal"), Fit::Yes),
        (class("Cat"), dogs("Dog"), Fit::No),
        // what a child's arguments make of its parent's is not known
        (dogs("Dog"), dogs("Animal"), Fit::Undecided),
        (dogs("Dog"), dogs("Cat"), Fit::No),
    ]);
}
