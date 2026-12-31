//! An expression run once per element (`map EXPR, LIST`, `grep EXPR, LIST`,
//! `EXPR for LIST`) reads `$_` as the element, as a block in its place does.

use super::*;
use crate::model::file_analysis::format_type_shape;

const CLASS: &str = "package A;\nsub new { bless {}, shift }\nsub nm { 'x' }\npackage main;\n";

/// What `probe`, whose body is `body`, returns.
fn returns(body: &str) -> String {
    let fa = build_fa(&format!("{CLASS}sub probe {{ my ($u) = @_; {body} }}\n"));
    fa.sub_return_type_at_arity("probe", None).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

#[test]
fn the_topic_is_the_element() {
    for (body, gives) in [
        ("my @m = map $_->nm, A->new; return $m[0]", "'x'"),
        ("my @m = map $_, 1, 2; return $m[0]", "Numeric"),
        ("my $s; $s = $_ for (A->new); return $s", "Maybe<A>"),
        // What `$_` held around the pass says nothing of it.
        ("$_ = undef; my @m = map $_->nm, A->new; return $m[0]", "'x'"),
        ("$_ = undef; my $s; $s = $_ for (A->new); return $s", "Maybe<A>"),
        // The inner list's element, not the outer one's.
        ("my @m = map $_, map $_->nm, A->new; return $m[0]", "'x'"),
    ] {
        assert_eq!(returns(body), gives, "{body}");
    }
}

#[test]
fn a_grep_expression_hands_on_what_it_proves() {
    for body in ["my @m = grep $_->isa('A'), @$u; return $m[0]", "my @m = grep { $_->isa('A') } @$u; return $m[0]"] {
        assert_eq!(returns(body), "Hopefully<A>", "{body}");
    }
}

/// A `my` in the expression is the enclosing scope's: `$z` is in sight after.
#[test]
fn a_pass_declares_nothing_of_its_own() {
    assert_eq!(returns("my @m = map +(my $z = $_), 'x'; return $z"), "'x'");
}
