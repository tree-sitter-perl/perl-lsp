//! What a value too deep to be told whole is told as, each with its answer.

use super::*;
use crate::solver::value::recursion::{close_passes, Naming};
use crate::solver::value::{join, ListForm};
use crate::model::file_analysis::{format_type_shape as shown, InferredType as T};
use crate::solver::order::Unordered;

fn hash(keys: &[(&str, T)]) -> T {
    T::shape_of(keys.iter().map(|(k, t)| (k.to_string(), t.clone())).collect(), None, ListForm::Ref)
}

/// `t` under each key of `way`, the first outermost.
fn under(way: &[&str], t: T) -> T {
    way.iter().rev().fold(t, |t, k| hash(&[(k, t)]))
}

/// `t` folded one container down and read back as one value; `None` where it
/// is told whole.
fn told(t: &T) -> Option<T> {
    let mut next = 0;
    let system = folded(t, 1, &Unordered, &mut || {
        next += 1;
        next
    })?;
    let whole = T::pending(system[0].0);
    let places: Vec<(u32, Option<T>)> = system.into_iter().map(|(n, t)| (n, Some(t))).collect();
    let naming = Naming { answer: None, holders: vec![None] };
    close_passes(&places, &[&whole], &naming, &Unordered).pop().expect("one holder")
}

/// What stands at the end of `way` in `t`.
fn at(t: &T, way: &[&str]) -> T {
    way.iter().fold(t.clone(), |t, k| t.key_value(k).flatten().unwrap_or_else(|| panic!("no `{k}` in {t:?}")))
}

fn either(a: T, b: T) -> T {
    join::join_all(&[a, b], &Unordered).expect("two")
}

#[test]
fn a_value_that_ends_by_the_depth_is_told_whole() {
    assert_eq!(told(&under(&["k", "k"], T::String)), None);
}

/// Below the depth, what `k` holds is a string or one more `{k => ...}`,
/// however far down it is read, so a value of four and one of five are told
/// alike.
#[test]
fn a_value_wrapped_once_more_is_told_as_the_same_value() {
    let below = "{ k: { k: μT1. String|{ k: T1 } } }";
    assert_eq!(shown(&told(&under(&["k"; 4], T::String)).expect("too deep")), below);
    assert_eq!(shown(&told(&under(&["k"; 5], T::String)).expect("too deep")), below);
}

/// Two keys below the depth are two places: `a` holds a string, `b` a number.
#[test]
fn another_key_is_another_place() {
    let t = under(&["k", "k"], hash(&[("a", T::String), ("b", T::Numeric)]));
    let deep = told(&t).expect("too deep");
    assert_eq!((at(&deep, &["k", "k", "a"]), at(&deep, &["k", "k", "b"])), (T::String, T::Numeric));
}

/// What nothing is known of may hold any key, so nothing is told of the keys
/// beside it.
#[test]
fn nothing_is_told_beside_an_unknown_value() {
    let t = under(&["k"], hash(&[("a", under(&["b"], T::String)), ("c", T::Unknown)]));
    let deep = told(&t).expect("too deep");
    assert_eq!(deep.key_value("k").flatten().map(|t| t.key_value("a")), Some(Some(None)));
}

/// One unknown just past the depth may have been cut from a value that went
/// on, whose keys would meet those beside it, so the same is told of it.
#[test]
fn nothing_is_told_beside_an_unknown_value_just_past_the_depth() {
    let of = |j| told(&under(&["c"], hash(&[("j", j), ("k", T::Numeric)]))).expect("too deep");
    assert_eq!(at(&of(under(&["k"], T::String)), &["c", "k"]), either(T::Numeric, T::String));
    assert_eq!(of(T::Unknown).key_value("c").flatten().map(|t| t.key_value("k")), Some(Some(None)));
}

/// Two hashes that meet at one place past the depth are one hash there, and
/// the key only one of them has may be missing.
#[test]
fn hashes_that_meet_below_the_depth_are_one() {
    let inner = hash(&[("k", hash(&[("n", T::Numeric)])), ("s", T::String)]);
    let deep = told(&under(&["k", "k"], inner)).expect("too deep");
    let met = at(&deep, &["k", "k"]);
    assert_eq!(shown(&met), "μT1. { k?: T1, n?: Numeric, s?: String }");
}

/// A value that already holds itself is told by the same places as one
/// written out: `$x = {k => $x}` with a string at every even step and a
/// number at every odd one holds either below the depth.
#[test]
fn a_value_that_holds_itself_is_told_by_its_places_too() {
    let of = |name, t| (name, Some(hash(&[("v", t), ("k", T::pending(3 - name))])));
    let naming = Naming { answer: None, holders: vec![None] };
    let rec = close_passes(&[of(1, T::String), of(2, T::Numeric)], &[&T::pending(1)], &naming, &Unordered).pop().expect("one holder").expect("solved");
    let deep = told(&rec).expect("too deep");
    assert_eq!(at(&deep, &["v"]), T::String);
    assert_eq!(at(&deep, &["k", "k", "v"]), either(T::String, T::Numeric));
}

/// What a hash's keys hold is as deep as what it holds: a hash keyed by a
/// hash keyed by one more, and so on, is told by its places too.
#[test]
fn hashes_nested_in_their_keys_are_told_by_their_places() {
    let keyed_by = |key: T| T::shape_of(Vec::new(), Some((key, T::Numeric)), ListForm::Ref);
    let nest = |n: usize| (0..n).fold(T::String, |t, _| keyed_by(t));
    assert_eq!(told(&nest(2)), None);
    let deep = told(&nest(4)).expect("too deep");
    assert_eq!(told(&nest(5)).expect("too deep"), deep);
    assert_eq!(told(&nest(9)).expect("too deep"), deep);
}

/// Cost: a hash that holds itself under each of its keys is told once,
/// whatever the ways through it: two unknowns down to the depth, the value at
/// it, and one for each key below.
#[test]
fn a_hash_that_holds_itself_under_many_keys_is_told_once() {
    let keys: Vec<String> = (0..64).map(|i| format!("k{i}")).collect();
    let body = hash(&keys.iter().map(|k| (k.as_str(), T::pending(1))).collect::<Vec<_>>());
    let naming = Naming { answer: None, holders: vec![None] };
    let rec = close_passes(&[(1, Some(body))], &[&T::pending(1)], &naming, &Unordered).pop().expect("one holder").expect("solved");
    let mut next = 0;
    let system = folded(&rec, 3, &Unordered, &mut || {
        next += 1;
        next
    });
    assert_eq!(system.expect("too deep").len(), 4 + 64);
}

/// An object takes the whole depth: what it holds is told by its places
/// where a hash there is told whole.
#[test]
fn what_an_object_holds_is_past_the_depth() {
    let object = |inside: T| T::object_with(T::ClassName("A".into()), Held::new(inside));
    let deep = |t: &T| {
        let mut next = 0;
        folded(t, 3, &Unordered, &mut || {
            next += 1;
            next
        })
        .is_some()
    };
    let twice = |wrap: &dyn Fn(T) -> T| wrap(wrap(hash(&[("x", T::String)])));
    assert!(!deep(&twice(&|t| hash(&[("k", t)]))));
    assert!(deep(&twice(&|t| object(hash(&[("k", t)])))));
}
