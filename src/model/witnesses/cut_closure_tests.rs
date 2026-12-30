//! A cycle that closes at or beneath a frame is part of that frame's own
//! answer, so the fold memo shares it; one that closes above it is not.
//! Every cut — the visited guard's and a fan-out's — has to say which frame
//! it closed at for that test to mean anything.

use super::*;
use crate::model::file_analysis::Span;
use tree_sitter::Point;

fn at(row: usize, col: usize) -> Span {
    Span { start: Point { row, column: col }, end: Point { row, column: col + 1 } }
}

fn expr(row: usize, col: usize) -> WitnessAttachment {
    WitnessAttachment::Expr(at(row, col))
}

fn witness(row: usize, col: usize, payload: WitnessPayload) -> Witness {
    Witness { attachment: expr(row, col), source: WitnessSource::Builder("test".into()), payload, span: at(row, col) }
}

/// `read(i) → call(i) → { read(i), read(i-1) }`: each read's chase comes back
/// to itself through its own call, the shape of `x = x.add()` when the write
/// lands before its value. `read(0)` is the `A`.
fn self_cycling_chain(links: usize) -> WitnessBag {
    let mut bag = WitnessBag::new();
    bag.push(witness(0, 0, WitnessPayload::InferredType(BagType::of(InferredType::ClassName("A".into())))));
    for i in 1..=links {
        bag.push(witness(i, 0, WitnessPayload::Edge(expr(i, 4))));
        bag.push(witness(i, 4, WitnessPayload::Edge(expr(i, 0))));
        bag.push(witness(i, 4, WitnessPayload::Edge(expr(i - 1, 0))));
    }
    bag
}

/// Ask every read in order under one memo scope, as the stamp does; the
/// answers and the attachments reduced.
fn ask_every_read(bag: &WitnessBag, links: usize) -> (Vec<ReducedValue>, u64) {
    let _scope = FoldMemoScope::enter();
    ask_every_read_in_open_scope(bag, links)
}

fn ask_every_read_in_open_scope(bag: &WitnessBag, links: usize) -> (Vec<ReducedValue>, u64) {
    let reg = ReducerRegistry::with_defaults();
    let before = query_rec_bodies();
    let answers = (0..=links)
        .map(|i| {
            let att = expr(i, 0);
            let q = ReducerQuery::new(&att, None);
            reg.query(bag, &q)
        })
        .collect();
    (answers, query_rec_bodies() - before)
}

/// Deterministic cost pin: an unshared self-closed answer makes every read
/// re-walk the chain beneath it (four times the work at twice the links).
#[test]
fn a_chain_of_self_closing_reads_reduces_each_link_a_bounded_number_of_times() {
    let cost = |links| ask_every_read(&self_cycling_chain(links), links).1;
    let (short, long) = (cost(60), cost(120));
    assert!(long < short * 3, "60 links reduced {short} attachments, 120 reduced {long}: superlinear");
}

fn fan_out(name: &str) -> FanOutKey {
    (FanOut::Free { names: vec![name.into()], ask: FreeAsk::Returns { constructs: None } }, None, crate::model::witnesses::ArgCount::NoCall, None)
}

/// A frame's taint, with `inner` run as its subtree.
fn frame_taint(st: &mut QueryState, inner: impl FnOnce(&mut QueryState)) -> u32 {
    let (pos, outer) = st.enter_frame();
    inner(st);
    st.leave_frame(pos, outer, query_rec_truncations()).0
}

/// A fan-out re-entered beneath itself closes at the fan-out's own frame:
/// a frame between the root and the fan-out is not shaped by it.
#[test]
fn a_fan_out_cycle_beneath_a_frame_leaves_it_clean() {
    let mut st = QueryState::new(None);
    let taint = frame_taint(&mut st, |st| {
        st.fan_out_node(None, fan_out("f"), None, None, None, None, |st, _| st.fan_out_node(None, fan_out("f"), None, None, None, None, |_, _| unreachable!()));
    });
    assert_eq!(taint, Taint::CLEAN);
}

/// A fan-out re-entered from a frame beneath it closes ABOVE that frame, so
/// the frame's answer depends on its path and must not be shared.
#[test]
fn a_fan_out_cycle_above_a_frame_taints_it() {
    let mut st = QueryState::new(None);
    let mut inner = None;
    st.fan_out_node(None, fan_out("f"), None, None, None, None, |st, _| {
        inner = Some(frame_taint(st, |st| {
            st.fan_out_node(None, fan_out("f"), None, None, None, None, |_, _| unreachable!());
        }));
        None
    });
    assert_eq!(inner, Some(Taint::PATH));
    // The fan-out's own answer closed its cycle itself, and a later reach of
    // it replays that: the enclosing frame stays clean.
    let taint = frame_taint(&mut st, |st| {
        st.fan_out_node(None, fan_out("f"), None, None, None, None, |_, _| unreachable!());
    });
    assert_eq!(taint, Taint::CLEAN);
}

/// A fan-out whose own answer was cut at a frame above it is the key's once
/// that frame closes clean (the pass it kept computed it): reached again, it
/// cuts nothing.
#[test]
fn a_memoized_fan_out_settles_with_its_frame() {
    let mut st = QueryState::new(None);
    st.fan_out_node(None, fan_out("g"), None, None, None, None, |st, _| {
        st.fan_out_node(None, fan_out("f"), None, None, None, None, |st, _| st.fan_out_node(None, fan_out("g"), None, None, None, None, |_, _| unreachable!()));
        None
    });
    let mut replayed = None;
    let root = frame_taint(&mut st, |st| {
        replayed = Some(frame_taint(st, |st| {
            st.fan_out_node(None, fan_out("f"), None, None, None, None, |_, _| unreachable!());
        }));
    });
    assert_eq!(replayed, Some(Taint::CLEAN));
    assert_eq!(root, Taint::CLEAN, "the root's answer is a fresh query by definition");
}

/// While the frame it was cut at is open, a memoized fan-out replays that
/// frame's cut, not the root's: frames between them stay clean.
#[test]
fn a_memoized_fan_out_replays_its_frames_cut() {
    let mut st = QueryState::new(None);
    let mut replayed = None;
    st.fan_out_node(None, fan_out("g"), None, None, None, None, |st, _| {
        st.fan_out_node(None, fan_out("f"), None, None, None, None, |st, _| st.fan_out_node(None, fan_out("g"), None, None, None, None, |_, _| unreachable!()));
        replayed = Some(frame_taint(st, |st| {
            st.fan_out_node(None, fan_out("f"), None, None, None, None, |_, _| unreachable!());
        }));
        None
    });
    assert_eq!(replayed, Some(Taint::PATH));
}

/// Frame `k` holds frame `k - 1`, so closing name 0 closes frame 1, which
/// closes frame 2, and on: a chain of systems as long as the code that wrote
/// it, on whatever stack the thread has.
#[test]
fn a_chain_of_set_aside_systems_closes_without_growing_the_stack() {
    use crate::model::witnesses::solver::engine as eng;
    const LINKS: u32 = 800;
    let mut state = QueryState::new(None);
    for k in 1..=LINKS {
        eng::defer_frame(k, InferredType::pending(k - 1));
    }
    let closing = Closing { order: &crate::model::file_analysis::Unordered, index: None };
    state.close_aux_over(vec![(0, Some(InferredType::Numeric))], &closing);
    assert!((1..=LINKS).all(|k| !eng::is_deferred(k)), "every frame of the chain is closed");
    assert_eq!(state.settled.get(&LINKS), Some(&Some(InferredType::Numeric)));
}

/// A panic is caught per file: the thread that caught it reads the next one
/// with its declared bounds.
#[test]
fn a_panic_with_bounds_set_aside_brings_them_back() {
    let ended = std::panic::catch_unwind(|| with_bounds_unfilled(|| panic!("a file's analysis panicked")));
    assert!(ended.is_err());
    assert!(!bounds_unfilled());
}
