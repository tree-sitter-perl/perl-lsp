//! Keys a sub's POD lists (`=item KEY` under `=head2 SUB`).

use super::*;
use crate::model::file_analysis::InputSlot;

const STATS: &str = "package P;
sub stats { my $self = shift; return $self->{s} }
sub run { my $s = P->stats; my $n = $s->{active}; P->stats(active => 1) }

=head2 stats

Get statistics. These fields are available:

=over 2

=item active

Number of active jobs.

=item C<WARNING>

Not a key: no list item is.

=back

=head2 Attributes

=over

=item colour

A heading that is no sub lists no keys.

=back

=cut
";

fn documented(fa: &FileAnalysis) -> Vec<(&str, &HashKeyOwner)> {
    fa.symbols()
        .iter()
        .filter_map(|s| match &s.detail {
            SymbolDetail::HashKeyDef { owner: o @ HashKeyOwner::Documented { .. }, .. } => Some((s.name.as_str(), o)),
            _ => None,
        })
        .collect()
}

/// Each `=item NAME` of a list under a sub's heading documents a key of
/// that sub, with no side: nothing in the list says whether the sub
/// takes it or gives it back.
#[test]
fn a_listed_item_is_a_documented_key_of_the_sub() {
    let fa = build_fa(STATS);
    let keys = documented(&fa);
    let want = HashKeyOwner::Documented { package: Some("P".into()), name: "stats".into() };
    assert_eq!(keys, vec![("active", &want), ("WARNING", &want)]);
    let active = fa.symbols().iter().find(|s| s.name == "active").unwrap();
    assert_eq!(active.span.start.row, 10, "declared at its item");
    assert!(active.doc().is_some_and(|d| d.contains("Number of active jobs")));
}

/// Hover and goto-def reach a documented key from either side of its sub:
/// a key read off what it returns, and a key a call passes it.
#[test]
fn a_documented_key_answers_both_sides() {
    let fa = build_fa(STATS);
    let item = Some(Point::new(10, 6));
    let returned = Point::new(2, 42);
    let passed = Point::new(2, 61);
    for (at, side) in [(returned, "returned"), (passed, "passed")] {
        assert_eq!(fa.find_definition(at, None).map(|s| s.start), item, "{side} key reaches the item");
        let hover = fa.hover_info(at, STATS, None).unwrap_or_default();
        assert!(hover.contains("Number of active jobs"), "{side} key hovers the item: {hover}");
    }
}

/// Nothing says which side a documented key is on, so it is never
/// offered: it would complete wherever the sub's keys are written.
#[test]
fn a_documented_key_is_never_offered() {
    let fa = build_fa(STATS);
    let offered: Vec<String> = fa.complete_hash_keys("$s", Point::new(2, 42), None).into_iter().map(|c| c.label).collect();
    assert!(!offered.iter().any(|k| k == "active"), "{offered:?}");
}

/// A key the code declares answers first: the documentation is the
/// fallback for a name nothing else declares.
#[test]
fn a_declared_key_answers_before_its_documentation() {
    let src = "package P;
sub stats { return { active => 1 } }
sub run { my $s = P->stats; $s->{active} }

=head2 stats

=over

=item active

Number of active jobs.

=back

=cut
";
    let fa = build_fa(src);
    assert_eq!(fa.find_definition(Point::new(2, 33), None).map(|s| s.start.row), Some(1));
}

fn owners_of<'f>(fa: &'f FileAnalysis, key: &str) -> Vec<&'f HashKeyOwner> {
    fa.symbols()
        .iter()
        .filter(|s| s.name == key)
        .filter_map(|s| match &s.detail {
            SymbolDetail::HashKeyDef { owner, .. } => Some(owner),
            _ => None,
        })
        .collect()
}

fn input(sub: &str, slot: InputSlot) -> HashKeyOwner {
    HashKeyOwner::Input { package: Some("Q".into()), name: sub.into(), slot }
}

/// The section's own code passes one of a list's keys to the sub: the
/// list is what the sub takes, every key of it, at the slot that call
/// binds the key to.
#[test]
fn a_list_the_example_passes_from_is_the_subs_input() {
    let src = "package Q;
sub enqueue { my ($self, $task, $args, $o) = @_; $self->backend->enqueue($task, $args, $o) }

=head2 enqueue

  my $id = $q->enqueue(foo => [@args] => {priority => 1});

These options are available:

=over

=item attempts

How often to try.

=item priority

Higher runs first.

=back

=cut
";
    let fa = build_fa(src);
    let at3 = input("enqueue", InputSlot::At(3));
    assert_eq!(owners_of(&fa, "priority"), vec![&at3]);
    assert_eq!(owners_of(&fa, "attempts"), vec![&at3], "the list takes its placed key's slot");
}

/// The sub's code already declares one of a list's keys among its input:
/// the list is what the sub takes.
#[test]
fn a_list_the_code_reads_from_is_the_subs_input() {
    let src = "package Q;
sub new { my ($class, %o) = @_; my $case = $o{case}; bless {}, $class }

=head2 new

=over

=item case

Upper or lower.

=item logic

C<AND> or C<OR>.

=back

=cut
";
    let fa = build_fa(src);
    let named = input("new", InputSlot::Named);
    assert!(owners_of(&fa, "logic") == vec![&named], "{:?}", owners_of(&fa, "logic"));
    assert!(owners_of(&fa, "case").iter().all(|o| **o == named));
}

/// One section lists what the sub takes and what it gives back. The
/// example places the first list; the second stays documented, and a key
/// both lists name places neither.
#[test]
fn a_key_two_lists_name_places_neither() {
    let src = "package Q;
sub jobs { my ($self, $o) = @_; $self->backend->list_jobs($o) }

=head2 jobs

  my $jobs = $q->jobs({states => ['failed'], notes => ['x']});

These options are currently available:

=over

=item notes

Only jobs with these notes.

=item states

Only jobs in these states.

=back

These fields are currently available:

=over

=item notes

The job's notes.

=item state

The job's state.

=back

=cut
";
    let fa = build_fa(src);
    let options = input("jobs", InputSlot::At(1));
    let fields = HashKeyOwner::Documented { package: Some("Q".into()), name: "jobs".into() };
    assert_eq!(owners_of(&fa, "states"), vec![&options]);
    assert_eq!(owners_of(&fa, "state"), vec![&fields]);
    assert_eq!(owners_of(&fa, "notes"), vec![&options, &fields]);
}

/// Nothing places a list: its keys stay documented.
#[test]
fn an_unplaced_list_stays_documented() {
    let fa = build_fa(STATS);
    assert!(owners_of(&fa, "active").iter().all(|o| matches!(o, HashKeyOwner::Documented { .. })));
}

/// A key a placed list declares links an in-file call the way the sub's
/// own reads do: the call's key binds to the sub's input and reaches the
/// item.
#[test]
fn an_in_file_call_reaches_a_placed_key() {
    let src = "package Q;
sub connect { my ($self, %o) = @_; $self->open(%o) }
sub run { Q->connect(address => 'x', port => 1) }

=head2 connect

  Q->connect(address => 'localhost');

=over

=item address

The host.

=item port

The port.

=back

=cut
";
    let fa = build_fa(src);
    assert_eq!(fa.find_definition(Point::new(2, 39), None).map(|s| s.start), Some(Point::new(14, 6)));
}
