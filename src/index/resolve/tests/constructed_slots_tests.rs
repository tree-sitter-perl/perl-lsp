//! What an object holds where its class is declared in another file and
//! nobody wrote its constructor (`docs/adr/object-insides.md` §A constructor
//! nobody wrote).

use crate::solver::graph::Beside;
use crate::model::file_analysis::{InferredType, ObjectOf};

const BOX: (&str, &str) = (
    "/p/lib/Box.pm",
    "use v5.38;\nuse experimental 'class';\nclass Box {\n  field $x :param;\n  field $made :param = Row->new;\n  method open { return $x }\n  method made { return $made }\n}\n1;\n",
);
const CRATE: (&str, &str) = ("/p/lib/Crate.pm", "package Crate;\nuse Moo;\nhas thing => (is => 'ro');\nhas made => (is => 'ro', default => sub { Row->new });\n1;\n");
const ROWS: (&str, &str) = ("/p/lib/Row.pm", "package Row;\nsub new { my ($c) = @_; return bless {}, $c }\n1;\n");

/// The type of `$x` in the first file, each file asked through its stored
/// rows as a running program asks it.
fn x_in(files: &[(&str, &str)]) -> Option<InferredType> {
    super::bare_call_tests::x_by(&crate::index::module_index::ModuleIndex::new_for_test(), files)
}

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
        Some(InferredType::Open(Box::new(InferredType::text("none")), Beside::Anything)),
    );
}

/// What `new` was given, or what the class's own file sets it to, or anything.
#[test]
fn an_attribute_with_a_setter_in_another_file_holds_what_new_was_passed() {
    let own = "sub get { my ($self) = @_; return $self->thing }\nsub clear { my ($self) = @_; $self->set([]); return }\n1;\n";
    let moo = format!("package Case;\nuse Moo;\nhas thing => (is => 'rw');\nhas set => (is => 'rw');\n{own}");
    let mojo = format!("package Case;\nuse Mojo::Base -base;\nhas 'thing';\nhas 'set';\n{own}");
    for class in [&moo, &mojo] {
        let ask = |read: &str| {
            let asker = format!("my $x = Case->new(thing => Row->new, set => Row->new)->{read};\n1;\n");
            let x = x_in(&[("/p/a.pl", &asker), ("/p/lib/Case.pm", class), ROWS]).expect("typed");
            crate::model::file_analysis::format_inferred_type(&x)
        };
        assert_eq!([ask("thing"), ask("get"), ask("set")], ["Row|…", "Row|…", "ArrayRef|Row|…"]);
    }
}
