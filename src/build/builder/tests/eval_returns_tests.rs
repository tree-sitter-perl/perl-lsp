//! A `return` in an `eval BLOCK` ends the eval: its value is one of the
//! eval's, control goes on past the block, and the sub around it returns
//! nothing there (`docs/adr/cfg-tier.md` §Try).

use super::*;
use crate::model::file_analysis::format_type_shape;

/// `$v` at the end of `sub probe`'s `body`, where `$n` is a parameter.
fn v_after(body: &str) -> String {
    let src = format!("package Foo; sub new {{ bless {{}}, shift }}\npackage main;\nsub probe {{ my ($n) = @_; {body}\n$v;\n}}\n");
    build_fa(&src).inferred_type_via_bag("$v", Point::new(3, 0)).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

fn check(cases: &[(&str, &str)]) {
    let bad: Vec<String> =
        cases.iter().filter_map(|&(body, want)| Some(v_after(body)).filter(|got| got != want).map(|got| format!("{body}\n  {got}, not {want}"))).collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn a_returned_value_is_one_of_the_evals() {
    check(&[
        ("my $v = eval { return Foo->new };", "Maybe<Foo>"),
        ("my $v = eval { return Foo->new if $n; undef };", "Maybe<Foo>"),
        ("my $v = eval { return 's' if $n; 3 };", "Maybe<Numeric|String>"),
        ("my $v = eval { if ($n) { return Foo->new } return };", "Maybe<Foo>"),
        // A `do` in it is no eval: its `return` ends the eval too.
        ("my $v = eval { die 'x' if $n; do { return Foo->new } };", "Maybe<Foo>"),
        // The inner eval's return is the inner one's.
        ("my $v = eval { my $w = eval { return 's' }; 3 };", "Maybe<Numeric>"),
        // A callable's return is its own.
        ("my $v = eval { my $f = sub { return 's' }; 3 };", "Maybe<Numeric>"),
        // An end nothing states a value for may be anything.
        ("my $v = eval { return Foo->new if $n; for my $i (1) { g() } };", "Foo|…"),
        // One value is asked of the eval, so of each way out of it: a
        // count, or undef where the block dies.
        ("my @l = (1, 2); my $v = eval { return @l };", "Maybe<Numeric>"),
        ("my @l = (1, 2); my $v = eval { @l };", "Maybe<Numeric>"),
    ]);
}

#[test]
fn control_goes_on_past_the_eval() {
    check(&[
        ("my $v; my $ok = eval { $v = Foo->new; return 1 };", "Maybe<Foo>"),
        ("my $v = 's'; eval { $v = Foo->new; return };", "String|Foo"),
        ("my $v = 's'; eval { if ($n) { $v = Foo->new; return 1 } $v = 3; };", "Numeric|String|Foo"),
        ("my $v = 's'; eval { if ($n) { return } $v = 3 };", "Numeric|String"),
        // The construction may die before the write, so `'s'` stays.
        // A loop control statement passes through to the loop around.
        ("my $v = 's'; for my $i (1, 2) { eval { $v = 3; next if $n; $v = Foo->new; } }", "Numeric|String|Foo"),
    ]);
}

#[test]
fn the_sub_around_returns_nothing_there() {
    let fa = build_fa("sub f { eval { return 's' }; return 1 }\nsub g { eval { return 1 }; die 'x' }\nsub h { return 1 }\n");
    assert_eq!(fa.sub_return_type_at_arity("f", None), Some(InferredType::Numeric));
    let completes = |name: &str| {
        let sid = fa.symbols().iter().find(|s| s.name == name && matches!(s.kind, SymKind::Sub)).unwrap().id;
        fa.symbol_ends(sid).contains(crate::model::witnesses::Ends::COMPLETES)
    };
    assert!(!completes("g"), "the eval's return comes back to `g`, which dies");
    assert!(completes("h"));
}

/// An `eval` that ends a sub hands on what it returns.
#[test]
fn an_eval_that_ends_a_sub_gives_the_sub_its_returns() {
    let fa = build_fa("package Foo; sub new { bless {}, shift }\npackage main;\nsub f { eval { return Foo->new } }\n");
    assert_eq!(fa.sub_return_type_at_arity("f", None).as_ref().map(format_type_shape).as_deref(), Some("Maybe<Foo>"));
}

/// What a caller asks of the sub, it asks of each way out of the `eval`:
/// an array is its count where one value is asked.
#[test]
fn each_way_out_of_a_returned_eval_reads_by_what_is_asked() {
    let asked = |body: &str, as_list: bool| {
        let read = if as_list { "my @v = f(); my $v = \\@v;" } else { "my $v = f();" };
        let src = format!("package Foo; sub new {{ bless {{}}, shift }}\npackage main;\nsub f {{ my ($n) = @_; my @l = (1, 2); {body} }}\nsub probe {{ {read}\n$v;\n}}\n");
        build_fa(&src).inferred_type_via_bag("$v", Point::new(4, 0)).as_ref().map_or_else(|| "-".into(), format_type_shape)
    };
    let mixed = "eval { return Foo->new if $n; @l }";
    for body in [
        format!("return {mixed};"),
        format!("{mixed}"),
        format!("return do {{ {mixed} }};"),
        format!("return $n ? undef : {mixed};"),
    ] {
        assert_eq!(asked(&body, false), "Maybe<Numeric|Foo>", "{body}");
    }
    assert_eq!(asked("return eval { @l };", false), "Maybe<Numeric>", "a die leaves undef");
    assert_eq!(asked("return $n ? 's' : $n ? 's' : @l;", false), "Numeric|String", "a chain's last arm");
    assert_eq!(asked(&format!("return {mixed};"), true), "Sequence<(Numeric|Foo|…)…>");
}
