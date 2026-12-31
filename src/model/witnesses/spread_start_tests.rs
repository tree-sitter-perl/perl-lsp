//! A list spread into a call fills the places of what it surely starts with,
//! whatever follows it.

use crate::model::file_analysis::FileAnalysis;
use crate::model::witnesses::ReadPoint;

fn build(src: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

#[test]
fn a_list_of_unknown_length_fills_the_places_it_starts_with() {
    let src = r#"
package Dog; sub new { bless {}, shift }
package Cat; sub new { bless {}, shift }
package main;
sub first { return $_[0] }
sub third { my ($x, $y, $z) = @_; return $z }
my @l = (Dog->new, unknown());
my $first = first(@l);
my @two = (Dog->new, Cat->new, unknown());
my $past = third(@two);
my $after = third(@two, Dog->new);
my @open = (unknown(), Dog->new);
my $moved = first(@open);
"#;
    let fa = build(src);
    let end = ReadPoint::position(tree_sitter::Point::new(13, 0));
    let held = |name: &str| fa.variable_type_whole(name, end, None).and_then(|t| t.class_name().map(str::to_string));
    assert_eq!(["$first", "$past", "$after", "$moved"].map(held), [Some("Dog".to_string()), None, None, None]);
}
