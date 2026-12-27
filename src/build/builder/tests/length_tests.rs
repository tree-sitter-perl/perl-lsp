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

/// Each `return` a count test guards, and what comes after it, is read only
/// by the calls that reach it; `f` is called with `args`.
#[test]
fn a_return_under_a_count_test_is_read_by_the_calls_that_reach_it() {
    let fa = |body: &str, args: &str| {
        let fa = build_fa(&format!("package B;\nsub new {{ return bless {{}}, shift }}\npackage A;\nsub f {{ {body} }}\nsub t {{ return f({args}) }}\n1;\n"));
        fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    let chain = "if (@_ == 0) { return 1 } elsif (@_ == 1) { return 's' } return B->new";
    let nested = "if (@_ > 1) { return 1 if @_ == 2; return 's' } return B->new";
    let falls_out = "if (@_ > 1) { return 1 if @_ == 2; } return B->new";
    let as_tail = "if (@_ == 1) { 's' } else { 1 }";
    let other_list = "my @x = (1, 2); return 's' if @x == 2; return 1";
    let other_test = "if (@_ == 1) { return 1 if $main::x; } elsif (@_ == 2) { return 's' } return B->new";
    for (body, args, gives) in [
        (chain, "", "Numeric"),
        (chain, "1", "String"),
        (chain, "1, 2", "B"),
        (nested, "1", "B"),
        (nested, "1, 2", "Numeric"),
        (nested, "1, 2, 3", "String"),
        // A `return` inside a block says nothing below the block.
        (falls_out, "1, 2", "Numeric|B"),
        (falls_out, "1, 2, 3", "B"),
        (as_tail, "1", "String"),
        (as_tail, "", "Numeric"),
        (other_list, "", "String"),
        (other_test, "1", "Numeric|B"),
    ] {
        assert_eq!(fa(body, args), gives, "{body} called with ({args})");
    }
}

/// What a write under a count test leaves is read past the test only by the
/// calls that reach it; `f` is called with `args`. An `||` that holds says
/// nothing of either side, so that way stays open.
#[test]
fn a_write_under_a_count_test_is_read_by_the_calls_that_reach_it() {
    let fa = |body: &str, args: &str| {
        let fa = build_fa(&format!("package B;\nsub new {{ return bless {{}}, shift }}\npackage A;\nsub f {{ my $x = B->new; {body} return $x }}\nsub t {{ return f({args}) }}\n1;\n"));
        fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    let both = "if (@_ == 1) { $x = 's' } else { $x = 1 }";
    let one = "if (@_ == 1) { $x = 's' }";
    let modifier = "$x = 's' if @_ > 1;";
    let short = "@_ == 1 and $x = 's';";
    let unless = "$x = 's' unless @_;";
    let chain = "if (@_ == 0) { $x = 's' } elsif (@_ == 1) { $x = 1 } else { $x = [] }";
    let nested = "if (@_) { $x = 's'; if (@_ == 2) { $x = 1 } }";
    let shifted = "shift; if (@_) { $x = 's' }";
    let gated = "if (@_ == 1) { $x = 's'; elsewhere() }";
    let either = "@_ == 0 || @_ == 1 || @_ == 2 || ($x = 's');";
    let all = "@_ > 0 and @_ > 1 and @_ < 4 and $x = 's';";
    let whole = "if (@_ == 0 || @_ == 1 || @_ == 2) { $x = 1 } else { $x = 's' }";
    for (body, args, gives) in [
        (both, "1", "String"),
        (both, "1, 2", "Numeric"),
        (one, "1", "String"),
        (one, "", "B"),
        (modifier, "1", "B"),
        (modifier, "1, 2", "String"),
        (short, "1", "String"),
        (short, "", "B"),
        (unless, "", "String"),
        (unless, "1", "B"),
        (chain, "", "String"),
        (chain, "1", "Numeric"),
        (chain, "1, 2", "Sequence<>"),
        (nested, "", "B"),
        (nested, "1", "String"),
        (nested, "1, 2", "Numeric"),
        (shifted, "1", "B"),
        (shifted, "1, 2", "String"),
        (gated, "1", "String"),
        (gated, "", "B"),
        (either, "", "B"),
        (either, "1", "B"),
        (either, "1, 2", "B"),
        (either, "1, 2, 3", "String|B"),
        (all, "", "B"),
        (all, "1", "B"),
        (all, "1, 2", "String|B"),
        (all, "1, 2, 3, 4", "B"),
        (whole, "1", "Numeric"),
        (whole, "1, 2, 3", "Numeric|String"),
    ] {
        assert_eq!(fa(body, args), gives, "{body} called with ({args})");
    }
}

/// A list no value counts leaves both ways in, and so does one that may have
/// grown since it was empty.
#[test]
fn a_write_under_a_count_of_an_unknown_length_leaves_both_ways() {
    let fa = |body: &str| {
        let fa = build_fa(&format!("sub f {{ my ($in) = @_; {body} }}\n1;\n"));
        fa.sub_return_type_at_arity("f", None).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    for (body, gives) in [
        ("my $x = 1; $x = 's' if @$in; return $x", "Numeric|String"),
        ("my ($x, @l) = (1); for (@$in) { push @l, $_ } $x = 's' if @l; return $x", "Numeric|String"),
        ("my ($x, @l) = (1); fill(\\@l); $x = 's' if @l; return $x", "Numeric|String"),
        ("my ($x, @l) = (1); push @l, 2; $x = 's' if @l; return $x", "String"),
    ] {
        assert_eq!(fa(body), gives, "{body}");
    }
}
