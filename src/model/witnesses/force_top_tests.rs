//! A `Reads::Top` reader keeps only what an answer's top decides: the
//! classes it dispatches on, each arm's rep, undef and absence. Typing a
//! container's lazy right sides must never move that, so forcing the top
//! alone (and dropping the rest) reads what forcing everything reads.

use crate::solver::graph::Beside;
use super::lazy::{spelling_closes, spelling_opens};
use super::registry::{drop_slot_lazies, force_each_with, force_top_with, slot_value};
use super::{CallArgs, LazyRhs, Parts, RefRep, RightSides, UndefAtUse, UseNeeds, WitnessAttachment};
use crate::model::file_analysis::{join, join_all, Held, InferredType, KeyRest, ListForm, Seq, SharedKeys, Span, Unordered};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

fn atom(rng: &mut Rng) -> InferredType {
    use InferredType as T;
    match rng.below(14) {
        0 => T::ClassName("A".into()),
        1 => T::ClassName("B".into()),
        2 => T::Numeric,
        3 => T::String,
        4 => T::CodeRef { return_edge: None },
        5 => T::HashRef,
        6 => T::ArrayRef,
        7 => T::Undef,
        8 => T::Unknown,
        9 => T::Never,
        10 => T::Bool,
        _ => T::Numeric,
    }
}

/// A term the test forces by its number: one per write site.
fn lazy(id: usize) -> InferredType {
    let p = tree_sitter::Point::new(id, 0);
    InferredType::Lazy(RightSides::from(LazyRhs {
        bag: crate::model::witnesses::BagId::Written(1),
        file: None,
        expr: WitnessAttachment::Expr(Span { start: p, end: p }),
        slot: None,
        point: None,
        arity: crate::model::witnesses::ArgCount::NoCall,
        demand: None,
        receiver: None,
        args: CallArgs::default(),
        opened: false,
        past: Default::default(),
    }))
}

/// A value as a solved system answers one: lazy right sides in its slots,
/// and at its top where a read opened one. A container needing a part that
/// has no value is no value itself (`holds_never_part`).
fn value(rng: &mut Rng, depth: usize, lazies: usize) -> InferredType {
    let t = any_value(rng, depth, lazies);
    if t.holds_never_part() { InferredType::Never } else { t }
}

fn any_value(rng: &mut Rng, depth: usize, lazies: usize) -> InferredType {
    use InferredType as T;
    if depth == 0 {
        return if rng.below(3) == 0 { lazy(rng.below(lazies)) } else { atom(rng) };
    }
    let held = |rng: &mut Rng| Held::new(value(rng, depth - 1, lazies)).hoped(rng.below(4) == 0);
    let form = |rng: &mut Rng| if rng.below(5) == 0 { ListForm::Values } else { ListForm::Ref };
    match rng.below(10) {
        0..=2 => {
            let mut names = vec!["a", "b", "c"];
            let keys: Vec<(String, Option<Held>)> = (0..rng.below(4))
                .map(|_| {
                    let k = names.swap_remove(rng.below(names.len())).to_string();
                    (k, Some(held(rng)))
                })
                .collect();
            let rest = (rng.below(3) == 0).then(|| KeyRest { key: Held::new(T::String), value: held(rng) });
            T::HashWithKeys { keys: SharedKeys::in_order(keys), rest, form: form(rng), made: rng.below(2) == 0 }
        }
        3..=4 => {
            let prefix = (0..rng.below(3)).map(|_| held(rng)).collect();
            let rest = (0..rng.below(2)).map(|_| held(rng)).collect();
            T::Sequence(Seq::new(prefix, rest, form(rng), rng.below(2) == 0))
        }
        5..=6 => {
            let arms: Vec<T> = (0..2 + rng.below(4)).map(|_| value(rng, depth - 1, lazies)).collect();
            join_all(&arms, &Unordered).expect("some arm")
        }
        7 => join(&value(rng, depth - 1, lazies), &T::Undef, &Unordered),
        8 => T::Open(Box::new(value(rng, depth - 1, lazies)), Beside::Anything),
        _ => lazy(rng.below(lazies)),
    }
}

/// What a `Reads::Top` reader keeps.
fn top_of(t: &InferredType) -> String {
    let needs = |rep| UseNeeds { rep, strings: false, undef: UndefAtUse::Vivifies, objects: true };
    let mut arms: Vec<String> = t
        .receiver_arms()
        .iter()
        .map(|a| {
            let takes = [RefRep::Hash, RefRep::Array, RefRep::Code].map(|r| !a.admitted(needs(r), &Unordered).is_never());
            format!("{:?}:{takes:?}", a.class_name())
        })
        .collect();
    arms.sort();
    arms.dedup();
    let mark = match t {
        InferredType::Undef => "undef",
        InferredType::Optional(_) => "optional",
        InferredType::Hopefully(_) => "hoped",
        _ => "",
    };
    format!(
        "never={} known={} open={} dispatches_open={} {mark} {arms:?}",
        t.is_never(),
        t.is_known(),
        t.receiver_is_open(),
        t.dispatches_open()
    )
}

#[test]
fn fuzz_force_top_keeps_the_top() {
    const LAZIES: usize = 6;
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..4000 {
        // What each write site forces to, this round.
        let forced: Vec<InferredType> = (0..LAZIES).map(|_| value(&mut rng, 2, 1)).collect();
        let forced: Vec<InferredType> = forced.into_iter().map(|t| force_each_with(t, &Unordered, &mut |_| InferredType::Unknown)).collect();
        let x = value(&mut rng, 3, LAZIES);
        fn typed(sides: &RightSides, forced: &[InferredType]) -> InferredType {
            match sides.parts() {
                Parts::One(LazyRhs { expr: WitnessAttachment::Expr(s), .. }) => slot_value(Some(forced[s.start.row].clone())),
                Parts::One(_) => unreachable!(),
                Parts::Both(low, high) => join(&typed(low, forced), &typed(high, forced), &Unordered),
            }
        }
        let mut force = |s: &RightSides| typed(s, &forced);
        let whole = force_each_with(x.clone(), &Unordered, &mut force);
        let top = drop_slot_lazies(force_top_with(x.clone(), &Unordered, &mut force), &Unordered);
        assert!(!top.holds_lazy(), "round {round}: {top:?}");
        assert_eq!(top_of(&whole), top_of(&top), "round {round}\nx = {x:?}\nwhole = {whole:?}\ntop = {top:?}");
    }
}

#[test]
fn a_method_may_be_called_on_a_shape_whatever_its_slots_hold() {
    use InferredType as T;
    // `[lazy…]|{ a => lazy, … => Numeric }`: either container may have been
    // blessed since, typed slots or not, so which class a call runs in is open.
    let list = T::Sequence(Seq::new(Vec::new(), vec![Held::new(lazy(0))], ListForm::Ref, false));
    let rest = KeyRest { key: Held::new(T::String), value: Held::new(T::Numeric) };
    let hash = T::HashWithKeys { keys: SharedKeys::in_order(vec![("a".to_string(), Some(Held::new(lazy(0))))]), rest: Some(rest), form: ListForm::Ref, made: false };
    spelling_opens();
    let x = join(&list, &hash, &Unordered);
    spelling_closes();
    assert_eq!(x.receiver_arms().len(), 2, "{x:?}");

    let typed = force_each_with(x.clone(), &Unordered, &mut |_| T::Numeric);
    assert!(!typed.holds_lazy() && typed.dispatches_open(), "{typed:?}");
    let untyped = drop_slot_lazies(x, &Unordered);
    assert!(!untyped.holds_lazy() && untyped.dispatches_open(), "{untyped:?}");
}
