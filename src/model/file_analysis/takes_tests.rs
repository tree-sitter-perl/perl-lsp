//! Whether each kind of value takes each use, as perl answered it by hand
//! (5.38, `use strict`): `$x->{a}`, `$x->[0]`, `$x->()`, `$x->title`,
//! `$x->can('title')`.

use crate::model::file_analysis::*;
use crate::model::witnesses::{RefRep, UndefAtUse, UseNeeds};
use InferredType as T;
use Takes::{CannotTell, Dies, Yes};
use super::Unsaid::*;

fn answers(value: &T) -> [Takes; 5] {
    let reference = |rep| UsedAs::Reference(UseNeeds { rep, strings: false, undef: UndefAtUse::Vivifies, objects: true });
    let method = |every_class_has_it| UsedAs::Method { every_class_has_it };
    [reference(RefRep::Hash), reference(RefRep::Array), reference(RefRep::Code), method(&|| false), method(&|| true)].map(|used| value.takes(used))
}

#[test]
fn each_kind_of_value_answers_each_use() {
    let hash = |rest: Option<T>| T::shape_of(vec![("a".to_string(), T::Numeric)], rest.map(|r| (T::String, r)), ListForm::Ref);
    let array = |rest: Option<T>, form| T::tuple_of(vec![T::Numeric], rest, form);
    let blessed = CannotTell(MayBeBlessed);
    let object = [CannotTell(MayOverload), CannotTell(MayOverload), CannotTell(MayOverload), Yes, Yes];
    let text = [Dies, Dies, Dies, CannotTell(MayNameAClass), CannotTell(MayNameAClass)];
    let number = [Dies, Dies, Dies, Dies, Yes];
    let rows: Vec<(&str, T, [Takes; 5])> = vec![
        ("{ a => 1 }", hash(None), [Yes, Dies, Dies, Dies, Dies]),
        ("{ a => 1, %more }", hash(Some(T::Unknown)), [Yes, Dies, Dies, blessed, blessed]),
        ("a hash by its uses", T::HashRef, [Yes, Dies, Dies, blessed, blessed]),
        ("[1]", array(None, ListForm::Ref), [Dies, Yes, Dies, Dies, Dies]),
        ("[1, @more]", array(Some(T::Unknown), ListForm::Ref), [Dies, Yes, Dies, blessed, blessed]),
        ("an array by its uses", T::ArrayRef, [Dies, Yes, Dies, blessed, blessed]),
        ("a sub by its uses", T::CodeRef { return_edge: None }, [Dies, Dies, Yes, blessed, blessed]),
        ("(1)", array(None, ListForm::Values), [CannotTell(AList); 5]),
        ("K->new", T::ClassName("K".into()), object),
        ("qr/x/", T::Regexp, [Dies, Dies, Dies, Yes, Yes]),
        ("5", T::Numeric, number),
        ("1 == 1", T::Bool, number),
        ("'K'", T::String, text),
        ("undef", T::Undef, [Yes, Yes, Dies, Dies, Dies]),
        ("{ a => 1 } or undef", join(&hash(None), &T::Undef, &Unordered), [Yes, CannotTell(OneOfSeveral), Dies, Dies, Dies]),
        ("{ a => 1 } or K->new", join(&hash(None), &T::ClassName("K".into()), &Unordered), [CannotTell(MayOverload), CannotTell(MayOverload), CannotTell(MayOverload), CannotTell(OneOfSeveral), CannotTell(OneOfSeveral)]),
        ("nothing typed", T::Unknown, [CannotTell(Untyped); 5]),
        ("a number or what nothing types", T::Open(Box::new(T::Numeric), Beside::Anything), [CannotTell(Untyped); 5]),
    ];
    for (spelled, value, want) in rows {
        assert_eq!(answers(&value), want, "{spelled}: {value:?}");
    }
}
