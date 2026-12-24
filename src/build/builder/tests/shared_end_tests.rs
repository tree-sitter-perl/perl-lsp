//! A write in a construct that sits inside another's arm: the joins of both
//! may land on one point, or the inner one's inside the outer
//! (`docs/adr/cfg-tier.md` §Joins are edges in the bag).

use super::*;
use crate::model::file_analysis::format_type_shape;

fn check(ask: impl Fn(&str) -> Option<InferredType>, cases: &[(&str, &str)]) {
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|&(body, want)| {
            let got = ask(body).as_ref().map_or_else(|| "-".into(), format_type_shape);
            (got != want).then(|| format!("{body}\n  {got}, not {want}"))
        })
        .collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `$v` where `body` ends, `$f` and `$g` its parameters.
fn perl(body: &str) -> Option<InferredType> {
    let src = format!("package Bar; sub new {{ bless {{}}, shift }}\nsub probe {{ my ($f, $g) = @_; my $v = 's'; {body}\n$v;\n}}\n");
    build_fa(&src).inferred_type_via_bag("$v", Point::new(2, 0))
}

/// The outer construct's join says what the place holds where both end:
/// the path round it keeps the value coming in.
#[test]
fn where_two_constructs_end_together_the_outer_one_joins() {
    check(
        perl,
        &[
            ("$f or do { $v = Bar->new; 1 };", "String|Bar"),
            ("$f || do { $v = Bar->new };", "String|Bar"),
            ("my $q = $f && do { $v = Bar->new };", "String|Bar"),
            ("my $q = $f ? 1 : do { $v = Bar->new };", "String|Bar"),
            // Both ways of the inner test write; the outer one skips it.
            ("$f and ($g ? ($v = 1) : ($v = 2));", "Numeric|String"),
            ("do { $v = Bar->new } if $f;", "String|Bar"),
            ("do { $v = Bar->new };", "Bar"),
        ],
    );
}

/// An arm starts from the value entering its construct, wherever in an
/// earlier arm the write sits.
#[test]
fn a_later_arm_never_sees_a_write_nested_in_an_earlier_one() {
    check(
        perl,
        &[
            ("my $q = $f ? do { $v = Bar->new; 1 } : 2;", "String|Bar"),
            ("my $q = $f ? do { $v = Bar->new; 1 } : do { $v = 3; 1 };", "Numeric|Bar"),
            ("if ($f) { do { $v = Bar->new } } else { $g }", "String|Bar"),
            ("if ($f) { if ($g) { $v = Bar->new } } else { $v = 3 }", "Numeric|String|Bar"),
        ],
    );
}

/// A construct that ends its block carries nothing out of it, so no arm
/// starts over from the test before it, where the test's own proofs stand.
#[test]
fn a_construct_ending_its_block_starts_no_arm_over() {
    let fa = build_fa(
        r#"sub r1 { my ($s) = @_;
 my $o = $s->x;
 my $u = 0;
 if ($s->up) {
  if (defined($o) && ref($o) eq "HASH" && $s->a) { $u = 1 }
  elsif (defined($o) && ref($o) eq "HASH") { $u = 2 if $o->{x} }
 }
 $u }
"#,
    );
    let decided: Vec<_> = fa.guard_redundancies(None).into_iter().map(|g| g.span).collect();
    assert!(decided.is_empty(), "`$o` may be undef where the first test failed: {decided:?}");
}
