//! A reader that asks a value's top types none of its slots
//! (`docs/adr/lazy-right-sides.md`).

use super::*;
use crate::model::witnesses::lazy::FORCED;

fn build(source: &str) -> FileAnalysis {
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// What `ask` answers, and the rows of the slot values it typed.
fn typing<T>(ask: impl FnOnce() -> T) -> (T, Vec<usize>) {
    FORCED.with(|rows| rows.borrow_mut().clear());
    let out = ask();
    (out, FORCED.with(|rows| rows.borrow().iter().copied().collect()))
}

/// A misspelled key of a table of computed values is found, and named with
/// the table's keys, without typing a value.
#[test]
fn a_misspelled_key_types_no_value() {
    let fa = build(
        "use strict; sub made { return { n => 1 } }
my $t = {};
$t->{one} = made();
$t->{two} = made();
$t->{three} = made();
print $t->{tow};
",
    );
    let (typos, typed) = typing(|| fa.closed_shape_key_typos(None));
    let got: Vec<(&str, Vec<String>)> = typos.iter().map(|t| (t.key.as_str(), t.known_keys.clone())).collect();
    assert_eq!(got, [("tow", vec!["one".to_string(), "three".into(), "two".into()])]);
    assert_eq!(typed, [0usize; 0]);
}

/// Whether a key is there says nothing of what it holds.
#[test]
fn a_key_spelled_right_types_no_value() {
    let fa = build(
        "use strict; sub made { return { n => 1 } }
my $t = {};
$t->{one} = made();
$t->{two} = made();
$t->{three} = made();
print $t->{two};
",
    );
    let (typos, typed) = typing(|| fa.closed_shape_key_typos(None));
    assert!(typos.is_empty());
    assert_eq!(typed, [0usize; 0]);
}

/// A key is there where a write below it made it, whatever took it out
/// before, and gone where nothing below it was written after.
#[test]
fn a_key_a_write_below_it_made_is_there() {
    let lacking = |body: &str| {
        let pad: String = (0..8).map(|i| format!("$h{{pad{i}}} = {i};\n")).collect();
        let fa = build(&format!("use strict;\nsub f {{ my ($c, $n) = @_; my %h;\n{pad}{body}\n}}\n"));
        fa.closed_shape_key_typos(None).into_iter().map(|t| t.key).collect::<Vec<_>>()
    };
    let none: [&str; 0] = [];
    assert_eq!(lacking("push @{$h{a}}, 1; print $h{a};"), none);
    assert_eq!(lacking("push @{$h{a}}, 1 if $c; print $h{a};"), none);
    assert_eq!(lacking("$h{a}{b} = 1; $h{a}{c} = 2; print $h{a};"), none);
    assert_eq!(lacking("$h{a} = 1; delete $h{a}; push @{$h{a}}, 1; print $h{a};"), none);
    assert_eq!(lacking("$h{a} = 1; delete $h{a}; push @{$h{a}}, 1 if $c; print $h{a};"), none);
    assert_eq!(lacking("while ($n--) { print $h{a}; push @{$h{a}}, 1; }"), none);
    assert_eq!(lacking("my $s = sub { push @{$h{a}}, 1 }; $s->(); print $h{a};"), none);
    assert_eq!(lacking("push @{$h{b}}, 1; print $h{a};"), ["a"]);
    assert_eq!(lacking("push @{$h{a}}, 1; delete $h{a}; print $h{a};"), ["a"]);
}

/// The same warning on a table a call gives.
#[test]
fn a_misspelled_key_of_a_call_is_found() {
    let fa = build(
        "use strict; sub made { return { n => 1 } }
sub table { my $t = {}; $t->{one} = made(); $t->{two} = made(); return $t }
print table()->{tow};
",
    );
    assert_eq!(fa.projected_key_typos(None).iter().map(|t| t.key.as_str()).collect::<Vec<_>>(), ["tow"]);
}

/// A guard on a table asks whether it is undef.
#[test]
fn a_guard_types_no_value() {
    let fa = build(
        "use strict; sub made { return { n => 1 } }
my $t = {};
$t->{one} = made();
$t->{two} = made();
if (defined $t) { print 1 }
",
    );
    let (found, typed) = typing(|| fa.guard_redundancies(None));
    assert_eq!(found.iter().map(|g| g.verdict.clone()).collect::<Vec<_>>(), [GuardVerdict::AlwaysTrue]);
    assert_eq!(typed, [0usize; 0]);
}

/// `$t` was handed out and `$t->{$k} = made()` may land on any key, so what `x`
/// holds is open and may be that right side. Using `x` as a reference, or
/// writing under it, types nothing: the use is noted on the right side.
#[test]
fn a_use_of_an_open_slot_types_no_value() {
    for through in ["$t->{x}{y} = 1;", "my @l = @{ $t->{x} };", "$t->{x}{y} = 1; push @{ $t->{x} }, 1;"] {
        let fa = build(&format!(
            "use strict; sub made {{ return {{ n => 1 }} }}
my $t = {{}}; my $k = shift; Other::log($t);
$t->{{$k}} = made();
{through}
if (defined $t) {{ print 1 }}
"
        ));
        let (found, typed) = typing(|| fa.guard_redundancies(None));
        assert_eq!(found.iter().map(|g| g.verdict.clone()).collect::<Vec<_>>(), [GuardVerdict::AlwaysTrue], "{through}");
        assert_eq!(typed, [0usize; 0], "{through}");
    }
}

/// `$self` as an argument to a hash's slot does not make the hash an
/// invocant: the hash is defined whoever calls the method.
#[test]
fn a_hash_that_holds_the_invocant_is_defined() {
    let fa = build(
        "package P; use strict;
sub m { my ($self) = @_; my $t = { owner => $self }; if (defined $t) { print 1 } }
1;
",
    );
    assert_eq!(fa.guard_redundancies(None).iter().map(|g| g.verdict.clone()).collect::<Vec<_>>(), [GuardVerdict::AlwaysTrue]);
}

/// The invocant itself is whatever a caller passes.
#[test]
fn a_guard_on_the_invocant_says_nothing() {
    let fa = build("package P; use strict;\nsub m { my ($self) = @_; if (defined $self) { print 1 } }\n1;\n");
    assert!(fa.guard_redundancies(None).is_empty());
}

/// A key the table was made with and then lost is one it lacks.
#[test]
fn a_deleted_key_is_lacking() {
    let fa = build(
        "use strict; my $t = { a => 1, b => 2 };
delete $t->{a};
print $t->{a};
",
    );
    let typos = fa.closed_shape_key_typos(None);
    assert_eq!(typos.iter().map(|t| (t.key.as_str(), t.span.start.row)).collect::<Vec<_>>(), [("a", 2)]);
}

/// Reads of a value that N calls may have written ask one question between
/// them: each call is stepped over once, not once for every key read after it.
#[test]
fn keyed_reads_of_a_handed_out_value_share_their_question() {
    let steps: String = (0..40).map(|i| format!("Other::log($h, {i}); print $h->{{k{i}}};\n")).collect();
    let fa = build(&format!("use strict; sub run {{ my ($h) = @_;\n{steps}}}\n"));
    let _pass = fa.query_pass(None);
    let before = crate::model::witnesses::query_rec_bodies();
    assert!(fa.closed_shape_key_typos(None).is_empty());
    let bodies = crate::model::witnesses::query_rec_bodies() - before;
    assert!(bodies <= 400, "{bodies} attachments reduced");
}
