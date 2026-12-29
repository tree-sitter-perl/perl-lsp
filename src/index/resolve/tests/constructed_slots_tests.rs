//! What an object holds where its class is declared in another file and
//! nobody wrote its constructor (`docs/adr/object-insides.md` §A constructor
//! nobody wrote).

use super::bare_call_tests::x_in;
use crate::model::file_analysis::{InferredType, ObjectOf};

const BOX: (&str, &str) = (
    "/p/lib/Box.pm",
    "use v5.38;\nuse experimental 'class';\nclass Box {\n  field $x :param;\n  field $made :param = Row->new;\n  method open { return $x }\n  method made { return $made }\n}\n1;\n",
);
const CRATE: (&str, &str) = ("/p/lib/Crate.pm", "package Crate;\nuse Moo;\nhas thing => (is => 'ro');\nhas made => (is => 'ro', default => sub { Row->new });\n1;\n");
const ROWS: (&str, &str) = ("/p/lib/Row.pm", "package Row;\nsub new { my ($c) = @_; return bless {}, $c }\n1;\n");

fn row() -> Option<InferredType> {
    Some(InferredType::ClassName(ObjectOf::exactly("Row")))
}

#[test]
fn a_core_class_in_another_file_holds_what_new_was_passed() {
    assert_eq!(x_in(&[("/p/a.pl", "my $x = Box->new(x => Row->new)->open;\n1;\n"), BOX, ROWS]), row());
}

#[test]
fn a_default_in_another_file_is_read_there() {
    assert_eq!(x_in(&[("/p/a.pl", "my $x = Box->new(x => 1)->made;\n1;\n"), BOX, ROWS]), row());
    assert_eq!(x_in(&[("/p/a.pl", "my $x = Crate->new->made;\n1;\n"), CRATE, ROWS]), row());
}

#[test]
fn a_moo_class_in_another_file_holds_what_new_was_passed() {
    assert_eq!(x_in(&[("/p/a.pl", "my $x = Crate->new(thing => Row->new)->thing;\n1;\n"), CRATE, ROWS]), row());
}

/// Three files: the asker's, the child's and the parent's, each of which
/// says a part of what the constructor does.
#[test]
fn a_childs_object_holds_what_its_parents_file_declares() {
    let core = ("/p/lib/Kid.pm", "use v5.38;\nuse experimental 'class';\nclass Kid :isa(Box) {\n  field $k :param;\n  method k { return $k }\n  method also { return $self->open }\n}\n1;\n");
    let ask = |read: &str| x_in(&[("/p/a.pl", &format!("my $x = Kid->new(x => Row->new, k => Row->new)->{read};\n1;\n")), core, BOX, ROWS]);
    assert_eq!(ask("open"), row());
    assert_eq!(ask("k"), row());
    assert_eq!(ask("also"), row());
    let moo = ("/p/lib/Case.pm", "package Case;\nuse Moo;\nextends 'Crate';\nhas own => (is => 'ro');\n1;\n");
    let ask = |read: &str| x_in(&[("/p/a.pl", &format!("my $x = Case->new(thing => Row->new, own => Row->new)->{read};\n1;\n")), moo, CRATE, ROWS]);
    assert_eq!(ask("thing"), row());
    assert_eq!(ask("own"), row());
}

/// The parent's file does not see the child replace the slot.
#[test]
fn an_attribute_the_childs_file_replaces_is_the_classes() {
    let kid = ("/p/lib/Case.pm", "package Case;\nuse Moo;\nextends 'Crate';\nsub empty { my ($self) = @_; $self->{thing} = 'none' }\n1;\n");
    assert_eq!(
        x_in(&[("/p/a.pl", "my $x = Case->new(thing => Row->new)->thing;\n1;\n"), kid, CRATE, ROWS]),
        Some(InferredType::Open(Box::new(InferredType::text("none")))),
    );
}
