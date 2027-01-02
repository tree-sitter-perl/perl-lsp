//! A class may overload any operator, so what one gives over an operand that
//! may be an object is a guess.

use super::*;
use crate::model::file_analysis::{format_type_shape, Beside};

/// What may stand beside the type's known arms.
fn beside(t: &InferredType) -> Option<Beside> {
    match t {
        InferredType::Open(_, by) => Some(*by),
        _ => None,
    }
}

/// What each body returns, as a person is shown it, each the body of a sub in
/// one file; and whether it is known to be no more than that.
fn each_returns(may_be: Option<Beside>, bodies: &[(&str, &str)]) {
    let subs: String = bodies.iter().enumerate().map(|(i, (body, _))| format!("sub probe_{i} {{ my ($x, $y) = @_; {body} }}\n")).collect();
    let fa = build_fa(&subs);
    for (i, (body, gives)) in bodies.iter().enumerate() {
        let given = fa.sub_return_type_at_arity(&format!("probe_{i}"), None).expect("a type");
        assert_eq!((format_type_shape(&given).as_str(), beside(&given)), (*gives, may_be), "{body}");
    }
}

#[test]
fn an_operator_over_what_may_be_an_object_is_a_guess() {
    each_returns(Some(Beside::Overload), &[
        ("return $x + 1", "Numeric"),
        ("return 2 * $x", "Numeric"),
        ("return $x . 'a'", "String"),
        ("return $x x 3", "String"),
        ("return $x == $y", "Bool"),
        ("return $x eq 'a'", "Bool"),
        ("return $x <=> $y", "Numeric"),
        ("return !$x", "Bool"),
        ("return abs($x)", "Numeric"),
        ("return sqrt $x", "Numeric"),
        ("$x |= $y; return $x", "Numeric|String"),
        ("my $n = $x * 256; $n |= $y; return $n", "Numeric"),
        ("$x += 1; return $x", "Numeric"),
        ("$x .= 'a'; return $x", "String"),
        ("$x++; return $x", "Numeric"),
        // A sum is an operand like any other.
        ("return ($x + 1) * 2", "Numeric"),
        // A use of it as text or a number says no more of the object.
        ("my $n = $x + 1; my $t = \"$n\"; return $n", "Numeric"),
        // Undef stays beside it.
        ("my $n; $n = $x + 1 if $y; return $n", "Maybe<Numeric>"),
    ]);
}

#[test]
fn an_operator_over_plain_operands_is_what_it_makes() {
    each_returns(None, &[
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
        // No class overloads `=~`.
        ("return $x =~ /a/", "Bool"),
        ("return $0 . '.log'", "String"),
        ("my $v = 6; $v |= 3; return $v", "Numeric"),
    ]);
}

/// Texts and numbers are no objects, however they came to be operands. A
/// reference may be blessed where this file does not see it.
#[test]
fn an_operator_asks_what_its_operands_hold() {
    each_returns(None, &[
        ("my $c = 'import'; return 'by ' . $c", "String"),
        ("my $c = $y ? 'a' : 2; return $c . 'b'", "String"),
        ("my $c = 'b' . length($x); my $d = 'a' . $c; return $d", "String"),
        ("my $n = 2; $n *= 3; return $n", "Numeric"),
        ("my $n; $n = 2 if $y; return $n + 1", "Numeric"),
    ]);
    each_returns(Some(Beside::Overload), &[
        ("my $c = $y ? 'a' : $x; return $c . 'b'", "String"),
        ("my $o = bless {}, 'Date'; return $o + 1", "Numeric"),
        ("my $h = {}; keep($h); return $h . 'b'", "String"),
    ]);
}

/// `length` here is the file's own sub, put in the builtin's place, and hands
/// back what it was given.
#[test]
fn a_sub_in_a_builtins_place_may_give_an_object() {
    let fa = build_fa("use subs 'length'; sub length { return shift } sub probe { my ($x) = @_; return length($x) + 1 }");
    let given = fa.sub_return_type_at_arity("probe", None);
    assert_eq!(given, Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Overload)));
}

/// A test that passes every reference leaves a plain scalar of what an
/// overload may give, as it does of a value nothing names, so a loop that
/// brings an unknown in later widens what an earlier round read.
#[test]
fn a_failed_reference_test_closes_what_an_overload_may_give() {
    each_returns(None, &[
        ("my $r = $x + $y; if (!ref $r) { return $r } return 1", "Numeric|String"),
        (
            "my $r = $x + $y; my $k = 1; my $p = 1; while (shift @_) { if (!ref $r) { $k = $r } $r = $p; $p = $_[0]; $p = $k if @_ > 3 } return $k",
            "Hopefully<Maybe<Numeric|String>>",
        ),
    ]);
}

/// A value nothing names is still shown as one beside what an operator gives.
#[test]
fn an_unknown_beside_an_operator_is_shown() {
    each_returns(Some(Beside::Anything), &[
        ("my $n = $x + 1; $n = unknown() if $y; return $n", "Numeric|…"),
        ("return $y ? $x + 1 : unknown()", "Numeric|…"),
        ("my $n; $n = $x + 1 if $y; $n = unknown() if $x; return $n", "Numeric|…"),
    ]);
}

/// What an overload may give is said beside undef, and swallowed by a value
/// that may be anything, whichever is met first.
#[test]
fn an_unknown_swallows_what_an_overload_leaves_beside_undef() {
    use crate::model::file_analysis::{join, Unordered};
    use InferredType as T;
    let number = T::Open(Box::new(T::Numeric), Beside::Overload);
    let maybe = T::Open(Box::new(T::Optional(Box::new(T::Numeric))), Beside::Overload);
    let anything = T::Open(Box::new(T::Numeric), Beside::Anything);
    for (a, b, both) in [
        (&number, &T::Numeric, &number),
        (&number, &T::Undef, &maybe),
        (&maybe, &T::Unknown, &anything),
        (&anything, &maybe, &anything),
        (&anything, &T::Undef, &anything),
    ] {
        assert_eq!((&join(a, b, &Unordered), &join(b, a, &Unordered)), (both, both), "{a:?}, {b:?}");
    }
}
