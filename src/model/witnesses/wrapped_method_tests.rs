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

/// `src` as the module `name` of `idx`.
fn put(idx: &ModuleIndex, name: &str, src: &str) {
    let path = crate::util::canonical_path::CanonicalPath::fixture(format!("/fake/{name}.pm"));
    idx.insert_cache(name, Some(std::sync::Arc::new(CachedModule::new(path, std::sync::Arc::new(build(src))))));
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
    let file = |name: &str, src: &str| put(&idx, name, src);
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

/// A module's wrapped sub is wrapped for whoever imports it, however the
/// importer calls it.
#[test]
fn an_imported_sub_answers_as_its_module_wraps_it() {
    let idx = ModuleIndex::new_for_test();
    let file = |name: &str, src: &str| put(&idx, name, src);
    for step in STEPS.lines() {
        file(&step[8..9], step);
    }
    file(
        "Kit",
        "package Kit; use Moo; use Exporter 'import'; our @EXPORT_OK = qw(made);
sub made { return A->new }
around made => sub { my $orig = shift; return $orig->(@_)->next_one };
1;",
    );
    let fa = build(
        "package User; use Kit qw(made);
sub by_name { return made() }
sub by_full_name { return Kit::made() }
sub by_reference { my $code = \\&made; return $code->() }
sub as_method { return User->made }
",
    );
    let answers = ["by_name", "by_full_name", "by_reference", "as_method"]
        .map(|sub| fa.sub_return_type_at_arity_ctx(sub, crate::model::witnesses::ArgCount::NoCall, Some(&idx)).map(|t| fa.render_type(&t)));
    assert_eq!(answers.each_ref().map(Option::as_deref), [Some("B"); 4]);
}

/// The parent's wrapper may catch what its method dies of, so a call through
/// `SUPER` comes back and proves nothing of `$x`; without the wrapper it does.
#[test]
fn a_call_of_the_parents_wrapped_method_may_come_back() {
    let after = |wrapper: &str| {
        let fa = build(&format!(
            "package Risk; use Moo; sub risky {{ die 'no' }} {wrapper}
package Kid; use Moo; extends 'Risk';
sub risky {{ my ($self, $c) = @_; my $x = $c ? A->new : undef;
$self->SUPER::risky() unless defined $x;
$x;
}}
"
        ));
        fa.inferred_type_via_bag("$x", tree_sitter::Point::new(4, 0)).map(|t| fa.render_type(&t))
    };
    assert_eq!(after("").as_deref(), Some("A"));
    assert_eq!(after("around risky => sub { my ($orig, $self) = @_; eval { $self->$orig }; return 1 };").as_deref(), Some("Maybe<A>"));
}

/// The same for a wrapped sub another file exports.
#[test]
fn a_call_of_an_imported_wrapped_sub_may_come_back() {
    let after = |wrapper: &str| {
        let idx = ModuleIndex::new_for_test();
        let src = format!("package Risk; use Moo; use Exporter 'import'; our @EXPORT_OK = qw(risky);\nsub risky {{ die 'no' }}\n{wrapper}\n1;\n");
        idx.register_workspace_module("/fake/Risk.pm".into(), std::sync::Arc::new(build(&src)));
        let fa = build(
            "package User; use Risk qw(risky);
sub f { my ($c) = @_; my $x = $c ? A->new : undef;
risky() unless defined $x;
$x;
}
",
        );
        fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(3, 0)), Some(&idx)).map(|t| fa.render_type(&t))
    };
    assert_eq!(after("").as_deref(), Some("A"));
    assert_eq!(after("around risky => sub { my $orig = shift; eval { $orig->(@_) }; return 1 };").as_deref(), Some("Maybe<A>"));
}

/// A slot nobody passes is filled by calling its builder, wrapped.
#[test]
fn a_wrapped_builder_fills_the_slot_with_what_its_wrapper_returns() {
    let src = format!(
        "{STEPS}package Builds; use Moo; has made => (is => 'lazy');
sub _build_made {{ return A->new }}
sub inside {{ my ($self) = @_; return $self->made }}
around _build_made => sub {{ my ($orig, $self) = @_; return $self->$orig->next_one }};
package Kid; use Moo; extends 'Builds';
around _build_made => sub {{ my ($orig, $self) = @_; return $self->$orig->next_one }};
package main;
sub calls_made {{ return Builds->new->made }}
sub calls_kids {{ return Kid->new->made }}
sub calls_inside {{ return Builds->new->inside }}
"
    );
    assert_eq!(returned(&src, ["calls_made", "calls_kids", "calls_inside"]), ["B", "C", "B"]);
}

/// So it reads on an object nothing says the making of.
#[test]
fn a_wrapped_builder_answers_inside_its_class_too() {
    let fa = build(
        "package A; sub new { bless {}, shift } sub next_one { B->new }
package B; sub new { bless {}, shift }
package Builds; use Moo; has made => (is => 'lazy');
sub _build_made { return A->new }
around _build_made => sub { my ($orig, $self) = @_; return $self->$orig->next_one };
sub inside { my ($self) = @_; my $made = $self->made;
$made }
",
    );
    let shown = fa.inferred_type_via_bag("$made", tree_sitter::Point::new(6, 0)).map(|t| fa.render_type(&t));
    assert_eq!(shown.as_deref(), Some("B|…"));
}

/// An attribute that can be set holds what its wrapped builder gives, or what
/// `new` was passed, or what is set.
#[test]
fn an_attribute_with_a_setter_keeps_its_wrapped_builder() {
    let src = format!(
        "{STEPS}package Builds; use Moo; has made => (is => 'rw', builder => '_mk'); has other => (is => 'rw', builder => '_mk');
sub _mk {{ return A->new }}
around _mk => sub {{ my ($orig, $self) = @_; return $self->$orig->next_one }};
package main;
sub built {{ return Builds->new->made }}
sub passed {{ return Builds->new(made => C->new)->made }}
sub set {{ my $b = Builds->new; $b->other(C->new); return $b->other }}
"
    );
    assert_eq!(returned(&src, ["built", "passed", "set"]), ["B|…", "B|C|…", "B|C|…"]);
}
