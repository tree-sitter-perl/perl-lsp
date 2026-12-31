//! Writes to a container through a key or index the source does not name, as
//! a loop makes them.

use super::*;
use crate::model::witnesses::ReadPoint;

fn analyze(src: &str) -> FileAnalysis {
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

/// Objectify's loop in Math::BigInt. `$a[0]->new(…)` is a call nothing here
/// types, so `@a` is an array of untyped values. Asked about the call first,
/// the call was the head of the loop's cycle, and `@a` came out a list of
/// itself.
#[test]
fn a_list_written_from_its_own_entries_is_untyped_once_the_call_was_read() {
    let src = "sub objectify {
    for my $i (1 .. $count) {
        $a[$i] = $a[0]->new($a[$i]);
    }
    return @a;
}
";
    let fa = analyze(src);
    let _pass = fa.query_pass(None);
    let call = Span { start: Point::new(2, 17), end: Point::new(2, 35) };
    assert_eq!(fa.expr_type_at_span(call, None), None);
    let list = fa.inferred_type_via_bag_ctx("@a", ReadPoint::position(Point::new(4, 11)), None);
    let untyped = InferredType::list_of(InferredType::Unknown, crate::model::file_analysis::ListForm::Values);
    assert_eq!(list, Some(InferredType::Open(Box::new(untyped), Beside::Anything)));
}
