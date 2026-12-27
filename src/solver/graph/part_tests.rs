//! A join of more members than `MOST_SPELLED` is held as one member of the
//! joins that take it in (`Op::Part`), and answers as if it were spelled out.

use super::*;
use crate::solver::laws_tests::shown;

/// `K1` and `K2` stand under `Base`.
fn store() -> Store {
    let mut s = Store::with_config(SolveConfig::new(&NoRules));
    let told = |k: &str| Ancestry::of(k, (k != "Base").then(|| "Base".to_string()));
    assert!(s.order_classes(["K1", "K2", "Base"].map(told).to_vec()));
    s
}

fn classes(s: &mut Store) -> Vec<N> {
    ["K1", "K2", "K3", "K4", "K5"].map(|k| s.class(k)).to_vec()
}

/// The answers of `of`, solved as one system of holes.
fn solved(s: &mut Store, holes: usize, of: impl FnOnce(&mut Store, &[N]) -> Vec<N>) -> Vec<String> {
    let start = s.next_node();
    let x: Vec<N> = (0..holes).map(|_| s.hole()).collect();
    let said = of(s, &x);
    for (&h, n) in x.iter().zip(said) {
        s.fill_hole(h, n);
    }
    s.seal(start);
    s.settle();
    x.into_iter().map(|h| shown(s, h)).collect()
}

const TOP: &str = r#""Top""#;
const BASE_AND_THREE: &str = r#"{"Union":[{"ClassName":"Base"},{"ClassName":"K3"},{"ClassName":"K4"},{"ClassName":"K5"}]}"#;

/// `$x = K1..K5; $y = $x | Base`: `$x` read is cut at four kinds, and `$y`
/// takes K1 and K2 into Base before anything is cut.
#[test]
fn a_wide_join_is_cut_where_it_is_read_and_not_where_it_is_joined() {
    let mut s = store();
    let k = classes(&mut s);
    let base = s.class("Base");
    let got = solved(&mut s, 3, |s, x| {
        let flat: Vec<N> = k.iter().copied().chain([base]).collect();
        vec![s.join(&k), s.join(&[x[0], base]), s.join(&flat)]
    });
    assert_eq!(got, [TOP, BASE_AND_THREE, BASE_AND_THREE]);
}

/// `$x = $y | K1..K5; $y = $x | Base`: joins that name each other are one.
#[test]
fn wide_joins_that_name_each_other_are_one() {
    let mut s = store();
    let k = classes(&mut s);
    let base = s.class("Base");
    let got = solved(&mut s, 2, |s, x| {
        let all: Vec<N> = k.iter().copied().chain([x[1]]).collect();
        vec![s.join(&all), s.join(&[x[0], base])]
    });
    assert_eq!(got, [BASE_AND_THREE; 2]);
}

/// A hash key that may be missing, over a wide join beside Base: the escape
/// of the hash opens what the key holds member by member, still uncut.
#[test]
fn an_escape_opens_a_wide_join_uncut() {
    let mut s = store();
    let k = classes(&mut s);
    let base = s.class("Base");
    let got = solved(&mut s, 2, |s, x| {
        let held = s.join(&[x[0], base]);
        let held = s.with_hope(held);
        let hash = s.lit_hash(0, vec![("a".into(), Slot { n: held })], None);
        let none = s.novalue;
        let escaped = s.extend(hash, vec![Step::W(Hop::Unknown)], none);
        vec![s.join(&k), s.read(escaped, &[Step::P(PStep::HashKey("a".into()))])]
    });
    assert_eq!(got, [TOP.to_string(), format!(r#"{{"Hopefully":{{"Open":{BASE_AND_THREE}}}}}"#)]);
}

/// N joins, each of the one before and one value more: 20 more joins write
/// 95 more names, wherever in the chain they stand.
#[test]
fn a_chain_of_joins_costs_its_length() {
    let named = |n: usize| {
        let mut s = store();
        let of: Vec<N> = (0..n).map(|i| s.class(&format!("C{i}"))).collect();
        solved(&mut s, n, |s, x| (0..n).map(|i| if i == 0 { of[0] } else { s.join(&[x[i - 1], of[i]]) }).collect());
        s.core.ops.iter().map(|op| op.operands(&s.core.sites).len()).sum::<usize>()
    };
    assert_eq!([named(20), named(40), named(80)], [89, 184, 374]);
}

/// `$x` in a loop, over K1..K5 and over a join two names deep that holds
/// Base, each valued in the same round: the held joins are up to date when
/// `$x` first reads them, or it hears of K1..K5 alone and is cut for good.
#[test]
fn a_held_join_is_up_to_date_before_anything_reads_it() {
    let mut s = store();
    let k = classes(&mut s);
    let base = s.class("Base");
    let got = solved(&mut s, 3, |s, x| {
        let mut copy = |of: N, st: PStep| s.read(of, &[Step::P(st)]);
        let inner = [copy(base, PStep::Stored), copy(base, PStep::Present), copy(base, PStep::Defined), copy(k[2], PStep::Present), copy(k[2], PStep::Defined)];
        let outer = [x[0], copy(k[3], PStep::Present), copy(k[3], PStep::Defined), copy(k[4], PStep::Present), copy(k[4], PStep::Defined)];
        let mut all: Vec<N> = k.iter().map(|&k| copy(k, PStep::Stored)).collect();
        all.extend([x[1], copy(x[2], PStep::Stored)]);
        vec![s.join(&inner), s.join(&outer), s.join(&all)]
    });
    assert_eq!(got[2], BASE_AND_THREE);
}

/// `$y = $x | Base`, where `$x` gains K1..K5 the round after `$y` took Base
/// in: what comes is cut with what is held, never before it.
#[test]
fn what_a_join_gains_is_cut_with_what_it_holds() {
    let mut s = store();
    let k = classes(&mut s);
    let base = s.class("Base");
    let got = solved(&mut s, 2, |s, x| {
        let later: Vec<N> = k.iter().map(|&k| s.read(k, &[Step::P(PStep::Stored)])).collect();
        vec![s.join(&later), s.join(&[x[0], base])]
    });
    assert_eq!(got, [TOP, BASE_AND_THREE]);
}

/// `$x = {a => 1} | {a => 's'} | {b => 1} | {c => 1} | $x read as stored`:
/// the literals are settled before the loop is, and the join that holds them
/// is the loop's. Valued with them it would name a cell for `a` that nothing
/// remembers, and its own rounds would make another.
#[test]
fn a_held_join_waits_for_the_settle_it_is_in() {
    let mut s = Store::with_config(SolveConfig::new(&NoRules));
    let start = s.next_node();
    let x = s.hole();
    let mut of: Vec<N> = [("a", "Numeric"), ("a", "String"), ("b", "Numeric"), ("c", "Numeric")]
        .map(|(key, kind)| {
            let v = s.atom(kind);
            let v = s.read(v, &[Step::P(PStep::Stored)]);
            s.lit_hash(0, vec![(key.into(), Slot { n: v })], None)
        })
        .to_vec();
    of.push(s.read(x, &[Step::P(PStep::Present)]));
    let all = s.join(&of);
    s.fill_hole(x, all);
    s.seal(start);
    s.settle_closed(start);
    s.settle();
    let maybe = |of: &str| format!(r#"{{"Hopefully":{of}}}"#);
    let (a, one) = (maybe(r#"{"Union":["Numeric","String"]}"#), maybe(r#""Numeric""#));
    assert_eq!(shown(&mut s, x), format!(r#"{{"HashWithKeys":{{"form":0,"keys":{{"Def":[["a",{a}],["b",{one}],["c",{one}]]}},"rest":null}}}}"#));
}

/// `$n = {d => K1|K2|Base|K3, next => {d => K1|K4}}`, `$n` its own `next`: `d`
/// gains its fifth member in a round, and a join of all five is in the
/// system already, held as one. A slot found to be that one would hold one
/// member where it held four, and the solve ends by what a value holds rising.
#[test]
fn a_slot_that_gains_a_member_never_holds_fewer() {
    let mut s = store();
    let [a, b, c, d, e] = ["K1", "K2", "Base", "K3", "K4"].map(|k| s.class(k));
    let start = s.next_node();
    let node = s.hole();
    let all = s.join(&[a, b, c, d, e]);
    let (four, two) = (s.join(&[a, b, c, d]), s.join(&[a, e]));
    let next = s.lit_hash(0, vec![("d".into(), Slot { n: two })], None);
    let first = s.lit_hash(0, vec![("d".into(), Slot { n: four }), ("next".into(), Slot { n: next })], None);
    let step = s.read(node, &[Step::P(PStep::HashKey("next".into()))]);
    let either = s.join(&[first, step]);
    s.fill_hole(node, either);
    s.seal(start);
    s.settle();
    let of_d = s.read(node, &[Step::P(PStep::HashKey("d".into())), Step::P(PStep::Defined)]);
    s.settle();
    let five = r#"{"Union":[{"ClassName":"Base"},{"ClassName":"K3"},{"ClassName":"K4"}]}"#;
    assert_eq!(shown(&mut s, all), five);
    assert_eq!(shown(&mut s, of_d), five);
}

/// `$h = $x ? {k0 => K1, ..., k59 => K1} : {}`, asked once beside a third hash
/// and then alone. The check on a settled store joins the two again in passing
/// and throws away what it made, so the next join of them makes its own: a key
/// it holds is `K1` where it is there at all.
#[test]
fn two_hashes_joined_in_passing_are_joined_afresh() {
    let mut s = store();
    let [one, other] = ["K1", "K3"].map(|k| s.class(k));
    s.join(&[one, other]);
    let start = s.next_node();
    let of = |s: &mut Store, v: N| {
        let keys = (0..60).map(|i| (format!("k{i}"), Slot { n: v })).collect();
        s.lit_hash(0, keys, None)
    };
    let a = of(&mut s, one);
    let none = s.lit_hash(0, vec![], None);
    let holder = s.lit_hash(0, vec![("in".into(), Slot { n: none })], None);
    // a round after the other two
    let b = s.read(holder, &[Step::P(PStep::HashKey("in".into()))]);
    let c = of(&mut s, other);
    s.join(&[a, b, c]);
    s.seal(start);
    s.settle();
    let two = s.join(&[a, b]);
    let k7 = s.read(two, &[Step::P(PStep::HashKey("k7".into()))]);
    s.settle();
    assert_eq!(shown(&mut s, k7), r#"{"Hopefully":{"ClassName":"K1"}}"#);
}

/// `$h = $h | K1` with `$h = {k => K1}{k} | K2`, joined on with four more once
/// `$h` is written: the wide join takes the narrow one's members, `$h` among
/// them by the name it had while it was open.
#[test]
fn a_wide_join_hears_a_variable_written_after_it_was_named() {
    let mut s = store();
    let [k1, k2] = ["K1", "K2"].map(|k| s.class(k));
    let four: Vec<N> = ["Y0", "Y1", "Y2", "Y3"].map(|k| (k.to_string(), Slot { n: s.class(k) })).map(|kv| s.lit_hash(0, vec![kv], None)).to_vec();
    let start = s.next_node();
    let h = s.hole();
    let first = s.join(&[h, k1]);
    let of = s.lit_hash(0, vec![("k".into(), Slot { n: k1 })], None);
    let read = s.read(of, &[Step::P(PStep::HashKey("k".into()))]);
    let written = s.join(&[read, k2]);
    s.fill_hole(h, written);
    let all = s.join(&[vec![first], four].concat());
    s.seal(start);
    s.settle();
    let keys = [0, 1, 2, 3].map(|i| format!(r#"["Y{i}",{{"Hopefully":{{"ClassName":"Y{i}"}}}}]"#)).join(",");
    let hash = format!(r#"{{"HashWithKeys":{{"form":0,"keys":{{"Def":[{keys}]}},"rest":null}}}}"#);
    assert_eq!(shown(&mut s, all), format!(r#"{{"Union":[{{"ClassName":"K1"}},{{"ClassName":"K2"}},{hash}]}}"#));
}
