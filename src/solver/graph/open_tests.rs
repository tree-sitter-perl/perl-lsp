//! A system that is brought equations after its unknowns were read
//! (`OpenSystem`) answers with all it was brought.

use super::*;
use crate::solver::laws_tests::shown;
use crate::solver::solve::{Brought, OpenSystem};
use crate::solver::term::{Term, T};
use std::rc::Rc;

const A: &str = r#"{"ClassName":"A"}"#;
const B: &str = r#"{"ClassName":"B"}"#;
const A_B: &str = r#"{"Union":[{"ClassName":"A"},{"ClassName":"B"}]}"#;
const A_B_C: &str = r#"{"Union":[{"ClassName":"A"},{"ClassName":"B"},{"ClassName":"C"}]}"#;

fn open() -> OpenSystem {
    OpenSystem::new(Store::with_config(SolveConfig::new(&NoRules)))
}

fn x(n: u32) -> T {
    Rc::new(Term::X(n))
}

fn class(s: &mut OpenSystem, name: &str) -> T {
    Rc::new(Term::Val(s.store.class(name)))
}

fn key(of: T, k: &str) -> T {
    Rc::new(Term::Read(of, vec![Step::P(PStep::HashKey(k.into()))]))
}

fn hash(k: &str, v: T) -> T {
    Rc::new(Term::Hash { form: 0, keys: vec![(k.into(), v)], rest: None, made: true })
}

fn answer(s: &mut OpenSystem, of: u32) -> String {
    let n = s.solved(of);
    shown(&mut s.store, n)
}

/// `x0` may be A, `x1 = x0`: `x1` was read as A, and is A or B once `x0` may
/// be B too.
#[test]
fn an_unknown_given_more_reaches_what_read_it() {
    let mut s = open();
    let (a, b) = (class(&mut s, "A"), class(&mut s, "B"));
    assert!(s.bring(vec![(0, Brought::Grows(vec![a])), (1, Brought::Whole(x(0)))], vec![]));
    assert_eq!(answer(&mut s, 1), A);
    assert!(s.bring(vec![], vec![(0, b)]));
    assert_eq!(answer(&mut s, 1), A_B);
}

/// `x0` may be A or `x1`, `x1 = x0`: the circle takes in what is given to it
/// after it settled.
#[test]
fn a_settled_circle_takes_in_what_it_is_given() {
    let mut s = open();
    let (a, b) = (class(&mut s, "A"), class(&mut s, "B"));
    assert!(s.bring(vec![(0, Brought::Grows(vec![a, x(1)])), (1, Brought::Whole(x(0)))], vec![]));
    assert_eq!([answer(&mut s, 0), answer(&mut s, 1)], [A, A]);
    assert!(s.bring(vec![], vec![(0, b)]));
    assert_eq!([answer(&mut s, 0), answer(&mut s, 1)], [A_B, A_B]);
}

/// Equations brought later close a circle over ones already read: `x0` may
/// be A, then also `x1`, which is `x0` or C, or B.
#[test]
fn an_equation_brought_later_closes_a_circle() {
    let mut s = open();
    let [a, b, c] = ["A", "B", "C"].map(|k| class(&mut s, k));
    assert!(s.bring(vec![(0, Brought::Grows(vec![a]))], vec![]));
    assert_eq!(answer(&mut s, 0), A);
    let x1 = Rc::new(Term::Join(vec![x(0), c]));
    assert!(s.bring(vec![(1, Brought::Whole(x1))], vec![(0, x(1)), (0, b)]));
    assert_eq!([answer(&mut s, 0), answer(&mut s, 1)], [A_B_C, A_B_C]);
}

/// `x0` may be `{k => A}`, `x1 = $x0->{k}`; then `x0` may be `{k => B}`: a
/// read into a hash is of both.
#[test]
fn a_key_read_is_of_every_hash_given() {
    let mut s = open();
    let (a, b) = (class(&mut s, "A"), class(&mut s, "B"));
    assert!(s.bring(vec![(0, Brought::Grows(vec![hash("k", a)])), (1, Brought::Whole(key(x(0), "k")))], vec![]));
    assert_eq!(answer(&mut s, 1), A);
    assert!(s.bring(vec![], vec![(0, hash("k", b))]));
    assert_eq!(answer(&mut s, 1), A_B);
}

/// An unknown given nothing has no value; one given its first value later
/// has that one.
#[test]
fn an_unknown_given_nothing_has_no_value_yet() {
    let mut s = open();
    let b = class(&mut s, "B");
    assert!(s.bring(vec![(0, Brought::Grows(vec![])), (1, Brought::Whole(x(0)))], vec![]));
    assert_eq!(answer(&mut s, 1), "none");
    assert!(s.bring(vec![], vec![(0, b)]));
    assert_eq!(answer(&mut s, 1), B);
}
