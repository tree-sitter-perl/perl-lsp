//! What the front of `@_` is once a sub has taken from it or added to it,
//! for each reader of it. `docs/adr/return-expr.md` §Parameters.

use super::*;

const SRC_HEAD: &str = "\
package Dur; sub new { return bless {}, shift } sub len { return 'x' }
package R;
sub new { return bless {}, shift }
sub len { return 1 }
";

/// What `$r->f(Dur->new)` gives, `f` being `body`.
fn given(body: &str) -> Option<String> {
    let fa = build_fa(&format!("{SRC_HEAD}sub f {{ {body} }}\nsub t {{ my $v = R->new->f(Dur->new); return $v }}\n1;\n"));
    fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t))
}

/// The class `len` is called on in `sub f { <body> }`, no call in hand.
fn called_on(body: &str) -> Option<String> {
    let fa = build_fa(&format!("{SRC_HEAD}sub f {{ {body} }}\n1;\n"));
    let r = fa.refs().iter().find(|r| r.target_name == "len" && matches!(r.kind, RefKind::MethodCall { .. })).expect("the call");
    fa.method_call_invocant_type(r, None).and_then(|t| t.class_name().map(str::to_string))
}

/// `f`'s parameters, the receiver marked.
fn params(sub: &str) -> Vec<(String, bool)> {
    let fa = build_fa(&format!("use v5.36;\n{SRC_HEAD}{sub}\n1;\n"));
    let f = fa.symbols().iter().find(|s| s.name == "f").expect("f");
    fa.params_of(f).iter().map(|p| (p.name.clone(), p.is_invocant())).collect()
}

fn named(names: &[(&str, bool)]) -> Vec<(String, bool)> {
    names.iter().map(|(n, i)| (n.to_string(), *i)).collect()
}

#[test]
fn the_front_slot_is_the_object_until_it_is_shifted() {
    assert_eq!(given("return $_[0]").as_deref(), Some("R"));
}

#[test]
fn the_front_slot_after_a_shift_is_the_first_argument() {
    assert_eq!(given("my $self = shift; my $x = $_[0]; return $x").as_deref(), Some("Dur"));
}

#[test]
fn a_shift_that_names_the_array_moves_the_front() {
    assert_eq!(given("my $self = shift @_; my $x = $_[0]; return $x").as_deref(), Some("Dur"));
}

#[test]
fn an_unshift_puts_its_value_in_front() {
    assert_eq!(given("my $self = shift; unshift @_, 'a'; my $x = $_[0]; return $x").as_deref(), Some("String"));
}

#[test]
fn a_shift_on_one_path_leaves_either_in_front() {
    assert_eq!(given("if ($main::x) { shift } my $x = $_[0]; return $x").as_deref(), Some("Dur|R"));
}

#[test]
fn a_method_on_the_front_slot_runs_on_the_object_until_it_is_shifted() {
    assert_eq!(called_on("$_[0]->len").as_deref(), Some("R"));
}

#[test]
fn a_method_on_the_front_slot_after_a_shift_runs_on_no_known_class() {
    assert_eq!(called_on("my $self = shift; $_[0]->len"), None);
}

#[test]
fn a_method_on_a_second_shift_runs_on_no_known_class() {
    assert_eq!(called_on("my $self = shift; shift->len"), None);
}

#[test]
fn a_method_on_an_anonymous_subs_first_shift_runs_on_the_object() {
    assert_eq!(called_on("return sub { shift->len }").as_deref(), Some("R"));
}

#[test]
fn a_method_on_an_anonymous_subs_second_shift_runs_on_no_known_class() {
    assert_eq!(called_on("return sub { my $c = shift; shift->len }"), None);
}

#[test]
fn a_dropped_argument_keeps_its_place() {
    assert_eq!(params("sub f { my (undef, $x) = @_; return $x }"), named(&[("$", true), ("$x", false)]));
}

#[test]
fn a_bare_shift_keeps_its_arguments_place() {
    assert_eq!(params("sub f { shift; my $x = shift; return $x }"), named(&[("$", true), ("$x", false)]));
}

#[test]
fn a_slot_read_binds_the_place_it_names() {
    assert_eq!(params("sub f { my $x = $_[1]; my $self = $_[0]; return $x }"), named(&[("$self", true), ("$x", false)]));
}

#[test]
fn a_slot_read_after_a_shift_counts_the_shift() {
    assert_eq!(params("sub f { my $self = shift; my $y = $_[1]; return $y }"), named(&[("$self", true), ("$", false), ("$y", false)]));
}

#[test]
fn the_name_after_a_dropped_argument_is_no_receiver() {
    assert_eq!(called_on("my (undef, $x) = @_; $x->len"), None);
}

#[test]
fn a_splice_off_the_front_moves_it_as_shifts_do() {
    assert_eq!(given("splice @_, 0, 1; my $x = $_[0]; return $x").as_deref(), Some("Dur"));
}

#[test]
fn a_splice_that_replaces_the_front_puts_its_value_there() {
    assert_eq!(given("splice @_, 0, 2, 'a'; my $x = $_[0]; return $x").as_deref(), Some("String"));
}

#[test]
fn a_splice_past_the_front_leaves_the_object_first() {
    assert_eq!(called_on("splice @_, 1, 1; $_[0]->len").as_deref(), Some("R"));
}

#[test]
fn a_value_spliced_in_past_the_front_leaves_the_object_first() {
    assert_eq!(called_on("splice @_, 1, 0, 'a'; $_[0]->len").as_deref(), Some("R"));
}

#[test]
fn a_splice_at_a_computed_offset_may_move_the_front() {
    assert_eq!(called_on("splice @_, $main::i, 1; $_[0]->len"), None);
}

/// What `R->new->f(<args>)` gives where `f` runs `edit` and then returns
/// `'s'` for `@_ == 1` and a `Dur` otherwise.
fn guarded(edit: &str, args: &str) -> Option<String> {
    let fa = build_fa(&format!(
        "{SRC_HEAD}sub f {{ {edit}; return 's' if @_ == 1; return Dur->new }}\nsub t {{ my $v = R->new->f({args}); return $v }}\n1;\n"
    ));
    fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t))
}

#[test]
fn a_count_test_after_a_splice_counts_what_it_took() {
    assert_eq!(guarded("splice @_, 0, 2", "1, 2").as_deref(), Some("String"));
}

#[test]
fn a_count_test_after_a_splice_past_the_front_may_go_either_way() {
    assert_eq!(guarded("my $self = shift; splice @_, 1, 1", "1, 2").as_deref(), Some("String|Dur"));
}

#[test]
fn a_count_test_after_a_pop_counts_what_it_took() {
    assert_eq!(guarded("my $self = shift; pop", "1, 2").as_deref(), Some("String"));
}

#[test]
fn a_count_test_after_an_unshift_counts_what_it_added() {
    assert_eq!(guarded("my $self = shift; shift; unshift @_, 'a'", "1").as_deref(), Some("String"));
}

#[test]
fn a_count_test_after_an_edit_of_unknown_length_picks_no_arm() {
    assert_eq!(guarded("my $self = shift; push @_, g()", "1").as_deref(), Some("String|Dur"));
}
