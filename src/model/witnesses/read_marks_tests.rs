//! A binder an answer turns on is among the reads its effect records
//! (`ChaseEffect::reads`): the memo takes that record on trust, so each place a read is recorded off the straight path is pinned
//! here, and the read audit runs over shapes that reach all of them.

use crate::solver::graph::Beside;
use crate::model::file_analysis::ObjectOf;
use super::registry::QueryState;
use super::*;
use crate::model::file_analysis::{FileAnalysis, InferredType};

fn analyze(src: &str) -> FileAnalysis {
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

fn class(name: &str) -> Option<InferredType> {
    Some(InferredType::ClassName(name.into()))
}

/// The binders a question is asked under.
#[derive(Default, Clone)]
struct Ask {
    receiver: Option<InferredType>,
    arity: ArgCount,
    demand: Option<CallDemand>,
    args: Option<Vec<InferredType>>,
}

/// A method call on `receiver` that passes nothing else.
fn called_on(receiver: &str) -> Ask {
    Ask { receiver: class(receiver), args: Some(Vec::new()), ..Ask::default() }
}

/// A call passing one string.
fn called() -> Ask {
    Ask { args: Some(vec![InferredType::String]), ..Ask::default() }
}

/// What `class`'s method `name` returns asked under `ask`, and the binders
/// the answer read.
fn traced(fa: &FileAnalysis, class: &str, name: &str, ask: Ask) -> (ReducedValue, Binders) {
    let ctx = fa.bag_context(None);
    let att = WitnessAttachment::returns_of(class.to_string(), name.to_string());
    let q = ReducerQuery::new(&att, Some(&ctx)).with_receiver(ask.receiver).with_arity(ask.arity).with_demand(ask.demand);
    let q = match ask.args {
        Some(args) => q.with_args({ let n = args.len() as u32; CallArgs::passed(args, ArgCount::Exactly(n)) }),
        None => q,
    };
    let (value, effect) = ReducerRegistry::with_defaults().query_traced(&fa.witnesses, &q);
    (value, effect.reads)
}

/// A query dropped holding a read of a binder it was handed has served an
/// answer whose effect does not name that binder: the audit counts it, and
/// a question put to the reducers through `QueryState::asking` is counted
/// for nothing.
#[test]
fn a_read_no_frame_collects_is_reported() {
    let att = WitnessAttachment::returns_of("C".to_string(), "m".to_string());
    let asker = ReducerQuery::new(&att, None).with_receiver(class("C"));

    let (_, tally) = read_audit::with_audit(|| {
        let derived = asker.derive(&att);
        derived.receiver();
    });
    assert_eq!(tally.lost, 1, "a handed binder read on an unframed query is a lost read");

    let (_, tally) = read_audit::with_audit(|| {
        let own = ReducerQuery::new(&att, None).with_receiver(class("C"));
        own.receiver();
    });
    assert_eq!(tally.lost, 0, "a binder the query set itself is nobody else's read");

    let (_, tally) = read_audit::with_audit(|| {
        let mut state = QueryState::new(None);
        let derived = asker.derive(&att);
        state.asking(&derived, |_| {
            derived.receiver();
        });
    });
    assert_eq!(tally.lost, 0, "`asking` hands the read to the open frame");
    asker.take_reads();
}

/// The base a write extends is asked through a question of its own
/// (`extension_base`): what it reads of the receiver is the extended
/// value's read.
#[test]
fn an_extended_value_reads_what_its_base_reads() {
    let fa = analyze(
        "package C;\nsub tagged { my $self = shift; my $h = { owner => $self }; $h->{n} = 1; return $h }\npackage D;\nour @ISA = ('C');\n1;\n",
    );
    let (value, reads) = traced(&fa, "C", "tagged", called_on("D"));
    assert!(format!("{value:?}").contains("\"D\""), "control: the base holds the receiver; got {value:?}");
    assert!(reads.contains(Binders::RECEIVER), "the base's read of the receiver was dropped; read {reads:?}");
}

/// A call that passes no argument binds its callee's window to the
/// receiver alone, so the window's value is read from the receiver and
/// from the arguments' frame.
#[test]
fn a_bare_method_call_reads_its_receiver_at_the_window() {
    let fa = analyze("package C;\nsub me { my ($self) = @_; return $self }\n1;\n");
    let (_, reads) = traced(&fa, "C", "me", called_on("D"));
    assert!(reads.contains(Binders::RECEIVER), "read {reads:?}");
}

/// A candidate file's answer is remembered per demand, as it is asked.
#[test]
fn a_candidate_verdict_is_keyed_by_demand() {
    let att = WitnessAttachment::returns_of("C".to_string(), "m".to_string());
    let key = |demand| ConsultVerdictKey::of(&ReducerQuery::new(&att, None).with_demand(Some(demand)));
    assert!(key(CallDemand::List) != key(CallDemand::Scalar));
}

/// What `class`'s method `name` answers under `ask` in the open memo, and
/// how many attachments the ask reduced afresh.
fn solved(fa: &FileAnalysis, class: &str, name: &str, ask: Ask) -> (ReducedValue, u64) {
    let before = super::registry::query_rec_bodies();
    let (value, _) = traced(fa, class, name, ask);
    (value, super::registry::query_rec_bodies() - before)
}

/// One call per argument type: `Ask` with that one argument.
fn passing(t: InferredType) -> Ask {
    Ask { args: Some(vec![t]), ..Ask::default() }
}

const SHARED_BY_READS: &str = "package C;\nsub one { return 1 }\nsub first { my ($x) = @_; return $x }\n1;\n";

/// A solve that never read its arguments is the answer to a call that
/// differs from it only there: the second call is served, not solved.
#[test]
fn an_answer_that_read_no_argument_is_shared_across_arguments() {
    let fa = analyze(SHARED_BY_READS);
    let _scope = FoldMemoScope::enter();
    let (first, solves) = solved(&fa, "C", "one", passing(InferredType::String));
    assert!(solves > 0, "control: the first call is solved");
    let (second, solves) = solved(&fa, "C", "one", passing(InferredType::Numeric));
    assert_eq!(second, first);
    assert_eq!(solves, 0, "a call differing only in an argument the answer never read is served");
}

/// A solve that read an argument answers only calls that pass the same.
#[test]
fn an_answer_that_read_an_argument_is_not_shared_across_it() {
    let fa = analyze(SHARED_BY_READS);
    let _scope = FoldMemoScope::enter();
    let (first, _) = solved(&fa, "C", "first", passing(InferredType::String));
    assert_eq!(first, ReducedValue::Type(InferredType::String), "control: the argument flows to the answer");
    let (second, solves) = solved(&fa, "C", "first", passing(InferredType::Numeric));
    assert!(solves > 0, "a call passing another argument is solved again");
    assert_eq!(second, ReducedValue::Type(InferredType::Numeric));
}

/// An answer that read one argument is the answer to every call that passes
/// the same there, whatever the others pass, and to none that passes another:
/// however the body takes its arguments off `@_`.
#[test]
fn an_answer_that_read_one_argument_is_shared_across_the_others() {
    let two = |x, y| Ask { args: Some(vec![x, y]), arity: ArgCount::Exactly(2), ..Ask::default() };
    let hat = || class("Hat").unwrap();
    for takes in ["my ($x, $y) = @_; return $y", "my $x = shift; my $y = shift; return $y", "my $x = shift; return $_[0]", "return $_[1]"] {
        let fa = analyze(&format!("package C;\nsub second {{ {takes} }}\n1;\n"));
        let _scope = FoldMemoScope::enter();
        let (first, _) = solved(&fa, "C", "second", two(InferredType::String, hat()));
        assert_eq!(first, ReducedValue::Type(hat()), "control: the second argument flows to the answer: {takes}");
        let (second, solves) = solved(&fa, "C", "second", two(InferredType::Numeric, hat()));
        assert_eq!((second, solves), (first, 0), "a call that differs in the first is served: {takes}");
        let (third, _) = solved(&fa, "C", "second", two(InferredType::String, InferredType::Numeric));
        assert_eq!(third, ReducedValue::Type(InferredType::Numeric), "a call that differs in the second is its own: {takes}");
    }
}

/// Where the body shifts on one path alone, or once for each turn of a loop,
/// what stands in a place turns on every argument that may.
#[test]
fn a_shift_that_may_not_run_reads_every_argument_that_may_stand_there() {
    for takes in ["if ($main::x) { shift } return $_[0]", "$main::x && shift; return $_[0]", "while ($main::x) { shift } return $_[0]"] {
        let fa = analyze(&format!("package C;\nsub front {{ {takes} }}\n1;\n"));
        let two = |x, y| Ask { args: Some(vec![x, y]), arity: ArgCount::Exactly(2), ..Ask::default() };
        let _scope = FoldMemoScope::enter();
        let (first, _) = solved(&fa, "C", "front", two(class("Hat").unwrap(), InferredType::Numeric));
        let (second, _) = solved(&fa, "C", "front", two(class("Hat").unwrap(), InferredType::String));
        let (third, _) = solved(&fa, "C", "front", two(InferredType::Numeric, InferredType::Numeric));
        assert_ne!(first, second, "{takes}");
        assert_ne!(first, third, "{takes}");
    }
}

/// An answer is never served across demands, read or not: which member of
/// a call cycle is solved first decides the others, and sharing across
/// demands reorders that with no read to record
/// (`registry::SHARED_ONLY_UNDER_ONE_DEMAND`).
#[test]
fn an_answer_is_not_shared_across_demands() {
    let fa = analyze(SHARED_BY_READS);
    let _scope = FoldMemoScope::enter();
    let scalar = Ask { demand: Some(CallDemand::Scalar), ..passing(InferredType::String) };
    let (first, _) = solved(&fa, "C", "one", scalar);
    let list = Ask { demand: Some(CallDemand::List), ..passing(InferredType::Numeric) };
    let (second, solves) = solved(&fa, "C", "one", list);
    assert_eq!(second, first, "control: the answer reads no demand");
    assert!(solves > 0, "asked under another demand, the answer is solved again");
}

/// A loop that grows a list through a reference, in a sub asked both as a
/// call and as what its body states.
const GROWS_IN_A_LOOP: &str = "package T;\n\
    sub parse {\n    my ($s) = @_;\n    my $tokens = [];\n    foreach my $t (split //, $s) {\n        push @$tokens, $t;\n    }\n    return $tokens;\n}\n1;\n";

/// A question the cycle guard would meet on the path is its frame's
/// recurrence whatever the memo holds: the answer to a call must not turn
/// on whether the uncalled body was asked first.
#[test]
fn an_answer_does_not_turn_on_what_the_memo_held() {
    let fa = analyze(GROWS_IN_A_LOOP);
    // The list the loop grows is no empty tuple, whichever question the memo filed first.
    let grown = ReducedValue::Type(InferredType::Sequence(crate::model::file_analysis::Seq::new(vec![], vec![crate::model::file_analysis::Held::new(InferredType::String)], crate::model::file_analysis::ListForm::Ref, true)));
    for first_called in [false, true] {
        let _scope = FoldMemoScope::enter();
        let asks = if first_called { [called(), Ask::default()] } else { [Ask::default(), called()] };
        for ask in asks {
            assert_eq!(traced(&fa, "T", "parse", ask).0, grown, "call asked first: {first_called}");
        }
    }
}

/// Shapes whose answers reach every place a read is recorded off the
/// straight path: a write's base, tail calls that forward the caller's
/// demand, a loop join, and an inherited method.
const AUDITED: &str = "package C;\n\
    sub new { my $class = shift; return bless {}, $class }\n\
    sub me { my ($self) = @_; return $self }\n\
    sub tagged { my $self = shift; my $h = { owner => $self }; $h->{n} = 1; return $h }\n\
    sub group { my $self = shift; return wantarray ? ($self) : $self }\n\
    sub siblings { my $self = shift; return defined $self->{pos} ? $self->group->me : $self->group }\n\
    sub before { my $self = shift; return $self->siblings }\n\
    sub parse {\n    my ($self, $s) = @_;\n    my $tokens = [];\n    foreach my $t (split //, $s) {\n        push @$tokens, $t;\n    }\n    return $tokens;\n}\n\
    package D;\nour @ISA = ('C');\n1;\n";

/// Every answer the fold memo holds, found again by a question that differs
/// only in binders the answer says it did not read, is that question's
/// answer too, in value and in effect; and no read is lost on the way.
#[test]
fn fuzz_recorded_reads_cover_every_binder_an_answer_turns_on() {
    let fa = analyze(AUDITED);
    let names = ["new", "me", "tagged", "group", "siblings", "before", "parse"];
    let (_, tally) = read_audit::with_audit(|| {
        let _scope = FoldMemoScope::enter();
        for owner in ["C", "D"] {
            for name in names {
                for receiver in [None, class("C"), class("D")] {
                    for arity in [ArgCount::NoCall, ArgCount::Exactly(0), ArgCount::Exactly(1)] {
                        for demand in [None, Some(CallDemand::Scalar), Some(CallDemand::List)] {
                            for args in [None, Some(Vec::new()), Some(vec![InferredType::String])] {
                                traced(&fa, owner, name, Ask { receiver: receiver.clone(), arity, demand, args });
                            }
                        }
                    }
                }
            }
        }
    });
    assert!(tally.same > 0, "control: the audit found answers to score; {tally:?}");
    assert_eq!((tally.lost, tally.differs), (0, 0), "{tally:?}");
}

/// A memo answer keeps the exit the walk found: `D::cursor` asked with no
/// count after its one- and two-argument questions were filed is still the
/// `_cursor` slot's open `C`, read through its invocant.
#[test]
fn a_memo_answer_is_the_fresh_answer_in_any_ask_order() {
    const SRC: &str = "package C;\n\
        sub new { my $class = shift; return bless {}, $class }\n\
        sub build { my $self = shift; return C->new }\n\
        sub cursor { my $self = shift; return $self->{_cursor} ||= do { $self->build } }\n\
        package D;\nour @ISA = ('C');\n1;\n";
    let fa = analyze(SRC);
    let _scope = super::registry::FoldMemoScope::enter();
    for arity in [ArgCount::Exactly(0), ArgCount::Exactly(1), ArgCount::NoCall] {
        let ctx = fa.bag_context(None);
        let att = WitnessAttachment::returns_of("D".to_string(), "cursor".to_string());
        let q = ReducerQuery::new(&att, Some(&ctx)).with_arity(arity);
        let (value, effect) = ReducerRegistry::with_defaults().query_traced(&fa.witnesses, &q);
        assert_eq!(value, ReducedValue::Type(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("C"))), Beside::Anything)), "arity {arity:?}");
        assert!(effect.through_invocant && !effect.truncated && !effect.cut, "arity {arity:?}: {effect:?}");
    }
}

#[test]
fn fuzz_a_memo_answer_is_the_fresh_answer_in_any_ask_order() {
    memo_answers_are_fresh(&[ArgCount::NoCall, ArgCount::Exactly(0), ArgCount::Exactly(1)], true);
}

fn memo_answers_are_fresh(arities: &[ArgCount], every_args: bool) {
    const SRC: &str = "package C;\n\
        sub new { my $class = shift; return bless {}, $class }\n\
        sub build { my $self = shift; return C->new }\n\
        sub cursor { my $self = shift; return $self->{_cursor} ||= do { $self->build } }\n\
        sub me { my ($self) = @_; return $self }\n\
        sub tagged { my $self = shift; my $h = { owner => $self }; $h->{n} = 1; return $h }\n\
        sub group { my $self = shift; return wantarray ? ($self) : $self }\n\
        sub siblings { my $self = shift; return defined $self->{pos} ? $self->group->me : $self->group }\n\
        sub parse {\n    my ($self, $s) = @_;\n    my $tokens = [];\n    foreach my $t (split //, $s) {\n        push @$tokens, $t;\n    }\n    return $tokens;\n}\n\
        package D;\nour @ISA = ('C');\n1;\n";
    let fa = analyze(SRC);
    let whole = |class: &str, name: &str, ask: &Ask| {
        let ctx = fa.bag_context(None);
        let att = WitnessAttachment::returns_of(class.to_string(), name.to_string());
        let q = ReducerQuery::new(&att, Some(&ctx)).with_receiver(ask.receiver.clone()).with_arity(ask.arity).with_demand(ask.demand);
        let q = match ask.args.clone() {
            Some(args) => q.with_args({ let n = args.len() as u32; CallArgs::passed(args, ArgCount::Exactly(n)) }),
            None => q,
        };
        let (v, mut e) = ReducerRegistry::with_defaults().query_traced(&fa.witnesses, &q);
        e.reads = Binders::NONE;
        format!("{v:?} {e:?}")
    };
    let mut asks = Vec::new();
    for owner in ["C", "D"] {
        for name in ["cursor", "new", "build", "me", "tagged", "group", "siblings", "parse"] {
            for receiver in [None, class("C"), class("D")] {
                for &arity in arities {
                    for demand in [None, Some(CallDemand::Scalar)] {
                        let args_tried = if every_args { vec![None, Some(Vec::new()), Some(vec![InferredType::String])] } else { vec![None, Some(vec![InferredType::String])] };
                        for args in args_tried {
                            asks.push((owner, name, Ask { receiver: receiver.clone(), arity, demand, args }));
                        }
                    }
                }
            }
        }
    }
    let fresh: Vec<String> = asks.iter().map(|(o, n, a)| whole(o, n, a)).collect();
    let mut differ = Vec::new();
    for reverse in [false, true] {
        let _scope = super::registry::FoldMemoScope::enter();
        let order: Vec<usize> = if reverse { (0..asks.len()).rev().collect() } else { (0..asks.len()).collect() };
        for i in order {
            let (o, n, a) = &asks[i];
            if whole(o, n, a) != fresh[i] {
                differ.push(format!("{}{o}::{n} arity {:?}", if reverse { "reverse " } else { "" }, a.arity));
            }
        }
    }
    assert!(differ.is_empty(), "{} of {} answers differ from fresh: {:?}", differ.len(), asks.len() * 2, &differ[..differ.len().min(8)]);
}

