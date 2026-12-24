//! What a read of one key of a place answers, where the place is written
//! often enough to be read by its order (`SPAN_ORDER_MIN`): each case is
//! padded with writes of keys nothing reads.

use super::super::SPAN_ORDER_MIN;
use crate::model::file_analysis::Span;
use tree_sitter::Point;

/// The type of `expr` where the last line of `body` reads it, `on` being
/// the variable padded past the read.
fn read(on: &str, body: &str, expr: &str) -> String {
    read_at(on, body, expr, body.lines().count() - 1)
}

/// The type of the last `expr` on line `line` of `body`.
fn read_at(on: &str, body: &str, expr: &str, line: usize) -> String {
    let pad: String = (0..SPAN_ORDER_MIN).map(|i| format!("{on}pad{i}}} = {i};\n")).collect();
    let src = format!("package A;\nsub new {{ bless {{}}, shift }}\nsub f {{ my ($a, $b, $c, $k) = @_;\n{body}\n{pad}}}\n1;\n");
    let row = 3 + line;
    let column = body.lines().nth(line).and_then(|l| l.rfind(expr)).expect("the line reads it");
    let span = Span { start: Point { row, column }, end: Point { row, column: column + expr.len() } };
    let fa = crate::build::builder::build(&crate::build::builder::parse(&src), src.as_bytes());
    fa.expr_type_at_span(span, None).map_or("nothing".into(), crate::model::file_analysis::format_inferred_type)
}

#[test]
fn a_key_reads_the_write_of_it_past_writes_of_others() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n$h{y} = [];\nk($h{x});", "$h{x}"), "TODO1");
}

#[test]
fn a_key_no_path_writes_is_undef() {
    assert_eq!(read("$h{", "my %h;\n$h{y} = [] if $a;\nk($h{x});", "$h{x}"), "TODO2");
}

/// Each guarded write joins where its `if` ends; a read of one key goes
/// past the joins of the others.
#[test]
fn a_guarded_write_of_another_key_changes_nothing() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\nif ($a) { $h{y} = [] }\nk($h{x});", "$h{x}"), "TODO3");
}

#[test]
fn a_guarded_write_of_the_key_may_not_have_run() {
    assert_eq!(read("$h{", "my %h;\nif ($a) { $h{x} = 'a' }\nif ($b) { $h{y} = [] }\nk($h{x});", "$h{x}"), "TODO4");
}

/// The write is in the arm of an inner `&&`, whose ways out the outer names.
#[test]
fn a_write_in_the_middle_of_a_test_chain_may_not_have_run() {
    assert_eq!(read("$h{", "my %h;\n$a && ($h{x} = 'a') && $c || k($h{x});", "$h{x}"), "TODO5");
}

#[test]
fn a_loop_brings_a_later_write_round_to_an_earlier_read() {
    let body = "my %h;\nfor my $i (@$a) {\nk($h{x});\n$h{x} = 'a'; }\nfor my $i (@$b) { $h{x} = 'b' if $h{x}; }\nk($h{x});";
    assert_eq!(read("$h{", body, "$h{x}"), "TODO6");
}

/// The write stands before the read in the text, in an arm the read is not
/// in: only the loop brings it there.
#[test]
fn a_loop_brings_a_write_in_another_arm_to_the_read() {
    let body = "my %h;\nwhile (@$b) {\nif ($a) { $h{$k} = [] }\nelsif (k($h{x})) { 1 } }";
    assert_eq!(read_at("$h{", body, "$h{x}", 3), "TODO7");
}

/// `[l]` written under a guard leaves its container as it was: a hash.
#[test]
fn a_guarded_write_two_keys_down_leaves_the_inner_hash() {
    let body = "my $r = {};\n$r->{h}{m} = [];\nif ($a) { $r->{h}{l} = 'x' }\nk($r->{h}{l});\nk($r->{h}{l});";
    assert_eq!(read("$r->{", body, "$r->{h}{l}"), "TODO8");
    assert_eq!(read("$r->{", body, "$r->{h}"), "TODO9");
}

#[test]
fn a_whole_write_ends_what_the_keys_held() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n%h = (y => 1);\nk($h{x});", "$h{x}"), "TODO10");
}

#[test]
fn a_deleted_key_is_gone_and_a_deleted_key_beside_it_is_not() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n$h{y} = 'b';\ndelete $h{x};\nk($h{x});", "$h{x}"), "TODO11");
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n$h{y} = 'b';\ndelete $h{x};\nk($h{y});", "$h{y}"), "TODO12");
}

#[test]
fn a_write_through_an_unknown_key_may_be_this_one() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n$h{$k} = [];\nk($h{x});", "$h{x}"), "TODO13");
}

/// A sub that may run between the write and the read may have written it.
#[test]
fn a_closure_that_writes_the_key_may_have_run() {
    let body = "my %h;\n$h{x} = 'a';\nmy $w = sub { $h{x} = [] };\nmy $v = sub { $h{y} = {} };\nk($h{x});";
    assert_eq!(read("$h{", body, "$h{x}"), "TODO14");
}

/// The arm that dies speaks for nothing past the `if`; the value it did not
/// change comes out as it went in.
#[test]
fn an_arm_that_never_comes_back_brings_nothing_out() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\nif ($a) { $h{x} = []; die }\nk($h{x});", "$h{x}"), "TODO15");
}
