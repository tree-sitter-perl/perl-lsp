//! Per-query work and byte budgets (`util::query_budget`,
//! `docs/adr/answer-memo.md` §Query budgets): a query its budget stops
//! answers open, a frame the meter stopped is shared with no later query, a
//! whole query's cut answer is, and a memo hit costs what its answer cost,
//! so where a query is cut never turns on what was asked before it.

use super::registry::{fold_memo_entries, query_rec_bodies, FoldMemoScope};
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
    let (value, effect) = budget::with_budgets(budgets, || ReducerRegistry::with_defaults().query_traced(&fa.witnesses, &q));
    // The meter keeps the last query's count until the next one opens.
    (value, effect, budget::used())
}

fn work(n: u64) -> Budgets {
    Budgets { work: n, bytes: UNBOUNDED }
}

fn bytes(n: u64) -> Budgets {
    Budgets { work: UNBOUNDED, bytes: n }
}

/// What `RECURSIVE`'s `parse` returns: a list of `['group', <parse again>]`
/// and `['word', $t, <the list itself>]`, open for what `$t` may hold.
const PARSE_RETURNS: &str = "μT1. Sequence<Sequence<String, String|…, T1>|Sequence<String, T1>|……>";

/// What is proven of it when the budget stops the loop's pushes from being
/// read: `my @left` came back as a list, and may be more.
const PARSE_CUT: &str = "ArrayRef|…";

/// Under what `RECURSIVE`'s `parse` costs, about 3,300.
const TIGHT: u64 = 1_500;

/// What a person is shown of a returned type.
fn shown(v: &ReducedValue) -> String {
    match v {
        ReducedValue::Type(t) => crate::model::file_analysis::format_type_shape(t),
        v => format!("{v:?}"),
    }
}

/// `Tree::parse`'s whole answer: a list of what each round pushes, a
/// `group` holding the parser's own answer or a `word` holding the list.
const PARSED: &str = "μT1. Sequence<Sequence<String, String|…, T1>|Sequence<String, T1>|……>";

/// The same, stopped at its last charge: the list it was building, open.
const PARSED_BUT_THE_LAST: &str = "Sequence<μT1. Sequence<String, String|…, μT2. Sequence<T1…>>|Sequence<String, T2>|……>|…";

/// What `Tree::parse` costs, asked whole.
const PARSE_COST: Cost = Cost { work: 3617, bytes: 80989 };

fn is_open(v: &ReducedValue) -> bool {
    matches!(v, ReducedValue::Type(InferredType::Unknown) | ReducedValue::Type(InferredType::Open(_)))
}

#[test]
fn a_spent_work_budget_answers_what_was_proven_open() {
    let fa = analyze(RECURSIVE);
    let (cut, effect, spent) = ask(&fa, work(TIGHT));
    assert!(effect.cut, "the budget stops it");
    assert!(!effect.truncated, "its own budget, not a frame's: the answer is the query's");
    assert_eq!(shown(&cut), PARSE_CUT);
    // Past its budget by the lanes the frames cut inside it were asked again
    // on, which it is charged: every cut frame is, beneath an open
    // recurrence or not.
    assert_eq!(spent.work, 1_620, "{TIGHT} and what the lanes walked");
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

/// A question that closes on a frame already open reads none of what that
/// frame reads, so it is charged none of it. Each of the 60 calls below comes
/// back to `f`: charged, they would add one each.
#[test]
fn a_question_that_closes_on_an_open_frame_is_charged_nothing() {
    let calls: String = (0..60).map(|i| format!("    return f({i}) if $n == {i};\n")).collect();
    let fa = analyze(&format!("package Rec;\nsub f {{\n    my ($n) = @_;\n{calls}    return 1;\n}}\n1;\n"));
    let (_, effect, cost) = ask_returns(&fa, "Rec", "f", Budgets::UNBOUNDED);
    assert!(!effect.cut, "nothing stops it");
    assert_eq!(cost.work, 618);
}

#[test]
fn the_configured_budgets_stop_nothing_here() {
    let fa = analyze(RECURSIVE);
    let (value, effect, spent) = ask(&fa, budget::configured());
    assert!(!effect.cut, "the defaults stop nothing here");
    assert_eq!((shown(&value).as_str(), spent), (PARSED, PARSE_COST));
}

/// A byte budget short of the query's cost stops it open, at its first
/// charge and at its last. That a solver store stops where the bytes run
/// out is `fixtures_tests::a_spent_query_stops_the_store`.
#[test]
fn a_byte_budget_stops_a_query_open_at_its_first_charge_and_its_last() {
    let fa = analyze(RECURSIVE);
    for (allowed, answer) in [(1, "ArrayRef|…"), (PARSE_COST.bytes - 1, PARSED_BUT_THE_LAST)] {
        let (cut, effect, _) = ask(&fa, bytes(allowed));
        assert!(effect.cut, "{allowed} bytes of {}", PARSE_COST.bytes);
        assert_eq!(shown(&cut), answer, "{allowed} bytes");
    }
}

/// An answer the budget cut is no answer to a query with room to finish: it
/// walks the question itself and answers whole.
#[test]
fn a_frame_the_meter_stopped_is_shared_with_no_later_query() {
    let fa = analyze(RECURSIVE);
    let _scope = FoldMemoScope::enter();
    let (cut, effect, _) = ask(&fa, work(TIGHT));
    assert!(effect.cut);
    assert_eq!(shown(&cut), PARSE_CUT);
    let (whole, effect, _) = ask(&fa, Budgets::UNBOUNDED);
    assert!(!effect.cut);
    assert_eq!(shown(&whole), PARSE_RETURNS);
}

/// A whole query's answer cut by its own budget is a function of the
/// question and the budget: it is remembered, and the same question under
/// the same budget is answered from it, charged as it was.
#[test]
fn a_whole_query_cut_by_its_budget_is_remembered_under_it() {
    let fa = analyze(RECURSIVE);
    let att = WitnessAttachment::returns_of("Tree".to_string(), "parse".to_string());
    let _scope = FoldMemoScope::enter();
    let _ = ask(&fa, work(TIGHT));
    assert_eq!(fold_memo_entries(&att), 2, "parse as asked, and as its own body calls it");
    let walked = query_rec_bodies();
    let (warm, effect, spent) = ask(&fa, work(TIGHT));
    assert_eq!(query_rec_bodies() - walked, 0, "read from the memo, nothing walked");
    assert_eq!(shown(&warm), PARSE_CUT);
    assert!(effect.cut, "still a cut answer");
    assert!(spent.work > TIGHT, "a hit charges what the answer cost: {spent:?}");
}

/// On a file whose first walk answers each question once, a query filled
/// into the memo by another is charged its cold walk, and so stops where a
/// cold walk would. Where that walk repeats a question in a cycle the charge
/// is an overcharge and this does not hold (`docs/adr/answer-memo.md`
/// §Query budgets).
#[test]
fn a_memo_hit_charges_the_cold_walk_where_no_question_repeats() {
    let fa = analyze(RECURSIVE);
    for (budget, cut, answer) in [
        (work(PARSE_COST.work - 1), true, PARSED_BUT_THE_LAST),
        (bytes(PARSE_COST.bytes - 1), true, PARSED_BUT_THE_LAST),
        (Budgets::UNBOUNDED, false, PARSED),
    ] {
        let _scope = FoldMemoScope::enter();
        // Fill the memo with every answer the whole walk makes.
        let _ = ask(&fa, Budgets::UNBOUNDED);
        let (value, effect, spent) = ask(&fa, budget);
        assert_eq!((effect.cut, shown(&value).as_str()), (cut, answer), "{budget:?}");
        if !cut {
            assert_eq!(spent, PARSE_COST, "served whole, charged the cold walk");
        }
    }
}

/// A query's cost is a function of the question: asked again, and on
/// another thread with nothing of this one's, it spends what it spent.
#[test]
fn the_same_query_costs_the_same_every_time() {
    let fa = analyze(RECURSIVE);
    for _ in 0..2 {
        let (value, _, spent) = ask(&fa, Budgets::UNBOUNDED);
        assert_eq!((shown(&value).as_str(), spent), (PARSED, PARSE_COST));
        let (value, _, spent) = ask(&fa, work(PARSE_COST.work / 2));
        assert_eq!((shown(&value).as_str(), spent), ("ArrayRef|…", Cost { work: 1859, bytes: 49432 }));
    }
    let there = std::thread::spawn(|| ask(&analyze(RECURSIVE), Budgets::UNBOUNDED).2).join().unwrap();
    assert_eq!(there, PARSE_COST);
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
    let _scope = FoldMemoScope::enter();
    for sub in ["base", "left", "right"] {
        let _ = ask_returns(&fa, "D", sub, Budgets::UNBOUNDED);
    }
    let (_, _, warm) = ask_returns(&fa, "D", "top", Budgets::UNBOUNDED);
    assert_eq!(warm, Cost { work: 151, bytes: 36480 }, "the warm query is charged its cold walk, `base` once");
}

/// A recursive parser whose lists nest the parser's own answer, opened by
/// entries that may give a list (`@{ $right[0][1] }`): its joins meet the
/// same pair of nested lists once per path through them, and joined once
/// per path they spent over ten million units and were cut. Reduced from
/// SQL::Abstract::Tree.
const NESTED_LISTS: &str = r#"
package T; use strict; use warnings;
use constant { PARSE_TOP_LEVEL => 0, PARSE_IN_EXPR => 1, PARSE_IN_PARENS => 2, PARSE_IN_FUNC => 3, PARSE_RHS => 4, PARSE_LIST_ELT => 5 };
my ($and_or_re, $unary_op_re, $expr_start_re, $rno_re, $expr_term_re, $rhs_term_re, $func_start_re, $binary_op_re, $all_known_re, $all_std_keywords_re, $compressable_node_re, $placeholder_re, $unrollable_ops_re);
sub _recurse_parse {
  my ($self, $tokens, $state) = @_;
  my @left;
  while (1) {
    if (! @$tokens
    ) {
      return @left;
    }
    my $token = shift @$tokens;
    if ($token eq '(' ) {
      my $op = uc $token;
      my @right = $self->_recurse_parse($tokens, PARSE_IN_EXPR);
      for my $side (\@left, \@right) {
        @$side = [ -MISC => [
        ] ] if @$side > 1;
      }
      @left = [ $op => [ @left, (@right and $op eq $right[0][0])
        ? @{ $right[0][1] }
        : @right
      ] ];
    }
    elsif ($token eq ',') {
      my @right = $self->_recurse_parse($tokens, PARSE_LIST_ELT);
      @right = [] unless @right;
      @right = [ -MISC => [ @right ] ] if @right > 1;
      if (!@left) {
      }
      else {
        @left = [ -MISC => [
          map { $_->[0] eq '-MISC' ? @{$_->[1]} : $_ } @left
        ] ] if @left > 1;
        @left = [ -LIST => [ @left, @right ] ];
      }
    }
    elsif ($token =~ $binary_op_re) {
      my $op = uc $token;
      my @right = $self->_recurse_parse($tokens, PARSE_RHS);
      push @left, [$op => [ (@left ? pop @left : ''), @right ]];
    }
    elsif ($token =~ $unary_op_re) {
      my @lits = [ -LITERAL => [$token] ];
      unshift @lits, pop @left if @left == 1;
      @lits = [ -MISC => [ @lits ] ] if @lits > 1;
      push @left, @lits;
    }
    if (@left > 1) {
      my $i = 0;
      while ($#left > $i) {
        if ($left[$i][0] =~ $compressable_node_re and $left[$i+1][0] =~ $compressable_node_re) {
          splice @left, $i, 2, [ -MISC => [
            map { $_->[0] eq '-MISC' ? @{$_->[1]} : $_ } (@left[$i, $i+1])
          ]];
        }
      }
    }
    return @left if $state == PARSE_RHS;
  }
}
1;
"#;

#[test]
fn a_join_merges_a_pair_of_nested_lists_once() {
    let fa = analyze(NESTED_LISTS);
    let (value, effect, cost) = ask_returns(&fa, "T", "_recurse_parse", work(1_200_000));
    assert!(!effect.cut, "answered inside the budget: {cost:?}");
    assert!(matches!(value, ReducedValue::Type(_)), "{value:?}");
}

/// `Tree::parse` reached from another sub after some work of its own.
const WRAPPED: &str = r#"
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
sub outer {
    my ($self, $toks) = @_;
    my %seen = (a => 1, b => [1, 2], c => { d => 'e' });
    my @keys = sort keys %seen;
    return [ \@keys, $self->parse(['(', 'a'], 0) ];
}
sub again {
    my ($self, $toks) = @_;
    return [ $self->parse(['(', 'a'], 0) ];
}
1;
"#;

/// A frame the budget cut inside a query that reached it with less than a
/// full lane left is asked again on a lane of its own and filed under the
/// budget, so the next query reaching it reads it instead of walking it to
/// the budget again (49_SSCam.pm: one `%owndata` join, walked to the budget
/// by every read of it).
#[test]
fn a_frame_cut_inside_a_query_is_filed_on_its_own_lane() {
    let fa = analyze(WRAPPED);
    let parse = WitnessAttachment::returns_of("Tree".to_string(), "parse".to_string());
    let _scope = FoldMemoScope::enter();
    let (_, effect, _) = ask_returns(&fa, "Tree", "again", work(TIGHT));
    assert!(effect.cut, "again is cut inside parse");
    assert_eq!(fold_memo_entries(&parse), 1, "parse's return, cut inside again, is filed");

    let walked = query_rec_bodies();
    let (_, effect, _) = ask_returns(&fa, "Tree", "outer", work(TIGHT));
    assert!(effect.cut, "outer reads parse's cut answer");
    // `outer` alone is 34 questions; walking `parse` too makes it 111.
    let asked = query_rec_bodies() - walked;
    assert!(asked < 50, "outer walked parse again: {asked} questions");
}

/// A lane asked beneath an open recursion walks it afresh, and is cut where
/// the walk in place closes the cycle: filed, it stopped every later walk of
/// `parse` at whichever question ran out first. The budgets are the ones that
/// met it in the nightly sweep.
#[test]
fn a_cut_answer_inside_a_recursion_does_not_turn_on_what_was_asked_first() {
    let fa = analyze(WRAPPED);
    answers_after(&fa, "Tree", "outer", "again", &[2234, 2248, 2269], "Sequence<Sequence<String, String, String>, (Sequence<>|…)…>|…");
}

/// Subs that call each other, one through a list it grows in a loop.
const MUTUAL: &str = r#"
package M;
sub ping {
    my ($self, $n) = @_;
    my @out;
    for my $i (1 .. $n) { push @out, { at => $i, back => $self->pong($n - 1) } }
    return \@out;
}
sub pong {
    my ($self, $n) = @_;
    return $n ? [ 'pong', $self->ping($n - 1), $self->rest ] : undef;
}
sub rest {
    my ($self) = @_;
    my %h = (kids => [], up => $self->pong(0));
    push @{ $h{kids} }, $self->rest;
    return \%h;
}
1;
"#;

/// A fold of a variable's writes that the budget cut short is not a settled
/// one: a later query folds the writes itself.
#[test]
fn a_write_fold_cut_short_is_folded_again_by_a_later_query() {
    let fa = analyze(MUTUAL);
    for budget in [1302, 1405] {
        assert_eq!(cut_after(&fa, "M", "pong", "ping", budget), "Sequence<{ at: Numeric, back }…>|…", "work {budget}");
    }
}

/// Subs that each call four others, so a cut question is in a cycle with
/// every other: a lane that met one still being answered is thrown away, and
/// starts no lane beneath it. Each would walk to the budget again, for
/// nothing.
#[test]
fn a_lane_to_be_thrown_away_starts_no_other() {
    let n = 6;
    let calls = |i: usize| -> String {
        [2, 5, 7, 11].iter().enumerate().map(|(a, k)| format!("return {{ k{a} => f{}($x) }} if $x == {a};", (i * k + a) % n)).collect()
    };
    let subs: String = (0..n).map(|i| format!("sub f{i} {{ my $x = shift; {} return $x }}\n", calls(i))).collect();
    let fa = analyze(&format!("package Web;\n{subs}1;\n"));
    let whole = ask_returns(&fa, "Web", "f1", Budgets::UNBOUNDED).2.work;
    let _scope = FoldMemoScope::enter();
    let before = budget::cuts();
    let (_, effect, _) = ask_returns(&fa, "Web", "f1", work(whole / 8));
    assert!(effect.cut, "f1 is cut in the cycle");
    let cuts = budget::cuts() - before;
    assert_eq!(cuts, 9, "walks run to the budget");
}

/// A sub whose answer leaves right sides to force once it is answered, and
/// a recursive caller of it.
const FORCED_AFTER: &str = r#"
package R;
sub new { my ($class) = @_; return bless {}, $class }
sub heavy {
    my ($self) = @_;
    my %h = (a => 1, b => [1, 2]);
    $h{c} = { d => $h{b}, e => 'x' };
    $h{f} = [ $h{c}, $h{b} ];
    $h{g} = { i => $h{f}, j => $h{c} };
    return \%h;
}
sub walk {
    my ($self, $n) = @_;
    return { self => $self->walk($n), deep => $self->heavy };
}
1;
"#;

/// What `target` is shown to answer when `first` was asked before it in one
/// memo scope, each under `budget`, which cuts both.
fn cut_after(fa: &FileAnalysis, package: &str, first: &str, target: &str, budget: u64) -> String {
    let _scope = FoldMemoScope::enter();
    assert!(ask_returns(fa, package, first, work(budget)).1.cut, "{first} is cut at {budget}");
    let (answer, effect, _) = ask_returns(fa, package, target, work(budget));
    assert!(effect.cut, "{target} is cut at {budget}");
    let ReducedValue::Type(answer) = answer else { panic!("{target} answers a type") };
    crate::model::file_analysis::format_inferred_type(&answer)
}

/// `target`'s answer under each of `budgets`, cut, asked alone and asked
/// after `first` in one memo scope, is `answer`.
fn answers_after(fa: &FileAnalysis, package: &str, target: &str, first: &str, budgets: &[u64], answer: &str) {
    for &w in budgets {
        let alone = {
            let _scope = FoldMemoScope::enter();
            ask_returns(fa, package, target, work(w))
        };
        let _scope = FoldMemoScope::enter();
        let _ = ask_returns(fa, package, first, work(w));
        let after = ask_returns(fa, package, target, work(w));
        for (how, (value, effect, _)) in [("alone", alone), ("after", after)] {
            assert!(effect.cut, "{target} {how} {first} at {w}");
            assert_eq!(shown(&value), answer, "{target} {how} {first} at {w}");
        }
    }
}

/// Those of `budgets` under which `target`'s answer, asked after `first` in
/// one memo scope, differs from its answer asked alone.
fn turns_on_order(fa: &FileAnalysis, package: &str, target: &str, first: &str, budgets: impl IntoIterator<Item = u64>) -> Vec<u64> {
    let differs = |&w: &u64| {
        let alone = {
            let _scope = FoldMemoScope::enter();
            ask_returns(fa, package, target, work(w))
        };
        let _scope = FoldMemoScope::enter();
        let _ = ask_returns(fa, package, first, work(w));
        let after = ask_returns(fa, package, target, work(w));
        (alone.0, alone.1.cut) != (after.0, after.1.cut)
    };
    budgets.into_iter().filter(differs).collect()
}

/// A right side forced after the query is answered has only what the query
/// left of its budget. `walk` and then `heavy` run out there, and what they
/// had of `$h{g}{i}` by then was filed as the whole of it: `heavy`, asked next
/// with budget to spare, said a list of two values it knew nothing of. It is
/// `[ $h{c}, $h{b} ]`, a hash and a list.
#[test]
fn a_side_question_cut_in_the_leftover_is_not_filed_as_whole() {
    let fa = analyze(FORCED_AFTER);
    let _scope = FoldMemoScope::enter();
    for sub in ["walk", "heavy"] {
        assert!(ask_returns(&fa, "R", sub, work(293)).1.cut, "`{sub}` runs out");
    }
    let (heavy, effect, _) = ask_returns(&fa, "R", "heavy", Budgets::UNBOUNDED);
    assert!(!effect.cut);
    let ReducedValue::Type(heavy) = heavy else { panic!("{heavy:?}") };
    let under = |t: &InferredType, key: &str| t.without_hope().key_value(key).flatten().unwrap_or_else(|| panic!("no `{key}` in {t:?}"));
    let i = under(&under(&heavy, "g"), "i");
    let at = |k| match i.without_hope().element(k, &crate::model::file_analysis::Unordered) {
        Some(InferredType::Open(t)) => *t,
        t => t.unwrap_or(InferredType::Unknown),
    };
    assert!(at(0).is_hash_shaped() && at(1).is_array_shaped(), "{i:?}");
}

/// Every sub of `src` asked after every other, under a budget at every
/// 47th unit of work up to the dearer one's whole cost.
fn sweep_order(src: &str, package: &str, subs: &[&str]) {
    let fa = analyze(src);
    let whole = |s: &str| ask_returns(&fa, package, s, Budgets::UNBOUNDED).2.work;
    for target in subs {
        for first in subs.iter().filter(|f| *f != target) {
            let bad = turns_on_order(&fa, package, target, first, (1..whole(target).max(whole(first)) + 2).step_by(47));
            assert_eq!(bad, Vec::<u64>::new(), "{target} after {first}");
        }
    }
}

/// Whether a cut frame is asked again on a lane of its own may not turn on the
/// walk that reached it. Subs that call each other are left out:
/// `TODO(cut-answer-order)`.
#[test]
fn fuzz_a_cut_answer_does_not_turn_on_what_was_asked_first() {
    sweep_order(FORCED_AFTER, "R", &["heavy", "walk"]);
}

#[test]
fn fuzz_a_cut_answer_inside_a_recursion_does_not_turn_on_what_was_asked_first() {
    sweep_order(WRAPPED, "Tree", &["parse", "outer", "again"]);
}

/// In a cycle of subs a query is charged each answer it is handed as a cycle
/// solved on its own (`TODO(cycle-charge)`, `docs/adr/answer-memo.md`), so it
/// can be cut sooner after another than alone. What a budget may never do is
/// have it answer uncut anything but what the same questions, in the same
/// order, answer with none.
#[test]
fn fuzz_an_uncut_answer_is_what_no_budget_answers() {
    let fa = analyze(MUTUAL);
    let subs = ["ping", "pong", "rest"];
    let after = |first: &str, target: &str, budgets: Budgets| {
        let _scope = FoldMemoScope::enter();
        let _ = ask_returns(&fa, "M", first, budgets);
        ask_returns(&fa, "M", target, budgets)
    };
    for target in subs {
        for first in subs.iter().filter(|f| **f != target) {
            let unbounded = after(first, target, Budgets::UNBOUNDED);
            for w in (1..unbounded.2.work + 100).step_by(47) {
                let bounded = after(first, target, work(w));
                assert!(bounded.1.cut || bounded.0 == unbounded.0, "{target} after {first} at {w}: {:?}", bounded.0);
            }
        }
    }
}

/// A list built into itself by one of `arms` operators (Reply's and
/// SQL::Abstract::Tree's parsers).
fn fold(arms: usize) -> FileAnalysis {
    let mut src = String::from("package Tree;\nsub parse {\n  my ($self, $tokens) = @_;\n  my @left;\n  while (@$tokens) {\n    my $token = shift @$tokens;\n");
    for i in 0..arms {
        let word = if i == 0 { "if" } else { "elsif" };
        src.push_str(&format!("    {word} ($token eq 'AND{i}') {{\n      my @right = $self->parse($tokens);\n      @left = [ $token => [ @left, @right ] ];\n    }}\n"));
    }
    src.push_str("    else { push @left, [ -LITERAL => [ $token ] ] }\n  }\n  return @left;\n}\n1;\n");
    analyze(&src)
}

/// Cost: what one arm more adds to the question is the same whatever the arms
/// before it.
#[test]
fn an_arm_of_a_fold_costs_the_same_past_any_number_of_arms() {
    let cost = |arms: usize| {
        let (value, effect, cost) = ask(&fold(arms), Budgets::UNBOUNDED);
        assert!(!effect.cut && matches!(value, ReducedValue::Type(_)) && !is_open(&value), "{value:?}");
        cost.work
    };
    let (few, some, many) = (cost(16), cost(32), cost(64));
    assert_eq!(some - few, 16 * 518);
    assert_eq!(many - some, 32 * 518);
}

/// A loop's head is one question, whichever line of the loop reads the place.
/// Cost: the same few answers filed for a head, past any number of lines that
/// read `@left` inside the loop.
#[test]
fn a_loop_head_read_from_every_arm_is_answered_once() {
    let filed = |arms: usize| {
        let fa = fold(arms);
        let _pass = fa.query_pass(None);
        for arm in 0..arms {
            let at = tree_sitter::Point { row: 8 + 4 * arm, column: 27 };
            assert!(fa.inferred_type_via_bag_ctx("@left", ReadPoint::position(at), None).is_some(), "arm {arm}");
        }
        let heads: std::collections::HashSet<&WitnessAttachment> = fa
            .witnesses
            .all()
            .iter()
            .map(|w| &w.attachment)
            .filter(|a| matches!(a, WitnessAttachment::Join { role: JoinRole::Head, .. }))
            .collect();
        heads.into_iter().map(fold_memo_entries).max()
    };
    assert_eq!(filed(3), Some(4));
    assert_eq!(filed(24), Some(4));
}
