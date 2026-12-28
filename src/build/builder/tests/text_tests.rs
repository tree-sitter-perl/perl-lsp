//! A way that runs only for some texts is read by the calls that pass one of
//! them (`docs/adr/return-expr.md` §Tests).

use super::*;
use crate::model::file_analysis::format_type_shape;

const PRELUDE: &str = "\
package R;
sub new { bless {}, shift }
package W;
sub new { bless {}, shift }
package A;
sub early { my ($m) = @_; return R->new if $m eq 'read'; return W->new if $m eq 'write'; die 'bad mode' }
sub chain { my ($m) = @_; if ($m eq 'read') { return R->new } elsif ('write' eq $m) { return W->new } else { return 7 } }
sub pick { my ($m) = @_; return $m eq 'read' ? R->new : W->new }
sub barring { my ($m) = @_; return W->new unless $m eq 'read'; return R->new }
sub differs { my ($m) = @_; return W->new if $m ne 'read'; return R->new }
sub any { my ($m) = @_; return R->new if $m eq 'r' || $m eq 'R'; return W->new }
sub both { my ($m, $n) = @_; return R->new if $m eq 'r' && $n eq 'x'; return W->new }
sub held { my ($m) = @_; my $o; if ($m eq 'read') { $o = R->new } else { $o = W->new } return $o }
sub slot { my ($h) = @_; return R->new if $h->{mode} eq 'read'; return W->new }
sub named { my (%a) = @_; return R->new if $a{mode} eq 'read'; return W->new }
sub on { my ($x) = @_; return early($x) }
sub after { my ($m) = @_; $m = 'write'; return R->new if $m eq 'read'; return W->new }
sub counted { return 's' if @_ == 1; return R->new if $_[1] eq 'read'; return W->new }
sub each_of { for my $t (@_) { return R->new if $t eq 'r' } return W->new }
sub shifted { my @l = @_; while (defined(my $t = shift @l)) { return R->new if $t eq 'r' } return W->new }
sub turned { my ($t) = @_; for (1, 2) { return R->new if $t eq 'r'; $t = 'r' } return W->new }
sub plain { my ($m) = @_; return W->new if $m ne 'r' && $m ne 'R'; return R->new }
sub mixed { my ($m, $n) = @_; return R->new if $m eq 'r' || $n eq 'x'; return W->new }
sub known { my ($k) = @_; die 'no' unless $k eq 'a' || $k eq 'b'; return R->new }
";

/// Each of `bodies` is a sub's body, beside what that sub gives. One file
/// holds them all: the subs they call are read once, not once a case.
fn each_gives(bodies: &[(impl AsRef<str>, &str)]) {
    let probes: String = bodies.iter().enumerate().map(|(i, (body, _))| format!("sub probe_{i} {{ {} }}\n", body.as_ref())).collect();
    let fa = build_fa(&format!("{PRELUDE}{probes}1;\n"));
    for (i, (body, gives)) in bodies.iter().enumerate() {
        let given = fa.sub_return_type_at_arity(&format!("probe_{i}"), None).as_ref().map_or_else(|| "-".into(), format_type_shape);
        assert_eq!(given, *gives, "{}", body.as_ref());
    }
}

/// What each of `calls` gives where a sub returns it.
fn each_call_gives(calls: &[(&str, &str)]) {
    let bodies: Vec<_> = calls.iter().map(|(call, gives)| (format!("return {call};"), *gives)).collect();
    each_gives(&bodies);
}

#[test]
fn a_call_reads_the_ways_its_text_reaches() {
    each_call_gives(&[
        ("early('read')", "R"),
        ("early('write')", "W"),
        ("early('nope')", "-"),
        ("chain('read')", "R"),
        ("chain('write')", "W"),
        ("chain('nope')", "Numeric"),
        ("pick('read')", "R"),
        ("pick('write')", "W"),
        ("barring('read')", "R"),
        ("barring('write')", "W"),
        ("differs('read')", "R"),
        ("differs('write')", "W"),
        ("any('r')", "R"),
        ("any('R')", "R"),
        ("any('x')", "W"),
        ("plain('r')", "R"),
        ("plain('R')", "R"),
        ("plain('x')", "W"),
        // Which of two strings let it by is not said: both ways are read.
        ("both('r', 'x')", "R|W"),
        ("mixed('r', 'y')", "R"),
        ("mixed('q', 'y')", "R|W"),
        ("both('r', 'y')", "W"),
        ("both('q', 'x')", "W"),
        ("held('read')", "R"),
        ("held('write')", "W"),
        ("slot({ mode => 'read' })", "R"),
        ("slot({ mode => 'write' })", "W"),
        ("named(mode => 'read')", "R"),
        ("named(mode => 'write')", "W"),
        ("on('read')", "R"),
        ("after('read')", "W"),
        ("counted(1)", "'s'"),
        ("counted(1, 'read')", "R"),
        ("counted(1, 'write')", "W"),
        ("known('a')", "R"),
        ("known('c')", "-"),
        ("early(undef)", "-"),
        ("pick()", "W"),
    ]);
}

/// A test inside a loop reads what any round tests, and the loop may run no
/// round at all: the way past it stays open.
#[test]
fn a_test_in_a_loop_reads_what_every_round_tests() {
    each_call_gives(&[
        ("each_of()", "W"),
        ("each_of('r')", "R|W"),
        ("each_of('w')", "W"),
        ("each_of('w', 'r')", "R|W"),
        ("shifted()", "W"),
        ("shifted('w')", "W"),
        ("shifted('w', 'r')", "R|W"),
        ("turned('w')", "R|W"),
    ]);
}

/// A text nothing fixes may be any of them.
#[test]
fn an_unknown_text_reads_every_way() {
    each_gives(&[
        ("return early($ENV{MODE});", "R|W"),
        ("return early(\"$ENV{MODE}\");", "R|W"),
        ("return early(rand > 1 ? 'read' : 'write');", "R|W"),
        ("return early(rand > 1 ? 'read' : 'nope');", "R"),
        ("return early(lc 'READ');", "R|W"),
        ("return early(5);", "R|W"),
    ]);
}

/// Each test waits for the one above it, so the last of forty is read
/// through all of them, once each.
#[test]
fn a_call_reads_through_every_test_above_its_way_once() {
    let ways: String = (1..=40).map(|i| format!("return {{ k{i} => 's' }} if $m eq 'k{i}'; ")).collect();
    let fa = build_fa(&format!("package A;\nsub far {{ my ($m) = @_; {ways}return 0 }}\nsub last_one {{ my $r = far('k40'); return $r->{{k40}} }}\nsub none {{ my $r = far('none'); return $r }}\n1;\n"));
    let given = |sub: &str| fa.sub_return_type_at_arity(sub, None).as_ref().map(format_type_shape);
    assert_eq!(given("last_one").as_deref(), Some("'s'"));
    assert_eq!(given("none").as_deref(), Some("Numeric"));
}
