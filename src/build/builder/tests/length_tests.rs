//! An arm of a choice that counts a list runs only where the list has a
//! length its test lets through (`docs/adr/return-expr.md` §Counts).

use super::*;
use crate::model::file_analysis::format_type_shape;

const PRELUDE: &str = "\
package B;
sub new { bless {}, shift }
package A;
sub one { return @_ == 1 ? $_[0] : {@_} }
sub left { my $c = shift; return @_ == 1 ? $_[0] : {@_} }
sub held { my $c = shift; my $p = @_ == 1 ? $_[0] : {@_}; return $p }
sub rest { my ($c, @r) = @_; return scalar(@r) == 1 ? $r[0] : {@r} }
sub none { return !@_ ? 5 : $_[0] }
sub some { return @_ ? $_[0] : 5 }
sub past { return 1 < @_ ? 'x' : $_[0] }
sub both { my $x = shift; return @_ > 1 && $x ? 'x' : $x }
sub bare { return @_ > 1 ? undef : $_[0] }
sub on { return one(@_) }
sub list { return @_ ? [1, list()] : [] }
";

fn given(body: &str) -> String {
    let fa = build_fa(&format!("{PRELUDE}sub probe {{ {body} }}\n1;\n"));
    fa.sub_return_type_at_arity("probe", None).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

#[test]
fn a_choice_reads_the_arm_the_arguments_count_allows() {
    for (call, gives) in [
        ("one(B->new)", "B"),
        ("one(k => 1)", "{ … }"),
        ("A->left(B->new)", "B"),
        ("A->held(B->new)", "B"),
        ("A->rest(B->new)", "B"),
        ("none(B->new)", "B"),
        ("none()", "Numeric"),
        ("some(B->new)", "B"),
        ("some()", "Numeric"),
        ("past(B->new)", "B"),
        ("past(B->new, 1)", "String"),
        ("both(B->new, 1)", "B"),
        ("bare(B->new)", "B"),
        ("bare(B->new, 1)", "Undef"),
        ("on(B->new)", "B"),
        ("list()", "Sequence<>"),
    ] {
        assert_eq!(given(&format!("return {call};")), gives, "{call}");
    }
}

#[test]
fn any_counted_array_decides_its_choice() {
    for (body, gives) in [
        ("my @x = (B->new, 1); return @x == 2 ? $x[0] : 7;", "B"),
        ("my $x = [B->new, 1]; return @$x == 2 ? $x->[0] : 7;", "B"),
        ("my @x = (1); push @x, B->new; return @x == 1 ? 'x' : $x[1];", "B"),
    ] {
        assert_eq!(given(body), gives, "{body}");
    }
}

/// `@_ > 1 && $x` not holding says nothing of the count: either side may be
/// the false one.
#[test]
fn a_list_of_any_length_reads_both_arms() {
    assert_eq!(given("return both(B->new, 1, 2);"), "String|B");
    assert_eq!(given("my @x = @ARGV; return @x == 1 ? 'x' : 7;"), "Numeric|String");
}
