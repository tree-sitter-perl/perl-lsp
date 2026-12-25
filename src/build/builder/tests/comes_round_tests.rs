//! A write that reaches code above it, because control or the value comes
//! round again. `docs/adr/cfg-tier.md` §Everything that comes
//! round again.

use super::*;

/// What a call of a sub whose body is `body` gives.
fn given(body: &str) -> Option<String> {
    let fa = build_fa(&format!("package B;\nsub new {{ return bless {{}}, shift }}\npackage T;\nuse feature 'state';\nsub t {{ {body} }}\n1;\n"));
    fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t))
}

const MAYBE_B: Option<&str> = Some("Maybe<B>");
/// A key first written on the way round.
const HOPED_B: Option<&str> = Some("Hopefully<B>");

#[test]
fn a_foreach_continue_block_runs_before_the_next_pass() {
    assert_eq!(given("my $h; my $x; for my $i (1..3) { $x = $h } continue { $h = B->new } return $x").as_deref(), MAYBE_B);
}

#[test]
fn a_foreach_next_runs_the_continue_block() {
    let body = "my $h; my $x; for my $i (1..3) { $x = $h; if ($i > 1) { $h = B->new; next } $h = undef } continue { $x = $h } return $x";
    assert_eq!(given(body).as_deref(), MAYBE_B);
}

#[test]
fn a_goto_back_carries_what_was_written_past_the_label() {
    assert_eq!(given("my $h; my $n = 0; my $x; AG: $x = $h; $h = B->new; goto AG if $n++ < 2; return $x").as_deref(), MAYBE_B);
}

#[test]
fn a_goto_back_carries_a_key() {
    let body = "my $h = {a => 1}; my $n = 0; my $x; AG: $x = $h->{z}; $h->{z} = B->new; goto AG if $n++ < 2; return $x";
    assert_eq!(given(body).as_deref(), HOPED_B);
}

#[test]
fn a_goto_out_of_a_loop_carries_what_the_loop_wrote() {
    let body = "my $h; my $n = 0; my $x; AG: $x = $h; for my $i (1..3) { $h = B->new; goto AG if $n++ < 2; $h = undef } return $x";
    assert_eq!(given(body).as_deref(), MAYBE_B);
}

#[test]
fn a_goto_ahead_skips_what_is_written_between() {
    assert_eq!(given("my ($c) = @_; my $h = B->new; goto ZZ if $c; $h = undef; ZZ: 1; return $h").as_deref(), MAYBE_B);
}

#[test]
fn a_goto_lands_on_the_label_a_string_names() {
    let body = "my $h; my $n = 0; my $x; AG: $x = $h; $h = B->new; goto \"AG\" if $n++ < 2; return $x";
    assert_eq!(given(body), Some("B|…".into()));
}

#[test]
fn a_computed_goto_may_land_on_any_label_of_its_sub() {
    let body = "my ($l) = @_; my $h; my $n = 0; my $x; AG: $x = $h; $h = B->new; goto $l if $n++ < 2; return $x";
    assert_eq!(given(body), Some("B|…".into()));
}

#[test]
fn a_goto_lands_on_no_label_of_another_sub() {
    let body = "my $h; my $x; AG: $x = $h; $h = B->new; my $f = sub { goto AG }; return $x";
    assert_eq!(given(body).as_deref(), Some("Undef"));
}

#[test]
fn a_goto_at_the_top_of_a_file_carries_its_writes() {
    let fa = build_fa("package B;\nsub new { return bless {}, shift }\npackage main;\nmy $h; my $n = 0; my $x;\nAG: $x = $h;\n$h = B->new;\ngoto AG if $n++ < 2;\nmy $y = $x;\n");
    let y = fa.inferred_type_via_bag("$y", tree_sitter::Point::new(8, 0)).map(|t| fa.render_type(&t));
    assert_eq!(y.as_deref(), MAYBE_B);
}

/// `OUT` is reached past the `exit`, so a call of `f` may come back.
#[test]
fn a_sub_a_goto_carries_past_an_exit_comes_back() {
    let fa = build_fa(
        "package B;\nsub new { return bless {}, shift }\npackage T;\nsub f { if ($_[0]) { goto OUT } exit 1; OUT: 1 }\nsub t { my $x; if ($_[0]) { $x = B->new; f(1) } return $x }\n1;\n",
    );
    assert_eq!(fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t)).as_deref(), MAYBE_B);
}

#[test]
fn a_state_scalar_holds_what_the_last_call_left() {
    assert_eq!(given("state $s; my $x = $s; $s = B->new; return $x").as_deref(), MAYBE_B);
}

#[test]
fn a_state_scalar_is_given_its_first_value_once() {
    assert_eq!(given("state $s = undef; my $x = $s; $s = B->new; return $x").as_deref(), MAYBE_B);
}

#[test]
fn a_state_scalar_holds_a_key_the_last_call_wrote() {
    assert_eq!(given("state $s = {a => 1}; my $x = $s->{z}; $s->{z} = B->new; return $x").as_deref(), HOPED_B);
}

#[test]
fn a_state_hash_holds_a_key_the_last_call_wrote() {
    assert_eq!(given("state %s; my $x = $s{k}; $s{k} = B->new; return $x").as_deref(), HOPED_B);
}

#[test]
fn a_state_scalar_in_a_loop_holds_what_the_last_pass_left() {
    assert_eq!(given("my $x; for (1..2) { state $s; $x = $s; $s = B->new } return $x").as_deref(), MAYBE_B);
}

#[test]
fn a_state_scalar_nothing_else_writes_keeps_its_first_value() {
    assert_eq!(given("state $s = B->new; return $s").as_deref(), Some("B"));
}

#[test]
fn a_state_scalar_filled_when_empty_holds_the_object() {
    assert_eq!(given("state $s; if (!$s) { $s = B->new } return $s").as_deref(), Some("B"));
}

/// The call that dies leaves the object, and the next one reads it.
#[test]
fn a_state_scalar_holds_what_a_call_that_died_left() {
    assert_eq!(given("state $s; my $x = $s; $s = B->new; die if $_[0]; $s = undef; return $x").as_deref(), MAYBE_B);
}

/// A label reads what any jump of the sub carries, so `BB` is told of the
/// object only the jump to `AA` leaves.
#[test]
fn a_label_reads_what_a_jump_to_another_label_carries() {
    let body = "my $h; my $x; my $n = 0; goto BB if $_[0]; AA: $h = undef; BB: $x = $h; return $x if $n++; $h = B->new; goto AA";
    assert_eq!(given(body).as_deref(), MAYBE_B);
}

/// The reference may outlive the call, so any code may write the hash.
#[test]
fn a_state_hash_written_through_a_reference_reads_open() {
    assert_eq!(given("state %s; my $x = $s{k}; my $r = \\%s; $r->{k} = B->new; return $x").as_deref(), Some("unknown"));
}

/// The assignment runs before the sub it returns from is left.
#[test]
fn a_state_scalar_holds_what_the_last_return_assigned() {
    assert_eq!(given("state $s; return defined($s = B->new) if $_[0]; return $s").as_deref(), Some("Maybe<Bool|B>"));
}

#[test]
fn a_state_scalar_holds_what_a_pass_that_went_on_early_left() {
    let body = "my $x; for (1..3) { state $s; $x = $s; if ($_[0]) { $s = B->new; next } } return $x";
    assert_eq!(given(body).as_deref(), MAYBE_B);
}

/// The jump runs into the loop past its test, and the next pass reads what
/// it carried.
#[test]
fn a_goto_into_a_loop_goes_round_it() {
    let body = "my $h; my $n = 0; for my $i (1..3) { return $h if $_[0]; L: 1; } $h = B->new; goto L if $n++ < 2; return 1";
    assert_eq!(given(body).as_deref(), Some("Maybe<Numeric|B>"));
}
