//! Which arms of one join are left standing.

use super::*;
use crate::model::file_analysis::InferredType;
use crate::model::file_analysis::{RefTagFn, Span};
use crate::solver::order::{Ancestry, Subsumption, Unordered};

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
    fn holds(&self, _: Subsumption) -> bool {
        false
    }
}

fn object(c: &str) -> InferredType {
    InferredType::ClassName(c.into())
}

fn exactly(c: &str) -> InferredType {
    InferredType::ClassName(crate::solver::value::ObjectOf::exactly(c))
}

fn invocant(c: &str) -> InferredType {
    InferredType::FirstParam { package: c.into() }
}

/// What `ref $x` gives at a site of its own, naming `class` where it knows one.
fn tag(row: usize, class: Option<&str>) -> InferredType {
    let p = tree_sitter::Point { row, column: 0 };
    InferredType::RefTagOf { subject: None, site: crate::model::witnesses::HeldSite::new(crate::model::witnesses::SourceMark::of(b""), Span { start: p, end: p }), via: RefTagFn::Ref, of: None, names: class.map(|c| Box::new(object(c))) }
}

/// The arms left of `arms`, one join of them all and one step at a time,
/// in every order they can come.
fn left(arms: &[InferredType], order: &Tree) -> Vec<InferredType> {
    let mut seen: Option<Vec<InferredType>> = None;
    for turn in 0..arms.len() {
        for flip in [false, true] {
            let mut arms = arms.to_vec();
            arms.rotate_left(turn);
            if flip {
                arms.reverse();
            }
            let at_once = join_part(&arms, order).expect("some arm");
            let stepped = arms.iter().fold(Value::Never, |acc, t| join_step(&acc, t, order));
            assert_eq!(at_once, stepped, "turned {turn}, flipped {flip}");
            let mut out = at_once.receiver_arms().to_vec();
            out.sort();
            assert_eq!(seen.get_or_insert_with(|| out.clone()), &out, "turned {turn}, flipped {flip}");
        }
    }
    seen.expect("some order")
}

/// A value still to come joins nothing but a copy of itself.
#[test]
fn values_still_to_come_stand_beside_every_other() {
    let calls = |n: u32| (0..n).map(|pass| InferredType::pending(pass));
    let all: Vec<_> = calls(50).chain(calls(50)).chain([InferredType::String]).collect();
    let mut arms = join_all(&all, &Unordered).expect("some arm").receiver_arms().to_vec();
    arms.sort();
    let mut want: Vec<_> = calls(50).chain([InferredType::String]).collect();
    want.sort();
    assert_eq!(arms, want);
}

/// A join keeps every class it meets, the ones below another among them, and
/// asks the order about none: what one stands for of another is for the
/// reader to leave out.
#[test]
fn a_join_keeps_every_class() {
    let order = Tree::of(&[("Twig", &["Leaf", "Node"]), ("Leaf", &["Node"]), ("Ring1", &["Ring2"]), ("Ring2", &["Ring1"])]);
    let arms = [
        exactly("Leaf"), object("Leaf"), object("Node"), object("Ring1"), object("Ring2"), exactly("Twig"),
        invocant("Leaf"), tag(1, Some("Twig")), tag(2, Some("Node")),
    ];
    let mut want = arms.to_vec();
    want.sort();
    assert_eq!(left(&arms, &order), want);
    assert_eq!(order.1.get(), 0);
}

/// The class a constructor was called on, beside the same class stated, is one
/// entry, stated: two would be asked every question twice. It stays beside any
/// other entry, the class or a child of it among them. An object that says
/// what it holds may then hold anything beside that.
#[test]
fn a_class_supposed_is_the_same_class_stated() {
    let order = Tree::of(&[("Leaf", &["Node"])]);
    let supposed = |c: &str| InferredType::ClassName(crate::solver::value::ObjectOf { supposed: true, ..crate::solver::value::ObjectOf::exactly(c) });
    let holding = |t: InferredType, inside: InferredType| InferredType::Object { on: Box::new(t), inside: crate::solver::value::Held::new(inside) };
    for (held, want) in [
        (vec![supposed("Leaf"), exactly("Leaf")], vec![exactly("Leaf")]),
        (vec![supposed("Leaf"), exactly("Leaf"), supposed("Node")], vec![exactly("Leaf"), supposed("Node")]),
        (vec![supposed("Leaf"), object("Leaf"), exactly("Node")], vec![supposed("Leaf"), object("Leaf"), exactly("Node")]),
        (vec![supposed("Leaf"), holding(exactly("Leaf"), InferredType::HashRef)], vec![holding(exactly("Leaf"), InferredType::Open(Box::new(InferredType::HashRef), crate::solver::graph::Beside::Anything))]),
    ] {
        let mut want = want;
        want.sort();
        assert_eq!(left(&held, &order), want, "{held:?}");
    }
}

/// The answer a reader gets: `exactly Twig` and `ref` of a `Leaf` say no more
/// than `Node or a child` does, and `exactly Node` beside a child it is not
/// says something the child does not.
#[test]
fn a_reader_is_told_each_class_once() {
    let order = Tree::of(&[("Twig", &["Leaf", "Node"]), ("Leaf", &["Node"]), ("Ring1", &["Ring2"]), ("Ring2", &["Ring1"])]);
    let told = |arms: &[InferredType]| {
        let mut out = join_all(arms, &order).expect("some arm").uncovered(&order).receiver_arms().to_vec();
        out.sort();
        out
    };
    for (held, left) in [
        (vec![exactly("Twig"), object("Leaf"), object("Node"), tag(1, Some("Leaf")), tag(2, Some("Node"))], vec![object("Node")]),
        (vec![exactly("Node"), object("Leaf"), exactly("Twig")], vec![exactly("Node"), object("Leaf")]),
        (vec![exactly("Leaf"), exactly("Node")], vec![exactly("Leaf"), exactly("Node")]),
        (vec![object("Leaf"), tag(1, Some("Leaf"))], vec![object("Leaf")]),
        // the string may name a child, which `exactly Leaf` is not
        (vec![exactly("Leaf"), tag(1, Some("Leaf"))], vec![exactly("Leaf"), tag(1, Some("Leaf"))]),
        (vec![object("Ring1"), object("Ring2")], vec![object("Ring1"), object("Ring2")]),
        (vec![object("Node"), tag(1, Some("Other"))], vec![object("Node"), tag(1, Some("Other"))]),
    ] {
        let mut left = left;
        left.sort();
        assert_eq!(told(&held), left, "{held:?}");
    }
}

/// What a list or a hash holds is told as a value alone is.
#[test]
fn a_reader_is_told_each_class_once_in_every_part() {
    let order = Tree::of(&[("Leaf", &["Node"])]);
    let both = join_all(&[exactly("Node"), object("Leaf"), object("Node")], &order).expect("some arm");
    let holding = |part: InferredType| {
        let list = InferredType::Sequence(Seq::new(vec![Held::new(part.clone())], vec![], ListForm::Values));
        let hash = InferredType::HashWithKeys { keys: SharedKeys::in_order(vec![("k".into(), Some(Held::new(part.clone())))]), rest: None, form: ListForm::Ref };
        [list, hash, join(&part, &InferredType::Unknown, &order)]
    };
    for (held, left) in holding(both).into_iter().zip(holding(object("Node"))) {
        assert_eq!(held.uncovered(&order), left);
    }
}

/// A call asks `Node or a child`, and not again the classes it covers. An
/// object of exactly a class covers no other, a child not its parent, and a
/// generic object, which answers by what it holds too, none.
#[test]
fn an_object_or_a_child_stands_for_the_classes_below() {
    let order = Tree::of(&[("Twig", &["Leaf", "Node"]), ("Leaf", &["Node"])]);
    let generic = InferredType::Parametric(crate::model::file_analysis::ParametricType::Instance {
        base: "Node".into(),
        args: Vec::new(),
    });
    for (asked, other, covers) in [
        (object("Node"), exactly("Node"), true),
        (object("Node"), exactly("Twig"), true),
        (object("Node"), object("Leaf"), true),
        (invocant("Node"), exactly("Twig"), true),
        (exactly("Node"), exactly("Twig"), false),
        (exactly("Node"), object("Node"), false),
        (object("Leaf"), exactly("Node"), false),
        (object("Node"), exactly("Other"), false),
        (generic, exactly("Node"), false),
    ] {
        assert_eq!(asked.stands_for(&other, &order), covers, "{asked:?} for {other:?}");
    }
}

/// Sixteen classes are held, and one more is any object at all, whichever
/// order they come in and however few kinds they are.
#[test]
fn a_value_holds_sixteen_classes() {
    let classes = |n: usize| (0..n).map(|i| exactly(&format!("K{i:02}"))).collect::<Vec<_>>();
    assert_eq!(join_all(&classes(16), &Unordered).expect("some arm").receiver_arms().len(), 16);
    assert_eq!(join_all(&classes(17), &Unordered), Some(InferredType::Unknown));
    let kids = [&classes(16)[..], &[object("Base")]].concat();
    let under: Vec<(String, [&str; 1])> = (0..16).map(|i| (format!("K{i:02}"), ["Base"])).collect();
    let order = Tree::of(&under.iter().map(|(c, up)| (c.as_str(), &up[..])).collect::<Vec<_>>());
    assert_eq!(join_all(&kids, &order), Some(InferredType::Unknown), "the covered ones count");
}

/// `String` takes in every string that says what it names.
#[test]
fn a_plain_string_takes_in_every_tag() {
    let order = Tree::of(&[]);
    let arms = [tag(1, None), tag(2, Some("A")), InferredType::String, object("B")];
    assert_eq!(left(&arms, &order), [object("B"), InferredType::String]);
}
