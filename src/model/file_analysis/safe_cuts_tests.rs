//! The three safe cuts (`docs/adr/cfg-tier.md` §Safe cuts): what each
//! answers.

use super::types::ListForm;
use super::*;
use crate::model::witnesses::ReadPoint;

fn build(source: &str) -> FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// `var` read at the start of the last line.
fn last_read(fa: &FileAnalysis, source: &str, var: &str) -> Option<String> {
    let row = source.lines().count() - 1;
    let t = fa.inferred_type_via_bag_ctx(var, ReadPoint::position(Point::new(row, 0)), None);
    t.as_ref().map(format_type_shape)
}

const HEADS: &str = "\
package main;
my ($c) = @_;
my @s = (1, 2); while ($c) { push @s, 'a' }
my @n = (1); for my $i (1 .. 3) { for my $j (1 .. 3) { push @n, 'a' } }
my @e = (1); while ($c) { push @e, ('a', 'b') }
my @p = (1); while ($c) { unshift @p, 'a' }
my $end = 1;
";

const SPLAT: &str = "\
package Cut;
use strict;
sub env_for {
    my ($self, $dist) = @_;
    my @libs;
    for my $req (@{ $dist->requirements }) { push @libs, $self->resolve($req) }
    return { libs => \\@libs };
}
sub add_tasks {
    my ($self, @dists) = @_;
    for my $dist (@dists) {
        my $env = $self->env_for($dist);
        $self->add_task(provides => $dist->provides, %$env);
    }
}
1;
";

/// Whether a call's argument holds the callee is asked free of the
/// parameter reader's binders, and the sub still returns its shape.
#[test]
fn a_splat_argument_is_asked_free_of_the_readers_binders() {
    let fa = build(SPLAT);
    let _scope = crate::model::witnesses::FoldMemoScope::enter();
    let got = fa.sub_return_type_at_arity_ctx("env_for", None, None);
    assert_eq!(got.as_ref().map(format_type_shape).as_deref(), Some("{ libs: Sequence<unknown…> }"));
}

/// A push or unshift onto a loop head's own list is the head's closed form
/// at once: the answer the head's solve reaches.
#[test]
fn an_append_onto_a_loop_head_is_its_closed_form() {
    let fa = build(HEADS);
    for (var, want) in [
        ("@s", "Sequence<Numeric, Numeric, String…>"),
        ("@n", "Sequence<Numeric, String…>"),
        ("@e", "Sequence<Numeric, String…>"),
        // A list grown at its front keeps no suffix (an open list is a
        // prefix and a group), and the least list over every length rotates
        // the group: the first slot is no longer told apart.
        ("@p", "Sequence<Numeric|String…>"),
    ] {
        assert_eq!(last_read(&fa, HEADS, var).as_deref(), Some(want), "{var}");
    }
}

#[test]
fn the_closed_form_keeps_what_entered_and_repeats_what_is_added() {
    use crate::model::witnesses::append_on_head;
    let order = &crate::model::file_analysis::Unordered;
    let entered = || InferredType::tuple_of(vec![InferredType::Numeric], None, ListForm::Values);
    let mut pushed = entered();
    assert!(append_on_head(&mut pushed, &[WriteKey::Append], Some(&InferredType::String), order));
    assert_eq!(format_type_shape(&pushed), "Sequence<Numeric, String…>");
    let mut shifted_on = entered();
    assert!(append_on_head(&mut shifted_on, &[WriteKey::Prepend], Some(&InferredType::String), order));
    // An open list keeps no suffix: what entered joins the repeated slot.
    assert_eq!(format_type_shape(&shifted_on), "Sequence<Numeric|String…>");
    // Adding nothing, or to a list already open, is the plain write's.
    let nothing = InferredType::tuple_of(Vec::new(), None, ListForm::Values);
    assert!(!append_on_head(&mut entered(), &[WriteKey::Append], Some(&nothing), order));
    assert!(!append_on_head(&mut pushed, &[WriteKey::Append], Some(&InferredType::String), order));
}

const CALLBACK: &str = "\
package Foo; sub new { my $c = shift; bless { n => 1 }, $c }
package main;
my $self = Foo->new;
my $h = { n => 1 };
my $cb = sub { $self->{n} = 'x'; $h->{m} = 2 };
my $hn = $h->{n};
my $after = $self;
";

/// A closure writing parts of captured variables: past it each reads as it
/// was made, its parts open, rather than through the closure's writes.
#[test]
fn a_part_a_closure_writes_opens_the_variable_past_it() {
    let fa = build(CALLBACK);
    // The class stands.
    assert_eq!(last_read(&fa, CALLBACK, "$self").as_deref(), Some("Foo"));
    assert_eq!(last_read(&fa, CALLBACK, "$h").as_deref(), Some("{ n: Hopefully<Numeric|…>, … }"));
    assert_eq!(last_read(&fa, CALLBACK, "$hn").as_deref(), Some("Hopefully<Numeric|…>"));
}
