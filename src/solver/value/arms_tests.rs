//! What the arms of one join are weighed against (`Arms`).

use super::*;
use crate::model::file_analysis::InferredType;
use crate::model::file_analysis::{RefTagFn, Span};
use crate::solver::order::Unordered;

/// Classes under the ones each is given, and how often the order was asked.
struct Tree(Vec<(String, Vec<String>)>, std::cell::Cell<usize>);

impl Tree {
    fn of(classes: &[(&str, &[&str])]) -> Tree {
        Tree(classes.iter().map(|(c, up)| (c.to_string(), up.iter().map(|u| u.to_string()).collect())).collect(), Default::default())
    }
}

impl TypeOrder for Tree {
    fn ancestry(&self, class: &str) -> Ancestry {
        self.1.set(self.1.get() + 1);
        Ancestry::of(class, self.0.iter().filter(|(c, _)| c == class).flat_map(|(_, up)| up.clone()))
    }
    fn holds(&self, rule: Subsumption) -> bool {
        rule == Subsumption::ClassNameIsClass
    }
    fn withholds(&self) -> bool {
        false
    }
    fn note_early_cut(&self) {}
}

fn object(c: &str) -> InferredType {
    InferredType::ClassName(c.into())
}

fn invocant(c: &str) -> InferredType {
    InferredType::FirstParam { package: c.into() }
}

/// What `ref $x` gives at a site of its own, naming `class` where it knows one.
fn tag(row: usize, class: Option<&str>) -> InferredType {
    let p = tree_sitter::Point { row, column: 0 };
    InferredType::RefTagOf { subject: None, site: crate::model::witnesses::HeldSite::new(crate::model::witnesses::SourceMark::of(b""), Span { start: p, end: p }), via: RefTagFn::Ref, of: None, names: class.map(|c| Box::new(object(c))) }
}

/// The arms left of `held` and then `arms`, in every order `arms` can come.
fn left(held: &[InferredType], arms: &[InferredType], order: &Tree) -> Vec<InferredType> {
    let mut seen: Option<Vec<InferredType>> = None;
    for turn in 0..arms.len() {
        for flip in [false, true] {
            let mut arms = arms.to_vec();
            arms.rotate_left(turn);
            if flip {
                arms.reverse();
            }
            let mut out = Arms::settled(held.to_vec(), order);
            arms.into_iter().for_each(|t| out.insert(t, order, &mut |_| {}));
            let mut out = out.into_vec();
            out.sort();
            assert_eq!(seen.get_or_insert_with(|| out.clone()), &out, "turned {turn}, flipped {flip}");
        }
    }
    seen.expect("some order")
}

fn weighed(arms: Vec<InferredType>) -> (InferredType, u64) {
    let _query = crate::util::query_budget::enter();
    let (joined, cost) = crate::util::query_budget::measure(|| from_arms(Vec::new(), arms, Absence::Proven, &Unordered, &mut |_| {}));
    (joined, cost.work)
}

/// A value still to come joins nothing but a copy of itself: N calls
/// under way are weighed against no other arm, and one asked for twice
/// against its first copy alone.
#[test]
fn values_still_to_come_are_weighed_against_copies_alone() {
    let calls = |n: u32| (0..n).map(|pass| InferredType::pending(pass, None));
    let (joined, work) = weighed(calls(50).chain(calls(50)).chain([InferredType::String]).collect());
    assert_eq!(joined, Value::Union(v::UnionArms::unjoined(calls(50).chain([InferredType::String]).collect())));
    assert_eq!(work, 50);
}

/// N unrelated classes are N asks of the order, and N under one parent are
/// that parent for N + 1.
#[test]
fn a_join_of_many_classes_asks_about_each_once() {
    let names: Vec<String> = (0..200).map(|i| format!("K{i:03}")).collect();
    let join = |order: &Tree, more: Option<&str>| {
        let mut out = Arms::settled(Vec::new(), order);
        names.iter().map(String::as_str).chain(more).for_each(|c| out.insert(object(c), order, &mut |_| {}));
        let mut out = out.into_vec();
        out.sort();
        (out, order.1.take())
    };
    let each: Vec<_> = names.iter().map(|c| object(c)).collect();
    assert_eq!(join(&Tree::of(&[]), None), (each, 200));
    let kids: Vec<(&str, &[&str])> = names.iter().map(|c| (c.as_str(), &["Base"][..])).collect();
    assert_eq!(join(&Tree::of(&kids), Some("Base")), (vec![object("Base")], 201));
}

/// An object takes in those of every class below its own and the strings that
/// name one, whichever comes first; `ref $x` of an unrelated class stays.
#[test]
fn an_object_takes_in_what_stands_below_its_class() {
    let order = Tree::of(&[("Twig", &["Leaf", "Node"]), ("Leaf", &["Node"]), ("Sib", &["Node"])]);
    let arms = [object("Twig"), invocant("Leaf"), tag(1, Some("Twig")), tag(2, Some("Node")), tag(3, Some("Other")), object("Node"), object("Sib")];
    assert_eq!(left(&[], &arms, &order), [object("Node"), tag(3, Some("Other"))]);
    assert_eq!(left(&[object("Leaf"), object("Sib")], &[object("Twig"), object("Node")], &order), [object("Node")]);
}

/// One class spelled two ways is two arms, and two classes that inherit
/// from each other are two, but one above the pair takes in both.
#[test]
fn classes_that_tie_stand_side_by_side() {
    let order = Tree::of(&[("Ring1", &["Ring2", "Top"]), ("Ring2", &["Ring1", "Top"])]);
    let ring = [object("Ring1"), object("Ring2"), invocant("Ring1")];
    assert_eq!(left(&[], &ring, &order), ring);
    assert_eq!(left(&ring, &[object("Top")], &order), [object("Top")]);
}

/// `String` takes in every string that says what it names.
#[test]
fn a_plain_string_takes_in_every_tag() {
    let order = Tree::of(&[]);
    let arms = [tag(1, None), tag(2, Some("A")), InferredType::String, object("B")];
    assert_eq!(left(&[], &arms, &order), [object("B"), InferredType::String]);
}
