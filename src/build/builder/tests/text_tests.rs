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
sub kind { my ($x) = @_; return R->new if ref $x eq 'HASH'; return W->new if 'ARRAY' eq ref $x; return 's' if ref $x eq ''; return 7 }
sub kept { my ($x) = @_; my $r = ref $x; return $r eq 'HASH' ? R->new : W->new }
sub other { my ($x) = @_; return R->new if ref $x ne 'HASH'; return W->new }
sub made { my ($x) = @_; bless $x, 'R'; return kind($x) }
sub lent { my ($x) = @_; named_elsewhere($x); return kind($x) }
sub held_in { my ($x) = @_; return R->new if ref $x eq 'HASH' || ref $x eq 'ARRAY'; return W->new }
sub plain { my ($m) = @_; return W->new if $m ne 'r' && $m ne 'R'; return R->new }
sub mixed { my ($m, $n) = @_; return R->new if $m eq 'r' || $n eq 'x'; return W->new }
sub negated { my ($m, $n) = @_; return W->new unless !($m eq 'r' || $n eq 'x'); return R->new }
sub chosen { my ($m, $n) = @_; return $m eq 'r' || $n eq 'x' ? R->new : W->new }
sub crossed { my ($m, $n, $o, $p) = @_; return R->new if ($m eq 'r' || $n eq 'x') && ($o eq 'r' || $p eq 'x'); return W->new }
sub five { my ($m, $n, $o, $p, $q) = @_; return R->new if $m eq 'r' || $n eq 'r' || $o eq 'r' || $p eq 'r' || $q eq 'r'; return W->new }
sub unsaid { my ($m, $n) = @_; return R->new if $m eq 'r' || other_file($n); return W->new }
sub is_ref { my ($x) = @_; return R->new if ref $x; return W->new }
sub no_ref { my ($x) = @_; return W->new if !ref $x; return R->new }
sub get_or_set { my $o = shift; return $o->{x} ||= R->new unless @_; return 's' unless @_ > 1 || ref $_[0]; return $o }
sub known { my ($k) = @_; die 'no' unless $k eq 'a' || $k eq 'b'; return R->new }
";

/// Each of `bodies` is a sub's body, beside what that sub gives. One file
/// holds them all: the subs they call are read once, not once a case.
pub(super) fn each_gives(bodies: &[(impl AsRef<str>, &str)]) {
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
        ("both('r', 'x')", "R"),
        ("mixed('r', 'y')", "R"),
        ("mixed('q', 'x')", "R"),
        ("mixed('q', 'y')", "W"),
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

/// `ref` of a value no code can have blessed says what it refers to.
#[test]
fn a_call_reads_the_ways_what_it_passes_refers_to() {
    each_call_gives(&[
        ("kind({ a => 1 })", "R"),
        ("kind([1])", "W"),
        ("kind('x')", "'s'"),
        ("kind(5)", "'s'"),
        ("kind(undef)", "'s'"),
        ("kind(R->new)", "Numeric|'s'"),
        ("kept({ a => 1 })", "R"),
        ("kept([1])", "W"),
        ("held_in({ a => 1 })", "R"),
        ("held_in([1])", "R"),
        ("held_in('x')", "W"),
        ("other({ a => 1 })", "W"),
        ("other([1])", "R"),
        ("other(rand > 1 ? { a => 1 } : undef)", "R|W"),
        ("kind(rand > 1 ? { a => 1 } : [1])", "R|W"),
    ]);
}

/// Code handed a hash may bless it, so what `ref` gives of it is open.
#[test]
fn a_hash_other_code_was_handed_may_be_an_object() {
    each_gives(&[
        ("return lent({ a => 1 });", "Numeric|R|W|'s'"),
        ("my $h = { a => 1 }; named_elsewhere($h); return kind($h);", "Numeric|R|W|'s'"),
        ("my $h = { a => 1 }; print 1 if $h; return kind($h);", "R"),
        ("return made({ a => 1 });", "Numeric|'s'"),
    ]);
}

/// Past a test that lets no path through, the value it asked about is none.
#[test]
fn a_value_past_a_test_it_fails_is_never() {
    let src = "sub list { my $f = [7]; return 1 unless ref $f eq 'HASH';\n$f; }\nsub text { my $m = 'x'; return 1 unless $m eq 'x';\n$m; }\n";
    let fa = build_fa(src);
    let at = |var: &str, row| fa.inferred_type_via_bag(var, Point::new(row, 0)).as_ref().map(format_type_shape);
    assert_eq!(at("$f", 1).as_deref(), Some("never"));
    assert_eq!(at("$m", 3).as_deref(), Some("'x'"));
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

/// `A || B` that holds is a way through `A` and one through `B`; a call that
/// can take neither never gets there.
#[test]
fn a_call_reads_a_way_either_of_two_tests_lets_by() {
    each_call_gives(&[
        ("negated('q', 'x')", "W"),
        ("negated('q', 'y')", "R"),
        ("chosen('q', 'x')", "R"),
        ("chosen('q', 'y')", "W"),
        ("crossed('r', 'q', 'q', 'x')", "R"),
        ("crossed('r', 'q', 'q', 'y')", "W"),
        ("crossed('q', 'q', 'r', 'x')", "W"),
        // One side that says nothing may always be the one that held.
        ("unsaid('r', 1)", "R"),
        ("unsaid('q', 1)", "R|W"),
        // Past four ways none is told from another.
        ("five('q', 'q', 'q', 'q', 'q')", "R|W"),
        ("five('r', 'q', 'q', 'q', 'q')", "R"),
    ]);
}

/// `ref $x` by itself asks whether it gives any text at all.
#[test]
fn a_call_reads_the_ways_past_a_bare_ref() {
    each_call_gives(&[
        ("is_ref({ a => 1 })", "R"),
        ("is_ref([1])", "R"),
        ("is_ref('x')", "W"),
        ("is_ref(undef)", "W"),
        ("is_ref($ENV{X})", "W"),
        ("is_ref(other_file())", "R|W"),
        ("no_ref({ a => 1 })", "R"),
        ("no_ref('x')", "W"),
    ]);
}

/// A getter and setter in one, as Mojolicious's `stash` is: read with a name
/// it gives the value, and never the object a write gives back.
#[test]
fn a_getter_read_by_name_is_not_its_own_object() {
    each_call_gives(&[
        ("get_or_set(W->new)", "R|…"),
        ("get_or_set(W->new, 'key')", "'s'"),
        ("get_or_set(W->new, key => 1)", "W"),
        ("get_or_set(W->new, { key => 1 })", "W"),
    ]);
}

/// Three subs that call each other, one asking `ref` of what the circle gives:
/// a number at first, then an array too. The string is one that may be
/// anything, not that one beside the empty string of the first round.
#[test]
fn a_ref_string_read_as_its_operand_grows_is_one_string() {
    let fa = build_fa("package P;
sub value {
    return arr() if $ch eq '[';
    return tag() if $ch eq '(';
    return 1;
}
sub arr { while ($ch) { push @$a, value(); return $a if $r } }
sub tag {
    my $tag = value();
    my $val = value();
    die 'x' unless ref $val eq 'ARRAY';
    $tag->THAW('JSON', @$val);
}
1;
");
    let _pass = crate::model::witnesses::FoldMemoScope::enter();
    fa.sub_return_type_at_arity("tag", None);
    let asked = fa.expr_type_at_span(Span { start: Point::new(10, 19), end: Point::new(10, 27) }, None);
    assert!(matches!(&asked, Some(InferredType::RefTagOf { names: None, of: None, .. })), "{asked:?}");
}
