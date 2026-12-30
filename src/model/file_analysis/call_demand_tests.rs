//! A call carries its caller's demand (list, scalar, void), and a sub's
//! return arms are read under it (`docs/adr/return-expr.md` §Demand).

use crate::model::file_analysis::ObjectOf;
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

const W: &str = "package W;
sub new { bless {}, shift }
sub pick {
    my ($self) = @_;
    return wantarray ? (W->new, W->new) : 'one';
}
sub early {
    my ($self) = @_;
    return 'one' unless wantarray;
    return (W->new);
}
sub tail_pick { my ($self) = @_; $self->pick }
sub fwd { my ($self) = @_; return $self->pick }
sub rows { my ($self) = @_; my @r = (W->new); return @r }
sub pair { my ($self) = @_; return (W->new, 'last') }
package main;
my $w = W->new;
";

#[test]
fn a_wantarray_choice_answers_each_demand() {
    let src = format!("{W}my $s = $w->pick;\nmy ($l) = $w->pick;\n1;\n");
    assert_eq!(type_after(&src, "my $s", "$s"), Some(InferredType::text("one")));
    assert_eq!(type_after(&src, "my ($l)", "$l"), Some(InferredType::ClassName(ObjectOf::exactly("W"))));
}

#[test]
fn an_early_return_under_a_demand_test_leaves_the_rest_the_other_demand() {
    let src = format!("{W}my $s = $w->early;\nmy ($l) = $w->early;\n1;\n");
    assert_eq!(type_after(&src, "my $s", "$s"), Some(InferredType::text("one")));
    assert_eq!(type_after(&src, "my ($l)", "$l"), Some(InferredType::ClassName(ObjectOf::exactly("W"))));
}

#[test]
fn a_tail_call_forwards_its_callers_demand() {
    for verb in ["tail_pick", "fwd"] {
        let src = format!("{W}my $s = $w->{verb};\nmy ($l) = $w->{verb};\n1;\n");
        assert_eq!(type_after(&src, "my $s", "$s"), Some(InferredType::text("one")), "{verb} scalar");
        assert_eq!(type_after(&src, "my ($l)", "$l"), Some(InferredType::ClassName(ObjectOf::exactly("W"))), "{verb} list");
    }
}

#[test]
fn an_array_returned_to_one_value_is_its_count() {
    let src = format!("{W}my $n = $w->rows;\nmy ($r) = $w->rows;\n1;\n");
    assert_eq!(type_after(&src, "my $n", "$n"), Some(InferredType::Numeric));
    assert_eq!(type_after(&src, "my ($r)", "$r"), Some(InferredType::ClassName(ObjectOf::exactly("W"))));
}

#[test]
fn a_list_returned_to_one_value_is_its_last() {
    let src = format!("{W}my $x = $w->pair;\nmy ($p) = $w->pair;\n1;\n");
    assert_eq!(type_after(&src, "my $x", "$x"), Some(InferredType::text("last")));
    assert_eq!(type_after(&src, "my ($p)", "$p"), Some(InferredType::ClassName(ObjectOf::exactly("W"))));
}

/// A deref's block gives the one reference it derefs: the call ending it
/// is read in scalar demand, never void (BMO Bug.pm `@{$self->comments}`).
#[test]
fn a_call_ending_a_deref_block_is_read_as_one_value() {
    let src = "package W;
sub new { bless {}, shift }
sub list {
    my ($self) = @_;
    return 'void' unless defined wantarray;
    return [W->new];
}
package main;
my $w = W->new;
my ($first) = @{$w->list};
1;
";
    assert_eq!(type_after(src, "my ($first)", "$first"), Some(InferredType::ClassName(ObjectOf::exactly("W"))));
}

#[test]
fn a_bare_return_gives_a_list_caller_no_values() {
    let src = "package W;
sub maybe { my ($u) = @_; return if $u; return 'x'; }
sub undef_one { my ($u) = @_; return undef if $u; return 'x'; }
package main;
my ($u) = @_;
my @none = W::maybe($u);
my @one = W::undef_one($u);
my $s = W::maybe($u);
1;
";
    let render = |t: Option<InferredType>| t.map(|t| format_type_shape(&t));
    // `return;` is the empty list where a list is asked, so `@none` may be empty.
    assert_eq!(render(type_after(src, "my @none", "@none")), Some("Sequence<>|Sequence<'x'>".into()));
    // `return undef` is still one value.
    assert!(matches!(type_after(src, "my @one", "@one"), Some(InferredType::Sequence(s)) if s.is_exact() && s.slots().len() == 1));
    // Where one value is asked, both read as undef.
    assert_eq!(render(type_after(src, "my $s", "$s")), Some("Maybe<'x'>".into()));
}

