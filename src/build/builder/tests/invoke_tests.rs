//! A call's value is an `Invoke`: the callee looked up on the receiver,
//! with the receiver's full type and the call's own args substituted.

use super::*;

const PRELUDE: &str = "\
package Base;
sub new { my $class = shift; return bless {}, $class }
sub me { my $self = shift; return $self }
sub first { return $_[0] }
sub peer { return Base->new }
sub name {
    my $self = shift;
    return $self->{name} unless @_;
    $self->{name} = shift;
    return $self;
}
package Kid;
our @ISA = ('Base');
sub new { my $class = shift; my $self = $class->SUPER::new(@_); return $self }
package Foo;
";

fn returns(body: &str) -> Option<InferredType> {
    let src = format!("{PRELUDE}sub probe {{ {body} }}\n1;\n");
    build_fa(&src).sub_return_type_at_arity("probe", None)
}

fn class(t: Option<InferredType>) -> Option<String> {
    t.and_then(|t| t.class_name().map(str::to_string))
}

#[test]
fn a_fluent_call_returns_the_receivers_own_class() {
    // `me` is declared on Base; the receiver is a Kid, so the call is a Kid.
    for body in ["my $k = Kid->new; return $k->me;", "my $k = Kid->new; my $m = $k->me; return $m;"] {
        assert_eq!(class(returns(body)).as_deref(), Some("Kid"), "{body}");
    }
}

#[test]
fn the_receiver_binds_through_the_argument_window() {
    // `return $_[0]` reads the receiver out of `@_` at the call.
    assert_eq!(class(returns("my $k = Kid->new; return $k->first;")).as_deref(), Some("Kid"));
}

#[test]
fn super_looks_up_on_the_writers_parents_with_the_callers_receiver() {
    // `Kid::new` delegates to `Base::new` through SUPER, but blesses the Kid.
    assert_eq!(class(returns("return Kid->new;")).as_deref(), Some("Kid"));
}

#[test]
fn a_coderef_call_takes_its_first_arg_as_the_receiver() {
    let body = "my $cb = \\&Base::me; my $k = Kid->new; return $cb->($k);";
    assert_eq!(class(returns(body)).as_deref(), Some("Kid"));
}

#[test]
fn a_call_dispatches_on_its_own_arity() {
    // One arg picks the writer arm, which returns the receiver.
    assert_eq!(class(returns("my $k = Kid->new; return $k->name('x');")).as_deref(), Some("Kid"));
    // The getter arm returns the stored field, not the receiver.
    assert_eq!(class(returns("my $k = Kid->new; return $k->name;")), None);
}

#[test]
fn a_spread_argument_leaves_the_arity_unknown() {
    // `@v` may be empty or not: the call is neither the zero-arg getter nor a
    // pinned arity, so it reads the union's catch-all (the fluent writer).
    let spread = returns("my $k = Kid->new; my @v; return $k->name(@v);");
    assert_eq!(class(spread).as_deref(), Some("Kid"));
    assert_eq!(class(returns("my $k = Kid->new; return $k->name;")), None);
}

#[test]
fn a_constructor_whose_parent_is_unseen_still_builds_its_receiver() {
    let src = "package Orphan;\nour @ISA = ('Unseen::Base');\nsub new {\n  my $self = shift->SUPER::new;\n  return $self;\n}\n1;\n";
    let fa = build_fa(src);
    let t = fa.sub_return_type_at_arity("new", None);
    assert_eq!(class(t).as_deref(), Some("Orphan"));
}

#[test]
fn a_method_name_held_in_a_variable_calls_that_method() {
    let body = "my $m = 'peer'; my $k = Kid->new; return $k->$m;";
    assert_eq!(class(returns(body)).as_deref(), Some("Base"));
}

#[test]
fn the_receiver_is_whatever_the_invocant_holds() {
    let src = format!(
        "{PRELUDE}package Kid;\n\
         sub viapkg {{ __PACKAGE__->first }}\n\
         sub viac {{ my $c = Kid->new; $c->first }}\n\
         sub viafold {{ my $k = 'Kid'; $k->first }}\n1;\n"
    );
    let fa = build_fa(&src);
    for sub in ["viapkg", "viac", "viafold"] {
        assert_eq!(class(fa.sub_return_type_at_arity(sub, None)).as_deref(), Some("Kid"), "{sub}");
    }
}

#[test]
fn a_postfix_deref_argument_spreads() {
    // `first` reads `$_[0]`, the receiver, only while the window is exact.
    let src = format!("{PRELUDE}sub probe {{ my $r = []; Base->first($r->@*) }}\n1;\n");
    let fa = build_fa(&src);
    assert_eq!(class(fa.sub_return_type_at_arity("probe", None)).as_deref(), Some("Base"));
}

/// Each free call's `Invoke`: (callee as written, resolved in this file,
/// which arguments spread), in source order.
fn free_calls(src: &str) -> Vec<(String, bool, Vec<bool>)> {
    use crate::model::witnesses::{CallArg, Callee, WitnessPayload};
    let mut out: Vec<_> = build_fa(src)
        .witnesses
        .all()
        .iter()
        .filter_map(|w| match &w.payload {
            WitnessPayload::Invoke { callee: Callee::Function { name, local, .. }, args, .. } => Some((
                w.span.start,
                name.clone(),
                local.is_some(),
                args.iter().flatten().map(|a| matches!(a, CallArg::Spread(_))).collect(),
            )),
            _ => None,
        })
        .collect();
    out.sort_by_key(|c| (c.0.row, c.0.column));
    out.dedup();
    out.into_iter().map(|(_, n, l, a)| (n, l, a)).collect()
}

#[test]
fn a_free_call_is_an_invoke_on_its_arguments() {
    // `later` is defined below its call, so it resolves after the walk.
    let src = "my @a;\nmy $x = later(1, @a);\nsub later { return Base->new }\n1;\n";
    assert_eq!(free_calls(src), vec![("later".into(), true, vec![false, true])]);
    let src = format!("{PRELUDE}sub probe {{ return later(1) }}\nsub later {{ return Kid->new }}\n1;\n");
    assert_eq!(class(build_fa(&src).sub_return_type_at_arity("probe", None)).as_deref(), Some("Kid"));
}

#[test]
fn a_callee_this_file_never_defines_is_looked_up_across_files() {
    let src = "my $x = imported(2);\nmy $y = Other::qualified(3);\nmy $z = join(',', 4);\n1;\n";
    assert_eq!(
        free_calls(src),
        vec![("imported".into(), false, vec![false])],
        "a qualified call names its package and a builtin is no sub, so neither asks the exporters"
    );
}

#[test]
fn a_use_that_names_the_callee_binds_it_to_its_module() {
    use crate::model::witnesses::{Callee, WitnessPayload};
    // A named import binds the module's sub under the name it declares it
    // by; a bare `use` binds what the module exports, which only the index
    // knows, so that call still asks the exporters.
    let src = "use Carp qw(confess);\nuse String::Formatter stringf => { -as => 'fmt' };\nuse List::Util;\nmy $a = confess('x');\nmy $b = fmt('%s', 1);\nmy $c = first(1);\n1;\n";
    let mut calls: Vec<String> = build_fa(src)
        .witnesses
        .all()
        .iter()
        .filter_map(|w| match &w.payload {
            WitnessPayload::Invoke { callee: Callee::Package { package, name }, .. } => Some(format!("{package}::{name}")),
            WitnessPayload::Invoke { callee: Callee::Function { name, local: None, .. }, .. } => Some(format!("?{name}")),
            _ => None,
        })
        .collect();
    calls.sort();
    calls.dedup();
    assert_eq!(calls, vec!["?first", "Carp::confess", "String::Formatter::stringf"]);
}
