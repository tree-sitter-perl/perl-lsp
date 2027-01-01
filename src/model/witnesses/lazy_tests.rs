//! A lazy right side is spelled for the solver by its number in this
//! thread's table (`lazy.rs`). The value stores a memo scope holds outlive
//! the query that numbered a term, so a number must never name two terms.

use super::lazy::{spelling_closes, spelling_opens};
use super::{CallArgs, LazyRhs, Parts, RightSides, WitnessAttachment};
use crate::model::file_analysis::{opaque_text, EngineKinds, Held, InferredType, SharedKeys, Span, Unordered};
use crate::solver::value::Kinds;
use crate::solver::graph::LangRules;
use crate::solver::graph::SolveConfig;
use crate::solver::value::store::{Joined, ValueStore};

fn lazy(row: usize) -> InferredType {
    let p = tree_sitter::Point::new(row, 0);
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

fn spelled_in_a_query(t: &InferredType) -> String {
    spelling_opens();
    let s = opaque_text(t).expect("spelled inside a query");
    spelling_closes();
    s
}

#[test]
fn two_queries_never_spell_two_terms_alike() {
    let first = spelled_in_a_query(&lazy(1));
    let second = spelled_in_a_query(&lazy(2));
    assert_ne!(first, second);
}

/// `Unicode::UCD`'s `SWASHNEW`: a store held across queries kept the first
/// query's term under a number the next query gave another term, and a
/// join there read the old term back for the new one (two keys' values
/// swapped and merged).
#[test]
fn a_held_store_reads_each_query_its_own_term() {
    let order = Unordered;
    let cfg = SolveConfig { rules: LangRules::of(&order), ..SolveConfig::new(EngineKinds::engine()) };
    let mut store = ValueStore::<EngineKinds>::new(cfg);
    let hash = |t: InferredType| InferredType::HashWithKeys {
        keys: SharedKeys::in_order(vec![("a".to_string(), Some(Held::new(t)))]),
        rest: None,
        form: crate::model::file_analysis::ListForm::Ref, made: true,
    };
    for row in [1, 2] {
        spelling_opens();
        let written = hash(lazy(row));
        let joined = match store.join(&[&written, &InferredType::Undef], usize::MAX) {
            Joined::Value(v) => v,
            _ => panic!("the store holds both"),
        };
        spelling_closes();
        assert_eq!(joined, InferredType::Optional(Box::new(written)), "query {row}");
    }
}

fn wide_hash(tag: usize, keys: usize) -> InferredType {
    InferredType::HashWithKeys {
        keys: SharedKeys::in_order((0..keys).map(|k| (format!("k{tag}_{k}"), Some(Held::new(InferredType::Undef)))).collect()),
        rest: None,
        form: crate::model::file_analysis::ListForm::Ref, made: true,
    }
}

/// FHEM's `10_CUL_HM.pm`: the lists a store had lowered stayed alive in
/// its memo, uncounted, and one file's run held 1.3 GB of them.
#[test]
fn a_store_counts_the_lists_its_memo_keeps() {
    let order = Unordered;
    let cfg = SolveConfig { rules: LangRules::of(&order), ..SolveConfig::new(EngineKinds::engine()) };
    let mut store = ValueStore::<EngineKinds>::new(cfg);
    let before = store.held();
    let keys = 1000;
    let Joined::Value(_) = store.join(&[&wide_hash(0, keys), &InferredType::Undef], usize::MAX) else { panic!("the store holds both") };
    let list = keys * std::mem::size_of::<(String, Option<Held>)>();
    assert!(store.held() - before >= list as u64, "held {} of a {list}-byte list", store.held() - before);
}

/// The cap counts what a store holds past its first question, so a value
/// larger than the cap is still shared by the questions about it.
#[test]
fn stores_past_the_cap_start_afresh() {
    use crate::solver::value::store::ValueStores;
    let order = Unordered;
    let ask = |stores: &mut ValueStores<EngineKinds>, tag: usize| {
        assert!(stores.join(&[&wide_hash(tag, 10), &InferredType::Undef], &order, usize::MAX).is_some());
        stores.held()
    };
    let mut roomy = ValueStores::<EngineKinds>::capped_at(1 << 20);
    let first = ask(&mut roomy, 0);
    let second = ask(&mut roomy, 1);
    assert!(first > 1 && second > first, "a store under the cap is kept: {first}, {second}");

    let mut tight = ValueStores::<EngineKinds>::capped_at(1);
    assert_eq!(ask(&mut tight, 0), first, "the first question's store is kept, whatever it holds");
    assert_eq!(ask(&mut tight, 1), 0, "a store past the cap is gone after the question");
}

/// 240 subs that each join one 6,000-key literal: the literal alone is past
/// the cap, and a store emptied after each join laid it 240 times.
#[test]
fn a_value_larger_than_the_cap_is_laid_once_for_a_run_of_questions() {
    use crate::solver::value::store::ValueStores;
    let order = Unordered;
    let mut stores = ValueStores::<EngineKinds>::capped_at(1 << 16);
    let wide = wide_hash(0, 4000);
    let mut held = Vec::new();
    for _ in 0..8 {
        assert!(stores.join(&[&wide, &InferredType::Undef], &order, usize::MAX).is_some());
        held.push(stores.held());
    }
    assert!(held[0] > 1 << 16, "the value alone passes the cap: {held:?}");
    assert!(held.iter().all(|h| *h == held[0]), "asked again, the store answers from what it holds: {held:?}");
}

/// An escape that ends on a right side nobody has typed looks into nothing:
/// the term stays, noted as opened, and typing waits for a read. One that
/// goes through it types it.
#[test]
fn an_escape_leaves_the_right_side_it_opens_untyped() {
    use crate::model::file_analysis::WriteKey;
    let holding = |v: InferredType| InferredType::HashWithKeys {
        keys: SharedKeys::new(vec![("k".into(), Some(Held::new(v)))]),
        rest: None,
        form: Default::default(), made: true,
    };
    let asked = |hops: &[WriteKey]| {
        spelling_opens();
        let (mut t, mut asked) = (holding(lazy(1)), 0);
        super::mutation_extension::extend_in_place_typing(&mut t, hops, None, crate::model::witnesses::Lands::by_reference(false), &Unordered, Some(&mut |_| {
            asked += 1;
            holding(InferredType::Numeric)
        }));
        spelling_closes();
        (t, asked)
    };
    let k = || WriteKey::Hash("k".into());
    let mut opened = lazy(1);
    if let InferredType::Lazy(l) = &mut opened {
        *l = l.opened();
    }
    assert_eq!(asked(&[k(), WriteKey::Unknown]), (holding(opened), 0));
    assert_eq!(asked(&[k(), k(), WriteKey::Unknown]).1, 1);
}

/// The right sides a slot may hold are one arm of its value, and one value
/// whatever order the writes were met in.
#[test]
fn the_right_sides_of_a_slot_are_one_value() {
    use crate::model::file_analysis::join;
    let met = |rows: &[usize]| rows.iter().fold(InferredType::Numeric, |t, row| join(&t, &lazy(*row), &Unordered));
    spelling_opens();
    let (slot, other) = (met(&[1, 2, 3, 4, 5, 6, 7]), met(&[6, 2, 7, 1, 5, 3, 4, 2]));
    spelling_closes();
    assert_eq!(slot, other);
    let InferredType::Union(arms) = &slot else { panic!("{slot:?}") };
    assert_eq!(arms.len(), 2);
}

/// A right side a slot holds both as written and handed to someone who may
/// write into it is one that may have been written into.
#[test]
fn a_right_side_opened_once_is_opened() {
    let InferredType::Lazy(l) = lazy(1) else { unreachable!() };
    let InferredType::Lazy(other) = lazy(2) else { unreachable!() };
    assert_eq!(l.or(&other).or(&l.opened()), other.or(&l.opened()));
    assert_ne!(l.or(&other), other.or(&l.opened()));
    assert_eq!(l.or(&other).opened(), l.opened().or(&other.opened()));
}

/// The places a set's right sides stand are the same whichever call of the
/// sub they are read in and whatever order they were met in.
#[test]
fn a_set_stands_where_its_right_sides_do() {
    let called = |row: usize, call: usize| {
        let InferredType::Lazy(l) = lazy(row) else { unreachable!() };
        let Parts::One(term) = l.parts() else { unreachable!() };
        let receiver = Some(InferredType::ClassName(format!("C{call}").into()));
        RightSides::from(LazyRhs { receiver, ..term.clone() })
    };
    let (one, other) = (called(1, 1).or(&called(2, 1)), called(2, 2).or(&called(1, 2)));
    assert_ne!(one, other);
    assert_eq!(one.sites(), other.sites());
    assert_ne!(one.sites(), called(1, 1).or(&called(3, 1)).sites());
}

/// The right sides of a set are read from the last one written to the first,
/// whatever path the file has: an order that turns on the path costs another
/// amount in every directory.
#[test]
fn a_set_is_read_from_the_last_right_side_to_the_first() {
    let written = |path: &str, row: usize| {
        let InferredType::Lazy(l) = lazy(row) else { unreachable!() };
        let Parts::One(term) = l.parts() else { unreachable!() };
        RightSides::from(LazyRhs { file: Some(std::path::Path::new(path).into()), ..term.clone() })
    };
    fn rows(set: &RightSides, out: &mut Vec<usize>) {
        match set.parts() {
            Parts::One(LazyRhs { expr: WitnessAttachment::Expr(at), .. }) => out.push(at.start.row),
            Parts::One(_) => unreachable!(),
            Parts::Both(low, high) => {
                rows(low, out);
                rows(high, out);
            }
        }
    }
    for path in ["/a/A.pm", "/b/A.pm", "/c/A.pm"] {
        let set = [40, 7, 300, 8, 1].map(|row| written(path, row)).into_iter().reduce(|all, one| all.or(&one)).unwrap();
        let mut read = Vec::new();
        rows(&set, &mut read);
        assert_eq!(read, [300, 40, 8, 7, 1], "{path}");
    }
}
