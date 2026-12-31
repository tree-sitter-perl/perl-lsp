//! A class may overload any operator, so what one gives over an operand that
//! may be an object is a guess.

use super::*;
use crate::model::file_analysis::format_type_shape;

/// What each body returns, each the body of a sub in one file.
fn each_returns(bodies: &[(&str, &str)]) {
    let subs: String = bodies.iter().enumerate().map(|(i, (body, _))| format!("sub probe_{i} {{ my ($x, $y) = @_; {body} }}\n")).collect();
    let fa = build_fa(&subs);
    for (i, (body, gives)) in bodies.iter().enumerate() {
        let given = fa.sub_return_type_at_arity(&format!("probe_{i}"), None).as_ref().map_or_else(|| "-".into(), format_type_shape);
        assert_eq!(given, *gives, "{body}");
    }
}

#[test]
fn an_operator_over_what_may_be_an_object_is_a_guess() {
    each_returns(&[
        ("return $x + 1", "Numeric|…"),
        ("return 2 * $x", "Numeric|…"),
        ("return $x . 'a'", "String|…"),
        ("return $x x 3", "String|…"),
        ("return $x == $y", "Bool|…"),
        ("return $x eq 'a'", "Bool|…"),
        ("return $x <=> $y", "Numeric|…"),
        ("return !$x", "Bool|…"),
        ("return abs($x)", "Numeric|…"),
        ("return sqrt $x", "Numeric|…"),
        ("$x |= $y; return $x", "Numeric|String|…"),
        ("my $n = $x * 256; $n |= $y; return $n", "Numeric|…"),
        ("$x += 1; return $x", "Numeric|…"),
        ("$x .= 'a'; return $x", "String|…"),
        ("$x++; return $x", "Numeric|…"),
        // A sum is an operand like any other.
        ("return ($x + 1) * 2", "Numeric|…"),
        // No class overloads `=~`.
        ("return $x =~ /a/", "Bool"),
    ]);
}

#[test]
fn an_operator_over_plain_operands_is_what_it_makes() {
    each_returns(&[
        ("return 1 + 2 * 3", "Numeric"),
        ("return 'a' . \"b$x\" . 'c'", "String"),
        ("return @_ + 1", "Numeric"),
        ("return $#_ - 1", "Numeric"),
        ("return @$x . 'a'", "String"),
        ("return length($x) * 2", "Numeric"),
        ("return int(rand(6)) + 1", "Numeric"),
        ("my $v = -1 + 2; return $v", "Numeric"),
        ("return '-' x 20", "String"),
        ("return !defined $x", "Bool"),
        ("return $x =~ /a/ ? $1 . 'b' : 'c'", "String"),
        ("return $0 . '.log'", "String"),
        ("my $v = 6; $v |= 3; return $v", "Numeric"),
    ]);
}

/// `length` here is the file's own sub, put in the builtin's place, and hands
/// back what it was given.
#[test]
fn a_sub_in_a_builtins_place_may_give_an_object() {
    let fa = build_fa("use subs 'length'; sub length { return shift } sub probe { my ($x) = @_; return length($x) + 1 }");
    let given = fa.sub_return_type_at_arity("probe", None);
    assert_eq!(given.as_ref().map(format_type_shape).as_deref(), Some("Numeric|…"));
}
