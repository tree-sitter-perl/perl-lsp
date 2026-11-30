//! Keys a sub's POD lists (`=item KEY` under `=head2 SUB`).

use super::*;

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
