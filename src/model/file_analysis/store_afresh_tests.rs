//! A value store is a memo: what it answered before never changes what it
//! answers now, so it may be emptied between any two questions
//! (Lean: `Solver/Afresh.lean`, the condition `afresh`).

use super::{EngineKinds, Held, InferredType as T, RefTagFn, Span};
use crate::solver::graph::{Hop, SolveConfig, Step};
use crate::solver::order::{Ancestry, Subsumption, TypeOrder};
use crate::solver::solve::Rng;
use crate::solver::value::store::{ValueStores, Written};
use crate::solver::value::{lower::printed_size, DefName, Kinds, RecName};
use tree_sitter::Point;

/// `Kid1 .. Kid5` and `Leaf` under `Base`, `Twig` under `Leaf`, and `Ring1`
/// and `Ring2` each under the other, beside what a language's rules take in.
#[derive(Clone, Copy)]
struct Order(&'static [Subsumption]);

/// Perl's rules, PHP's (a list is a map), and both at once: an answer hangs
/// on no order asked in under any of them.
const PERL: Order = Order(&[Subsumption::BoolIntoNumeric, Subsumption::ClassNameIsClass]);
const PHP: Order = Order(&[Subsumption::ListIntoMap, Subsumption::StringIntoLetters]);
const EVERY: Order = Order(&[Subsumption::BoolIntoNumeric, Subsumption::ClassNameIsClass, Subsumption::ListIntoMap]);

impl TypeOrder for Order {
    fn ancestry(&self, class: &str) -> Ancestry {
        let above: &[&str] = match class {
            "Twig" => &["Leaf", "Base"],
            "Ring1" => &["Ring2"],
            "Ring2" => &["Ring1"],
            c if c.starts_with("Kid") || c == "Leaf" => &["Base"],
            _ => &[],
        };
        Ancestry::of(class, above.iter().map(|c| c.to_string()))
    }
    fn holds(&self, r: Subsumption) -> bool {
        self.0.contains(&r)
    }

    fn withholds(&self) -> bool {
        false
    }

    fn note_early_cut(&self) {}
}

enum Question {
    Join { values: Vec<T>, budget: usize },
    Write { base: T, path: Vec<Step>, value: T, budget: usize },
    Close { body: T, holder: T, names: Vec<Option<DefName<EngineKinds>>>, budget: usize },
}

const WIDE: usize = 1 << 20;

fn join(values: Vec<T>) -> Question {
    Question::Join { values, budget: WIDE }
}

/// The answer as the wire writes it, names included; `None` for no answer.
fn ask(flat: Order, stores: &mut ValueStores<EngineKinds>, q: &Question) -> Option<String> {
    let answer: Vec<Option<T>> = match q {
        Question::Join { values, budget } => {
            vec![Some(stores.join(&values.iter().collect::<Vec<_>>(), &flat, *budget)?)]
        }
        Question::Write { base, path, value, budget } => {
            let rules = crate::solver::graph::LangRules::of(&flat);
            let cfg = SolveConfig { width_cap: usize::MAX, rules, ..SolveConfig::new(EngineKinds::engine()) };
            match stores.with(cfg, |s| s.write(base, path.clone(), Some(value), *budget)) {
                Written::Value(v) => vec![v],
                Written::Refused | Written::Cut | Written::Lazy(_) => return None,
            }
        }
        Question::Close { body, holder, names, budget } => {
            let (passes, holders) = stores.close(&[(PASS, Some(body))], &[holder], names, &flat, *budget)?;
            passes.into_iter().chain(holders).collect()
        }
    };
    Some(serde_json::to_string(&answer).expect("a value has a wire"))
}

fn afresh(order: Order, q: &Question) -> Option<String> {
    ask(order, &mut ValueStores::default(), q)
}

/// What a store that answered `before` first says to `q`.
fn after(before: &[Question], q: Question) -> Option<T> {
    let mut used = ValueStores::default();
    for b in before {
        ask(PERL, &mut used, b);
    }
    told(ask(PERL, &mut used, &q))
}

/// The one value of an answer.
fn told(answer: Option<String>) -> Option<T> {
    let values: Vec<Option<T>> = serde_json::from_str(&answer?).expect("a wire reads back");
    let [value] = <[_; 1]>::try_from(values).expect("one value");
    value
}

/// The join of `values` is one answer in every order they come in.
#[track_caller]
fn one_answer_in_every_order(values: &[T]) -> T {
    fn orders(left: Vec<T>, done: Vec<T>, out: &mut Vec<Vec<T>>) {
        if left.is_empty() {
            return out.push(done);
        }
        for i in 0..left.len() {
            let (mut l, mut d) = (left.clone(), done.clone());
            d.push(l.remove(i));
            orders(l, d, out);
        }
    }
    let mut all = Vec::new();
    orders(values.to_vec(), Vec::new(), &mut all);
    let first = afresh(PERL, &join(all[0].clone())).expect("an answer");
    for vs in &all {
        assert_eq!(afresh(PERL, &join(vs.clone())).as_ref(), Some(&first), "{vs:?}");
    }
    told(Some(first)).expect("a value")
}

/// The union of `arms`, as they stand.
fn union(arms: Vec<T>) -> T {
    T::Union(super::types::UnionArms::unjoined(arms))
}

/// The unknown every `close` asked here solves.
const PASS: u32 = 7;

fn class(c: &str) -> T {
    T::ClassName(c.into())
}

fn hash(mut keys: Vec<(String, T)>) -> T {
    keys.sort_by(|a, b| crate::solver::value::join::key_order(&a.0, &b.0));
    T::HashWithKeys { keys: keys.into_iter().map(|(k, v)| (k, Some(Held::new(v)))).collect(), rest: None, form: Default::default() }
}

fn list(slots: Vec<T>, repeats: bool) -> T {
    let mut slots = slots;
    let rest = if repeats { slots.pop() } else { None };
    T::tuple_of(slots, rest, Default::default())
}

/// What `ref $x` gives at a site of its own, naming a class where it knows one.
fn ref_string(row: usize, names: Option<&str>) -> T {
    let p = Point { row, column: 0 };
    T::RefTagOf { subject: None, site: crate::model::witnesses::HeldSite::new(crate::model::witnesses::SourceMark::of(b""), Span { start: p, end: p }), via: RefTagFn::Ref, of: None, names: names.map(|c| Box::new(class(c))) }
}

fn variable(name: &str) -> Option<DefName<EngineKinds>> {
    Some(DefName::new(RecName::Variable(name.into()), None))
}

/// `{ next: itself, v: Numeric }`, the value of the variable `name` or of no one variable.
fn links(name: Option<&str>) -> T {
    let body = hash(vec![("next".into(), T::pending(PASS, None)), ("v".into(), T::Numeric)]);
    let holder = T::pending(PASS, None);
    let order = PERL;
    let (passes, _) = ValueStores::default().close(&[(PASS, Some(&body))], &[&holder], &[name.and_then(variable), None], &order, WIDE).expect("closed");
    passes[0].clone().expect("a value")
}

fn linked_list(name: &str) -> T {
    links(Some(name))
}

fn unnamed_list() -> T {
    links(None)
}

/// `String|{140 keys}` read whole under a wide budget is not handed to a
/// question allowed 100 nodes, and is to one allowed 1,000.
#[test]
fn a_kept_read_is_served_only_under_a_budget_it_was_read_whole_by() {
    let keys = |n: usize| hash((0..n).map(|i| (format!("k{i:03}"), T::Numeric)).collect());
    let either = union(vec![T::String, keys(140)]);
    for (budget, fits) in [(100, false), (1_000, true)] {
        let got = after(&[join(vec![keys(140), either.clone()])], Question::Join { values: vec![keys(140), T::String], budget });
        assert_eq!(got, fits.then(|| either.clone()), "{budget} nodes");
    }
}

/// `$a` and `$b` hold the same list of links. An answer about `$a` names
/// `$a`, though the store met `$b` first; one that holds both names neither.
#[test]
fn an_answer_names_a_recursion_by_its_own_questions_names() {
    let (a, b) = (linked_list("$a"), linked_list("$b"));
    let met_b = || join(vec![b.clone(), T::Numeric]);
    assert_eq!(after(&[met_b()], join(vec![a.clone(), T::String])), Some(union(vec![T::String, a.clone()])));
    let both = |a: &T, b: &T| vec![("p".to_string(), a.clone()), ("q".to_string(), b.clone())];
    let nameless = unnamed_list();
    let joined = after(&[met_b()], join(vec![hash(both(&a, &b)), T::String]));
    assert_eq!(joined, Some(union(vec![T::String, hash(both(&nameless, &nameless))])));
    let written = after(&[met_b()], Question::Write { base: hash(both(&a, &b)), path: vec![Step::W(Hop::Hash("z".into()))], value: T::Numeric, budget: WIDE });
    let mut keys = both(&nameless, &nameless);
    keys.push(("z".into(), T::Numeric));
    assert_eq!(written, Some(hash(keys)));
    // a list lowered before brings the names under it
    let held = list(vec![a.clone()], false);
    let got = after(&[join(vec![held.clone(), T::Numeric]), met_b()], join(vec![held.clone(), T::String]));
    assert_eq!(got, Some(union(vec![T::String, held])));
}

#[test]
fn a_join_is_cut_to_its_width_once_every_member_is_in() {
    let (keyed, listed) = (hash(vec![("k".into(), T::String)]), list(vec![T::String], false));
    let vs = [class("Kid1"), class("Kid2"), T::Numeric, keyed.clone(), listed.clone(), class("Base")];
    assert_eq!(one_answer_in_every_order(&vs), union(vec![T::Numeric, class("Base"), keyed, listed]));
}

#[test]
fn strings_that_name_different_subjects_stay_apart() {
    let (named, other) = (ref_string(1, Some("Leaf")), ref_string(2, None));
    let class_and_other = union(vec![class("Leaf"), other.clone()]);
    assert_eq!(one_answer_in_every_order(&[class("Leaf"), other.clone()]), class_and_other);
    // the class takes in the string that names it, whoever met first
    assert_eq!(one_answer_in_every_order(&[named.clone(), other.clone(), class("Leaf")]), class_and_other);
    // and an ancestor of the class does
    assert_eq!(one_answer_in_every_order(&[named.clone(), class("Leaf"), class("Base")]), class("Base"));
    assert_eq!(one_answer_in_every_order(&[named.clone(), class("Base")]), class("Base"));
    // joined two at a time it is the same join
    let mut stores = ValueStores::default();
    let two = stores.join(&[&named, &other], &PERL, WIDE).expect("joined");
    assert_eq!(after(&[], join(vec![two, class("Leaf")])), Some(class_and_other));
    // `String` takes in every one
    assert_eq!(one_answer_in_every_order(&[named, other, T::String]), T::String);
}

#[test]
fn two_classes_that_inherit_from_each_other_stay_two() {
    let (a, b) = (class("Ring1"), class("Ring2"));
    assert_eq!(one_answer_in_every_order(&[a.clone(), b.clone(), T::Numeric]), union(vec![T::Numeric, a.clone(), b.clone()]));
    let got = after(&[join(vec![b.clone(), T::Numeric])], join(vec![a.clone(), b.clone()]));
    assert_eq!(got, Some(union(vec![a, b])));
}

#[test]
fn strings_past_the_width_cap_are_a_string() {
    let some = |n: usize| (0..n).map(|i| ref_string(i, None)).collect::<Vec<_>>();
    assert_eq!(one_answer_in_every_order(&some(4)), union(some(4)));
    assert_eq!(one_answer_in_every_order(&some(5)), T::String);
    // they count as one kind beside the others
    let beside = |tail: Vec<T>| [vec![T::Numeric, T::Regexp], tail].concat();
    assert_eq!(one_answer_in_every_order(&beside(some(3))), union(beside(some(3))));
}

fn below(rng: &mut Rng, n: u64) -> u64 {
    rng.next() % n
}

/// A value of depth at most `depth`, sometimes one an earlier answer gave.
fn value(order: Order, rng: &mut Rng, pool: &[T], depth: u32, holds_pass: bool) -> T {
    if holds_pass && below(rng, 5) == 0 {
        return T::pending(PASS, None);
    }
    if !pool.is_empty() && below(rng, 3) == 0 {
        return pool[below(rng, pool.len() as u64) as usize].clone();
    }
    match below(rng, if depth == 0 { 11 } else { 17 }) {
        0 => T::Numeric,
        1 => T::String,
        2 => class("Leaf"),
        3 => class("Base"),
        4 => class("Twig"),
        5 => T::HashRef,
        6 => T::Undef,
        7 => T::FirstParam { package: "Leaf".into() },
        8 => class(["Kid1", "Ring1", "Ring2"][below(rng, 3) as usize]),
        9 => ref_string(below(rng, 4) as usize, None),
        10 => ref_string(4 + below(rng, 2) as usize, Some(["Leaf", "Twig"][below(rng, 2) as usize])),
        11..=13 => {
            let mut keys = Vec::new();
            // a list read as a map holds numbered keys
            let names = if order.0.contains(&Subsumption::ListIntoMap) { ["0", "1", "c", "d", "e"] } else { ["a", "b", "c", "d", "e"] };
            for k in names {
                if below(rng, 2) == 0 {
                    keys.push((k.to_string(), value(order, rng, pool, depth - 1, holds_pass)));
                }
            }
            hash(keys)
        }
        14 | 15 => {
            let len = if below(rng, 4) == 0 { 8 + below(rng, 5) } else { below(rng, 4) };
            let slots = (0..len).map(|_| value(order, rng, pool, depth - 1, holds_pass)).collect();
            list(slots, below(rng, 2) == 0)
        }
        _ => {
            let (a, b) = (value(order, rng, pool, depth - 1, holds_pass), value(order, rng, pool, depth - 1, holds_pass));
            ValueStores::default().join(&[&a, &b], &order, WIDE).unwrap_or(a)
        }
    }
}

fn question(order: Order, rng: &mut Rng, pool: &[T]) -> Question {
    let size = printed_size::<EngineKinds>;
    match below(rng, 5) {
        0 | 1 => {
            let n = 2 + below(rng, 3);
            let values: Vec<T> = (0..n).map(|_| value(order, rng, pool, 3, false)).collect();
            let budget = values.iter().map(size).sum::<usize>() + 128;
            Question::Join { values, budget }
        }
        2 | 3 => {
            let base = value(order, rng, pool, 3, false);
            let path: Vec<Step> = (0..1 + below(rng, 3))
                .map(|_| {
                    Step::W(match below(rng, 6) {
                        0 | 1 => Hop::Hash("a".into()),
                        2 => Hop::Hash("b".into()),
                        3 => Hop::Index(0),
                        4 => Hop::AnyKey,
                        _ => Hop::Index(1),
                    })
                })
                .collect();
            let value = value(order, rng, pool, 2, false);
            let budget = size(&base) + size(&value) + path.len() + 128;
            Question::Write { base, path, value, budget }
        }
        _ => {
            let (body, holder) = (value(order, rng, pool, 3, true), value(order, rng, pool, 2, true));
            let names = (0..2).map(|_| variable(["$x", "$y", "$z"][below(rng, 3) as usize])).collect();
            let budget = size(&body) + size(&holder) + 128;
            Question::Close { body, holder, names, budget }
        }
    }
}

/// `seeds` stores, each asked 40 questions beside an empty store.
fn asks_beside_an_empty_store(order: Order, seeds: std::ops::Range<u64>) {
    for seed in seeds {
        let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
        let mut stores = ValueStores::default();
        let mut pool: Vec<T> = Vec::new();
        for _ in 0..3 {
            let n = 60 + below(&mut rng, 120);
            pool.push(hash((0..n).map(|i| (format!("k{i}"), value(order, &mut rng, &[], 0, false))).collect()));
        }
        for step in 0..40 {
            let q = question(order, &mut rng, &pool);
            let fresh = afresh(order, &q);
            assert_eq!(ask(order, &mut stores, &q), fresh, "seed {seed} step {step}");
            let answers: Vec<Option<T>> = fresh.map(|a| serde_json::from_str(&a).expect("a wire reads back")).unwrap_or_default();
            pool.extend(answers.into_iter().flatten().filter(|t| printed_size(t) < 600));
        }
    }
}

#[test]
fn fuzz_a_used_store_answers_as_an_empty_one() {
    asks_beside_an_empty_store(PERL, 100..500);
}

#[test]
fn fuzz_a_used_store_answers_as_an_empty_one_where_a_list_is_a_map() {
    asks_beside_an_empty_store(PHP, 100..300);
    asks_beside_an_empty_store(EVERY, 300..500);
}

/// The lists one variable or one sub's returns hold merge before the map
/// joins them, or after, by what the store was asked before; the map they
/// make is one. A list that may be any length has numbers past the ones it
/// names, so what the shorter list may not hold is not listed apart.
#[test]
fn two_lists_and_a_map_are_one_map_whichever_two_meet_first() {
    let numbers = list(vec![T::Numeric], false);
    let strings = list(vec![T::Regexp, T::String], true);
    let named = hash(vec![("k".into(), T::Numeric)]);
    // `array{k?: number, number => number|regexp|string}`
    let one = r#"[{"HashWithKeys":{"keys":{"Def":[["k",{"Hopefully":"Numeric"}]]},"rest":{"key":"Numeric","value":{"Union":["Numeric","Regexp","String"]}},"form":0}}]"#;
    for (two, third) in [([&numbers, &strings], &named), ([&numbers, &named], &strings), ([&strings, &named], &numbers)] {
        let met = ValueStores::default().join(&two, &PHP, WIDE).expect("joined");
        assert_eq!(afresh(PHP, &join(vec![met, third.clone()])).as_deref(), Some(one), "{two:?} first");
    }
}
