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

/// A `last` leaves the arm it sits in, so what follows in the block starts
/// from the paths that did not take it, and what follows the block from all.
#[test]
fn a_jump_out_of_a_block_leaves_the_arms_inside_it() {
    let inside = |body: &str| {
        let src = format!("package Bar; sub new {{ bless {{}}, shift }}\nsub probe {{ my ($f, $g) = @_; my $v; $v = Bar->new if $f; {{ {body}\n$v;\n}}\n$v;\n}}\n");
        build_fa(&src)
    };
    let within = |body: &str| inside(body).inferred_type_via_bag("$v", Point::new(2, 0));
    let past = |body: &str| inside(body).inferred_type_via_bag("$v", Point::new(4, 0));
    let bodies = [
        "last unless $v;",
        "if (!$v) { last }",
        "if (!$g) { last } elsif (!$v) { last }",
        "if (!$v) { if ($g) { last } else { last } }",
        "if (!$v) { $v = 3; last }",
    ];
    check(within, &bodies.map(|b| (b, "Bar")));
    check(past, &[(bodies[0], "Maybe<Bar>"), (bodies[2], "Maybe<Bar>"), (bodies[4], "Numeric|Bar")]);
    // Both ways leave the block, one of them past it: what follows runs.
    check(past, &[("if ($g) { $v = 3; last } else { return }", "Numeric")]);
    // A jump out of an inner block lands inside the outer one's body.
    check(within, &[("{ last if $g; $v = 3; } ", "Maybe<Numeric|Bar>")]);
}

/// An assignment stores once its value is made, so what the value's own
/// constructs did to the variable is gone (`Landings`).
#[test]
fn an_assignment_stands_past_every_construct_in_its_value() {
    check(
        perl,
        &[
            ("$v = do { $v = 5; Bar->new };", "Bar"),
            ("$v = do { my $r = $v; Bar->new };", "Bar"),
            ("my $w = $v = do { $v = 5; Bar->new };", "Bar"),
            ("$v = eval { $v = 5; Bar->new };", "Maybe<Bar>"),
            ("$v = $f ? do { $v = 5; Bar->new } : do { $v = 6; Bar->new };", "Bar"),
            ("$v = Bar->new(do { $v = 5; 1 });", "Bar"),
            ("($v) = do { $v = 5; Bar->new };", "Bar"),
            ("$v = 7 + ($f ? ($v = Bar->new) : 1);", "Numeric"),
            // The assignment is in one arm: past it all, the old value too.
            ("$f and $v = do { $v = 5; Bar->new };", "String|Bar"),
            // A write to a part, or by the construct itself, replaces nothing.
            ("$v = {}; $v->{a} = do { $v = Bar->new; 7 };", "Bar"),
            ("my $w = do { $v = 5; Bar->new };", "Numeric"),
        ],
    );
}
