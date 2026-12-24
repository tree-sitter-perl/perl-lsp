//! A method call on a receiver a loop grows: `while ($c) { $x = $x->name }`,
//! `x = start ⊔ call(x)`.

use super::{Lower, SolveConfig, ValueStore};
use crate::model::file_analysis::{EngineKinds, InferredType as T, RefTagFn, Span};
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
    fn merges_lists(&self) -> bool {
        false
    }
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
/// rounds commit in (`None`: the one production runs).
fn store(schedule: Option<u64>) -> ValueStore<EngineKinds> {
    let mut vs = ValueStore::new(SolveConfig { rules: LangRules::of(&Order), chaos: schedule, ..SolveConfig::new(EngineKinds::engine()) });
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
