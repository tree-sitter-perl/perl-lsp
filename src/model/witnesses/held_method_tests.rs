//! `$obj->$m`: the call is of the method the text in `$m` spells
//! (`Callee::Held`).

use crate::model::file_analysis::{format_type_shape, FileAnalysis};
use crate::model::witnesses::ReadPoint;

fn at_the_end(fa: &FileAnalysis, src: &str, name: &str) -> String {
    let end = ReadPoint::position(tree_sitter::Point::new(src.lines().count(), 0));
    fa.inferred_type_via_bag_ctx(name, end, None).map_or_else(|| "-".into(), |t| format_type_shape(&t))
}

const CLASSES: &str = r#"package Row; sub new { bless {}, shift } sub age { 1 } sub name { 'kim' }
package Base; sub new { bless {}, shift } sub go { Row->new }
package Kid; our @ISA = ('Base'); sub go { my ($self) = @_; my $up = 'SUPER::go'; return $self->$up }
package main;
sub call { my ($obj, $m) = @_; return $obj->$m }
my $row = Row->new;
"#;

/// What `$got` holds after `body`.
fn got(body: &str) -> String {
    let src = format!("{CLASSES}{body}\n");
    let tree = crate::build::builder::create_parser().parse(&src, None).expect("parse");
    at_the_end(&crate::build::builder::build(&tree, src.as_bytes()), &src, "$got")
}

#[test]
fn a_text_held_by_the_variable_is_the_method_called() {
    assert_eq!(got("my $m = 'age'; my $got = $row->$m;"), "Numeric");
    assert_eq!(got("my $m = 'new'; my $got = Row->$m;"), "Row");
}

#[test]
fn a_text_passed_in_is_the_method_called() {
    assert_eq!(got("my $got = call($row, 'age');"), "Numeric");
    assert_eq!(got("my $got = call($row, 'name');"), "'kim'");
}

#[test]
fn a_variable_of_two_names_answers_both() {
    assert_eq!(got("my $m = $ENV{X} ? 'age' : 'name'; my $got = $row->$m;"), "Numeric|'kim'");
}

/// The qualifier of a held name is read as a written one is.
#[test]
fn a_held_name_may_say_where_to_look() {
    assert_eq!(got("my $m = 'Base::go'; my $got = $row->$m;"), "Row");
    assert_eq!(got("my $got = Kid->new->go;"), "Row");
}

#[test]
fn a_name_nothing_knows_answers_nothing() {
    assert_eq!(got("my $got = call($row, $ENV{X});"), "-");
    assert_eq!(got("my $got = call($row, 'no_such');"), "-");
}

#[test]
fn a_callable_held_by_the_variable_still_runs() {
    assert_eq!(got("my $m = sub { my ($self, $v) = @_; return $v }; my $got = $row->$m('x');"), "'x'");
}
