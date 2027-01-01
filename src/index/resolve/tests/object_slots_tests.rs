//! What an object holds where its constructor is written in another file
//! (`docs/adr/object-insides.md`).

use crate::solver::graph::Beside;
use super::bare_call_tests::x_in;
use crate::model::file_analysis::{InferredType, ObjectOf};

const HOLDER: (&str, &str) = (
    "/p/lib/Holder.pm",
    "package Holder;\nsub new { my ($c, $row) = @_; return bless { row => $row }, $c }\nsub row { my ($self) = @_; return $self->{row} }\n1;\n",
);
const ROWS: (&str, &str) = ("/p/lib/Row.pm", "package Row;\nsub new { my ($c) = @_; return bless {}, $c }\n1;\n");

fn row() -> Option<InferredType> {
    Some(InferredType::ClassName(ObjectOf::exactly("Row")))
}

#[test]
fn an_object_made_in_another_file_holds_what_it_was_handed() {
    assert_eq!(x_in(&[("/p/a.pl", "my $x = Holder->new(Row->new)->row;\n1;\n"), HOLDER, ROWS]), row());
}

/// Three files: the asker's, the child's and the constructor's.
#[test]
fn a_childs_object_holds_what_it_hands_its_parents_constructor() {
    let kid = ("/p/lib/Kid.pm", "package Kid;\nuse parent 'Holder';\nsub new { my ($c, $row) = @_; my $self = $c->SUPER::new($row); $self->{n} = 1; return $self }\n1;\n");
    assert_eq!(x_in(&[("/p/a.pl", "my $x = Kid->new(Row->new)->row;\n1;\n"), HOLDER, ROWS, kid]), row());
}

/// The constructor's file does not see the child replace the slot.
#[test]
fn a_slot_the_childs_file_replaces_is_the_childs() {
    let kid = ("/p/lib/Kid.pm", "package Kid;\nuse parent 'Holder';\nsub new { my ($c, $row) = @_; my $self = $c->SUPER::new($row); $self->{row} = 'none'; return $self }\n1;\n");
    assert_eq!(
        x_in(&[("/p/a.pl", "my $x = Kid->new(Row->new)->row;\n1;\n"), HOLDER, ROWS, kid]),
        Some(InferredType::Open(Box::new(InferredType::text("none")), Beside::Anything)),
    );
}

/// The constructor's file does not see the method it inherits replace the
/// slot.
#[test]
fn a_slot_the_parents_file_replaces_is_the_classes() {
    let made = ("/p/lib/Made.pm", "package Made;\nuse parent 'Base';\nsub new { my ($c, $row) = @_; return bless { row => $row }, $c }\nsub row { my ($self) = @_; return $self->{row} }\n1;\n");
    let ask = |base: &str| x_in(&[("/p/a.pl", "my $x = Made->new(Row->new)->row;\n1;\n"), ROWS, made, ("/p/lib/Base.pm", base)]);
    assert_eq!(ask("package Base;\nsub hide { my ($self) = @_; $self->{rows} = 'none' }\n1;\n"), row());
    assert_eq!(ask("package Base;\nsub hide { my ($self) = @_; $self->{row} = 'none' }\n1;\n"), Some(InferredType::Unknown));
}
