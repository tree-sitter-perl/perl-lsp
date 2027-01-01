//! What a test says of a hash or array slot is what a read of the slot gives,
//! stored or passed on (`docs/adr/flow-narrowing.md` §Subjects: variables and places).

use super::*;
use crate::model::file_analysis::format_type_shape;
use crate::model::witnesses::ReadPoint;

const PRELUDE: &str = "\
package Foo;
sub new { bless {}, shift }
sub kid { return 5 }
package main;
";

/// Each `$name` the body of `f($h, $o, @l)` sets, and what it holds at the end
/// of the line that sets it.
fn holds(body: &str, wants: &[(&str, &str)]) {
    let src = format!("{PRELUDE}sub f {{\nmy ($h, $o, @l) = @_;\n{body}\n}}\n");
    let fa = build_fa(&src);
    let wrong: Vec<String> = wants
        .iter()
        .filter_map(|(name, want)| {
            let row = src.lines().position(|l| l.contains(&format!("my {name} = "))).expect("a line sets it");
            let end = ReadPoint::position(tree_sitter::Point::new(row, src.lines().nth(row).unwrap().len()));
            let got = fa.inferred_type_via_bag_ctx(name, end, None).map_or_else(|| "-".into(), |t| format_type_shape(&t));
            (got != *want).then(|| format!("{name}: {got}, not {want}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_tested_slot_stored_is_what_the_test_left() {
    holds(
        "if ($h->{x}->isa('Foo')) {
my $object = $h->{x};
my $passed = same($h->{x});
}
if ($h->{mode} eq 'read') {
my $text = $h->{mode};
}
if (ref $h->{l} eq 'ARRAY') {
my $list = $h->{l};
}
if ($l[0]->isa('Foo')) {
my $first = $l[0];
}
my $untested = $h->{x};
}
sub same { my ($p) = @_; return $p",
        &[("$object", "Foo"), ("$passed", "Foo"), ("$text", "'read'"), ("$list", "ArrayRef"), ("$first", "Foo"), ("$untested", "unknown")],
    );
}

#[test]
fn a_write_ends_what_the_test_said() {
    holds(
        "if ($h->{x}->isa('Foo')) {
$h->{x} = 3;
my $written = $h->{x};
}
if ($h->{y}->isa('Foo')) {
my $l = $h;
$l->{y} = 2;
my $aliased = $h->{y};
}
if ($h->{z}->isa('Foo')) {
delete $h->{z};
my $deleted = $h->{z};
}
if ($h->{w}->isa('Foo')) {
change($h);
my $handed = $h->{w};
}",
        &[("$written", "Numeric"), ("$aliased", "unknown"), ("$deleted", "unknown"), ("$handed", "unknown")],
    );
}

/// The right side of a write reads the slot as it held before the write.
#[test]
fn a_write_reads_what_it_replaces() {
    holds(
        "return unless $h->{x}->isa('Foo');
$h->{x} = $h->{x}->kid;
my $kid = $h->{x};",
        &[("$kid", "Numeric")],
    );
}

/// What a use shows narrows what the container holds there; alone it would
/// answer with less.
#[test]
fn a_use_narrows_what_the_container_holds() {
    holds(
        "my $r = { log => [ Foo->new ], kind => 'x' };
if ($r->{log}) {
my @all = @{ $r->{log} };
my $first = $r->{log}[0];
}
my @seen = @{ $h->{seen} };
my $used = $h->{seen};",
        &[("$first", "Foo|…"), ("$used", "ArrayRef")],
    );
}

/// A test that only rules values out leaves the slot what its container goes
/// on learning of it, past an early return as in the branch it opens.
#[test]
fn a_test_keeps_what_is_learned_after_it() {
    holds(
        "ref $h->{conf} eq 'HASH' or return;
my @names = keys %{ $h->{conf}{names} };
my $past = $h->{conf};
if (ref $h->{opts} eq 'HASH') {
my @set = keys %{ $h->{opts}{set} };
my $in = $h->{opts};
}",
        &[("$past", "{ names?: HashRef|…, … }"), ("$in", "{ set?: HashRef|…, … }")],
    );
}

/// A test an undef passes says nothing of the container a later use makes of
/// that undef.
#[test]
fn a_filled_slot_is_past_the_test_it_failed() {
    let filled = "{ s?: Numeric|…, … }";
    holds(
        "if (!$h->{a}) {
$h->{a}{s} = 5;
my $falsy = $h->{a};
}
unless (defined $h->{b}) {
$h->{b}{s} = 5;
my $undefined = $h->{b};
}
if (!$h->{c}) {
my $before = $h->{c};
push @{ $h->{c} }, 5;
my $pushed = $h->{c};
}
return if $h->{d};
$h->{d}{s} = 5;
my $early = $h->{d};
return if ref $h->{e} eq 'HASH';
$h->{e}{s} = 5;
my $refused = $h->{e};",
        &[("$falsy", filled), ("$undefined", filled), ("$before", "unknown"), ("$pushed", "Sequence<(Numeric|…)…>"), ("$early", filled), ("$refused", filled)],
    );
}

/// The object a method runs on is a guess, for `$_[0]` as for the variable it
/// is unpacked into: a test it passes leaves it, and one it fails tested a
/// value nothing typed.
#[test]
fn a_test_of_the_first_argument_leaves_the_object_it_may_be() {
    for (test, want) in [
        ("return unless $_[0];", "T"),
        ("return unless defined $_[0];", "T"),
        ("return unless ref $_[0];", "T"),
        ("return if ref $_[0] eq 'HASH';", "T"),
        ("return unless ref $_[0] eq 'ARRAY';", "ArrayRef"),
    ] {
        let of = |read: &str| {
            let unpacked = if read == "$s" { "my ($s) = @_; " } else { "" };
            let src = format!("package T;\nsub new {{ my ($c) = @_; return bless {{}}, $c }}\nsub f {{ {unpacked}{}\nmy $z = {read};\n0 }}\n1;\n", test.replace("$_[0]", read));
            let fa = build_fa(&src);
            format_type_shape(&fa.variable_type_whole("$z", ReadPoint::position(tree_sitter::Point::new(4, 0)), None).unwrap())
        };
        assert_eq!([of("$_[0]"), of("$s")], [want, want], "{test}");
    }
}
