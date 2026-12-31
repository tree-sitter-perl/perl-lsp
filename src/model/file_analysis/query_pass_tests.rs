//! A pass over one analysis answers each link of a flow chain once
//! (`FileAnalysis::query_pass`): every call on a long `$x = $x->add()` chain
//! gets its receiver, and the pass's work grows with the chain, not with its
//! square.

use super::*;
use crate::index::module_index::ModuleIndex;

fn perl_chain(links: usize) -> FileAnalysis {
    let mut src = String::from(
        "package A; sub new { bless {}, shift } sub add { my $s = shift; return $s }\n\
         package main; sub f { my $x = A->new;\n",
    );
    for _ in 0..links {
        src.push_str("$x = $x->add;\n");
    }
    src.push_str("}\n1;\n");
    analyze(&src)
}

fn analyze(src: &str) -> FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    crate::build::builder::build(&tree, src.as_bytes())
}

/// The class each `add` call dispatches on, as one pass under `idx` reads
/// them.
fn add_receivers(fa: &FileAnalysis, idx: &ModuleIndex) -> Vec<Vec<String>> {
    let _pass = fa.query_pass(Some(idx));
    fa.refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "add")
        .map(|r| fa.receiver_classes(r, Some(idx), ReceiverPolicy::Navigate).anywhere().map(str::to_string).collect())
        .collect()
}

/// Reading every receiver under an index, which the build's fold memo never
/// admits: without the pass memo each call re-walked the chain from scratch
/// and every call past the query's work budget lost its receiver.
#[test]
fn every_call_on_a_long_chain_keeps_its_receiver_under_an_index() {
    let fa = perl_chain(300);
    let idx = ModuleIndex::new_for_test();
    let receivers = add_receivers(&fa, &idx);
    assert_eq!(receivers.len(), 300);
    let lost: Vec<usize> =
        receivers.iter().enumerate().filter(|(_, c)| c.as_slice() != ["A"]).map(|(i, _)| i).collect();
    assert!(lost.is_empty(), "{} of 300 calls lost their receiver; first {:?}", lost.len(), lost.first());
}

/// Deterministic cost pin: the attachments reading every receiver under an
/// index reduces. A chain twice as long costs about twice as much;
/// re-walking the prefix per call would be four times.
#[test]
fn reading_every_receiver_under_an_index_reduces_each_link_once() {
    let idx = ModuleIndex::new_for_test();
    let cost = |links| {
        let fa = perl_chain(links);
        let before = crate::model::witnesses::query_rec_bodies();
        fa.resolve_every_receiver(Some(&idx));
        crate::model::witnesses::query_rec_bodies() - before
    };
    let (short, long) = (cost(60), cost(120));
    assert!(long < short * 3, "60 links reduced {short} attachments, 120 reduced {long}: superlinear");
}

/// Each method returns the one before it, and a list of members shows every
/// return type: a list twice as long costs about twice as much, where typing
/// each member alone walks every method below it again.
#[test]
fn a_member_list_types_each_method_once() {
    let idx = ModuleIndex::new_for_test();
    let list = |methods: usize| {
        let mut src = String::from("package Chain;\nsub m0 { return 'x' }\n");
        for i in 1..=methods {
            src.push_str(&format!("sub m{i} {{ my $self = shift; return $self->m{} }}\n", i - 1));
        }
        let fa = analyze(&src);
        let rows: Vec<MethodRow> = fa
            .complete_methods_for_class("Chain", Some(&idx))
            .into_iter()
            .filter_map(|m| match m.detail {
                Some(CandidateDetail::Method(row)) => Some(row),
                _ => None,
            })
            .collect();
        let before = crate::model::witnesses::query_rec_bodies();
        let typed = fa.typed_rows(&rows, Some(&idx));
        (typed, crate::model::witnesses::query_rec_bodies() - before)
    };
    let ((typed, short), (_, long)) = (list(20), list(40));
    assert_eq!(typed, vec!["Chain → 'x'"; 21]);
    assert!(long < short * 3, "20 methods reduced {short} attachments, 40 reduced {long}: superlinear");
}

/// Listing a class's methods reads names and places only, however much typing
/// one of them would cost.
#[test]
fn listing_methods_types_none_of_them() {
    let idx = ModuleIndex::new_for_test();
    let fa = analyze("package Base; sub kind { return 'x' }\npackage Leaf; our @ISA = ('Base'); sub own { $_[0]->kind }\n1;\n");
    let before = crate::model::witnesses::query_rec_bodies();
    let mut members = fa.complete_methods_for_class("Leaf", Some(&idx));
    assert_eq!(crate::model::witnesses::query_rec_bodies() - before, 0, "a list asked for a type");
    members.retain(|m| !m.member_rank.is_some_and(|r| r.waits_for_prefix()));
    members.sort_by(|a, b| a.label.cmp(&b.label));
    let row = |method: &str, from: Option<&str>| {
        Some(CandidateDetail::Method(MethodRow { class: "Leaf".into(), method: method.into(), from: from.map(str::to_string) }))
    };
    assert_eq!(members.iter().map(|m| m.detail.clone()).collect::<Vec<_>>(), [row("kind", Some("Base")), row("own", None)]);
}

/// A class's keys are the ones its files write, and a write's class is the
/// type of the hash written: a file with twice the writes costs about twice as
/// much, where typing each hash alone walks every step below it again.
#[test]
fn listing_written_keys_types_each_hash_once() {
    let list = |writes: usize| {
        let mut src = String::from("package Node; sub new { bless {}, shift } sub next { my $s = shift; return $s }\nsub fill { my $n = Node->new;\n");
        for i in 1..=writes {
            src.push_str(&format!("$n = $n->next; $n->{{k{i}}} = 1;\n"));
        }
        src.push_str("}\n1;\n");
        let fa = analyze(&src);
        let before = crate::model::witnesses::query_rec_bodies();
        let keys = fa.complete_hash_keys_for_owner(&HashKeyOwner::Class("Node".into()), Some(&ModuleIndex::new_for_test()));
        (keys.len(), crate::model::witnesses::query_rec_bodies() - before)
    };
    let ((few, short), (many, long)) = (list(20), list(40));
    assert_eq!((few, many), (20, 40));
    assert!(long < short * 3, "20 writes reduced {short} attachments, 40 reduced {long}: superlinear");
}

/// A key already listed is listed whoever else writes it, so writing it again
/// asks nothing.
#[test]
fn a_key_written_again_asks_no_question() {
    let cost = |again: usize| {
        let src = format!("package Node; sub new {{ bless {{}}, shift }}\nsub fill {{ my $n = Node->new;\n{}}}\n1;\n", "$n->{k} = 1;\n".repeat(1 + again));
        let fa = analyze(&src);
        let before = crate::model::witnesses::query_rec_bodies();
        let keys = fa.complete_hash_keys_for_owner(&HashKeyOwner::Class("Node".into()), Some(&ModuleIndex::new_for_test()));
        assert_eq!(keys.iter().map(|k| k.label.as_str()).collect::<Vec<_>>(), ["k"]);
        crate::model::witnesses::query_rec_bodies() - before
    };
    assert_eq!(cost(10), cost(0));
}

/// `x = x.add()` with the write landing at its target: each read of `x`
/// reaches its own statement's write, so every chase cuts a cycle at the
/// read it started from. That cut is part of the read's own answer, and
/// sharing the answer keeps reading every receiver linear in the chain rather
/// than cubic.
#[cfg(feature = "cpp")]
#[test]
fn a_cpp_reassignment_chain_types_every_call_at_linear_cost() {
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
        let _pass = fa.query_pass(None);
        fa.refs()
            .iter()
            .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "add")
            .map(|r| fa.receiver_classes(r, None, ReceiverPolicy::Navigate).anywhere().map(str::to_string).collect())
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
    let got = receivers(&fa);
    assert_eq!(got.len(), 60);
    assert!(got.iter().all(|c| c.as_slice() == ["A"]), "{got:?}");
    let (_, long) = build(&chain(120));
    assert!(long < short * 3, "60 links reduced {short} attachments, 120 reduced {long}: superlinear");
}

/// `x = x.add()` writes x at the assignment's end, after its right side has
/// read the x before it, so each call's receiver is the previous link's
/// value, one hop back. A chain far past what one chase can pay for still
/// types every call, and reading every receiver reduces each link a bounded
/// number of times.
#[cfg(feature = "cpp")]
#[test]
fn a_cpp_chain_past_the_depth_cap_types_every_call_at_linear_cost() {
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
    let receivers: Vec<Vec<String>> = {
        let _pass = fa.query_pass(None);
        fa.refs()
            .iter()
            .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "add")
            .map(|r| fa.receiver_classes(r, None, ReceiverPolicy::Navigate).anywhere().map(str::to_string).collect())
            .collect()
    };
    assert_eq!(receivers.len(), links);
    let lost: Vec<usize> =
        receivers.iter().enumerate().filter(|(_, c)| c.as_slice() != ["A"]).map(|(i, _)| i).collect();
    assert!(lost.is_empty(), "{} of {links} calls lost their receiver; first {:?}", lost.len(), lost.first());
    let (short, long) = (build(150).1, build(300).1);
    assert!(long < short * 3, "150 links reduced {short} attachments, 300 reduced {long}: superlinear");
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
    let data = || fa.inferred_type_via_bag_ctx("$data", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(4, 0)), None).map(format_type_shape);
    let take = || fa.sub_return_type_at_arity_ctx("take", crate::model::witnesses::ArgCount::NoCall, None).map(format_type_shape);
    for data_first in [true, false] {
        let _scope = crate::model::witnesses::FoldMemoScope::enter();
        let (d, t) = if data_first { let d = data(); (d, take()) } else { let t = take(); (data(), t) };
        // `%$data` makes it a hash ref; `\%temp` holds what `delete` took out.
        assert_eq!((d.as_deref(), t.as_deref()), (Some("HashRef"), Some("{ … }")), "$data asked first: {data_first}");
    }
}

/// A join's value after a statement reads the point its question is asked
/// at, which the key of a question about a join does not hold: an answer
/// read at one point is never served to another (HTTP::Tiny's header loop,
/// `$val or die(...)`).
#[test]
fn an_answer_read_at_a_point_is_not_served_at_another() {
    let src = "package T;\nsub headers { my ($self, $headers) = @_; my $val;\n\
               while () { my $line = $self->readline;\n\
               if ($line =~ /\\A(\\w+):(.*)/) { $val = \\($headers->{$1} = $2); }\n\
               elsif ($line =~ /\\A\\s+(.*)/) { $val\n or die(\"continuation\");\n\
               next unless length $1; $$val .= $1; }\n\
               else { last } }\nreturn $headers }\n1;\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    use crate::model::witnesses::{FoldMemoScope, JoinRole, ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment};
    let _scope = FoldMemoScope::enter();
    assert_eq!(fa.inferred_type_via_bag("$val", tree_sitter::Point::new(6, 0)), Some(InferredType::Unknown), "asked past `$val or die(...)`");
    let past = |a: &&WitnessAttachment| matches!(a, WitnessAttachment::Join { role: JoinRole::After, of, .. } if of.start.row == 4);
    let past = fa.witnesses.attachments().find(past).expect("the value past `$val or die(...)`");
    let ctx = fa.bag_context(None);
    let nowhere = ReducerRegistry::with_defaults().query(&fa.witnesses, &ReducerQuery::new(past, Some(&ctx)));
    assert_eq!(nowhere, ReducedValue::None, "asked at no point, it is not that point's answer");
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

/// Each read of a hash goes on from the read before it. A write lands at a
/// point and holds past it, so an earlier read has the later writes in sight
/// too: they are none of what it read.
#[test]
fn a_read_of_a_hash_lays_only_the_writes_since_the_last_one() {
    let laid = |n: usize| {
        let writes: String = (0..n).map(|i| format!("$bits{{a{i}}}{{0}} = $bf[0];\n@{{$bits{{b{i}}}}}{{1,0}} = ($bf[1], $bf[1]);\n")).collect();
        let loops: String = (0..8).map(|i| format!("$bits{{$_}}{{{i}}} = 'X' for qw(p q);\n")).collect();
        let fa = analyze(&format!("package Ops;\nour %bits;\n{loops}my @bf = ({{ label => '-' }}, {{ mask => 1 }});\n{writes}1;\n"));
        let spans: Vec<_> = fa.witnesses.all().iter().filter(|w| matches!(w.attachment, crate::model::witnesses::WitnessAttachment::Expr(_))).map(|w| w.span).collect();
        let _scope = crate::model::witnesses::FoldMemoScope::enter();
        let before = crate::model::witnesses::writes_laid();
        for span in spans {
            fa.expr_type_at_span(span, None);
        }
        crate::model::witnesses::writes_laid() - before
    };
    let (few, many) = (laid(8), laid(24));
    assert!(many <= few * 4, "8 pairs of writes laid {few}, 24 laid {many}");
}

/// A statement reads its hash at the right side's points and then at the
/// place it stores to, which stands before them: that read too goes on from
/// one before it.
#[test]
fn a_read_left_of_the_last_one_lays_no_write_again() {
    let laid = |n: usize| {
        let lines: String = (0..n).map(|i| format!("$h->{{r{i}}} = fmt($h->{{a{i}}}, $h->{{b{i}}});\n")).collect();
        let fa = analyze(&format!("package Row;\nuse Fmt;\nsub row {{ my ($s, $h) = @_;\n{lines}return $h }}\n1;\n"));
        let reads: Vec<_> = fa.refs().iter().filter(|r| r.target_name == "$h").map(|r| r.span.start).collect();
        assert!(reads.len() >= 3 * n, "{} reads", reads.len());
        let _scope = crate::model::witnesses::FoldMemoScope::enter();
        let before = crate::model::witnesses::writes_laid();
        for at in reads.chunks(3).flat_map(|line| line.iter().rev()) {
            fa.inferred_type_via_bag_ctx("$h", crate::model::witnesses::ReadPoint::position(*at), None);
        }
        crate::model::witnesses::writes_laid() - before
    };
    let (few, many) = (laid(10), laid(40));
    assert!(many <= few * 6, "10 lines laid {few} writes, 40 laid {many}");
}

/// A chain is asked from its last call back, so each read of the arguments
/// is shorter than the one before it. It goes on from a fold close under it,
/// kept as a longer read passed.
#[test]
fn reads_from_the_last_back_go_on_from_a_shorter_one() {
    let n = 64;
    let lines: String = (0..n).map(|i| format!("$h->{{w{i}}} = {i};\n")).collect();
    let fa = analyze(&format!("package Back;\nsub back {{ my ($s, $h) = @_;\n{lines}return $h }}\n1;\n"));
    let reads: Vec<_> = fa.refs().iter().filter(|r| r.target_name == "$h").map(|r| r.span.start).collect();
    let _scope = crate::model::witnesses::FoldMemoScope::enter();
    let before = crate::model::witnesses::writes_laid();
    for at in reads.iter().rev() {
        fa.inferred_type_via_bag_ctx("$h", crate::model::witnesses::ReadPoint::position(*at), None);
    }
    // Each from the start would lay 64 + 63 + … = 2,080.
    let laid = crate::model::witnesses::writes_laid() - before;
    assert!(laid <= 64 * 6, "{laid} writes laid for {} reads", reads.len());
}

/// `$k` and `$z` name one list, so a write through `$k` is one of `$z` too.
/// Where `$k` was given `$z` none of them is made yet: each read of an
/// element asks the same of `$z`, and goes on from the read before it.
#[test]
fn reads_of_a_list_with_two_names_go_on_from_each_other() {
    let laid = |n: usize| {
        let lines: String = (0..n).map(|i| format!("$k->[{i}] = A->new;\n$k->[{i}]->bar;\n")).collect();
        let fa = analyze(&format!("package A;\nsub new {{ return bless {{}}, shift }}\nsub f {{ my ($s, $z) = @_;\nmy $k = $z;\n{lines}return 1 }}\n1;\n"));
        let calls: Vec<_> = fa.refs().iter().filter_map(|r| match &r.kind {
            RefKind::MethodCall { invocant_span, .. } if r.target_name == "bar" => *invocant_span,
            _ => None,
        }).collect();
        assert_eq!(calls.len(), n);
        let _scope = crate::model::witnesses::FoldMemoScope::enter();
        let before = crate::model::witnesses::writes_laid();
        for at in calls {
            assert_eq!(fa.expr_type_at_span(at, None).map(|t| crate::model::file_analysis::format_type_shape(&t)).as_deref(), Some("A|…"));
        }
        crate::model::witnesses::writes_laid() - before
    };
    let (few, some, many) = (laid(16), laid(32), laid(64));
    // Two a line, however many lines came before.
    assert_eq!((some - few, many - some), (2 * 16, 2 * 32));
}

/// What `$z` held of an element before `$k` was given it is read through
/// `$k`, and what is written after through either.
#[test]
fn an_element_written_before_a_list_got_its_second_name_is_read_through_it() {
    let src = "package A; sub new { return bless {}, shift }\npackage B; sub new { return bless {}, shift }\n\
        package R;\nsub f { my ($s, $z) = @_;\n$z->[0] = B->new;\nmy $k = $z;\n$k->[1] = A->new;\n$z->[2] = B->new;\nreturn [$k->[0], $k->[1], $k->[2]] }\n\
        sub g { my ($s, $z) = @_;\nfor my $i (1 .. 3) {\nmy $k = $z;\n$s->{was} = $k->[1];\n$k->[1] = A->new;\n}\nreturn $s->{was} }\n1;\n";
    let fa = analyze(src);
    let answer = |sub: &str| fa.sub_return_type_at_arity(sub, None).map(|t| crate::model::file_analysis::format_type_shape(&t));
    assert_eq!(answer("f").as_deref(), Some("Sequence<A|B|…, A|B|…, A|B|…>"));
    assert_eq!(answer("g").as_deref(), Some("A|…"));
}

/// What `$s->{m}{v}` says of `$s` holds up to where a branch ends: the read
/// in the first branch may use it, and the one in the second, past a reset,
/// may not. Each keeps the fold it laid apart from the other's.
#[test]
fn a_read_takes_up_no_fold_laid_without_its_uses() {
    let src = "package B; use strict;
sub new {
  my ($class, $s, $options) = @_;
  my $self;
  if ( $options->{lazy} ) {
    my $o = Other->new( $s );
    unless ($o->ok) { die 'no' }
  }
  my $v = $s->{m}{v} || '1.0';
  if ( $v == 2 ) {
    $self = $s;
  }
  else {
    my $c = Conv->new( $s );
    $self = $c->convert( v => 2 );
  }
  return bless $self, $class;
}
1;
";
    let fa = analyze(src);
    let read = |row| fa.refs().iter().find(|r| r.target_name == "$s" && r.span.start.row == row).expect("a read of $s").span;
    let _scope = crate::model::witnesses::FoldMemoScope::enter();
    fa.expr_type_at_span(read(10), None);
    let laid = || crate::model::witnesses::writes_laid();
    let before = laid();
    fa.expr_type_at_span(read(13), None);
    assert!(laid() > before, "the second branch's read took the first's fold");
    let before = laid();
    fa.expr_type_at_span(read(10), None);
    assert_eq!(laid(), before, "the first branch's read lays nothing again");
}

/// A parser's outer loop over `ifs` tests inside an inner loop, past an inner
/// loop that writes a slot the next one reads: what reading every receiver
/// opens, and what reading them all again in the same session does.
fn nested_loop_reads(ifs: usize) -> (u64, u64) {
    let mut src = String::from("package A;\nsub f {\n  my $self; my $w = 0;\n  P: while ($self->fetch) {\n    while (@{ $self->{line} }) {\n      $w = $self->g($w);\n      ($self, $w) = other($self, $w);\n    }\n    while (@{ $self->{line} }) {\n");
    for i in 0..ifs {
        src.push_str(&format!("      if (!$self->{{a{i}}}) {{ $self->{{v{i}}}->{{T}} = \"$w *\"; }}\n"));
    }
    src.push_str("      last if $_ eq 'E';\n    }\n  }\n  return 1;\n}\n1;\n");
    let fa = analyze(&src);
    let vars: Vec<_> = fa.refs().iter().filter(|r| r.target_name == "$self").map(|r| r.span).collect();
    let _session = crate::model::witnesses::FoldMemoScope::enter();
    let read_all = || {
        let before = crate::model::witnesses::query_rec_bodies();
        for span in &vars {
            fa.expr_type_at_span(*span, None);
        }
        crate::model::witnesses::query_rec_bodies() - before
    };
    (read_all(), read_all())
}

/// An inner loop waits for the loop around it to be solved, and what it
/// answered meanwhile is kept: a statement more costs the same few questions
/// wherever it stands, and none of them is asked twice.
#[test]
fn an_inner_loop_waiting_for_the_outer_one_is_asked_once() {
    let (few, some, many) = (nested_loop_reads(8), nested_loop_reads(16), nested_loop_reads(32));
    assert_eq!((some.0 - few.0, many.0 - some.0), (8 * 10, 16 * 10));
    assert_eq!((few.1, some.1, many.1), (0, 0, 0));
}

/// `[$self->f(..)]` is written into the hash `g` returns and typed only when
/// someone reads it, and `f` calls itself through both.
const SETTLED_ELSEWHERE: &str = r#"sub f {
    my ($self, $h, $c) = @_;
    $h = { k => 1 } unless $h;
    return $self->f($c, 0) if $c == 0;
    return $self->g([$t], 1) if $c == 1;
    $h->{k} = $h->{j} || $self->f($c, 2) if $c == 2;
    $h->{k} = { a3 => $self->f($h, 3) } if $c == 3;
    return $h->{k};
}
sub g {
    my ($self, $h, $c) = @_;
    $h = { k => 1 } unless $h;
    $h->{k} = [$self->f([$t], 2)] if $c == 2;
    return $h;
}
"#;

/// The recursion through `f` settles before anyone has read the list, and a
/// call of `g` asked afterwards still says what the list holds.
#[test]
fn a_call_settled_by_another_read_keeps_its_type() {
    let fa = analyze(SETTLED_ELSEWHERE);
    let _session = crate::model::witnesses::FoldMemoScope::enter();
    let call = Span { start: Point::new(4, 11), end: Point::new(4, 28) };
    for w in fa.witnesses.all() {
        match w.attachment {
            crate::model::witnesses::WitnessAttachment::Expr(span) if span == call => break,
            crate::model::witnesses::WitnessAttachment::Expr(span) => drop(fa.expr_type_at_span(span, None)),
            _ => {}
        }
    }
    assert_eq!(
        fa.expr_type_at_span(call, None).map(|t| fa.render_type(&t)).as_deref(),
        Some("{ k: Numeric|ArrayRef[Numeric|{ a3?: f(), k?: …, … }|Sequence<unknown, unknown…>|…] }|Sequence<unknown, unknown…>"),
    );
}

/// The list is typed while the recursion it is part of is still being solved,
/// and what the solve then puts in its answer has right sides nobody typed.
/// The next question that reads the list types them.
#[test]
fn a_list_typed_inside_a_recursion_reads_whole_afterwards() {
    let fa = analyze(SETTLED_ELSEWHERE);
    let list = Span { start: Point::new(12, 14), end: Point::new(12, 33) };
    let asked = serde_json::json!(crate::model::witnesses::WitnessAttachment::Expr(list));
    let answers = fa.registry_answers(true);
    let read = answers.iter().find(|a| a[0] == asked).expect("the list is asked");
    let typed: InferredType = serde_json::from_value(read[1]["type"].clone()).expect("the list has a type");
    assert_eq!(fa.render_type(&typed), "ArrayRef[Numeric|{ a3?: f(), k?: Numeric|ArrayRef[f()]|…, … }|Sequence<unknown, unknown…>|…]");
}

/// Methods that call each other in a ring, each passing the field it fills,
/// which none of them looks at: what one gives is what every call gets, so
/// asking all of a ring twice as long is twice the work.
#[test]
fn a_ring_whose_calls_differ_in_an_argument_nobody_reads_is_walked_once() {
    let work = |n: usize, takes: &str| {
        let ring: String = (0..n)
            .map(|i| format!("sub b{i} {{ {takes} $self->{{s{i}}} = $self->b{next}($h, $self->{{s{next}}}); return $self->{{s{i}}} || $h }}\n", next = (i + 1) % n))
            .collect();
        let src = format!("package Un;\nsub new {{ return bless {{ }}, shift }}\n{ring}1;\n");
        let fa = analyze(&src);
        let before = crate::model::witnesses::query_rec_bodies();
        fa.registry_answers(false);
        crate::model::witnesses::query_rec_bodies() - before
    };
    for takes in ["my ($self, $h) = @_;", "my $self = shift; my $h = shift;"] {
        let (short, long) = (work(6, takes), work(12, takes));
        assert!(long < short * 5 / 2, "{takes} 6 methods take {short}, 12 take {long}");
    }
}
