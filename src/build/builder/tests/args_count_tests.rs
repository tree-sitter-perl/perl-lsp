//! What a sub that tests how many values `@_` holds returns, for each way of
//! calling it. `docs/adr/return-expr.md` §UnionOnArgs.

use super::*;

/// What `call` gives, `f` being `body`: `'s'` reads `String`, `{}` a hash.
fn given(body: &str, call: &str) -> Option<String> {
    given_after(body, "", call)
}

/// `given`, `before` run ahead of the call.
fn given_after(body: &str, before: &str, call: &str) -> Option<String> {
    let fa = build_fa(&format!(
        "package R;\nsub new {{ return bless {{}}, shift }}\nsub f {{ {body} }}\npackage T;\nsub t {{ {before} return {call} }}\n1;\n"
    ));
    fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t))
}

const STRING: Option<&str> = Some("String");
const HASH: Option<&str> = Some("HashRef");

/// The object is not shifted off, so `@_` still holds it.
const KEEPS_OBJECT: &str = "my ($self, $v) = @_; return 's' if @_ == 1; return {}";
/// The first value is shifted off, whatever it is.
const SHIFTS_ONE: &str = "my $x = shift; return 's' if @_ == 1; return {}";
/// Shifts first, then asks whether anything is left.
const SHIFTS_THEN_EMPTY: &str = "my $x = shift; return 's' unless @_; return {}";

#[test]
fn a_method_call_with_no_argument_leaves_its_object() {
    assert_eq!(given(KEEPS_OBJECT, "R->new->f").as_deref(), STRING);
}

#[test]
fn a_method_call_with_an_argument_leaves_two_values() {
    assert_eq!(given(KEEPS_OBJECT, "R->new->f(1)").as_deref(), HASH);
}

#[test]
fn a_call_on_the_class_counts_the_class() {
    assert_eq!(given(KEEPS_OBJECT, "R->f").as_deref(), STRING);
}

#[test]
fn a_method_called_as_a_function_counts_what_is_written() {
    assert_eq!(given(KEEPS_OBJECT, "R::f(R->new)").as_deref(), STRING);
    assert_eq!(given(KEEPS_OBJECT, "R::f(R->new, 1)").as_deref(), HASH);
}

#[test]
fn a_method_called_through_a_code_ref_counts_its_object() {
    let code = "my $c = \\&R::f; my $o = R->new;";
    assert_eq!(given_after(KEEPS_OBJECT, code, "$o->$c()").as_deref(), STRING);
    assert_eq!(given_after(KEEPS_OBJECT, code, "$c->($o)").as_deref(), STRING);
    assert_eq!(given_after(KEEPS_OBJECT, code, "$c->($o, 1)").as_deref(), HASH);
}

#[test]
fn a_function_that_shifts_one_counts_the_rest() {
    assert_eq!(given(SHIFTS_ONE, "R::f(1)").as_deref(), HASH);
    assert_eq!(given(SHIFTS_ONE, "R::f(1, 2)").as_deref(), STRING);
}

#[test]
fn a_method_that_shifts_its_object_counts_the_arguments() {
    assert_eq!(given(SHIFTS_ONE, "R->new->f").as_deref(), HASH);
    assert_eq!(given(SHIFTS_ONE, "R->new->f(1)").as_deref(), STRING);
}

#[test]
fn a_shift_off_an_empty_list_leaves_it_empty() {
    assert_eq!(given(SHIFTS_THEN_EMPTY, "R::f()").as_deref(), STRING);
    assert_eq!(given(SHIFTS_THEN_EMPTY, "R::f(1)").as_deref(), STRING);
    assert_eq!(given(SHIFTS_THEN_EMPTY, "R::f(1, 2)").as_deref(), HASH);
}

#[test]
fn a_test_for_fewer_counts_the_object() {
    let body = "my ($self, $v) = @_; return 's' if @_ < 3; return {}";
    assert_eq!(given(body, "R->new->f(1)").as_deref(), STRING);
    assert_eq!(given(body, "R->new->f(1, 2)").as_deref(), HASH);
}

#[test]
fn an_unmeasured_list_beside_an_object_passes_one_or_more() {
    assert_eq!(given("return 's' unless @_; return {}", "R->new->f(@main::x)").as_deref(), HASH);
}

/// The call it makes to itself passes three, so it takes the other arm.
#[test]
fn a_method_that_fills_in_an_argument_and_calls_itself_returns() {
    let body = "my ($self, $v) = @_; return $self->f($v, 1) if @_ < 3; return {}";
    assert_eq!(given(body, "R->new->f(1)").as_deref(), HASH);
}

#[test]
fn a_bareword_call_of_a_qualified_sub_passes_nothing() {
    let fa = build_fa("package D; sub new { return bless {}, shift } sub go { return 's' }\npackage R;\nsub d { return D->new unless @_; return 5 }\npackage T;\nsub t { return R::d->go }\n1;\n");
    assert_eq!(fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t)).as_deref(), STRING);
}

/// Hover asks with no call: the arm every other call takes answers, though
/// the sub names no parameter but its object.
#[test]
fn a_sub_asked_about_with_no_call_answers_its_catch_all_arm() {
    let fa = build_fa("package R;\nsub path { my $self = shift; return 's' unless @_; $self->{p} = $_[0]; return $self }\n1;\n");
    let id = fa.symbols().iter().find(|s| s.name == "path").expect("the sub").id;
    assert_eq!(fa.symbol_return_type_stated(id, None).map(|t| fa.render_type(&t)).as_deref(), Some("R"));
}

#[test]
fn a_synthesized_writer_asked_about_with_no_call_answers_its_one_arm() {
    let fa = build_fa("package R;\nuse Mojo::Base -base;\nhas level => 'info';\n1;\n");
    let writer = fa.symbols().iter().filter(|s| s.name == "level" && matches!(&s.detail, SymbolDetail::Sub { params, .. } if params.len() == 1)).next().expect("the writer").id;
    assert_eq!(fa.symbol_return_type_stated(writer, None).map(|t| fa.render_type(&t)).as_deref(), Some("R"));
}

#[test]
fn a_shift_in_each_arm_of_a_choice_counts_once() {
    let body = "my $class = ref $_[0] ? ref shift : shift; return 's' unless @_; return {}";
    assert_eq!(given(body, "R->f").as_deref(), STRING);
    assert_eq!(given(body, "R->f(1)").as_deref(), HASH);
}
