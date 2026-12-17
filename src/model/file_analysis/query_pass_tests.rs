//! A pass over one analysis answers each link of a flow chain once
//! (`FileAnalysis::query_pass`): every call on a long `$x = $x->add()` chain
//! gets its receiver, and the pass's work grows with the chain, not with its
//! square.

use super::*;
use crate::index::module_index::ModuleIndex;

/// Under `PERL_LSP_FOLD_MEMO_EQUIV` the build runs with its memos off: the
/// net compares a build against its memo-off twin, and past the depth cap
/// that twin is the truncated stamp under test, so the two cannot agree on
/// this input. The re-stamp is what the tests assert, with the memos on.
fn perl_chain(links: usize) -> FileAnalysis {
    let mut src = String::from(
        "package A; sub new { bless {}, shift } sub add { my $s = shift; return $s }\n\
         package main; sub f { my $x = A->new;\n",
    );
    for _ in 0..links {
        src.push_str("$x = $x->add;\n");
    }
    src.push_str("}\n1;\n");
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(&src, None).unwrap();
    let build = || crate::build::builder::build(&tree, src.as_bytes());
    if crate::model::witnesses::fold_memo_equiv_enabled() {
        crate::model::witnesses::without_fold_memo(build)
    } else {
        build()
    }
}

/// The class each `add` call dispatches on, as a reader under `idx` sees it.
fn add_receivers(fa: &FileAnalysis, idx: &ModuleIndex) -> Vec<Vec<String>> {
    fa.refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "add")
        .map(|r| fa.receiver_classes(r, Some(idx), ReceiverPolicy::Navigate).into_iter().collect())
        .collect()
}

/// The enrichment re-stamp runs under an index, which the build's fold memo
/// never admits, so before the pass memo each call re-walked the chain from
/// scratch and every call past the registry's depth cap lost its receiver.
#[test]
fn every_call_on_a_long_chain_keeps_its_receiver_under_an_index() {
    let mut fa = perl_chain(300);
    let idx = ModuleIndex::new_for_test();
    fa.stamp_method_call_targets(Some(&idx));
    let receivers = add_receivers(&fa, &idx);
    assert_eq!(receivers.len(), 300);
    let lost: Vec<usize> =
        receivers.iter().enumerate().filter(|(_, c)| c.as_slice() != ["A"]).map(|(i, _)| i).collect();
    assert!(lost.is_empty(), "{} of 300 calls lost their receiver; first {:?}", lost.len(), lost.first());
}

/// Deterministic cost pin: the attachments the re-stamp reduces. A chain
/// twice as long costs about twice as much; re-walking the prefix per call
/// would be four times.
#[test]
fn a_restamp_reduces_each_link_once() {
    // The equivalence net re-runs every pass with no memo; a cost pin counts both.
    if crate::model::witnesses::fold_memo_equiv_enabled() {
        return;
    }
    let idx = ModuleIndex::new_for_test();
    let cost = |links| {
        let mut fa = perl_chain(links);
        let before = crate::model::witnesses::query_rec_bodies();
        fa.stamp_method_call_targets(Some(&idx));
        crate::model::witnesses::query_rec_bodies() - before
    };
    let (short, long) = (cost(60), cost(120));
    assert!(long < short * 3, "60 links reduced {short} attachments, 120 reduced {long}: superlinear");
}

/// `x = x.add()` with the write landing at its target: each read of `x`
/// reaches its own statement's write, so every chase cuts a cycle at the
/// read it started from. That cut is part of the read's own answer, and
/// sharing the answer keeps reading every receiver linear in the chain rather
/// than cubic.
#[cfg(feature = "cpp")]
#[test]
fn a_cpp_reassignment_chain_types_every_call_at_linear_cost() {
    // The equivalence net re-runs every pass with no memo; a cost pin counts both.
    if crate::model::witnesses::fold_memo_equiv_enabled() {
        return;
    }
    // Built and every receiver read, with the attachments that cost.
    let build = |src: &str| {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&tree_sitter_cpp::LANGUAGE.into()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let before = crate::model::witnesses::query_rec_bodies();
        let skel = crate::build::query_extract::extract(&tree, src.as_bytes(), &crate::build::packs::cpp_pack());
        let fa = skel.unwrap().into_file_analysis();
        fa.resolve_every_receiver(None);
        (fa, crate::model::witnesses::query_rec_bodies() - before)
    };
    let receivers = |fa: &FileAnalysis| -> Vec<Vec<String>> {
        fa.refs()
            .iter()
            .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "add")
            .map(|r| fa.receiver_classes(r, None, ReceiverPolicy::Navigate).into_iter().collect())
            .collect()
    };
    let chain = |links| {
        let mut src = String::from("struct A { A add(); };\nvoid f() {\n  A x;\n");
        for _ in 0..links {
            src.push_str("  x = x.add();\n");
        }
        src + "}\n"
    };
    let src = chain(60);
    let (fa, short) = build(&src);
    // The memos change cost, never an answer.
    let (control, _) = crate::model::witnesses::without_fold_memo(|| build(&src));
    assert_eq!(receivers(&fa), receivers(&control));
    let got = receivers(&fa);
    assert_eq!(got.len(), 60);
    assert!(got.iter().all(|c| c.as_slice() == ["A"]), "{got:?}");
    let (_, long) = build(&chain(120));
    assert!(long < short * 3, "60 links reduced {short} attachments, 120 reduced {long}: superlinear");
}

/// `x = x.add()` writes x at the assignment's end, after its right side has
/// read the x before it, so each call's receiver is the previous link's
/// value, one hop back. A chain far past the registry's depth cap still
/// types every call, and reading every receiver reduces each link a bounded
/// number of times.
#[cfg(feature = "cpp")]
#[test]
fn a_cpp_chain_past_the_depth_cap_types_every_call_at_linear_cost() {
    // The equivalence net re-runs every pass with no memo; a cost pin counts both.
    if crate::model::witnesses::fold_memo_equiv_enabled() {
        return;
    }
    let chain = |links| {
        let mut src = String::from("struct A { A add(); };\nvoid f() {\n  A x;\n");
        for _ in 0..links {
            src.push_str("  x = x.add();\n");
        }
        src + "}\n"
    };
    // Built and every receiver read, with the attachments that cost.
    let build = |links| {
        let src = chain(links);
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&tree_sitter_cpp::LANGUAGE.into()).unwrap();
        let tree = parser.parse(&src, None).unwrap();
        let before = crate::model::witnesses::query_rec_bodies();
        let skel = crate::build::query_extract::extract(&tree, src.as_bytes(), &crate::build::packs::cpp_pack());
        let fa = skel.unwrap().into_file_analysis();
        fa.resolve_every_receiver(None);
        (fa, crate::model::witnesses::query_rec_bodies() - before)
    };
    let links = 600;
    let (fa, _) = build(links);
    let receivers: Vec<Vec<String>> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "add")
        .map(|r| fa.receiver_classes(r, None, ReceiverPolicy::Navigate).into_iter().collect())
        .collect();
    assert_eq!(receivers.len(), links);
    let lost: Vec<usize> =
        receivers.iter().enumerate().filter(|(_, c)| c.as_slice() != ["A"]).map(|(i, _)| i).collect();
    assert!(lost.is_empty(), "{} of {links} calls lost their receiver; first {:?}", lost.len(), lost.first());
    let (short, long) = (build(150).1, build(300).1);
    assert!(long < short * 3, "150 links reduced {short} attachments, 300 reduced {long}: superlinear");
}

/// `--equiv-dump` asks every attachment under one pass, as production
/// sweeps do; sharing answers across those queries must change none of them.
#[test]
fn equivalence_dump_answers_match_the_memo_less_control() {
    let src = "package A; sub new { bless {}, shift } sub add { my $s = shift; return $s }\n\
               package main; sub f { my ($f) = @_; my %d; my $x = A->new;\n\
               if ($f) { $d{a} = 1 } if ($f) { $d{b} = 'x' } if ($f) { $d{c} = [1] }\n\
               for my $i (1..3) { $x = $x->add; push @{ $d{l} }, $i }\n\
               return (\\%d, $x) }\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let shared = fa.equivalence_dump();
    let control = crate::model::witnesses::without_fold_memo(|| fa.equivalence_dump());
    assert_eq!(shared, control);
}

/// A `foreach` list runs once, before the loop's first test, though it is
/// written after the loop's variable. Read as inside the loop, `%$data`
/// closed a cycle through the body's `delete $data->{..}`, and which end the
/// chase entered it from decided the answer: shared and unshared disagreed.
#[test]
fn a_foreach_list_runs_before_the_loop_whichever_question_comes_first() {
    let src = "package T;\nsub cols { return {} }\n\
               sub take { my ($self, $data) = @_; my %temp;\n\
               foreach my $key (keys %$data) {\n\
               $temp{$key} = delete $data->{$key} if $self->cols->{$key};\n\
               }\nreturn \\%temp }\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let shared = fa.equivalence_dump();
    let control = crate::model::witnesses::without_fold_memo(|| fa.equivalence_dump());
    assert_eq!(shared["answers"], control["answers"]);
}

/// The test that ends a `foreach` runs past its list, so the value past the
/// loop is every pass's, not the value entering it: a loop's pushes
/// repeat, one push outside a loop does not.
#[test]
fn a_foreach_ends_where_its_test_runs_past_the_list() {
    let src = "package T;\n\
               sub looped { my ($s) = @_; my @r; my @all = ($s); for my $t (@all) { push(@r, 'x') } @r }\n\
               sub bare { my ($s) = @_; my @r; my @all = ($s); for $s (@all) { push(@r, 'x') } @r }\n\
               sub once { my @r; push(@r, 'x'); @r }\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let ret = |name: &str| format!("{:?}", fa.sub_return_type_at_arity(name, None));
    assert_eq!(ret("looped"), ret("bare"));
    assert_ne!(ret("looped"), ret("once"), "a loop's push repeats");
}
