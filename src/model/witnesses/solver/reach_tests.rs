//! Which part of a value a walk for receivers takes, each with its answer.

use super::*;
use crate::model::file_analysis::{InferredType as T, ListForm};
use crate::solver::value::lower::held_at;
use PartAt::{Any, At, Key};

fn at(path: &[PartAt]) -> Reach {
    Reach { path: path.into(), whole: false }
}

fn key(k: &str) -> PartAt {
    Key(k.into())
}

fn class(c: &str) -> T {
    T::ClassName(c.into())
}

/// The classes standing at `path` in `t`.
fn classes(t: &T, path: &[PartAt]) -> Vec<String> {
    let mut met = Vec::new();
    held_at(t, path, &mut |t, _| met.extend(t.class_name().map(str::to_string)));
    met
}

#[test]
fn a_place_in_a_list_holds_its_own_value() {
    let two = T::tuple_of(vec![class("A"), class("B")], None, ListForm::Values);
    assert_eq!(classes(&two, &[At(0)]), ["A"]);
    assert_eq!(classes(&two, &[At(1)]), ["B"]);
    assert_eq!(classes(&two, &[At(2)]), [""; 0]);
    assert_eq!(classes(&two, &[Any]), ["A", "B"]);
    assert_eq!(classes(&two, &[]), [""; 0]);
}

#[test]
fn a_key_holds_its_own_value() {
    let hash = T::shape_of(vec![("a".into(), class("A")), ("b".into(), T::tuple_of(vec![class("B"), class("C")], None, ListForm::Ref))], None, ListForm::Ref);
    assert_eq!(classes(&hash, &[key("a")]), ["A"]);
    assert_eq!(classes(&hash, &[key("b"), At(1)]), ["C"]);
    assert_eq!(classes(&hash, &[key("c")]), [""; 0]);
    assert_eq!(classes(&hash, &[Any]), ["A"]);
}

#[test]
fn a_name_is_handed_over_with_the_rest_of_the_way() {
    let hash = T::shape_of(vec![("a".into(), T::pending(7))], None, ListForm::Ref);
    let mut met = Vec::new();
    let way = [key("a"), At(1)];
    held_at(&hash, &way, &mut |t, left| met.push((t.clone(), left.to_vec())));
    assert_eq!(met, [(T::pending(7), vec![At(1)])]);
}

#[test]
fn a_read_goes_on_at_the_place_it_reads() {
    let itself = Reach::itself();
    assert_eq!(itself.through(&P::Slot(1)), [at(&[At(1)])]);
    assert_eq!(itself.through(&P::HashKey("k".into())), [at(&[key("k")])]);
    assert_eq!(itself.through(&P::Element), [at(&[Any])]);
    assert_eq!(at(&[At(1)]).through(&P::HashKey("k".into())), [at(&[key("k"), At(1)])]);
}

/// `my ($x) = f()` where `f` answers one value and no list.
#[test]
fn a_first_place_may_be_the_value_itself() {
    assert_eq!(Reach::itself().through(&P::Slot(0)), [at(&[At(0)]), Reach::itself()]);
}

/// A loop that reads a part of itself ends on all that stands three down.
#[test]
fn a_way_longer_than_three_steps_takes_all_below_the_third() {
    let next = P::HashKey("next".into());
    let mut reach = Reach::itself();
    for _ in 0..5 {
        reach = reach.through(&next).remove(0);
    }
    let three = Reach { path: vec![key("next"); 3].into(), whole: true };
    assert_eq!(reach, three);
    assert_eq!(reach.through(&next), [three]);
}

#[test]
fn a_write_to_another_key_gives_nothing() {
    let hash = |k: &str| [WriteKey::Hash(k.into())];
    assert_eq!(at(&[key("a")]).of_written(&hash("b")), None);
    assert_eq!(at(&[key("a")]).of_written(&hash("a")), Some(Reach::itself()));
    assert_eq!(at(&[key("a")]).of_written(&[WriteKey::AnyKey]), Some(Reach::itself()));
    // What it is written on holds it, and is not it.
    assert_eq!(Reach::itself().of_written(&hash("a")), None);
    assert_eq!(Reach::parts().of_written(&hash("a")), Some(Reach::parts()));
}

/// `shift @a; $a[0]`: what stands first stood anywhere.
#[test]
fn a_write_that_moves_places_leaves_none_told_apart() {
    for moves in [WriteKey::Shift, WriteKey::Prepend] {
        assert_eq!(at(&[At(0)]).of_base(&[moves]), at(&[Any]));
    }
    assert_eq!(at(&[At(0)]).of_base(&[WriteKey::Append]), at(&[At(0)]));
    assert_eq!(at(&[At(3)]).of_written(&[WriteKey::Extend]), Some(at(&[Any])));
}

/// Each call is made on what stands where it reads, whichever way it came
/// there, though the list it was read off is still being solved.
#[test]
fn a_call_is_made_on_what_stands_where_it_reads() {
    let parts = "$self->parts($n && $self->it)";
    for (body, gives) in [
        (format!("my ($x, $mode) = {parts}; return $x->tells"), "{ num: Numeric }"),
        (format!("my ($x, $mode) = {parts}; return $mode->tells"), "{ mode: Numeric }"),
        (format!("my @l = {parts}; shift @l; return $l[0]->tells"), "{ mode: Numeric }"),
        (format!("my ($x, $mode) = {parts}; my %h = (n => $x, m => $mode); return $h{{m}}->tells"), "{ mode: Numeric }"),
        (format!("my ($x, $mode) = {parts}; my $h = {{}}; $h->{{by}}{{m}} = $mode; $h->{{by}}{{n}} = $x; return $h->{{by}}{{m}}->tells"), "{ mode: Numeric }"),
        (format!("my $r; for my $o ({parts}) {{ $r = $o->tells }} return $r"), "Maybe<{ mode?: Numeric, num?: Numeric }>"),
    ] {
        let src = format!(
            "package Num; sub new {{ bless {{}}, shift }} sub tells {{ return {{ num => 1 }} }}\n\
             package Mode; sub new {{ bless {{}}, shift }} sub tells {{ return {{ mode => 1 }} }}\n\
             package Shop;\n\
             sub parts {{ my ($self, $n) = @_; my $first = Num->new; my $second = Mode->new; return ($first, $second) }}\n\
             sub it {{ my ($self, $n) = @_; {body} }}\n1;\n"
        );
        let fa = crate::build::builder::build(&crate::build::builder::create_parser().parse(&src, None).unwrap(), src.as_bytes());
        let t = fa.find_method_return_type("Shop", "it", None, None);
        assert_eq!(t.as_ref().map(crate::model::file_analysis::format_type_shape).as_deref(), Some(gives), "{body}");
    }
}
