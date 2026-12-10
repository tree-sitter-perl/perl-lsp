//! The three safe cuts (`docs/adr/cfg-tier.md` §Safe cuts): each answers
//! what the rounds it skips would have, or wider where it gives up.

use super::types::ListForm;
use super::*;
use crate::model::witnesses::safe_cuts::{with_safe_cut, SafeCut};
use crate::model::witnesses::{with_loop_stops, LoopStops, PassRun, ReadPoint};

fn build(source: &str) -> FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

fn rounds(runs: &[PassRun]) -> u64 {
    runs.iter().map(|r| r.rounds).sum()
}

/// `var` read at the start of the last line, with `cut` on or off.
fn last_read(fa: &FileAnalysis, source: &str, var: &str, cut: SafeCut, on: bool) -> (Option<String>, u64) {
    let row = source.lines().count() - 1;
    let (t, runs) = with_safe_cut(cut, on, || with_loop_stops(LoopStops::On, || fa.inferred_type_via_bag_ctx(var, ReadPoint::position(Point::new(row, 0)), None)));
    (t.as_ref().map(format_type_shape), rounds(&runs))
}

const HEADS: &str = "\
package main;
my ($c) = @_;
my @s = (1, 2); while ($c) { push @s, 'a' }
my @n = (1); for my $i (1 .. 3) { for my $j (1 .. 3) { push @n, 'a' } }
my @e = (1); while ($c) { push @e, ('a', 'b') }
my @p = (1); while ($c) { unshift @p, 'a' }
my $end = 1;
";

const SPLAT: &str = "\
package Cut;
use strict;
sub env_for {
    my ($self, $dist) = @_;
    my @libs;
    for my $req (@{ $dist->requirements }) { push @libs, $self->resolve($req) }
    return { libs => \\@libs };
}
sub add_tasks {
    my ($self, @dists) = @_;
    for my $dist (@dists) {
        my $env = $self->env_for($dist);
        $self->add_task(provides => $dist->provides, %$env);
    }
}
1;
";

/// Every variable read of `fa` and every sub's return, with `cut` on or
/// off, inside one memo scope: the answers, the rounds and the attachments
/// reduced.
fn sweep(fa: &FileAnalysis, source: &str, cut: SafeCut, on: bool) -> (Vec<Option<String>>, u64, u64) {
    with_safe_cut(cut, on, || {
        let _scope = crate::model::witnesses::FoldMemoScope::enter();
        let before = crate::model::witnesses::query_rec_bodies();
        let (answers, runs) = with_loop_stops(LoopStops::On, || {
            let subs = source.lines().filter_map(|l| l.strip_prefix("sub ")).filter_map(|l| l.split([' ', '{']).next());
            let mut out: Vec<Option<String>> = subs.map(|sub| fa.sub_return_type_at_arity_ctx(sub, None, None).as_ref().map(format_type_shape)).collect();
            for r in fa.refs().iter().filter(|r| matches!(r.kind, RefKind::Variable)) {
                out.push(fa.inferred_type_via_bag_ctx(&r.target_name, ReadPoint::position(r.span.start), None).as_ref().map(format_type_shape));
            }
            out
        });
        (answers, rounds(&runs), crate::model::witnesses::query_rec_bodies() - before)
    })
}

/// Whether a call's argument holds the callee is asked once, not once per
/// parameter reader: the same answers in fewer rounds and reductions.
#[test]
fn a_splat_argument_is_asked_free_of_the_readers_binders() {
    let fa = build(SPLAT);
    let (on, on_rounds, on_bodies) = sweep(&fa, SPLAT, SafeCut::Splat, true);
    let (off, off_rounds, off_bodies) = sweep(&fa, SPLAT, SafeCut::Splat, false);
    assert_eq!(on, off);
    assert_eq!(on[0].as_deref(), Some("{ libs: Sequence<unknown…> }"));
    assert!(on_rounds < off_rounds, "{on_rounds} rounds against {off_rounds}");
    assert!(on_bodies < off_bodies, "{on_bodies} reductions against {off_bodies}");
}

/// A push or unshift onto a loop head's own list is the head's closed form
/// at once: the answer the rounds reach, in no more rounds, and fewer where
/// loops nest.
#[test]
fn an_append_onto_a_loop_head_is_its_closed_form() {
    let fa = build(HEADS);
    for (var, want) in [
        ("@s", "Sequence<Numeric, Numeric, String…>"),
        ("@n", "Sequence<Numeric, String…>"),
        ("@e", "Sequence<Numeric, String…>"),
        ("@p", "Sequence<Numeric|String, Numeric|String…>"),
    ] {
        let (on, on_rounds) = last_read(&fa, HEADS, var, SafeCut::Append, true);
        let (off, off_rounds) = last_read(&fa, HEADS, var, SafeCut::Append, false);
        assert_eq!(on.as_deref(), Some(want), "{var}");
        assert_eq!(on, off, "{var}");
        assert!(on_rounds <= off_rounds, "{var}: {on_rounds} rounds against {off_rounds}");
    }
    let rounds_of = |var, on| last_read(&fa, HEADS, var, SafeCut::Append, on).1;
    assert!(rounds_of("@n", true) < rounds_of("@n", false));
    assert!(rounds_of("@p", true) < rounds_of("@p", false));
}

#[test]
fn the_closed_form_keeps_what_entered_and_repeats_what_is_added() {
    use crate::model::witnesses::append_on_head;
    let order = &crate::model::file_analysis::Unordered;
    let entered = || InferredType::tuple_of(vec![InferredType::Numeric], None, ListForm::Values);
    let mut pushed = entered();
    assert!(append_on_head(&mut pushed, &[WriteKey::Append], Some(&InferredType::String), order));
    assert_eq!(format_type_shape(&pushed), "Sequence<Numeric, String…>");
    let mut shifted_on = entered();
    assert!(append_on_head(&mut shifted_on, &[WriteKey::Prepend], Some(&InferredType::String), order));
    assert_eq!(format_type_shape(&shifted_on), "Sequence<String…, Numeric>");
    // Adding nothing, or to a list already open, is the plain write's.
    let nothing = InferredType::tuple_of(Vec::new(), None, ListForm::Values);
    assert!(!append_on_head(&mut entered(), &[WriteKey::Append], Some(&nothing), order));
    assert!(!append_on_head(&mut pushed, &[WriteKey::Append], Some(&InferredType::String), order));
}

const CALLBACK: &str = "\
package Foo; sub new { my $c = shift; bless { n => 1 }, $c }
package main;
my $self = Foo->new;
my $h = { n => 1 };
my $cb = sub { $self->{n} = 'x'; $h->{m} = 2 };
my $hn = $h->{n};
my $after = $self;
";

/// A closure writing parts of captured variables: past it each reads as it
/// was made, its parts open, rather than through the closure's writes.
#[test]
fn a_part_a_closure_writes_opens_the_variable_past_it() {
    let read = |on: bool, var: &str| {
        let fa = with_safe_cut(SafeCut::Callbacks, on, || build(CALLBACK));
        last_read(&fa, CALLBACK, var, SafeCut::Callbacks, on).0
    };
    // The class stands.
    assert_eq!(read(true, "$self").as_deref(), Some("Foo"));
    assert_eq!(read(true, "$h").as_deref(), Some("{ n: Numeric, … }"));
    assert_eq!(read(true, "$hn").as_deref(), Some("Numeric"));
    // Without the cut the written key is an arm.
    assert_eq!(read(false, "$h").as_deref(), Some("{ m: Hopefully<Numeric>, n: Numeric }"));
}
