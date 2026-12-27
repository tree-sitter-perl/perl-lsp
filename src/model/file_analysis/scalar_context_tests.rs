//! An expression in a slot that asks for one value is read through the
//! scalar operator, the one the `scalar` builtin spells; only a call to a
//! sub takes the demand itself (`docs/adr/return-expr.md` §Demand).

use super::*;
use crate::index::module_index::ModuleIndex;
use tree_sitter::{Parser, Point};

fn parse(source: &str) -> FileAnalysis {
    let mut parser = Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// The type `var` holds on the line after the line holding `needle`.
fn type_after(src: &str, needle: &str, var: &str) -> Option<InferredType> {
    let fa = parse(src);
    let byte = src.find(needle).unwrap_or_else(|| panic!("{needle:?} not in source"));
    let row = src[..byte].matches('\n').count();
    let idx = ModuleIndex::new_for_test();
    fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point::new(row + 1, 0)), Some(&idx))
}

/// `line` after a prelude holding `@s` (strings) and `%h`, typed at `var`.
fn one(line: &str, var: &str) -> Option<InferredType> {
    let src = format!("my @s = ('a', 'b');\nmy %h = (k => 1);\nmy $c = 1;\n{line}\n1;\n");
    type_after(&src, line, var)
}

const N: Option<InferredType> = Some(InferredType::Numeric);
const S: Option<InferredType> = Some(InferredType::String);

#[test]
fn an_array_or_hash_read_as_one_value_is_its_count() {
    assert_eq!(one("my $n = @s;", "$n"), N);
    assert_eq!(one("my $n = %h;", "$n"), N);
    assert_eq!(one("my $n = scalar(@s);", "$n"), N);
}

#[test]
fn a_comma_list_read_as_one_value_is_its_last_slot() {
    assert_eq!(one("my $x = (1, 'a');", "$x"), Some(InferredType::text("a")));
    assert_eq!(one("my $x = ('a', @s);", "$x"), N);
}

#[test]
fn a_list_assignment_read_as_one_value_is_the_count_of_its_right_side() {
    assert_eq!(one("my $n = () = 'abc' =~ /b/g;", "$n"), N);
    assert_eq!(one("my $n = (my @b = ('x', 'y'));", "$n"), N);
    // The target still holds the list.
    let b = one("my $n = (my @b = ('x', 'y'));", "@b");
    assert!(matches!(b, Some(InferredType::Sequence(_))), "{b:?}");
}

#[test]
fn a_do_or_eval_block_read_as_one_value_reads_its_last_statement_as_one() {
    assert_eq!(one("my $n = do { 1; grep { $_ } @s };", "$n"), N);
    // A die leaves undef, as in any other `eval`.
    assert_eq!(one("my $r = eval { reverse @s };", "$r"), Some(InferredType::Optional(Box::new(InferredType::String))));
    assert_eq!(one("my $x = do { 'x' };", "$x"), Some(InferredType::text("x")));
    let list = one("my @l = do { grep { $_ } @s };", "@l");
    assert!(matches!(list, Some(InferredType::Sequence(_))), "{list:?}");
}

#[test]
fn a_builtin_read_as_one_value_gives_its_tables_scalar_column() {
    for line in [
        "my $x = grep { $_ } @s;",
        "my $x = map { $_ } @s;",
        "my $x = keys %h;",
        "my $x = values %h;",
        "my $x = split /,/, 'a,b';",
        "my $x = scalar(grep { $_ } @s);",
    ] {
        assert_eq!(one(line, "$x"), N, "{line}");
    }
    for line in ["my $x = reverse @s;", "my $x = scalar(reverse @s);", "my $x = localtime;"] {
        assert_eq!(one(line, "$x"), S, "{line}");
    }
    assert_eq!(one("my $x = stat 'f';", "$x"), Some(InferredType::Bool));
    // Perl leaves `sort` read as one value undefined.
    assert_eq!(one("my $x = sort @s;", "$x"), None);
}

#[test]
fn the_arms_of_a_choice_and_a_short_circuit_take_its_one_value_read() {
    assert_eq!(one("my $x = $c ? grep { $_ } @s : 0;", "$x"), N);
    assert_eq!(one("my $x = @s || 0;", "$x"), N);
}

#[test]
fn an_element_write_stores_its_value_read_as_one() {
    assert_eq!(one("$h{n} = grep { $_ } @s; my $v = $h{n};", "$v"), N);
}

#[test]
fn a_list_slot_keeps_the_list() {
    let first = one("my ($first) = grep { $_ } @s;", "$first");
    assert!(first.as_ref().is_some_and(|t| format_type_shape(t) == "Hopefully<'a'|'b'>"), "{first:?}");
    let all = one("my @x = grep { $_ } @s;", "@x");
    assert!(matches!(all, Some(InferredType::Sequence(_))), "{all:?}");
    // A hash literal's values are a list.
    let hr = one("my $hr = { k => grep { $_ } @s };", "$hr");
    assert!(format!("{hr:?}").contains("Sequence"), "{hr:?}");
}

#[test]
fn a_returned_list_operator_takes_its_callers_demand() {
    let src = "my @s = ('a', 'b');\nsub g { return grep { $_ } @s }\nsub t { reverse @s }\n\
               my $n = g();\nmy ($f) = g();\nmy $r = t();\nmy @l = t();\n1;\n";
    assert_eq!(type_after(src, "my $n", "$n"), N);
    assert_eq!(type_after(src, "my $r", "$r"), S);
    let f = type_after(src, "my ($f)", "$f");
    assert!(f.as_ref().is_some_and(|t| format_type_shape(t) == "Hopefully<'a'|'b'>"), "{f:?}");
    let l = type_after(src, "my @l", "@l");
    assert!(matches!(l, Some(InferredType::Sequence(_))), "{l:?}");
}

#[test]
fn a_call_ending_a_do_block_takes_the_blocks_demand() {
    let src = "package W;\nsub pick { return wantarray ? (1, 2) : 'one' }\npackage main;\n\
               my $s = do { W::pick() };\nmy @l = do { W::pick() };\n1;\n";
    assert_eq!(type_after(src, "my $s", "$s"), Some(InferredType::text("one")));
    let l = type_after(src, "my @l", "@l");
    assert!(matches!(l, Some(InferredType::Sequence(_))), "{l:?}");
}
