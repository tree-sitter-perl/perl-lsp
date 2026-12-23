//! A signature's default is what the parameter holds where the call leaves
//! the argument out.

use super::*;
use crate::model::file_analysis::format_type_shape;

/// `$v` after `my $v = {call};`, with the subs of `$subs` in view.
fn v(subs: &str, call: &str) -> String {
    let src = format!("package Bar; use feature 'signatures'; sub new {{ bless {{}}, shift }}\n{subs}\nmy $v = {call};\n$v;\n");
    build_fa(&src).inferred_type_via_bag("$v", Point::new(3, 0)).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

#[test]
fn a_default_stands_where_no_argument_is_passed() {
    let subs = "sub f ($k, $d = Bar->new) { $d } sub second ($k, $c = undef, $n = 5) { $n } sub from ($k, $d = $k) { $d } \
                sub count ($k, $n = @$k) { $n } sub rest ($k, $d = 5, @r) { $d } sub m ($self, $d = 5) { $d }";
    for (call, want) in [
        ("f(1)", "Bar"),
        ("f(1, 's')", "String"),
        // Passed, so the default does not run.
        ("f(1, undef)", "Undef"),
        // Two arguments short of the last parameter.
        ("second(1)", "Numeric"),
        ("second(1, 2)", "Numeric"),
        ("second(1, 2, 's')", "String"),
        ("from('s')", "String"),
        ("from('s', 1)", "Numeric"),
        ("count([1])", "Numeric"),
        ("rest(1)", "Numeric"),
        ("rest(1, 's', 3)", "String"),
        ("Bar->new->m", "Numeric"),
        ("Bar->new->m('s')", "String"),
    ] {
        assert_eq!(v(subs, call), want, "{call}");
    }
}

/// `//=` and `||=` read as `//` and `||` of the argument do.
#[test]
fn a_defined_or_default_also_replaces_what_the_test_sends_to_it() {
    let subs = "sub f ($k, $d //= Bar->new) { $d } sub g ($k, $d ||= Bar->new) { $d } \
                sub fw ($k, $a = undef) { my $d = $a // Bar->new; $d } sub gw ($k, $a = undef) { my $d = $a || Bar->new; $d }";
    for args in ["1", "1, undef", "1, 's'", "1, 0"] {
        assert_eq!(v(subs, &format!("f({args})")), v(subs, &format!("fw({args})")), "{args}");
        assert_eq!(v(subs, &format!("g({args})")), v(subs, &format!("gw({args})")), "{args}");
    }
    assert_eq!(v(subs, "f(1)"), "Bar");
    assert_eq!(v(subs, "f(1, undef)"), "Bar");
}

/// A default that dies runs only where the argument is missing.
#[test]
fn a_default_that_dies_leaves_the_sub_running() {
    assert_eq!(v("sub f ($k = die('needed')) { Bar->new }", "f(1)"), "Bar");
    assert_eq!(v("sub f ($k, :$n = die('needed')) { Bar->new }", "f(1, n => 2)"), "Bar");
}

/// It takes nothing from the argument that was passed.
#[test]
fn a_default_that_dies_leaves_the_argument_its_type() {
    for d in ["die('no')", "do { die }", "usage()", "exit"] {
        let sub = format!("sub usage {{ die 'x' }} sub f ($x, $y = {d}) {{ $y }}");
        assert_eq!(v(&sub, "f(1, Bar->new)"), "Bar", "{d}");
        assert_eq!(v(&sub, "f(1)"), "never", "{d}");
    }
}
