//! A method call on a receiver a loop grows: `while ($c) { $x = $x->name }`,
//! `x = start ⊔ call(x)`.

use super::{Lower, SolveConfig, ValueStore};
use crate::model::file_analysis::{EngineKinds, InferredType as T, ListForm, RefTagFn, Span};
use crate::solver::graph::{Guard, LangRules, N};
use crate::solver::order::{Subsumption, TypeOrder};
use crate::solver::value::Kinds;
use crate::solver::value::lower::{dispatched_in, opaque_text, Dispatched};

/// `Leaf` under `Base`, by Perl's rules.
struct Order;

impl TypeOrder for Order {
    fn isa(&self, class: &str, ancestor: &str) -> bool {
        class == ancestor || (class == "Leaf" && ancestor == "Base")
    }
    fn common_class(&self, _: &[&str]) -> Option<String> {
        None
    }
    fn holds(&self, r: Subsumption) -> bool {
        matches!(r, Subsumption::BoolIntoNumeric | Subsumption::ClassNameIsClass)
    }

    fn withholds(&self) -> bool {
        false
    }

    fn note_early_cut(&self) {}
}

fn class(c: &str) -> T {
    T::ClassName(c.into())
}

/// What `ref $x` gives at a site of its own, naming a class where it knows one.
fn ref_string(row: usize, names: Option<&str>) -> T {
    let p = tree_sitter::Point { row, column: 0 };
    T::RefTagOf { subject: None, site: Span { start: p, end: p }, via: RefTagFn::Ref, of: None, names: names.map(|c| Box::new(class(c))) }
}

/// A store that knows `Leaf` is a `Base`; `schedule` picks the order its
/// rounds commit in (`None`: the one production runs). No width cap: a
/// value may pass it by which arms are in when it is counted
/// (`docs/adr/union-types.md`), whatever a call answers.
fn store(schedule: Option<u64>) -> ValueStore<EngineKinds> {
    let mut vs = ValueStore::new(SolveConfig { rules: LangRules::of(&Order), chaos: schedule, width_cap: usize::MAX, ..SolveConfig::new(EngineKinds::engine()) });
    assert!(vs.store.order_classes(&["Leaf".into(), "Base".into()], &mut |x, y| Order.isa(x, y)));
    vs
}

fn lowered(vs: &mut ValueStore<EngineKinds>, values: &[T]) -> Vec<N> {
    let mut lower = Lower::with_memo(&mut vs.store, std::mem::take(&mut vs.memo));
    let ns = values.iter().map(|v| lower.closed(v)).collect();
    vs.memo = lower.into_memo();
    ns
}

/// The call on `receiver`: one case per receiver it can be dispatched on,
/// and the top where no case names what it may be (`engine.rs`, `AuxOp::Send`).
fn call(vs: &mut ValueStore<EngineKinds>, receiver: N, cases: &[(T, T)]) -> N {
    let answers = lowered(vs, &cases.iter().map(|c| c.1.clone()).collect::<Vec<_>>());
    let mut arms = Vec::new();
    for ((on, _), answer) in cases.iter().zip(answers) {
        dispatched_in(on, &mut |d| {
            let guard = match d {
                Dispatched::Class(c) => Guard::Isa(c.to_string()),
                Dispatched::Atom(a) => Guard::Atom(opaque_text(a).expect("a spelling")),
            };
            arms.push(vs.store.when(receiver, guard, answer));
        });
    }
    let unknown = vs.store.unknown;
    arms.push(vs.store.when(receiver, Guard::Uncased, unknown));
    vs.store.join(&arms)
}

fn shown(vs: &mut ValueStore<EngineKinds>, n: N) -> String {
    serde_json::to_string(&vs.read(n, 1 << 20)).expect("a value has a wire")
}

/// What the receiver settles to.
fn called_in_a_loop(starts: &[T], cases: &[(T, T)], schedule: Option<u64>) -> String {
    let mut vs = store(schedule);
    let mut grows = lowered(&mut vs, starts);
    let first = vs.store.next_node();
    let x = vs.store.hole();
    grows.push(call(&mut vs, x, cases));
    let all = vs.store.join(&grows);
    vs.store.fill_hole(x, all);
    vs.store.seal(first);
    vs.store.settle();
    shown(&mut vs, x)
}

/// A round asserts that a cell's rank rises with its value (`Store::commit`),
/// so an arm weighs more than all the arms it takes in: `String` over any
/// number of strings `ref` gave, a class over the string that names it, a
/// parent over its classes.
#[test]
fn a_receiver_taken_in_by_what_the_call_answers_settles() {
    let strings = |n: usize| (0..n).map(|i| ref_string(i, None)).collect::<Vec<_>>();
    let answering = |on: &[T], answer: T| on.iter().map(|r| (r.clone(), answer.clone())).collect::<Vec<_>>();
    for n in [1, 2, 4, 6] {
        let x = called_in_a_loop(&strings(n), &answering(&strings(n), T::String), None);
        assert!(x.contains("String"), "{n} strings: {x}");
    }
    let named = [ref_string(1, Some("Leaf"))];
    let x = called_in_a_loop(&named, &answering(&named, class("Leaf")), None);
    assert!(x.contains("Leaf") && !x.contains("RefTagOf"), "{x}");
    let x = called_in_a_loop(&[class("Leaf")], &answering(&[class("Leaf")], class("Base")), None);
    assert!(x.contains("Base") && !x.contains("Leaf"), "{x}");
    let both = [named[0].clone(), class("Leaf")];
    let x = called_in_a_loop(&named, &[(both[0].clone(), class("Leaf")), (both[1].clone(), class("Base"))], None);
    assert!(x.contains("Base") && !x.contains("Leaf"), "{x}");
}

/// Every receiver a call tells apart, and every kind of value beside them.
fn receivers() -> Vec<T> {
    vec![
        class("Leaf"),
        class("Base"),
        T::FirstParam { package: "Leaf".into() },
        ref_string(1, None),
        ref_string(2, None),
        ref_string(3, Some("Leaf")),
        ref_string(4, Some("Base")),
        T::CodeRef { return_edge: None },
    ]
}

/// A receiver that takes another in may run every method the other had: the
/// call on the bigger one answers all the call on the smaller one did, for
/// whatever each case answers (Lean: `Uncased.above_mono`).
#[test]
fn a_call_on_a_bigger_receiver_answers_all_a_smaller_one_s_did() {
    let on = receivers();
    let mut values = on.clone();
    values.extend([T::String, T::Bool, T::Numeric, T::HashRef, T::ArrayRef, T::Undef, T::Unknown, T::Open(Box::new(class("Leaf")))]);
    // one receiver at a time answers something no other does
    for told in 0..on.len() {
        let cases: Vec<(T, T)> = on.iter().enumerate().map(|(i, r)| (r.clone(), if i == told { T::Regexp } else { T::Numeric })).collect();
        let mut vs = store(None);
        let ns = lowered(&mut vs, &values);
        for (i, &a) in ns.iter().enumerate() {
            for (j, &b) in ns.iter().enumerate() {
                let both = vs.store.join(&[a, b]);
                let (small, big) = (call(&mut vs, a, &cases), call(&mut vs, both, &cases));
                let joined = vs.store.join(&[small, big]);
                vs.store.settle();
                let (joined, big) = (shown(&mut vs, joined), shown(&mut vs, big));
                assert_eq!(joined, big, "case {:?}: {:?}, then with {:?}", on[told], values[i], values[j]);
            }
        }
    }
}

/// Every schedule settles on one answer.
#[track_caller]
fn one_answer_by_every_schedule(starts: &[T], cases: &[(T, T)], schedules: u64) {
    let first = called_in_a_loop(starts, cases, None);
    for s in 1..=schedules {
        assert_eq!(called_in_a_loop(starts, cases, Some(s)), first, "schedule {s}: starts {starts:?}, cases {cases:?}");
    }
}

/// The receiver starts as two `ref` strings. The call on one answers a
/// `String`, which takes in the other before or after its case is read.
#[test]
fn a_case_holds_whether_its_receiver_was_taken_in_before_or_after() {
    let (one, two) = (ref_string(1, None), ref_string(2, None));
    for answer in [T::Numeric, T::HashRef, T::FirstParam { package: "Leaf".into() }] {
        one_answer_by_every_schedule(&[one.clone(), two.clone()], &[(one.clone(), answer), (two.clone(), T::String)], 40);
    }
}

#[test]
fn fuzz_a_call_in_a_loop_answers_alike_by_every_schedule() {
    let on = receivers();
    let mut answers = on.clone();
    answers.extend([T::String, T::Numeric, T::Undef, T::Never, T::HashRef, T::Unknown, T::Hopefully(Box::new(T::Numeric))]);
    let mut rng = crate::solver::solve::Rng(11);
    let mut pick = |n: usize| (rng.next() % n as u64) as usize;
    for _ in 0..1000 {
        let starts: Vec<T> = (0..1 + pick(2)).map(|_| on[pick(on.len())].clone()).collect();
        let cases: Vec<(T, T)> = on.iter().map(|r| (r.clone(), answers[pick(answers.len())].clone())).collect();
        one_answer_by_every_schedule(&starts, &cases, 15);
    }
}

/// A value too big to print is cut, and a key past the cut may still be
/// missing: at every budget, `may` says so and `is` does not. A key that
/// lost the mark claimed to be there.
#[test]
fn a_print_cut_short_keeps_which_keys_may_be_missing() {
    let inner = || T::shape_of((0..6).map(|i| (format!("i{i}"), T::Numeric)).collect(), None, ListForm::Ref);
    let value = T::shape_of(vec![("is".into(), inner()), ("may".into(), T::Hopefully(Box::new(inner())))], None, ListForm::Ref);
    let mut vs = store(None);
    let n = lowered(&mut vs, &[value])[0];
    for budget in 1..40 {
        vs.store.cfg.print_budget = budget;
        let Some(Some(T::HashWithKeys { keys, .. })) = vs.store.read_back::<EngineKinds>(&[n], &[None], &[], None).pop() else { continue };
        for (key, held) in keys.iter() {
            assert_eq!(held.as_ref().is_some_and(|h| h.is_hoped()), key == "may", "budget {budget}: {key} reads {held:?}");
        }
    }
}

/// Budgets are counted in `printed_size` nodes, so a value fits in its own
/// size. A print that charged a slot and then what the slot holds cut every
/// value past the room a budget adds.
#[test]
fn a_value_prints_whole_in_a_budget_of_its_own_size() {
    use crate::solver::value::lower::printed_size;
    let row = |i: usize| T::shape_of(vec![("a".into(), T::Numeric), ("b".into(), T::Hopefully(Box::new(T::String))), (format!("c{i}"), T::Open(Box::new(T::HashRef)))], None, ListForm::Ref);
    let rows = T::shape_of((0..100).map(|i| (format!("k{i}"), row(i))).collect(), None, ListForm::Ref);
    let list = T::Sequence(crate::model::file_analysis::Seq::tuple(crate::model::file_analysis::SharedSeq::new((0..100).map(|i| crate::model::file_analysis::Held::new(row(i))).collect()), ListForm::Values));
    for value in [T::Numeric, row(0), rows, list] {
        let mut vs = store(None);
        let n = lowered(&mut vs, &[value.clone()])[0];
        vs.store.cfg.print_budget = printed_size(&value);
        assert_eq!(vs.store.read_back::<EngineKinds>(&[n], &[None], &[], None).pop(), Some(Some(value)));
        assert_eq!(vs.store.stats.print_cut, 0);
    }
}
