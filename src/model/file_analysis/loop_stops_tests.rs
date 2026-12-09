//! When a pass's rounds stop (`docs/adr/cfg-tier.md` §When the rounds
//! stop): each rule ends the rounds a round sooner than the fixed point
//! shows itself, never where a later round would have moved the answer.

use super::types::{Held, ListForm, SharedKeys};
use super::*;
use crate::model::witnesses::{with_loop_stops, LoopStops, PassRun, ReadPoint, Stop};

const LOOPS: &str = include_str!("../../../stress/shapes/lib/Loops.pm");
const READS: &str = include_str!("../../../stress/shapes/lib/Reads.pm");
const MUTUAL: &str = include_str!("../../../stress/shapes/lib/Mutual.pm");
const SELF_REC: &str = include_str!("../../../stress/shapes/lib/SelfRec.pm");
const UNIONS: &str = include_str!("../../../stress/shapes/lib/Unions.pm");

fn build(source: &str) -> FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

fn returns(fa: &FileAnalysis, sub: &str, mode: LoopStops) -> (Option<InferredType>, Vec<PassRun>) {
    with_loop_stops(mode, || fa.sub_return_type_at_arity_ctx(sub, None, None))
}

/// The variable read at `at`, the `nth` place `text` stands in `source`.
fn read_at(fa: &FileAnalysis, source: &str, text: &str, nth: usize, var: &str, mode: LoopStops) -> (Option<InferredType>, Vec<PassRun>) {
    let (row, line) = source.lines().enumerate().find(|(_, l)| l.contains(text)).expect("the line is in the source");
    let column = line.match_indices(var).nth(nth).expect("the variable is on the line").0;
    with_loop_stops(mode, || fa.inferred_type_via_bag_ctx(var, ReadPoint::position(Point::new(row, column)), None))
}

fn rounds(runs: &[PassRun]) -> u64 {
    runs.iter().map(|r| r.rounds).sum()
}

/// A sub whose first answer holds its own recurrence and reads nothing of
/// it answers the term every round would: no round runs.
#[test]
fn a_first_answer_that_asked_nothing_stands() {
    let fa = build(MUTUAL);
    let (off, off_runs) = returns(&fa, "prim", LoopStops::Off);
    let (on, on_runs) = returns(&fa, "prim", LoopStops::On);
    assert_eq!(off, on);
    assert!(off.is_some());
    assert_eq!(off_runs.iter().map(|r| (r.kind, r.rounds)).collect::<Vec<_>>(), [("frame", 2)]);
    assert_eq!(on_runs, [PassRun { kind: "frame", rounds: 1, stopped: Some(Stop::AskedNothing), audited: None }]);
}

/// A round handed a value that opens it nowhere (`$n = { row => $n }`
/// holds it) ends the passes though it left more than it read: the round
/// that would have confirmed it is not run.
#[test]
fn a_round_that_asked_nothing_ends_the_passes() {
    let fa = build(LOOPS);
    let ask = |mode| read_at(&fa, LOOPS, "$n = { row => $n };", 1, "$n", mode);
    let (off, off_runs) = ask(LoopStops::Off);
    let (on, on_runs) = ask(LoopStops::On);
    assert_eq!(off, on);
    assert!(off.is_some());
    assert!(on_runs.iter().any(|r| r.rounds > 1 && r.stopped == Some(Stop::AskedNothing)), "{on_runs:?}");
    assert!(rounds(&on_runs) < rounds(&off_runs), "{on_runs:?} against {off_runs:?}");
}

/// `$n = $n->{prev}` opens the head of what the loop holds and takes one
/// slot: the round that leaves a value with the same head and the same
/// slot ends the passes, at the frame of the read and at the loop's join.
#[test]
fn a_round_shown_the_same_ends_the_passes() {
    let fa = build(LOOPS);
    for (nth, kind) in [(2, "frame"), (0, "join")] {
        let ask = |mode| read_at(&fa, LOOPS, "while ($n->{prev}) { $n = $n->{prev} }", nth, "$n", mode);
        let (off, off_runs) = ask(LoopStops::Off);
        let (on, on_runs) = ask(LoopStops::On);
        assert_eq!(off, on, "{kind}");
        assert!(off.is_some(), "{kind}");
        assert!(on_runs.iter().any(|r| r.kind == kind && r.stopped == Some(Stop::AskedTheSame)), "{kind}: {on_runs:?}");
        assert_eq!(rounds(&on_runs) + 1, rounds(&off_runs), "{kind}: {on_runs:?} against {off_runs:?}");
    }
}

/// A loop that spreads, dereferences or indexes what it has built is
/// shown more each round, so no rule ends it: the rounds run as far as
/// they do with the rules off, to the same answer.
#[test]
fn a_round_shown_otherwise_runs_again() {
    let fa = build(READS);
    for sub in ["spread_twice", "deref_twice", "key_twice", "element_twice", "parse"] {
        let (off, off_runs) = returns(&fa, sub, LoopStops::Off);
        let (on, on_runs) = returns(&fa, sub, LoopStops::On);
        assert_eq!(off, on, "{sub}");
        assert!(off_runs.iter().any(|r| r.rounds > 2), "{sub} takes a round past the first to settle: {off_runs:?}");
        assert_eq!(on_runs, off_runs, "{sub}");
    }
}

/// Every sub and every variable read of the stress shapes, three ways:
/// the rules on answer what the rules off do, and each stop the audit
/// would have taken left the rounds where they went on to end.
#[test]
fn no_stop_is_early_on_the_stress_shapes() {
    let mut stops = 0;
    for (lib, source) in [("Loops", LOOPS), ("Reads", READS), ("Mutual", MUTUAL), ("SelfRec", SELF_REC), ("Unions", UNIONS)] {
        let fa = build(source);
        let mut check = |what: &str, ask: &dyn Fn(LoopStops) -> (Option<InferredType>, Vec<PassRun>)| {
            let (off, off_runs) = ask(LoopStops::Off);
            let (on, on_runs) = ask(LoopStops::On);
            let (audit, audit_runs) = ask(LoopStops::Audit);
            assert_eq!(off, on, "{lib} {what}");
            assert_eq!(off, audit, "{lib} {what}");
            assert!(rounds(&on_runs) <= rounds(&off_runs), "{lib} {what}: {on_runs:?} against {off_runs:?}");
            // An audit runs the rounds the rules off run.
            let unaudited: Vec<PassRun> = audit_runs.iter().map(|r| PassRun { audited: None, ..*r }).collect();
            assert_eq!(unaudited, off_runs, "{lib} {what}");
            assert!(audit_runs.iter().all(|r| !matches!(r.audited, Some((_, false)))), "{lib} {what}: {audit_runs:?}");
            stops += on_runs.iter().filter(|r| r.stopped.is_some()).count();
        };
        for sub in source.lines().filter_map(|l| l.strip_prefix("sub ")).filter_map(|l| l.split([' ', '{']).next()) {
            check(sub, &|mode| returns(&fa, sub, mode));
        }
        for r in fa.refs().iter().filter(|r| matches!(r.kind, RefKind::Variable)) {
            let what = format!("{} at {}:{}", r.target_name, r.span.start.row + 1, r.span.start.column);
            check(&what, &|mode| with_loop_stops(mode, || fa.inferred_type_via_bag_ctx(&r.target_name, ReadPoint::position(r.span.start), None)));
        }
    }
    assert!(stops > 20, "the shapes exercise the rules: {stops} stops");
}

fn hash(keys: &[(&str, InferredType)]) -> InferredType {
    InferredType::HashWithKeys {
        keys: SharedKeys::in_order(keys.iter().map(|(k, v)| (k.to_string(), Some(Held::new(v.clone())))).collect()),
        rest: None,
        form: ListForm::Ref,
    }
}

/// The log itself: what a round asked, against the value it leaves.
#[test]
fn a_round_is_asked_again_only_where_it_would_be_shown_otherwise() {
    use InferredType as T;
    let order = &Unordered;
    let pass = 7;
    let inner = hash(&[("n", T::Numeric)]);
    let read = hash(&[("name", T::String), ("below", inner.clone())]);
    // The same head, another value beneath `below`.
    let deeper = hash(&[("name", T::String), ("below", hash(&[("n", T::Numeric), ("m", T::String)]))]);
    // Another head.
    let wider = hash(&[("name", T::String), ("below", inner.clone()), ("more", T::Numeric)]);
    let seeded = T::pending(pass, Some(read.clone()));

    // Held by name, opened nowhere.
    let round = round_begins(pass);
    assert_eq!(round_asked(pass, round, Some(&read), Some(&wider), order), RoundAsked::Nothing);

    // A round handed no value that read the pass read nothing known.
    let round = round_begins(pass);
    assert_eq!(*T::pending(pass, None).so_far(), T::Unknown);
    assert_eq!(round_asked(pass, round, None, None, order), RoundAsked::Otherwise("unsolved"));

    // The head opened: a value that differs only beneath it shows the
    // same, one with another key does not.
    let round = round_begins(pass);
    let head = seeded.so_far().into_owned();
    assert_eq!(round_asked(pass, round, Some(&read), Some(&deeper), order), RoundAsked::TheSame);
    assert_eq!(round_asked(pass, round, Some(&read), Some(&wider), order), RoundAsked::Otherwise("view"));

    // The part beneath opened too: now what lies there is asked.
    let below = head.key_value("below").flatten().expect("the head has the key");
    assert!(matches!(&below, T::Pending { part, .. } if !part.is_empty()), "a shape beneath the head is a part of the pass: {below:?}");
    let _ = below.so_far();
    assert_eq!(round_asked(pass, round, Some(&read), Some(&deeper), order), RoundAsked::Otherwise("view"));
    assert_eq!(round_asked(pass, round, Some(&read), Some(&read), order), RoundAsked::TheSame);

    // A part held with its copy is asked whole, opened or not.
    let answer = hash(&[("kept", below.clone())]);
    assert!(held_parts_the_same(pass, &[&answer], &read, &wider, order));
    assert!(!held_parts_the_same(pass, &[&answer], &read, &deeper, order));

    // What only a waiting frame decides is asked of every round.
    let round = round_begins(pass);
    asked_while_awaited(pass);
    assert_eq!(round_asked(pass, round, Some(&read), Some(&read), order), RoundAsked::Otherwise("awaited"));
    let round = round_begins(pass);
    asked_how_deep(pass);
    assert_eq!(round_asked(pass, round, None, None, order), RoundAsked::Otherwise("how_deep"));

    // A log another round of the name has taken over answers for neither.
    let round = round_begins(pass);
    let _ = round_begins(pass);
    assert_eq!(round_asked(pass, round, Some(&read), Some(&read), order), RoundAsked::Otherwise("log_lost"));
    pass_ends(pass);
    assert_eq!(round_asked(pass, round, None, None, order), RoundAsked::Otherwise("log_lost"));
}
