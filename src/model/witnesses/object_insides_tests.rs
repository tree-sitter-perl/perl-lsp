//! What an object remembers of its own slots (`docs/adr/object-insides.md`).

use super::slot_writes_tests::returned;

const CLASSES: &str = r#"package Row; sub new { my ($c) = @_; return bless {}, $c }
package Other; sub new { my ($c) = @_; return bless {}, $c }
package Holder;
sub new { my ($c, $row) = @_; return bless { row => $row }, $c }
sub row { my ($self) = @_; return $self->{row} }
sub again { my ($self) = @_; return Holder->new($self->{row}) }
"#;

/// Two objects of one class each hold what their own constructor call gave
/// them, through a method that reads the slot and one that makes a new object
/// out of it.
#[test]
fn an_object_holds_what_its_constructor_was_handed() {
    let src = format!(
        r#"{CLASSES}package main;
sub one {{ return Holder->new(Row->new)->row }}
sub other {{ my $h = Holder->new(Other->new); return $h->row }}
sub read {{ return Holder->new(Row->new)->{{row}} }}
sub handed_on {{ return Holder->new(Other->new)->again->again->row }}
sub nested {{ return Holder->new(Holder->new(Row->new))->row->row }}
"#
    );
    assert_eq!(returned(&src, ["one", "other", "read", "handed_on", "nested"]), ["Row", "Other", "Row", "Other", "Row"]);
}

/// However the constructor takes its arguments and fills the hash.
#[test]
fn a_slot_is_handed_by_whatever_the_constructor_writes() {
    let src = r#"package Row; sub new { my ($c) = @_; return bless {}, $c }
package Pairs; sub new { my ($c, %args) = @_; return bless { %args }, $c }
package Rest; sub new { my $c = shift; my $self = bless { @_ }, $c; return $self }
package After; sub new { my ($c, $row) = @_; my $self = bless {}, $c; $self->{row} = $row; return $self }
package Before; sub new { my ($c, $row) = @_; my $self = {}; $self->{row} = $row; return bless $self, $c }
package main;
sub pairs { return Pairs->new(row => Row->new)->{row} }
sub rest { return Rest->new(row => Row->new)->{row} }
sub after { return After->new(Row->new)->{row} }
sub before { return Before->new(Row->new)->{row} }
"#;
    assert_eq!(returned(src, ["pairs", "rest", "after", "before"]), ["Row"; 4]);
}

/// A child's object is made by its parent's constructor, called for it or by
/// its own.
#[test]
fn a_childs_object_holds_what_its_parents_constructor_was_handed() {
    let src = format!(
        r#"{CLASSES}package Heir; our @ISA = ('Holder');
package Calls; our @ISA = ('Holder'); sub new {{ my ($c, $row) = @_; my $self = $c->SUPER::new($row); $self->{{n}} = 1; return $self }}
package Hands; our @ISA = ('Holder'); sub new {{ my $c = shift; return $c->SUPER::new(@_) }}
package main;
sub heir {{ return Heir->new(Row->new)->row }}
sub calls {{ return Calls->new(Other->new)->row }}
sub hands {{ return Hands->new(Row->new)->row }}
"#
    );
    assert_eq!(returned(&src, ["heir", "calls", "hands"]), ["Row", "Other", "Row"]);
}

/// Blessed again into another class, an object keeps what it holds.
#[test]
fn an_object_blessed_again_keeps_its_slots() {
    let src = format!(
        r#"{CLASSES}package Moved; sub new {{ my ($c, $row) = @_; my $self = Holder->new($row); return bless $self, $c }}
package main;
sub moved {{ return Moved->new(Row->new)->{{row}} }}
"#
    );
    assert_eq!(returned(&src, ["moved"]), ["Row"]);
}

/// Code that replaces the slot of an object made elsewhere makes it the
/// class's affair again: no object says what its constructor put there.
#[test]
fn a_slot_replaced_later_is_its_classes() {
    let src = r#"package Row; sub new { my ($c) = @_; return bless {}, $c }
package Other; sub new { my ($c) = @_; return bless {}, $c }
package Set;
sub new { my ($c, $row, $kept) = @_; return bless { row => $row, kept => $kept }, $c }
sub swap { my ($self) = @_; $self->{row} = Other->new; return }
package main;
sub swapped { my $s = Set->new(Row->new, Row->new); $s->swap; return $s->{row} }
sub kept { my $s = Set->new(Row->new, Row->new); $s->swap; return $s->{kept} }
"#;
    assert_eq!(returned(src, ["swapped", "kept"]), ["Other|…", "Row"]);
}

/// Only what a call hands over differs from object to object, so a
/// constructor that is handed nothing it keeps makes a plain object.
#[test]
fn an_object_whose_constructor_keeps_nothing_is_its_class() {
    let src = r#"package Plain; sub new { my ($c, $n) = @_; return bless { list => [], count => 0 }, $c }
package main;
sub made { return Plain->new(5) }
"#;
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let made = fa.sub_return_type_at_arity("made", None).expect("made answers");
    assert_eq!(made, crate::model::file_analysis::InferredType::ClassName(crate::model::file_analysis::ObjectOf::exactly("Plain")));
}

/// A method called through a reference, or by a name it is spelled by, meets
/// the object with what it holds.
#[test]
fn a_method_met_as_a_value_reads_what_its_object_holds() {
    let src = format!(
        r#"{CLASSES}package main;
sub passed {{ my $row = \&Holder::row; return $row->(Holder->new(Row->new)) }}
sub invoked {{ my $row = \&Holder::row; my $h = Holder->new(Other->new); return $h->$row }}
sub spelled {{ my $row = 'row'; my $h = Holder->new(Row->new); return $h->$row }}
"#
    );
    assert_eq!(returned(&src, ["passed", "invoked", "spelled"]), ["Row", "Other", "Row"]);
}
