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

/// A key spelled right types its own value and none beside it.
#[test]
fn a_key_types_its_own_value_alone() {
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
    assert_eq!(typed, [3], "only the write of `two`");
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
