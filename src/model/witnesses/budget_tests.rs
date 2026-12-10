//! Per-query work and byte budgets (`util::query_budget`,
//! `docs/adr/answer-memo.md` §Query budgets): a query its budget stops
//! answers open, a frame the meter stopped is shared with no later query, a
//! whole query's cut answer is, and a memo hit costs what its answer cost,
//! so where a query is cut never turns on what was asked before it.

use super::registry::{fold_memo_entries, FoldMemoScope};
use super::*;
use crate::model::file_analysis::{FileAnalysis, InferredType};
use crate::util::query_budget::{self as budget, Budgets, Cost, UNBOUNDED};

fn analyze(src: &str) -> FileAnalysis {
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

/// A list built round a loop and returned through a recursive call: a pass
/// to close, rounds to run, and joins at every step.
const RECURSIVE: &str = r#"
package Tree;
sub new { my ($class) = @_; return bless {}, $class }
sub parse {
    my ($self, $toks, $depth) = @_;
    my @left;
    while (my $t = shift @$toks) {
        if ($t eq '(') { push @left, [ 'group', $self->parse($toks, $depth + 1) ] }
        elsif ($t eq ')') { return \@left }
        else { push @left, [ 'word', $t, \@left ] }
    }
    return \@left;
}
1;
"#;

/// `Tree::parse`'s return asked as a whole query, its effect, and what the
/// query spent.
fn ask(fa: &FileAnalysis, budgets: Budgets) -> (ReducedValue, ChaseEffect, Cost) {
    ask_returns(fa, "Tree", "parse", budgets)
}

fn ask_returns(fa: &FileAnalysis, package: &str, sub: &str, budgets: Budgets) -> (ReducedValue, ChaseEffect, Cost) {
    let ctx = fa.bag_context(None);
    let att = WitnessAttachment::returns_of(package.to_string(), sub.to_string());
    let q = ReducerQuery::new(&att, Some(&ctx));
    let (value, _, effect) = budget::with_budgets(budgets, || ReducerRegistry::with_defaults().query_traced(&fa.witnesses, &q));
    // The meter keeps the last query's count until the next one opens.
    (value, effect, budget::used())
}

fn work(n: u64) -> Budgets {
    Budgets { work: n, bytes: UNBOUNDED }
}

fn bytes(n: u64) -> Budgets {
    Budgets { work: UNBOUNDED, bytes: n }
}

fn is_open(v: &ReducedValue) -> bool {
    matches!(v, ReducedValue::Type(InferredType::Unknown) | ReducedValue::Type(InferredType::Open(_)))
}

#[test]
fn a_spent_work_budget_answers_what_was_proven_open() {
    let fa = analyze(RECURSIVE);
    let (whole, effect, cost) = ask(&fa, Budgets::UNBOUNDED);
    assert!(!effect.cut && !effect.truncated, "unbounded, nothing stops the query");
    assert!(matches!(whole, ReducedValue::Type(_)) && !is_open(&whole), "the whole answer is a known list: {whole:?}");
    assert!(cost.work > 8, "the shape spends work in every lane: {cost:?}");

    let (cut, effect, spent) = ask(&fa, work(cost.work / 2));
    assert!(effect.cut, "half the work it needs stops it");
    assert!(!effect.truncated, "its own budget, not a frame's: the answer is the query's");
    assert!(is_open(&cut), "a cut answer is open: {cut:?}");
    assert!(spent.work > cost.work / 2 && spent.work < cost.work, "it stops where the meter runs out: {spent:?} of {cost:?}");
}

#[test]
fn a_spent_byte_budget_answers_open_too() {
    let fa = analyze(RECURSIVE);
    let (_, _, cost) = ask(&fa, Budgets::UNBOUNDED);
    let (cut, effect, _) = ask(&fa, bytes(cost.bytes / 2));
    assert!(effect.cut && is_open(&cut), "{cut:?} {effect:?}");
    let (_, effect, _) = ask(&fa, bytes(cost.bytes));
    assert!(!effect.cut, "exactly what it costs is enough");
}

#[test]
fn both_budgets_unbounded_are_the_layer_off() {
    let fa = analyze(RECURSIVE);
    let (a, _, _) = ask(&fa, Budgets::UNBOUNDED);
    let (b, effect, _) = ask(&fa, budget::configured());
    assert!(!effect.cut, "the defaults stop nothing here");
    assert_eq!(a, b);
}

/// A frame its query's budget stopped holds that query's path: a later
/// question of the same key computes it whole, as it would cold.
#[test]
fn a_frame_the_meter_stopped_is_shared_with_no_later_query() {
    let fa = analyze(RECURSIVE);
    let (whole, _, cost) = ask(&fa, Budgets::UNBOUNDED);
    let _scope = FoldMemoScope::enter();
    let (cut, effect, _) = ask(&fa, work(cost.work / 2));
    assert!(effect.cut && is_open(&cut));
    // Every frame under the cut is the cut query's: the next query, with
    // room to finish, answers whole, and pays for the whole walk.
    let (again, effect, spent) = ask(&fa, Budgets::UNBOUNDED);
    assert!(!effect.cut);
    assert_eq!(again, whole);
    assert_eq!(spent, cost, "nothing a stopped frame reached served the second query");
}

/// A whole query's answer cut by its own budget is a function of the
/// question and the budget: it is remembered, and the same question under
/// the same budget is answered from it, charged as it was.
#[test]
fn a_whole_query_cut_by_its_budget_is_remembered_under_it() {
    let fa = analyze(RECURSIVE);
    let (_, _, cost) = ask(&fa, Budgets::UNBOUNDED);
    let tight = work(cost.work / 2);
    let (cold, cold_effect, cold_spent) = ask(&fa, tight);
    let att = WitnessAttachment::returns_of("Tree".to_string(), "parse".to_string());
    let _scope = FoldMemoScope::enter();
    let (first, _, _) = ask(&fa, tight);
    assert_eq!(first, cold);
    assert_eq!(fold_memo_entries(&att), 1, "the cut answer is filed");
    let (warm, warm_effect, warm_spent) = ask(&fa, tight);
    assert_eq!(warm, cold, "served from the memo, the same answer");
    assert_eq!(warm_effect.cut, cold_effect.cut);
    assert!(warm_spent.work >= cold_spent.work, "a hit charges what the answer cost: {warm_spent:?} vs {cold_spent:?}");
}

/// On a file whose first walk answers each question once, a query filled
/// into the memo by another costs and stops exactly as it does cold. Where
/// that walk repeats a question in a cycle the charge is an overcharge and
/// this does not hold (`docs/adr/answer-memo.md` §Query budgets).
#[test]
fn a_memo_hit_charges_the_cold_walk_where_no_question_repeats() {
    let fa = analyze(RECURSIVE);
    let (_, _, cost) = ask(&fa, Budgets::UNBOUNDED);
    for budget in [work(cost.work / 3), work(cost.work * 2 / 3), bytes(cost.bytes / 2), Budgets::UNBOUNDED] {
        let cold = ask(&fa, budget);
        let _scope = FoldMemoScope::enter();
        // Fill the memo with every answer the whole walk makes.
        let _ = ask(&fa, Budgets::UNBOUNDED);
        let warm = ask(&fa, budget);
        assert_eq!(cold.0, warm.0, "same answer cold and warm under {budget:?}");
        assert_eq!(cold.1.cut, warm.1.cut, "cut cold and warm alike under {budget:?}");
        if !cold.1.cut {
            assert_eq!(cold.2, warm.2, "an uncut query spends the same cold and warm under {budget:?}");
        }
    }
}

#[test]
fn the_same_query_costs_the_same_every_time() {
    let fa = analyze(RECURSIVE);
    let runs: Vec<_> = (0..3).map(|_| ask(&fa, Budgets::UNBOUNDED)).collect();
    assert!(runs.windows(2).all(|w| w[0].0 == w[1].0 && w[0].2 == w[1].2), "{:?}", runs.iter().map(|r| r.2).collect::<Vec<_>>());
    let (_, _, cost) = &runs[0];
    let cut: Vec<_> = (0..3).map(|_| ask(&fa, work(cost.work / 2))).collect();
    assert!(cut.windows(2).all(|w| w[0].0 == w[1].0 && w[0].2 == w[1].2));
    // And on another thread, with nothing of this one's.
    let src = RECURSIVE.to_string();
    let there = std::thread::spawn(move || {
        let fa = analyze(&src);
        let (v, _, c) = ask(&fa, Budgets::UNBOUNDED);
        (v, c)
    })
    .join()
    .unwrap();
    assert_eq!((runs[0].0.clone(), runs[0].2), there);
}

/// Answers that share a question: `top` needs `left` and `right`, and both
/// need `base`.
const DIAMOND: &str = r#"
package D;
sub new { my ($class) = @_; return bless {}, $class }
sub base { my ($self) = @_; my %h = (a => [1, 2], b => { c => 'x' }); return \%h }
sub left { my ($self) = @_; my $b = $self->base; return [ $b, $b->{a} ] }
sub right { my ($self) = @_; my $b = $self->base; return { b => $b, n => $b->{b} } }
sub top { my ($self) = @_; return [ $self->left, $self->right, $self->base ] }
1;
"#;

/// A hit charges each question its answer needed once per query, however
/// the answers it is handed overlap: a query asked over a memo another
/// query filled costs what it costs cold.
#[test]
fn overlapping_answers_are_charged_once() {
    let fa = analyze(DIAMOND);
    let (cold_value, _, cold) = ask_returns(&fa, "D", "top", Budgets::UNBOUNDED);
    let _scope = FoldMemoScope::enter();
    for sub in ["base", "left", "right"] {
        let _ = ask_returns(&fa, "D", sub, Budgets::UNBOUNDED);
    }
    let (warm_value, _, warm) = ask_returns(&fa, "D", "top", Budgets::UNBOUNDED);
    assert_eq!(cold_value, warm_value);
    assert_eq!(warm, cold, "the warm query is charged its cold walk, `base` once");
}
