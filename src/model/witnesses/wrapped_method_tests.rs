//! What a method returns where something else runs in its place (`around`).
//! Each answer is the one perl gives, with Moo installed.

use super::slot_writes_tests::returned;
use crate::index::module_index::{CachedModule, ModuleIndex};
use crate::model::file_analysis::FileAnalysis;

/// Four classes, each with a way to the next.
const STEPS: &str = "package A; sub new { bless {}, shift } sub next_one { B->new }
package B; sub new { bless {}, shift } sub next_one { C->new }
package C; sub new { bless {}, shift } sub next_one { D->new }
package D; sub new { bless {}, shift }
";

fn build(src: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

/// The class's own wrapper, a child's, and one outside another: the last
/// written runs first.
#[test]
fn a_call_answers_what_the_outermost_wrapper_returns() {
    let src = format!(
        "{STEPS}package Own; use Moo; sub make {{ A->new }}
around make => sub {{ my ($orig, $self) = @_; return $self->$orig->next_one }};
package Child; use Moo; extends 'Own';
around make => sub {{ my $orig = shift; my $self = shift; my $made = $self->$orig(@_); return $made->next_one }};
package Hides; use Moo; extends 'Child'; sub make {{ A->new }}
package Twice; use Moo; sub make {{ A->new }}
around make => sub {{ my ($orig, $self) = @_; return $orig->($self)->next_one }};
around make => sub {{ my ($orig, $self) = @_; $self->$orig; return D->new }};
package main;
sub own {{ return Own->new->make }}
sub child {{ return Child->new->make }}
sub hides {{ return Hides->new->make }}
sub twice {{ return Twice->new->make }}
sub by_full_name {{ return Own::make(Own->new) }}
sub by_reference {{ my $code = \\&Own::make; return $code->(Own->new) }}
"
    );
    let subs = ["own", "child", "hides", "twice", "by_full_name", "by_reference"];
    assert_eq!(returned(&src, subs), ["B", "C", "A", "D", "B", "B"]);
}

/// `$orig` is the method, so what it is passed is what the method is passed.
#[test]
fn the_original_is_called_with_what_the_wrapper_passes_it() {
    let src = format!(
        "{STEPS}package Echo; use Moo; sub give {{ my ($self, $x) = @_; return $x }} sub me {{ return $_[0] }}
around give => sub {{ my ($orig, $self, $x) = @_; return $self->$orig($x->next_one) }};
around me => sub {{ my ($orig, $self, @rest) = @_; return $self->$orig(@rest) }};
package Heir; use Moo; extends 'Echo';
package main;
sub calls_give {{ return Echo->new->give(A->new) }}
sub calls_me {{ return Echo->new->me }}
sub heir {{ return Heir->new->me }}
"
    );
    assert_eq!(returned(&src, ["calls_give", "calls_me", "heir"]), ["B", "Echo", "Heir"]);
}

/// Several names, a list of them, and a wrapper that is a named sub.
#[test]
fn a_wrapper_wraps_every_name_it_is_given() {
    let src = format!(
        "{STEPS}package Many; use Moo; sub one {{ A->new }} sub two {{ A->new }} sub three {{ A->new }} sub four {{ A->new }}
around 'one', 'two' => sub {{ my ($orig, $self) = @_; return $self->$orig->next_one }};
around [qw(three)] => sub {{ my ($orig, $self) = @_; return $self->$orig->next_one }};
sub _step {{ my ($orig, $self) = @_; return $self->$orig->next_one }}
around four => \\&_step;
package main;
sub calls_one {{ return Many->new->one }}
sub calls_two {{ return Many->new->two }}
sub calls_three {{ return Many->new->three }}
sub calls_four {{ return Many->new->four }}
"
    );
    assert_eq!(returned(&src, ["calls_one", "calls_two", "calls_three", "calls_four"]), ["B"; 4]);
}

/// `before` and `after` run beside the method: what they return is dropped.
#[test]
fn before_and_after_leave_the_answer() {
    let src = format!(
        "{STEPS}package Beside; use Moo; sub make {{ A->new }}
before make => sub {{ return D->new }};
after make => sub {{ return D->new }};
package main;
sub beside {{ return Beside->new->make }}
"
    );
    assert_eq!(returned(&src, ["beside"]), ["A"]);
}

/// A wrapper may catch what the method dies of, so a call of it comes back.
#[test]
fn a_wrapped_method_that_dies_may_come_back() {
    let src = format!(
        "{STEPS}package Dies; use Moo; sub boom {{ die 'no' }}
around boom => sub {{ my ($orig, $self) = @_; eval {{ $self->$orig }}; return A->new }};
package main;
sub calls_boom {{ return Dies->new->boom }}
"
    );
    assert_eq!(returned(&src, ["calls_boom"]), ["A"]);
}

/// Inside a wrapper `$orig` is a callable and `$self` the object, however
/// they are taken and whether or not the wrapper has a name.
#[test]
fn a_wrapper_is_handed_the_method_and_then_the_object() {
    let src = "package Box; use Moo; sub make { 1 }
around make => sub { my ($orig, $self) = @_;
  $self; };
around make => sub { my $orig = shift; my $self = shift;
  $self; };
sub _named { my ($first, $second) = @_;
  $second; }
around make => \\&_named;
before make => sub { my ($self) = @_;
  $self; };
";
    let fa = build(src);
    let shown = |name: &str, row: usize| fa.inferred_type_via_bag(name, tree_sitter::Point::new(row, 3)).map(|t| fa.render_type(&t));
    for (original, object, row) in [("$orig", "$self", 2), ("$orig", "$self", 4), ("$first", "$second", 6)] {
        assert_eq!(shown(original, row).as_deref(), Some("CodeRef"), "row {row}");
        assert_eq!(shown(object, row).as_deref(), Some("Box"), "row {row}");
    }
    assert_eq!(shown("$self", 9).as_deref(), Some("Box"));
}

/// A role in one file, composed in a second, by a child of a class in a
/// third, asked from a fourth. The role's wrapper is inside the class's own
/// and outside the method, whichever file each is in.
#[test]
fn a_roles_wrapper_runs_for_the_class_that_composes_it() {
    let idx = ModuleIndex::new_for_test();
    let file = |name: &str, src: &str| {
        let path = crate::util::canonical_path::CanonicalPath::fixture(format!("/fake/{name}.pm"));
        idx.insert_cache(name, Some(std::sync::Arc::new(CachedModule::new(path, std::sync::Arc::new(build(src))))));
    };
    for step in STEPS.lines() {
        file(&step[8..9], step);
    }
    file("Role", "package Role; use Moo::Role; around make => sub { my ($orig, $self) = @_; return $self->$orig->next_one };");
    file("Base", "package Base; use Moo; sub make { A->new } sub through { my $self = shift; return $self->make }");
    file("Composes", "package Composes; use Moo; extends 'Base'; with 'Role';");
    file("Outside", "package Outside; use Moo; with 'Role'; sub make { A->new } around make => sub { my ($orig, $self) = @_; return $self->$orig->next_one };");
    let fa = build(
        "sub base { return Base->new->make }
sub composes { return Composes->new->make }
sub through { return Composes->new->through }
sub outside { return Outside->new->make }
",
    );
    let answers = ["base", "composes", "through", "outside"].map(|sub| fa.sub_return_type_at_arity_ctx(sub, crate::model::witnesses::ArgCount::NoCall, Some(&idx)).map(|t| fa.render_type(&t)));
    assert_eq!(answers.each_ref().map(Option::as_deref), [Some("A"), Some("B"), Some("B"), Some("C")]);
}
