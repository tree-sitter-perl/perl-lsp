//! What a read of one key of a place answers, where the place is written
//! often enough to be read by its order (`SPAN_ORDER_MIN`): each case is
//! padded with writes of keys nothing reads.

use super::SPAN_ORDER_MIN;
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
    let tree = crate::build::builder::create_parser().parse(&src, None).expect("parse");
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    fa.expr_type_whole(span, None).map_or("nothing".into(), |t| crate::model::file_analysis::format_inferred_type(&t))
}

#[test]
fn a_key_reads_the_write_of_it_past_writes_of_others() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n$h{y} = [];\nk($h{x});", "$h{x}"), "'a'");
}

#[test]
fn a_key_no_path_writes_is_undef() {
    assert_eq!(read("$h{", "my %h;\n$h{y} = [] if $a;\nk($h{x});", "$h{x}"), "Undef");
}

/// Each guarded write joins where its `if` ends; a read of one key goes
/// past the joins of the others.
#[test]
fn a_guarded_write_of_another_key_changes_nothing() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\nif ($a) { $h{y} = [] }\nk($h{x});", "$h{x}"), "'a'");
}

#[test]
fn a_guarded_write_of_the_key_may_not_have_run() {
    assert_eq!(read("$h{", "my %h;\nif ($a) { $h{x} = 'a' }\nif ($b) { $h{y} = [] }\nk($h{x});", "$h{x}"), "Hopefully<'a'>");
}

/// The write is in the arm of an inner `&&`, whose ways out the outer names.
#[test]
fn a_write_in_the_middle_of_a_test_chain_may_not_have_run() {
    assert_eq!(read("$h{", "my %h;\n$a && ($h{x} = 'a') && $c || k($h{x});", "$h{x}"), "Hopefully<'a'>");
}

#[test]
fn a_loop_brings_a_later_write_round_to_an_earlier_read() {
    let body = "my %h;\nfor my $i (@$a) {\nk($h{x});\n$h{x} = 'a'; }\nfor my $i (@$b) { $h{x} = 'b' if $h{x}; }\nk($h{x});";
    assert_eq!(read("$h{", body, "$h{x}"), "Hopefully<'a'|'b'>");
}

/// The write stands before the read in the text, in an arm the read is not
/// in: only the loop brings it there.
#[test]
fn a_loop_brings_a_write_in_another_arm_to_the_read() {
    let body = "my %h;\nwhile (@$b) {\nif ($a) { $h{$k} = [] }\nelsif (defined($h{x})) { 1 } }";
    assert_eq!(read_at("$h{", body, "$h{x}", 3), "Hopefully<ArrayRef>");
}

/// `[l]` written under a guard leaves its container as it was: a hash.
#[test]
fn a_guarded_write_two_keys_down_leaves_the_inner_hash() {
    let body = "my $r = {};\n$r->{h}{m} = [];\nif ($a) { $r->{h}{l} = 'x' }\nmy $v = $r->{h}{l};\nmy $w = $r->{h}{l};";
    assert_eq!(read("$r->{", body, "$r->{h}{l}"), "Hopefully<'x'>");
    assert_eq!(read("$r->{", body, "$r->{h}"), "{ l?: 'x', m: Sequence<> }");
}

#[test]
fn a_whole_write_ends_what_the_keys_held() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n%h = (y => 1);\nk($h{x});", "$h{x}"), "Undef");
}

#[test]
fn a_deleted_key_is_gone_and_a_deleted_key_beside_it_is_not() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n$h{y} = 'b';\ndelete $h{x};\nk($h{x});", "$h{x}"), "Undef");
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n$h{y} = 'b';\ndelete $h{x};\nk($h{y});", "$h{y}"), "'b'");
}

#[test]
fn a_write_through_an_unknown_key_may_be_this_one() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\n$h{$k} = [];\nk($h{x});", "$h{x}"), "ArrayRef|'a'");
}

/// A sub that may run between the write and the read may have written it.
#[test]
fn a_closure_that_writes_the_key_may_have_run() {
    let body = "my %h;\n$h{x} = 'a';\nmy $w = sub { $h{x} = [] };\nmy $v = sub { $h{y} = {} };\nmy $z = $h{x};";
    assert_eq!(read("$h{", body, "$h{x}"), "'a'|…");
}

/// The arm that dies speaks for nothing past the `if`; the value it did not
/// change comes out as it went in.
#[test]
fn an_arm_that_never_comes_back_brings_nothing_out() {
    assert_eq!(read("$h{", "my %h;\n$h{x} = 'a';\nif ($a) { $h{x} = []; die }\nk($h{x});", "$h{x}"), "'a'");
}

/// `$c and $over = …` leaves by a test that says nothing of `$over`: past the
/// `unless` it holds what the call gave, which nothing types, never nothing.
#[test]
fn a_value_no_file_types_comes_out_of_the_test_that_stored_it() {
    let body = "my $over;\nunless ($c and $over = z($c)) { return }\nmy $t = $over->[1]{t};\nmy $s = $over->[1]{s};";
    assert_eq!(read("$over->[1]{", body, "$over->[1]"), "HashRef|…");
}

/// Each push's kind and place, past more pushes and reads than a read keeps
/// spelled out.
#[test]
fn a_long_list_pushed_onto_keeps_every_slot() {
    let body = |value: &str| format!("my @l;\n{}push @l, {value};\nk($l[10]);", "push @l, 1; k($l[0]);\n".repeat(10));
    assert_eq!(read("$h{", &body("'a'"), "$l[10]"), "'a'");
    assert_eq!(read("$h{", &body("[]"), "$l[10]"), "ArrayRef");
    assert_eq!(read("$h{", &format!("{}\nk($l[9]);", body("'a'")), "$l[9]"), "Numeric");
}

/// More right sides land in the one slot than a union keeps kinds: they are
/// typed there, and the kinds that agree are one.
#[test]
fn a_slot_many_computed_writes_reach_holds_their_kinds() {
    let body = |last: &str| format!("my %h;\n{}$h{{$k}} = {last};\nk($h{{x}});", "$h{$k} = lc $c;\n".repeat(8));
    assert_eq!(read("$h{", &body("lc $c"), "$h{x}"), "Hopefully<String>");
    assert_eq!(read("$h{", &body("[]"), "$h{x}"), "Hopefully<ArrayRef|String>");
}

/// A write through a computed key reaches the names that share the value,
/// and none that took a copy before it was made.
#[test]
fn a_computed_write_shows_through_a_shared_name_only() {
    assert_eq!(read("$h{", "my $p = {}; my $q = $p; my $r = { %$p };\n$p->{$k} = 'a';\nk($q->{x});", "$q->{x}"), "Hopefully<'a'>");
    assert_eq!(read("$h{", "my $p = {}; my $q = $p; my $r = { %$p };\n$p->{$k} = 'a';\nk($r->{x});", "$r->{x}"), "Undef");
}

/// A read of a value's class alone goes by the same order, and every `$_` of a
/// file is one place, so any file of some length reads it so. The test on the
/// element says which of the list's classes the call is made on.
#[test]
fn a_test_of_the_topic_says_its_class_in_a_file_that_uses_it_often() {
    let classes = |statement: &str| {
        let pad: String = (0..SPAN_ORDER_MIN).map(|i| format!("sub f{i} {{ $_->seen for @{{$_[0]}} }}\n")).collect();
        let src = format!(
            "package Node; sub new {{ bless {{}}, shift }}\npackage Plan; sub new {{ bless {{ parts => [Plan->new, Node->new] }}, shift }}\n{pad}sub f {{ my $self = shift;\nfor (@{{$self->{{parts}}}}) {{ {statement} }}\n}}\n1;\n"
        );
        let tree = crate::build::builder::create_parser().parse(&src, None).expect("parse");
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        let call = fa.refs().every().find(|r| r.target_name == "level").expect("the call");
        let classes = fa.receiver_classes(call, None, crate::model::file_analysis::ReceiverPolicy::Stated);
        classes.anywhere().collect::<Vec<_>>().join("|")
    };
    assert_eq!(classes("$_->level;"), "Node|Plan");
    assert_eq!(classes("$_->level if $_->isa('Plan');"), "Plan");
    assert_eq!(classes("next unless $_->isa('Plan'); $_->level;"), "Plan");
    assert_eq!(classes("if (ref $_ eq 'Plan') { $_->level }"), "Plan");
}
