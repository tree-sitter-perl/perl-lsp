//! The join is a lattice join: the answer depends on the set of values
//! joined, never on the order or the grouping they arrive in. Every fold
//! reads it in whatever order its arms were met (paths, source order, a
//! graph's node ids), so a join that answered by arrival would answer by
//! which caller asked.

use super::types::{join_all, join_part, join_step, joined_whole, Held, KeyRest, ListForm, Seq, SharedKeys, SharedSeq, UNION_WIDTH_CAP};
use super::*;

/// `B`, `C` under `A`; `D`, `E` under nothing; every rule a language can
/// declare, so each absorption is in play at once.
struct Classes;

impl TypeOrder for Classes {
    fn ancestry(&self, class: &str) -> Ancestry {
        Ancestry::of(class, matches!(class, "B" | "C").then(|| "A".to_string()))
    }

    fn holds(&self, rule: Subsumption) -> bool {
        rule != Subsumption::ListIntoMap
    }
}

struct Maps;

impl TypeOrder for Maps {
    fn ancestry(&self, class: &str) -> Ancestry {
        Classes.ancestry(class)
    }

    fn holds(&self, rule: Subsumption) -> bool {
        rule == Subsumption::ListIntoMap
    }
}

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
    match rng.below(16) {
        0 => T::ClassName("A".into()),
        1 => T::ClassName("B".into()),
        2 => T::ClassName("C".into()),
        3 => T::ClassName("D".into()),
        4 => T::ClassName("E".into()),
        5 => T::Numeric,
        6 => T::String,
        7 => T::Bool,
        8 => T::Regexp,
        9 => T::CodeRef { return_edge: None },
        10 => T::HashRef,
        11 => T::ArrayRef,
        12 => T::Undef,
        13 => T::Unknown,
        14 => T::Never,
        _ => T::Numeric,
    }
}

fn form(rng: &mut Rng) -> ListForm {
    if rng.below(5) == 0 { ListForm::Values } else { ListForm::Ref }
}

fn held(rng: &mut Rng, depth: usize, recs: &[InferredType], order: &dyn TypeOrder) -> Held {
    let hoped = rng.below(4) == 0;
    Held::new(value(rng, depth, recs, order)).hoped(hoped)
}

/// A value as a producer makes one: a shape's keys in any order written, a
/// union as a join made it.
/// A container as the registry builds one: what its join alone answers, the
/// parts with no value dropped or carried up.
fn built(t: InferredType, order: &dyn TypeOrder) -> InferredType {
    joined_whole(t, order)
}

fn value(rng: &mut Rng, depth: usize, recs: &[InferredType], order: &dyn TypeOrder) -> InferredType {
    use InferredType as T;
    if depth == 0 {
        return atom(rng);
    }
    match rng.below(12) {
        0..=2 => {
            let mut names = vec!["a", "b", "c", "d", "0", "1", "2", "70"];
            let keys: Vec<(String, Option<Held>)> = (0..rng.below(4))
                .map(|_| {
                    let k = names.swap_remove(rng.below(names.len())).to_string();
                    (k, (rng.below(6) != 0).then(|| held(rng, depth - 1, recs, order)))
                })
                .collect();
            let rest = (rng.below(3) == 0).then(|| KeyRest {
                key: Held::new(if rng.below(2) == 0 { T::String } else { T::Numeric }),
                value: held(rng, depth - 1, recs, order),
            });
            built(T::HashWithKeys { keys: SharedKeys::in_order(keys), rest, form: form(rng), made: rng.below(2) == 0 }, order)
        }
        3..=5 => {
            let mut part = |n: usize| (0..rng.below(n)).map(|_| held(rng, depth - 1, recs, order)).collect::<Vec<_>>();
            let (prefix, rest) = (part(3), part(3));
            built(T::Sequence(Seq::new(prefix, rest, form(rng), rng.below(2) == 0)), order)
        }
        // Past the cap as often as under it.
        6..=7 => {
            let arms: Vec<T> = (0..2 + rng.below(UNION_WIDTH_CAP + 1)).map(|_| value(rng, depth - 1, recs, order)).collect();
            join_all(&arms, order).expect("some arm")
        }
        8 => join(&value(rng, depth - 1, recs, order), &T::Undef, order),
        9 if !recs.is_empty() => recs[rng.below(recs.len())].clone(),
        _ => atom(rng),
    }
}

/// Recursions as queries answer them, and the parts a read takes of one.
fn recursions() -> Vec<InferredType> {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let mut out = Vec::new();
    for (source, subs) in [
        (include_str!("../../../stress/shapes/lib/Reads.pm"), &["key_twice", "element_twice", "deref_twice", "parse"][..]),
        (include_str!("../../../stress/shapes/lib/Mutual.pm"), &["prim", "expr", "item", "tree"][..]),
    ] {
        let tree = parser.parse(source, None).unwrap();
        let fa = crate::build::builder::build(&tree, source.as_bytes());
        for sub in subs {
            let Some(t) = fa.sub_return_type_at_arity_ctx(sub, crate::model::witnesses::ArgCount::NoCall, None) else { continue };
            for key in ["k", "lhs", "params", "rhs", "list"] {
                out.extend(t.key_value(key).flatten());
            }
            out.push(t);
        }
    }
    let recursive = |t: &InferredType| format!("{t:?}").contains("Recursion");
    assert!(out.iter().any(recursive), "no recursion among {}", out.len());
    out
}

#[derive(Default)]
struct Broken {
    count: usize,
    smallest: Option<(usize, String)>,
}

impl Broken {
    fn note(&mut self, said: impl FnOnce() -> String, size: usize) {
        self.count += 1;
        if self.smallest.as_ref().is_none_or(|(s, _)| size < *s) {
            self.smallest = Some((size, said()));
        }
    }
}

fn size(ts: &[&InferredType]) -> usize {
    ts.iter().map(|t| bincode::serialize(t).map_or(usize::MAX / 8, |b| b.len())).sum()
}

fn show(t: &InferredType) -> String {
    format!("{}  [{t:?}]", format_type_shape(t))
}

/// The laws, each with how many of `rounds` broke it and the smallest case.
/// The join itself is held to all of them. A join as callers get it is
/// widened on the way out, and a widening is no join: past the cap it is
/// held to what a fold needs, the same answer for the same values in any
/// order.
/// Whether two answers are one answer.
type Same = fn(&InferredType, &InferredType, &dyn TypeOrder) -> bool;

fn equal(x: &InferredType, y: &InferredType, _: &dyn TypeOrder) -> bool {
    x == y
}

/// Equal, or one type spelled twice: each stands within the other in the
/// solver's order.
// TODO(recursion-normal-form): a join of recursions whose answer prints past
// the store's budget is joined on the values themselves, and what comes back
// can name one recursion twice or stand opened one level, by the order met.
// Until that path answers in the store's one spelling, an answer holding a
// recursion is compared as a type, not as a spelling.
fn equal_as_types(x: &InferredType, y: &InferredType, _: &dyn TypeOrder) -> bool {
    use crate::model::witnesses::solver::engine::{compare, Compared};
    x == y || compare(x, y) == Compared::Same
}

fn laws(order: &dyn TypeOrder, seed: u64, rounds: usize, depth: usize, recs: &[InferredType], same: Same) -> Vec<(&'static str, Broken)> {
    let mut rng = Rng(seed);
    let j = |a: &InferredType, b: &InferredType| join(a, b, order);
    let mut broken: Vec<(&'static str, Broken)> =
        ["idempotent", "commutative", "absorbing", "associative", "commutative once widened", "one answer in any order once widened"]
            .into_iter()
            .map(|l| (l, Broken::default()))
            .collect();
    for _ in 0..rounds {
        let d = 1 + rng.below(depth);
        let (a, b, c) = (value(&mut rng, d, recs, order), value(&mut rng, d, recs, order), value(&mut rng, d, recs, order));
        {
            let j = |a: &InferredType, b: &InferredType| join_step(a, b, order);
            let ab = j(&a, &b);
            if !same(&j(&a, &a), &a, order) {
                broken[0].1.note(|| format!("a = {}\na ⊔ a = {}", show(&a), show(&j(&a, &a))), size(&[&a]));
            }
            if !same(&ab, &j(&b, &a), order) {
                broken[1].1.note(|| format!("a = {}\nb = {}\na ⊔ b = {}\nb ⊔ a = {}", show(&a), show(&b), show(&ab), show(&j(&b, &a))), size(&[&a, &b]));
            }
            for part in [&a, &b] {
                if !same(&j(&ab, part), &ab, order) || !same(&j(part, &ab), &ab, order) || !same(&j(&ab, &ab), &ab, order) {
                    broken[2].1.note(
                        || format!("a = {}\nb = {}\nj = a ⊔ b = {}\nj ⊔ {} = {}", show(&a), show(&b), show(&ab), show(part), show(&j(&ab, part))),
                        size(&[&a, &b]),
                    );
                    break;
                }
            }
            let (left, right) = (j(&ab, &c), j(&a, &j(&b, &c)));
            if !same(&left, &right, order) {
                broken[3].1.note(
                    || format!("a = {}\nb = {}\nc = {}\n(a ⊔ b) ⊔ c = {}\na ⊔ (b ⊔ c) = {}", show(&a), show(&b), show(&c), show(&left), show(&right)),
                    size(&[&a, &b, &c]),
                );
            }
        }
        if !same(&j(&a, &b), &j(&b, &a), order) {
            broken[4].1.note(|| format!("a = {}\nb = {}\na ⊔ b = {}\nb ⊔ a = {}", show(&a), show(&b), show(&j(&a, &b)), show(&j(&b, &a))), size(&[&a, &b]));
        }
        let all = |ts: [&InferredType; 3]| join_all(&ts.map(Clone::clone), order).expect("three");
        let first = all([&a, &b, &c]);
        for other in [[&a, &c, &b], [&b, &a, &c], [&b, &c, &a], [&c, &a, &b], [&c, &b, &a]] {
            let got = all(other);
            if !same(&got, &first, order) {
                broken[5].1.note(
                    || format!("a = {}\nb = {}\nc = {}\nabc = {}\nother = {}", show(&a), show(&b), show(&c), show(&first), show(&got)),
                    size(&[&a, &b, &c]),
                );
                break;
            }
        }
    }
    broken
}

fn hold(name: &str, order: &dyn TypeOrder, recs: &[InferredType], same: Same) {
    let rounds = std::env::var("JOIN_LAW_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(4_000);
    let mut report = String::new();
    for (depth, seed) in [(1, 0x9E37_79B9_7F4A_7C15u64), (2, 0xD1B5_4A32_D192_ED03), (3, 0x2545_F491_4F6C_DD1D)] {
        for (law, broken) in laws(order, seed, rounds, depth, recs, same) {
            if let Some((_, said)) = broken.smallest {
                report.push_str(&format!("\n{name}, depth {depth}: not {law} in {} of {rounds}; the smallest:\n{said}\n", broken.count));
            }
        }
    }
    assert!(report.is_empty(), "{report}");
}

#[test]
fn fuzz_the_join_is_a_lattice_join_with_no_class_order() {
    hold("no order", &Unordered, &[], equal);
}

#[test]
fn fuzz_the_join_is_a_lattice_join_under_a_class_order() {
    hold("classes", &Classes, &[], equal);
}

#[test]
fn fuzz_the_join_is_a_lattice_join_where_a_list_is_a_map() {
    hold("maps", &Maps, &[], equal);
}

#[test]
fn fuzz_the_join_is_a_lattice_join_over_recursions() {
    hold("recursions", &crate::model::conventions::PERL_CONVENTIONS.lattice, &recursions(), equal_as_types);
}

fn hash<T: Into<Held>>(keys: Vec<(&str, T)>) -> InferredType {
    let keys = keys.into_iter().map(|(k, t)| (k.to_string(), Some(t.into()))).collect();
    InferredType::HashWithKeys { keys: SharedKeys::in_order(keys), rest: None, form: ListForm::Ref, made: true }
}

fn union(arms: Vec<InferredType>) -> InferredType {
    InferredType::Union(super::types::UnionArms::unjoined(arms))
}

/// A join made inside another is a step of it: only the whole is widened, or
/// a value past the cap would forget arms the next one absorbs.
#[test]
fn a_step_of_a_join_is_not_widened() {
    use InferredType as T;
    let four = join_all(&[T::HashRef, T::Numeric, T::String, T::CodeRef { return_edge: None }], &Unordered).unwrap();
    assert_eq!(join(&T::Regexp, &four, &Unordered), T::Unknown, "a join of its own is widened");
    let wide = join_step(&T::Regexp, &four, &Unordered);
    assert!(matches!(&wide, T::Union(arms) if arms.len() == UNION_WIDTH_CAP + 1), "{}", show(&wide));
    assert_eq!(join_step(&wide, &T::Regexp, &Unordered), wide);
    assert_eq!(join_step(&wide, &four, &Unordered), wide);
    assert_eq!(joined_whole(wide, &Unordered), T::Unknown, "the whole is");
}

/// A hash that needs a key which never has a value is no value: it adds
/// nothing to a join, whatever it meets and in whatever grouping.
#[test]
fn a_container_that_needs_a_never_joins_as_never() {
    use InferredType as T;
    let dead = hash(vec![("d", T::Never)]);
    let (b, h) = (T::ClassName("B".into()), T::HashRef);
    let live = join(&b, &h, &Unordered);
    assert_eq!(join(&dead, &live, &Unordered), live);
    assert_eq!(join(&join(&dead, &b, &Unordered), &h, &Unordered), live);
    assert_eq!(join(&dead, &dead, &Unordered), T::Never);
    assert_eq!(join_all(&[dead], &Unordered), Some(T::Never));
}

/// A key that can only be missing says nothing a hash without a rest does
/// not, so a value read into the solver with one is the value without it.
#[test]
fn a_key_that_can_only_be_missing_is_no_key() {
    use InferredType as T;
    let said = hash(vec![("a", Held::new(T::String)), ("c", Held::new(T::Never).hoped(true))]);
    let either = hash(vec![("a", union(vec![T::Numeric, T::String]))]);
    assert_eq!(join(&said, &T::Numeric, &Unordered), union(vec![T::Numeric, hash(vec![("a", T::String)])]));
    assert_eq!(join(&said, &hash(vec![("a", T::Numeric)]), &Unordered), either);
}

/// A value joined with itself, or alone, is built all the way down, as
/// beside any other.
#[test]
fn a_value_joined_with_itself_is_built_as_beside_another() {
    use InferredType as T;
    let never = || Held::new(T::Never);
    let missing = hash(vec![("c", never().hoped(true))]);
    for (said, built) in [
        (missing.clone(), hash::<T>(vec![])),
        (hash(vec![("in", missing.clone())]), hash(vec![("in", hash::<T>(vec![]))])),
        (
            T::Sequence(Seq::new(vec![Held::new(T::String)], vec![never()], ListForm::Ref, true)),
            T::Sequence(Seq::new(vec![Held::new(T::String)], vec![], ListForm::Ref, true)),
        ),
        (hash(vec![("in", hash(vec![("d", T::Never)]))]), T::Never),
    ] {
        assert_eq!(join(&said, &said, &Unordered), built, "{}", show(&said));
        assert_eq!(join_all(std::slice::from_ref(&said), &Unordered), Some(built.clone()));
        assert_eq!(join(&said, &T::Never, &Unordered), built);
    }
}

/// A key whose value came out as anything is one key, whether the answer was
/// widened on the way or named nothing to begin with.
#[test]
fn a_key_widened_to_anything_is_a_key_nothing_types() {
    use InferredType as T;
    let any = |k: &str| (k.to_string(), None);
    let keyed = |keys: Vec<(String, Option<Held>)>| T::HashWithKeys { keys: SharedKeys::in_order(keys), rest: None, form: ListForm::Ref, made: true };
    let d = join_all(&[T::ArrayRef, T::Regexp, T::Numeric, T::ClassName("B".into()), T::Undef], &Unordered).unwrap();
    let values = [T::Unknown, keyed(vec![("d".into(), Some(Held::new(keyed(vec![any("d")]))))]), hash(vec![("d", d)]), T::Undef];
    let flat = join_all(&values, &Unordered).unwrap();
    let step = join_part(&values[..3], &Unordered).unwrap();
    let written = T::Open(Box::new(hash(vec![("d", T::Unknown)])), Beside::Anything);
    assert_eq!(flat, written, "{}", show(&flat));
    assert_eq!(join(&step, &values[3], &Unordered), written, "{}", show(&step));
}

/// A write finds its key by its place in the one order of keys, where `9`
/// stands before `10`. The solver orders keys by text, so a write to a hash it
/// joined and handed back in that order put a second `9` beside the first.
#[test]
fn a_write_to_a_joined_hash_replaces_its_number_key() {
    use crate::model::witnesses::extend_in_place;
    use InferredType as T;
    let of = |nine: T| hash(vec![("9", nine), ("10", T::Numeric), ("11", T::Bool)]);
    let mut t = join(&of(T::String), &of(T::Regexp), &Unordered);
    assert_eq!(t, of(union(vec![T::Regexp, T::String])), "{}", show(&t));
    extend_in_place(&mut t, &[WriteKey::Hash("9".into())], Some(&T::Numeric), crate::model::witnesses::Lands::by_reference(true), &Unordered);
    assert_eq!(t, of(T::Numeric), "{}", show(&t));
}

/// A union's arms stand in one order, whoever made it.
#[test]
fn a_union_is_one_value_in_whatever_order_its_arms_were_given() {
    use InferredType as T;
    let list = T::Sequence(Seq::new(vec![], vec![Held::new(T::String)], ListForm::Ref, false));
    let arms = [T::Numeric, T::ClassName("A".into()), hash(vec![("a", T::String)]), list];
    let written = arms.to_vec();
    let shown = |t: &T| match t {
        T::Union(arms) => arms.to_vec(),
        t => vec![t.clone()],
    };
    assert_eq!(shown(&union(arms.to_vec())), written);
    assert_eq!(shown(&union(arms.iter().rev().cloned().collect())), written);
    assert_eq!(shown(&join_all(&arms, &Unordered).unwrap()), written);
}

/// Whoever holds a container may write it any number of times, through any of
/// the ways it was handed out: a value past its escapes is one value however
/// often, and in which order, each was met.
#[test]
fn escapes_open_a_value_the_same_in_any_order_and_number() {
    use crate::model::witnesses::solver::engine::{opened_closed, Escapes};
    use InferredType as T;
    use WriteKey as K;
    let k = |k: &str| K::Hash(k.into());
    let c = |n: &str| T::ClassName(n.into());
    let (a, b) = (vec![k("a"), K::Unknown], vec![k("b"), K::Unknown]);
    let (whole, in_a, last_of_b) = (vec![K::Unknown], vec![k("a"), k("in"), K::Unknown], vec![k("b"), K::Index(-1), K::Unknown]);
    let two = || hash(vec![("a", hash(vec![("in", c("A"))])), ("b", hash(vec![("in", c("B"))]))]);
    let a_open = "{ a: { in?: A|…, … }, b: { in: B } }";
    let both_open = "{ a: { in?: A|…, … }, b: { in?: B|…, … } }";
    let b_there = "{ b?: unknown, … }";
    // The value, the ways it was handed out as they were met, and what it is
    // past them.
    let cases: Vec<(T, Vec<&Vec<K>>, &str)> = vec![
        (two(), vec![&a], a_open),
        (two(), vec![&a, &a, &a], a_open),
        (two(), vec![&a, &b, &a], both_open),
        (two(), vec![&b, &a], both_open),
        (hash(vec![("a", hash(vec![("in", c("A"))]))]), vec![&in_a, &a, &in_a], "{ a: { in?: A|…, … } }"),
        // The whole gives way to a key only the other one opens.
        (hash(Vec::<(&str, T)>::new()), vec![&last_of_b, &whole], b_there),
        (hash(Vec::<(&str, T)>::new()), vec![&last_of_b, &whole, &last_of_b], b_there),
        (hash(Vec::<(&str, T)>::new()), vec![&whole, &last_of_b], b_there),
    ];
    for (value, met, answer) in cases {
        let by: Escapes = met.iter().map(|hops| (hops.to_vec(), false)).collect();
        let past = opened_closed(&value, &by, &Unordered).expect("a closed value has a spelling");
        assert_eq!(format_type_shape(&past), answer, "{met:?} on {}", show(&value));
    }
}

/// Cost: one write a way, however many times each was met.
#[test]
fn an_escape_met_again_is_no_way_more() {
    use crate::model::witnesses::solver::engine::Escapes;
    use WriteKey as K;
    let (each, first) = ((vec![K::AnyIndex, K::Unknown], false), (vec![K::Index(0), K::Unknown], true));
    let by: Escapes = (0..64).flat_map(|_| [each.clone(), first.clone()]).collect();
    assert_eq!(by.ways(), [each, first]);
}

/// A place's value with its part writes laid over it is monotone in the
/// value: whatever gate decides whether a write is laid, a value that grew
/// reads at least what the smaller one read with the write laid. A gate that
/// held for a loop head alone and not for the head joined with a write's aux
/// unknown dropped every write past a guarded one. (Writes on a value the
/// solver holds by name are its terms, monotone by the solver's own laws.)
/// Read on meanings a failure is a soundness bug; read on hints, a value
/// that grew showing less than it did, so a hint that hangs on ask order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reading {
    Meanings,
    Hints,
}

/// Each case is written once and read both ways: a write is most of the cost,
/// and neither the reading nor the gate changes what it lays.
fn writes_laid_are_monotone(name: &str, order: &dyn TypeOrder) {
    use crate::model::witnesses::{extend_in_place, lays_writes, takes_writes};
    use WriteKey as K;
    let writes = [
        K::Hash("k".into()),
        K::AnyKey,
        K::Default("k".into()),
        K::Reorder,
        K::Index(0),
        K::Index(2),
        K::Index(-1),
        K::AnyIndex,
        K::AnyEntry,
        K::Append,
        K::Prepend,
        K::Extend,
        K::Insert(0),
        K::Insert(1),
        K::Shift,
        K::Pop,
        K::Clear,
        // A write at no known place (an escape, a merge of keys nothing
        // names) weak-updates every key and slot it may overwrite.
        K::Unknown,
        K::Merge,
    ];
    let mut report = String::new();
    // `ArrayRef` and `[unknown…]` are one value spelled twice (the solver
    // reads the one as the other), and so are `HashRef` and the hash of
    // no named key whose rest takes anything. On meanings `x|…` admits
    // anything, as the top does; on hints it shows `x`, and
    // `x ⊔ unknown = x|…` puts the untyped value below every open one.
    // A union is read as its arms joined, at every level: under classes
    // `A|C` with `C` an `A` is `A`, however the value came to spell it.
    fn norm(t: &InferredType, reading: Reading, order: &dyn TypeOrder) -> InferredType {
        let mut pre = |t: &InferredType| match t {
            InferredType::ArrayRef => Some(InferredType::Sequence(Seq::new(vec![], vec![Held::new(InferredType::Unknown)], ListForm::Ref, false))),
            InferredType::HashWithKeys { keys, rest: Some(rest), form: ListForm::Ref, .. } if keys.is_empty() && *rest == KeyRest::unknown() => Some(InferredType::HashRef),
            InferredType::Open(_, _) if reading == Reading::Meanings => Some(InferredType::Unknown),
            // On meanings `HashRef` is a reference to any hash, so it stands
            // above every keyed shape of that form (the solver's join drops
            // them under it; the registry's keeps them for the keys a hint
            // shows). Joined with no cap: a write's part may be past it.
            InferredType::Union(arms) => {
                let arms: Vec<InferredType> = arms.iter().map(|a| norm(a, reading, order)).collect();
                let any_hash = reading == Reading::Meanings && arms.contains(&InferredType::HashRef);
                let kept = arms.into_iter().filter(|a| !(any_hash && matches!(a, InferredType::HashWithKeys { form: ListForm::Ref, .. })));
                kept.reduce(|a, b| join_step(&a, &b, order))
            }
            _ => None,
        };
        t.rewrite(&Unordered, &mut pre, &mut |_| None).unwrap_or_else(|| t.clone())
    }
    let le = |x: &InferredType, y: &InferredType| {
        if x == y {
            return [true; 2];
        }
        let mut joined = None;
        [Reading::Meanings, Reading::Hints].map(|reading| {
            let y_meant = norm(y, reading, order);
            (reading == Reading::Meanings && y_meant == InferredType::Unknown)
                || norm(joined.get_or_insert_with(|| join_step(x, y, order)), reading, order) == y_meant
        })
    };
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    for _ in 0..4_000 {
        // Exact, as the order laws are read: past the width cap the join
        // widens to an untyped value, which an untyped side joins as
        // open rather than absorbs.
        let (da, db) = (1 + rng.below(3), 1 + rng.below(3));
        let (a, b) = (value(&mut rng, da, &[], order), value(&mut rng, db, &[], order));
        let ab = join_step(&a, &b, order);
        // An open value swallows undef (an untyped arm may be anything,
        // undef too), so what a write vivifies from undef is the open
        // arm's to cover, and a read off it hopes for every key. On hints
        // that loses the vivified shape: undef written reads `{ k: N }`,
        // undef ⊔ untyped written reads untyped (the lab does the same).
        if a.may_be_absent() && matches!(ab, InferredType::Open(_, _) | InferredType::Unknown) {
            continue;
        }
        for write in &writes {
            let written = |t: &InferredType| {
                let mut t = t.clone();
                extend_in_place(&mut t, std::slice::from_ref(write), Some(&InferredType::Numeric), crate::model::witnesses::Lands::by_reference(true), order);
                t
            };
            let (wa, wab) = (written(&a), written(&ab));
            let mut asked: Vec<([bool; 2], [bool; 2])> = Vec::new();
            for (gate, holds) in [
                ("lays_writes", &(|t: &InferredType| lays_writes(t, || true)) as &dyn Fn(&InferredType) -> bool),
                ("takes_writes", &takes_writes),
            ] {
                let laid = [holds(&a), holds(&ab)];
                let (ra, rab) = (if laid[0] { &wa } else { &a }, if laid[1] { &wab } else { &ab });
                let within = match asked.iter().find(|(l, _)| *l == laid) {
                    Some((_, within)) => *within,
                    None => le(ra, rab),
                };
                asked.push((laid, within));
                for (reading, within) in [Reading::Meanings, Reading::Hints].into_iter().zip(within) {
                    if !within && report.len() < 6_000 {
                        report.push_str(&format!(
                            "\n{reading:?}, {name}, {gate}, write {write:?}:\na = {}\nb = {}\na ⊔ b = {}\nlaid(a) = {}\nlaid(a ⊔ b) = {}\nlaid(a) ⊔ laid(a ⊔ b) = {}\n",
                            show(&a), show(&b), show(&ab), show(ra), show(rab), show(&join(ra, rab, order))
                        ));
                    }
                }
            }
        }
    }
    assert!(report.is_empty(), "{report}");
}

#[test]
fn fuzz_a_place_with_its_writes_laid_is_monotone_in_its_value() {
    writes_laid_are_monotone("no order", &Unordered);
}

#[test]
fn fuzz_a_place_with_its_writes_laid_is_monotone_under_a_class_order() {
    writes_laid_are_monotone("classes", &Classes);
}

/// A write is laid where the place may be something that takes it: a shape
/// alone or beside a value that is none, a bare container, nothing at all, or
/// a value nothing types. A gate that asked for a shape alone dropped every
/// write past the first guarded one.
#[test]
fn a_write_is_laid_wherever_the_place_may_take_it() {
    use crate::model::witnesses::{extend_in_place, lays_writes, takes_writes};
    use InferredType as T;
    let a = || hash(vec![("a", T::String)]);
    let k = || hash(vec![("k", T::Numeric)]);
    let both = || hash(vec![("a", T::String), ("k", T::Numeric)]);
    for (place, written) in [
        (a(), both()),
        (union(vec![T::Numeric, a()]), union(vec![T::Numeric, both()])),
        (T::Undef, k()),
        (T::Optional(Box::new(a())), hash(vec![("a", Held::new(T::String).hoped(true)), ("k", Held::new(T::Numeric))])),
    ] {
        assert!(lays_writes(&place, || true) && takes_writes(&place), "{}", show(&place));
        let mut t = place.clone();
        extend_in_place(&mut t, &[WriteKey::Hash("k".into())], Some(&T::Numeric), crate::model::witnesses::Lands::by_reference(true), &Unordered);
        assert_eq!(t, written, "{} written reads {}", show(&place), show(&t));
    }
    for place in [T::HashRef, T::ArrayRef, T::Unknown, T::Open(Box::new(T::String), Beside::Anything)] {
        assert!(lays_writes(&place, || true) && takes_writes(&place), "{}", show(&place));
    }
    for place in [T::Numeric, T::String, T::ClassName("A".into())] {
        assert!(!lays_writes(&place, || true) && !takes_writes(&place), "{}", show(&place));
    }
}

/// What a write to a named key leaves of a value says no more than the value
/// joined with the container the write makes where nothing stood. A slot's
/// named writes are not laid over what its other writes leave for that
/// reason (`SlotWrites`).
#[test]
fn a_named_write_adds_no_more_than_what_it_makes() {
    use crate::model::witnesses::{extend_in_place, vivify};
    use InferredType as T;
    let deep = hash(vec![("k", hash(vec![("j", T::String), ("i", T::Numeric)])), ("a", T::String)]);
    let list = T::Sequence(Seq::tuple(vec![T::String, T::Numeric].into(), ListForm::Ref));
    let stood = [T::Undef, T::Unknown, T::Numeric, T::HashRef, T::ArrayRef, T::ClassName("A".into()), T::Open(Box::new(T::String), Beside::Anything), hash(vec![("k", T::String)]), hash(vec![("a", T::String)]), union(vec![T::Numeric, hash(vec![("k", T::Numeric)])]), deep, list];
    let key = |k: &str| WriteKey::Hash(k.into());
    let orders: [&dyn TypeOrder; 3] = [&Unordered, &Classes, &Maps];
    for order in orders {
        for t in &stood {
            for hops in [vec![key("k")], vec![key("k"), key("j")]] {
                let made = vivify(&hops, Some(&T::Bool), true).expect("a write that makes a hash");
                let slot = join(t, &made, order);
                let mut written = slot.clone();
                extend_in_place(&mut written, &hops, Some(&T::Bool), crate::model::witnesses::Lands::by_reference(false), order);
                assert_eq!(join(&slot, &written, order), slot, "{} written at {hops:?} reads {}", show(&slot), show(&written));
            }
        }
    }
}

/// Each key of a hash met by one that may hold any key may be missing and may
/// hold more; so may the key the other names once what it meets holds any key
/// itself.
#[test]
fn a_hash_that_may_hold_any_key_meets_every_key_of_a_larger_one() {
    use InferredType as T;
    let any = |k: &str, t: T| T::HashWithKeys { keys: SharedKeys::in_order(vec![(k.into(), Some(Held::new(t)))]), rest: Some(KeyRest::unknown()), form: ListForm::Ref, made: false };
    let names: Vec<String> = (10..60).map(|n| format!("n{n}")).collect();
    let sure = |t: T| Held::new(t);
    let maybe = |t: T| Held::new(T::Open(Box::new(t), Beside::Anything)).hoped(true);
    let keys = |held: &dyn Fn(T) -> Held| names.iter().map(|k| (k.clone(), Some(held(T::Numeric)))).collect::<Vec<_>>();
    let large = T::HashWithKeys { keys: SharedKeys::in_order(keys(&sure)), rest: None, form: ListForm::Ref, made: true };

    let grown = |more: Vec<(&str, Held)>| {
        let more = more.into_iter().map(|(k, h)| (k.to_string(), Some(h)));
        T::HashWithKeys { keys: SharedKeys::in_order(keys(&maybe).into_iter().chain(more).collect()), rest: Some(KeyRest::unknown()), form: ListForm::Ref, made: false }
    };
    let once = join(&large, &any("a", T::String), &Unordered);
    assert_eq!(once, grown(vec![("a", Held::new(T::String).hoped(true))]), "{}", show(&once));
    let twice = join(&once, &any("b", T::String), &Unordered);
    assert_eq!(twice, grown(vec![("a", maybe(T::String)), ("b", maybe(T::String))]), "{}", show(&twice));
}

/// A key with as many kinds as a type names, met by a rest that holds one more,
/// may hold anything, and met by that rest again it names the rest's kind: the
/// second meeting is no repeat of the first.
#[test]
fn a_key_past_the_cap_is_met_again_by_the_same_rest() {
    use InferredType as T;
    let class = |c: &str| T::ClassName(c.into());
    let names: Vec<String> = (10..60).map(|n| format!("n{n}")).collect();
    let every = |held: Held, rest: Option<KeyRest>| T::HashWithKeys { keys: SharedKeys::in_order(names.iter().map(|k| (k.clone(), Some(held.clone()))).collect()), rest, form: ListForm::Ref, made: true };
    let rest = || Some(KeyRest { key: Held::new(T::String), value: Held::new(class("E")) });
    let any = T::HashWithKeys { keys: SharedKeys::in_order(vec![]), rest: rest(), form: ListForm::Ref, made: true };
    let four = every(Held::new(union(vec![T::Numeric, T::String, T::ArrayRef, T::Regexp])), None);

    let once = join(&four, &any, &Unordered);
    assert_eq!(once, every(Held::new(T::Unknown).hoped(true), rest()), "{}", show(&once));
    let named = every(Held::new(T::Open(Box::new(class("E")), Beside::Anything)).hoped(true), rest());
    let twice = join(&once, &any, &Unordered);
    assert_eq!(twice, named, "{}", show(&twice));
}

/// A key a hash does not list, read off a rest nothing types, is a key
/// nothing types (`Some(None)`): a part read there is the top, never no
/// answer (`my $r = $h; $r->{k} = 1; $h->{k}` read nothing).
#[test]
fn an_unlisted_key_of_an_untyped_rest_is_untyped() {
    use InferredType as T;
    let h = T::HashWithKeys {
        keys: SharedKeys::in_order(vec![]),
        rest: Some(KeyRest { key: Held::new(T::Unknown), value: Held::new(T::Unknown) }),
        form: ListForm::Ref, made: false,
    };
    assert_eq!(h.key_value("k"), Some(None));
}

/// Reads of a closed value are monotone, and storing a value (`stored`) is
/// monotone and additive: `a <= a|b` gives `f(a) <= f(a|b)`. A read is not
/// additive where the join is lossy (past its cap on arms), so only
/// `stored` is held to that.
fn reads_are_monotone(rounds: usize, seed: u64) {
    use crate::model::file_analysis::ListOp;
    use crate::model::witnesses::solver::engine::{compare, read_closed, Compared as C};
    use crate::model::witnesses::ProjectionStep as P;
    let order = &Unordered as &dyn TypeOrder;
    let steps = [
        None,
        Some(P::Deref { hash: true }),
        Some(P::Deref { hash: false }),
        Some(P::Values { gives: crate::model::file_analysis::EntryGives::List }),
        Some(P::Named),
        Some(P::EACH_LISTED),
        Some(P::ListElement { at: 0, every: 2 }),
        Some(P::ListElement { at: 1, every: 2 }),
        Some(P::ListElement { at: 2, every: 3 }),
        Some(P::ArrayIndex(0)),
        Some(P::ArrayIndex(1)),
        Some(P::ArrayIndex(-1)),
        Some(P::Slot(1)),
        Some(P::Tail(1)),
        Some(P::Tail(3)),
        Some(P::HashKey("a".into())),
        Some(P::Element),
        Some(P::List(ListOp::Keys)),
        Some(P::List(ListOp::Each)),
        Some(P::List(ListOp::Values)),
        Some(P::List(ListOp::Sort)),
        Some(P::List(ListOp::Reverse)),
        Some(P::List(ListOp::Grep)),
        Some(P::List(ListOp::Repeat(Some(2)))),
        Some(P::List(ListOp::Cut { at: 0, len: Some(1) })),
        Some(P::List(ListOp::Cut { at: 1, len: None })),
        Some(P::List(ListOp::Cut { at: -1, len: None })),
        Some(P::List(ListOp::Run { from: 0, to: 2 })),
        Some(P::List(ListOp::Run { from: -2, to: -1 })),
        Some(P::List(ListOp::Pick)),
    ];
    let le = |x: &InferredType, y: &InferredType| matches!(compare(x, y), C::Same | C::Narrower | C::Unspelled);
    let (mut mono, mut add) = (Broken::default(), Broken::default());
    let mut rng = Rng(seed);
    for _ in 0..rounds {
        // Values as a reader gets them, widened: a join left exact past the
        // cap is a step of one still under way, and no read takes it.
        let mut one = || {
            let depth = 1 + rng.below(3);
            let t = value(&mut rng, depth, &[], order);
            if rng.below(5) == 0 { InferredType::hoped(t) } else { t }
        };
        let (a, b) = (one(), one());
        let ab = join(&a, &b, order);
        if !le(&a, &ab) {
            continue;
        }
        for st in &steps {
            let f = |t: &InferredType| match st {
                None => Some(t.clone().stored()),
                Some(st) => read_closed(t, st, order),
            };
            // TODO(list-of-top): an unknown value read as a list is one with
            // no slot missing, so it is not above a list that may miss one.
            if matches!(st, Some(P::Deref { .. } | P::Values { .. } | P::Tail(_) | P::List(_))) && matches!(ab.without_hope(), InferredType::Unknown) {
                continue;
            }
            let (Some(ra), Some(rb), Some(rab)) = (f(&a), f(&b), f(&ab)) else { continue };
            let said = || format!("{st:?}\na = {}\nb = {}\nab = {}\nf a = {}\nf b = {}\nf ab = {}", show(&a), show(&b), show(&ab), show(&ra), show(&rb), show(&rab));
            if !le(&ra, &rab) {
                mono.note(said, size(&[&a, &b]));
            }
            if st.is_none() && !matches!(compare(&join(&ra, &rb, order), &rab), C::Same | C::Unspelled) {
                add.note(said, size(&[&a, &b]));
            }
        }
    }
    for (law, broken) in [("monotone", mono), ("additive", add)] {
        assert_eq!(broken.count, 0, "not {law}: {}", broken.smallest.map(|(_, s)| s).unwrap_or_default());
    }
}

/// A group that can never repeat whole gives at most the values before the
/// slot that is missing, and one of those that holds nothing is missing too.
#[test]
fn a_group_cut_at_its_missing_slot_holds_no_slot_without_a_value() {
    use InferredType as T;
    let group = |held: T| vec![Held::new(held), Held::new(T::Hopefully(Box::new(T::Never)))];
    let list = |rest| Seq::new(vec![Held::new(T::Numeric)], rest, ListForm::Values, true);
    let exact = |slots: Vec<T>| Seq::tuple(SharedSeq::new(slots.into_iter().map(Held::new).collect()), ListForm::Values);
    assert_eq!(list(group(T::Never)), exact(vec![T::Numeric]));
    assert_eq!(list(group(T::String)), exact(vec![T::Numeric, T::Hopefully(Box::new(T::String))]));
}

/// What follows a repeated group folds into it position by position: pairs
/// before pairs, turned round, are pairs, so a list that says no more than
/// that has nothing the narrower one lacks.
#[test]
fn a_reversed_list_of_pairs_is_pairs() {
    use crate::model::file_analysis::ListOp;
    use crate::model::witnesses::solver::engine::read_closed;
    use crate::model::witnesses::ProjectionStep as P;
    use InferredType as T;
    let held = |ts: [T; 2]| ts.map(Held::new).to_vec();
    let list = |prefix, rest| T::Sequence(Seq::new(prefix, rest, ListForm::Values, true));
    let pairs = list(held([T::String, T::Numeric]), held([T::Bool, T::Regexp]));
    let back = read_closed(&pairs, &P::List(ListOp::Reverse), &Unordered).unwrap();
    let either = |a: T, b: T| join(&a, &b, &Unordered);
    let turned = held([either(T::Regexp, T::Numeric), either(T::Bool, T::String)]);
    assert_eq!(back, list(vec![], turned));
}

/// A list of pairs of unknown length comes in whole pairs, and a cut inside
/// one does not: what it takes is any number of any of them.
#[test]
fn a_cut_inside_a_pair_is_any_number_of_either() {
    use crate::model::file_analysis::ListOp;
    use crate::model::witnesses::solver::engine::read_closed;
    use crate::model::witnesses::ProjectionStep as P;
    use InferredType as T;
    let held = |ts: Vec<T>| ts.into_iter().map(Held::new).collect::<Vec<_>>();
    let list = |prefix, rest| T::Sequence(Seq::new(held(prefix), held(rest), ListForm::Values, true));
    let cut = |at, len| read_closed(&list(vec![T::Bool], vec![T::String, T::Numeric]), &P::List(ListOp::Cut { at, len }), &Unordered).unwrap();
    assert_eq!(cut(0, Some(1)), list(vec![T::Bool], vec![]), "all before the pairs");
    assert_eq!(cut(1, None), list(vec![], vec![T::String, T::Numeric]), "whole pairs");
    let any = join(&join(&T::Bool, &T::String, &Unordered), &T::Numeric, &Unordered);
    assert_eq!(cut(0, Some(2)), list(vec![], vec![any.clone()]));
    assert_eq!(cut(2, None), list(vec![], vec![any]));
}

/// A slot that may be missing and may hold more kinds than an answer names
/// is copied out as a value nothing names, not as one still missing.
#[test]
fn a_slot_of_too_many_kinds_is_copied_out_as_unknown() {
    use crate::model::file_analysis::ListOp;
    use crate::model::witnesses::solver::engine::read_closed;
    use crate::model::witnesses::ProjectionStep as P;
    use InferredType as T;
    let kinds = [T::ArrayRef, T::Regexp, T::CodeRef { return_edge: None }, T::Bool, T::Numeric];
    let list = T::Sequence(Seq::new(kinds.into_iter().map(Held::new).collect(), vec![Held::new(T::String)], ListForm::Ref, false));
    let last = read_closed(&list, &P::List(ListOp::Run { from: -4, to: -4 }), &Unordered).unwrap();
    assert_eq!(last, T::Sequence(Seq::new(vec![Held::new(T::Unknown)], vec![], ListForm::Values, true)));
}

/// A loop over a hash binds what each key holds, however many there are.
#[test]
fn any_element_of_a_wide_hash_is_any_of_its_values() {
    use crate::model::witnesses::solver::engine::read_closed;
    use crate::model::witnesses::ProjectionStep;
    use InferredType as T;
    let holds = |i: usize| if i == 17 { T::Regexp } else { T::Numeric };
    let keys = (0..20).map(|i| (format!("k{i:02}"), Some(Held::new(holds(i))))).collect();
    let wide = T::HashWithKeys { keys, rest: None, form: ListForm::Ref, made: true };
    assert_eq!(read_closed(&wide, &ProjectionStep::Element, &Unordered), Some(join(&T::Numeric, &T::Regexp, &Unordered)));
}

/// A list assignment takes every value as the list it gives: anything that is
/// not a list, undef and a reference included, is the list of itself. So the
/// rest past the first target is what those values hold from there on.
#[test]
fn a_value_that_is_no_list_is_given_as_a_list_of_one() {
    use crate::model::witnesses::solver::engine::read_closed;
    use crate::model::witnesses::ProjectionStep as P;
    use InferredType as T;
    let order = &Unordered as &dyn TypeOrder;
    let list = |slots: Vec<T>, form| T::Sequence(Seq::tuple(SharedSeq::new(slots.into_iter().map(Held::new).collect()), form));
    let given = |slots| list(slots, ListForm::Values);
    let class = T::ClassName("Foo".into());
    let maybe = T::Optional(Box::new(T::Numeric));
    for one in [T::Numeric, T::Undef, class, maybe, T::HashRef, list(vec![T::Numeric, T::String], ListForm::Ref)] {
        let read = |step: P| read_closed(&one, &step, order);
        assert_eq!(read(P::Values { gives: crate::model::file_analysis::EntryGives::List }), Some(given(vec![one.clone()])), "{}", show(&one));
        assert_eq!(read(P::Tail(1)), Some(given(vec![])), "{}", show(&one));
        assert_eq!(read(P::Slot(0)), Some(one.clone()), "{}", show(&one));
    }
    let missing = T::hoped(T::Numeric);
    assert_eq!(read_closed(&missing, &P::Values { gives: crate::model::file_analysis::EntryGives::List }, order), Some(given(vec![T::Optional(Box::new(T::Numeric))])), "stored, so undef where it was missing");
    assert_eq!(read_closed(&missing, &P::Tail(1), order), Some(given(vec![])));
}

/// What a list that may be missing gives an `each`, it still may once
/// anything else is possible beside it: a pair, or nothing.
#[test]
fn each_may_give_nothing_of_what_nothing_names() {
    use crate::model::file_analysis::ListOp;
    use crate::model::witnesses::solver::engine::{compare, read_closed, Compared};
    use crate::model::witnesses::ProjectionStep as P;
    use InferredType as T;
    let order = &Unordered as &dyn TypeOrder;
    let each = |t: &T| read_closed(t, &P::List(ListOp::Each), order).unwrap();
    let maybe = T::Optional(Box::new(T::Sequence(Seq::tuple(SharedSeq::new(vec![Held::new(T::Numeric)]), ListForm::Ref))));
    let wider = join(&maybe, &T::Unknown, order);
    let (narrow, wide) = (each(&maybe), each(&wider));
    assert!(matches!(compare(&narrow, &wide), Compared::Same | Compared::Narrower), "{} against {}", show(&narrow), show(&wide));
}

/// A part read off a wider value is wider: what the join adds to the whole
/// shows in the part, and a slot one side may lack reads as hoped for.
#[test]
fn a_read_of_a_wider_value_is_wider() {
    use crate::model::witnesses::solver::engine::read_closed;
    use crate::model::witnesses::ProjectionStep as P;
    use InferredType as T;
    let order = &Unordered as &dyn TypeOrder;
    let list = |slots: Vec<Held>, form| T::Sequence(Seq::tuple(SharedSeq::new(slots), form));
    let (n, s) = (|| Held::new(T::Numeric), || Held::new(T::String));
    let values = P::Values { gives: crate::model::file_analysis::EntryGives::List };
    let cases: [(T, T, P, &str, &str); 7] = [
        (hash(vec![("a", T::Numeric)]), hash(vec![("a", T::String)]), P::HashKey("a".into()), "Numeric", "Numeric|String"),
        (hash(vec![("a", T::Numeric)]), hash(vec![("b", T::String)]), P::HashKey("a".into()), "Numeric", "Hopefully<Numeric>"),
        (list(vec![n(), s()], ListForm::Ref), list(vec![n()], ListForm::Ref), P::ArrayIndex(1), "String", "Hopefully<String>"),
        (list(vec![n(), s().hoped(true)], ListForm::Values), list(vec![s()], ListForm::Values), P::ArrayIndex(0), "Numeric", "Numeric|String"),
        // `my ($x, @rest) = @l`: a slot of @l that may be missing still may be in @rest.
        (list(vec![n(), s().hoped(true)], ListForm::Values), list(vec![s()], ListForm::Values), P::Tail(1), "Sequence<Hopefully<String>>", "Sequence<>|Sequence<Hopefully<String>>"),
        (T::ClassName("Foo".into()), T::Undef, values, "Sequence<Foo>", "Sequence<Maybe<Foo>>"),
        (T::ClassName("Foo".into()), T::Undef, P::HashKey("a".into()), "never", "Undef"),
    ];
    for (a, b, step, from_a, from_ab) in cases {
        let ab = join(&a, &b, order);
        let read = |t: &T| read_closed(t, &step, order).map(|r| format_type_shape(&r));
        assert_eq!((read(&a).as_deref(), read(&ab).as_deref()), (Some(from_a), Some(from_ab)), "{step:?} of {} and of {}", show(&a), show(&ab));
    }
}

#[test]
fn fuzz_a_read_of_a_wider_value_is_wider() {
    for seed in 1..=8 {
        reads_are_monotone(500, 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(seed) | 1);
    }
}

/// A written list is monotone in each entry, whatever its neighbours are and
/// however many values its syntax gives: an entry that grew (a call solved
/// further, one that turned out open) leaves a list at least as wide. So an
/// unknown entry's list stands above the list of every value it may turn out
/// to have, none and several included: a guessed position is never proof.
fn a_written_list_grows_with_its_entries(rounds: usize, seed: u64) {
    use crate::model::witnesses::solver::engine::{compare, Compared as C};
    let order = &Unordered as &dyn TypeOrder;
    let le = |x: &InferredType, y: &InferredType| matches!(compare(x, y), C::Same | C::Narrower | C::Unspelled);
    let mut broken = Broken::default();
    let mut compared = 0;
    let mut rng = Rng(seed);
    for _ in 0..rounds {
        // A shape holding a value that never comes is spelled some other way
        // by whoever builds one (the never itself, or no such key).
        let missing = |t: &InferredType| !t.is_never() && format!("{t:?}").contains("Never");
        let one = |rng: &mut Rng| {
            let depth = 1 + rng.below(2);
            let t = value(rng, depth, &[], order);
            // Half of them lists of values, what an entry splices.
            let t = match t {
                InferredType::Sequence(mut s) if rng.below(4) != 0 => {
                    s.form = ListForm::Values;
                    InferredType::Sequence(s)
                }
                t => t,
            };
            match rng.below(6) {
                0 => InferredType::hoped(t),
                1 => join(&t, &InferredType::Unknown, order),
                2 => join(&t, &value(rng, 1, &[], order), order),
                _ => t,
            }
        };
        let entry = |rng: &mut Rng| loop {
            let t = one(rng);
            if !missing(&t) {
                break t;
            }
        };
        let gives = |rng: &mut Rng| [EntryGives::One, crate::model::file_analysis::EntryGives::List, EntryGives::Call, EntryGives::Call][rng.below(4)];
        let entries: Vec<(InferredType, EntryGives)> = (0..1 + rng.below(4)).map(|_| (entry(&mut rng), gives(&mut rng))).collect();
        let at = rng.below(entries.len());
        let other = match rng.below(3) {
            0 => InferredType::Unknown,
            _ => entry(&mut rng),
        };
        let mut grown = entries.clone();
        grown[at].0 = join(&entries[at].0, &other, order);
        if !le(&entries[at].0, &grown[at].0) {
            continue;
        }
        compared += 1;
        let (a, b) = (InferredType::listed(entries.clone(), ListForm::Ref, order), InferredType::listed(grown.clone(), ListForm::Ref, order));
        if !le(&a, &b) {
            let all = |es: &[(InferredType, EntryGives)]| es.iter().map(|(t, g)| format!("  {g:?} {}\n", show(t))).collect::<String>();
            broken.note(
                || format!("entry {at} grew\n{}to\n{}list {}\nto   {}", all(&entries), all(&grown), show(&a), show(&b)),
                size(&entries.iter().chain(&grown).map(|(t, _)| t).collect::<Vec<_>>()),
            );
        }
    }
    assert!(compared > rounds / 2, "{compared} of {rounds} compared");
    assert_eq!(broken.count, 0, "of {compared}: {}", broken.smallest.map(|(_, s)| s).unwrap_or_default());
}

/// A computed list past the 64 positions it keeps drops whole groups: 67
/// positions, then (String, Numeric) again and again, become 65 and the same
/// pair. Cut at 64, every place after it would read as either of the two.
#[test]
fn a_long_list_keeps_its_group_in_step() {
    use InferredType as T;
    let held = |ts: Vec<T>| ts.into_iter().map(Held::new).collect::<Vec<_>>();
    let pairs = |n: usize| [T::String, T::Numeric].into_iter().cycle().take(n).collect::<Vec<_>>();
    let entry = T::Sequence(Seq::new(held(pairs(66)), held(pairs(2)), ListForm::Values, false));
    let entries = vec![(T::Bool, EntryGives::One), (entry, crate::model::file_analysis::EntryGives::List)];
    let T::Sequence(list) = InferredType::listed(entries, ListForm::Ref, &Unordered) else { panic!("a list") };
    assert_eq!(list.prefix(), held([vec![T::Bool], pairs(64)].concat()));
    assert_eq!(list.rest(), held(pairs(2)));
}

/// `map { ('x', 1) }` over 64 values makes 128: the first 64 by position,
/// and the pair after them.
#[test]
fn a_map_over_a_long_list_keeps_its_first_positions() {
    use crate::model::witnesses::solver::engine::read_closed;
    use crate::model::witnesses::ProjectionStep as P;
    use InferredType as T;
    let list = |ts: Vec<T>, form| T::Sequence(Seq::tuple(SharedSeq::new(ts.into_iter().map(Held::new).collect()), form));
    let pair = vec![T::String, T::Numeric];
    let source = list(vec![T::Bool; 64], ListForm::Values);
    let mapped = read_closed(&list(vec![source, list(pair.clone(), ListForm::Values)], ListForm::Ref), &P::List(ListOp::Map), &Unordered);
    let Some(T::Sequence(mapped)) = mapped else { panic!("a list") };
    assert_eq!(mapped.prefix(), pair.iter().cloned().cycle().take(64).map(Held::new).collect::<Vec<_>>());
    assert_eq!(mapped.rest(), pair.into_iter().map(Held::new).collect::<Vec<_>>());
}

#[test]
fn fuzz_a_list_of_wider_entries_is_wider() {
    for seed in 1..=8 {
        a_written_list_grows_with_its_entries(1_000, 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(seed) | 1);
    }
}

/// A name filled in inside a value that refers to itself folds with the arms
/// beside it: a subclass into its parent, a `ref` string into the class it
/// names, an empty list into any list, beside a reference back or not.
#[test]
fn a_name_filled_in_inside_a_recursion_joins_as_if_it_had_been_there() {
    use InferredType as T;
    let order: &dyn TypeOrder = &Classes;
    let (hole, me) = (T::pending(77), T::pending(78));
    let class = |s: &str| T::ClassName(s.into());
    let list = |rest: Vec<T>| T::Sequence(Seq::new(vec![], rest.into_iter().map(Held::new).collect(), ListForm::Ref, false));
    let hash = |keys: Vec<(&str, T)>| T::HashWithKeys {
        keys: SharedKeys::in_order(keys.into_iter().map(|(k, v)| (k.to_string(), Some(Held::new(v)))).collect()),
        rest: None,
        form: ListForm::Ref, made: true,
    };
    let at = crate::model::file_analysis::Span { start: Default::default(), end: Default::default() };
    let named = |c: &str| T::RefTagOf { subject: None, site: crate::model::witnesses::HeldSite::new(crate::model::witnesses::SourceMark::of(b""), at), via: crate::model::file_analysis::RefTagFn::Ref, of: None, names: Some(Box::new(class(c))) };
    let close = |t: T| crate::model::file_analysis::close_pass(78, Some(&t), &[], &Default::default(), order).value.expect("a value");
    let filled = |t: T, v: &T| t.rewrite(order, &mut |_| None, &mut |n| matches!(n, T::Pending { pass: 77 }).then(|| v.clone())).expect("the name is there");
    let beside = |t: &T| hash(vec![("next", join(&me, &T::Undef, order)), ("is", t.clone())]);
    let within = |t: &T| hash(vec![("next", join(&join(&me, t, order), &T::Undef, order))]);
    for (arm, v, one) in [(class("B"), class("A"), "A|B"), (named("B"), T::String, "String"), (list(vec![]), T::ArrayRef, "ArrayRef")] {
        let after = |hold: &dyn Fn(&T) -> T| format_type_shape(&filled(close(hold(&join(&arm, &hole, order))), &v));
        assert_eq!(after(&beside), format!("{{ is: {one}, next: μT1. Maybe<{{ is: {one}, next: T1 }}> }}"));
        assert_eq!(after(&within), format!("{{ next: μT1. Maybe<{one}|{{ next: T1 }}> }}"));
    }
}

/// A part is taken as its values are: each class it holds is one of the
/// join's, a value in a part of the part is still a value, and the cap
/// counts what all of them are.
#[test]
fn a_join_over_a_part_joins_the_parts_values() {
    use super::types::{join_part, join_with_part};
    use InferredType as T;
    let class = |c: &str| T::ClassName(c.into());
    let key = |k: &str, v: T, hoped: bool| (k.to_string(), Some(Held::new(v).hoped(hoped)));
    let hash = |keys: Vec<(String, Option<Held>)>| T::HashWithKeys { keys: SharedKeys::in_order(keys), rest: None, form: ListForm::Ref, made: true };
    let kinds = |t: Option<T>| {
        let mut arms = match t.expect("a value") {
            T::Union(arms) => arms.iter().map(|a| format!("{a:?}")).collect(),
            t => vec![format!("{t:?}")],
        };
        arms.sort();
        arms
    };
    let names = |ts: &[T]| ts.iter().map(|t| format!("{t:?}")).collect::<Vec<_>>();

    let five = join_part(&[class("B"), class("C"), class("D"), class("E"), T::Numeric], &Classes).expect("values");
    assert_eq!(kinds(join_with_part(&[class("A"), five.clone()], &Classes)), names(&[class("A"), class("B"), class("C"), class("D"), class("E"), T::Numeric]));
    assert_eq!(kinds(join_with_part(&[T::Regexp, T::HashRef, T::String, five.clone()], &Classes)), names(&[T::Unknown]));

    let outer = join_part(&[class("D"), five], &Classes).expect("values");
    assert_eq!(kinds(join_with_part(&[class("A"), outer], &Classes)), names(&[class("A"), class("B"), class("C"), class("D"), class("E"), T::Numeric]));

    let part = join_part(&[hash(vec![key("a", T::Numeric, false)]), hash(vec![key("b", T::Regexp, false)])], &Classes).expect("values");
    let both = hash(vec![key("a", T::Numeric, true), key("b", T::Regexp, true)]);
    assert_eq!(kinds(join_with_part(&[T::Undef, part], &Classes)), names(&[T::Optional(Box::new(both))]));
}
