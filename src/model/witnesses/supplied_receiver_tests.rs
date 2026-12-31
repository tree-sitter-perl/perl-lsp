//! What a `method` is handed: the object it is called on in `$self`, which it
//! does not write, and the arguments in the parameters it does.

use super::slot_writes_tests::returned;

const CORE: &str = "use v5.38; use experimental 'class';\nclass Hat { }\n";

/// The object is off `@_` before the body runs, so a signature, a `shift`, an
/// unpack and `$_[0]` all start at the first argument.
#[test]
fn a_methods_first_parameter_is_the_first_argument() {
    let src = format!(
        r#"{CORE}class Box {{
  method sig ($x, $y = 2) {{ return $x }} method late ($x, $y = 2) {{ return $y }}
  method taken {{ my $x = shift; return $x }} method listed {{ my ($x, $y) = @_; return $y }}
  method placed {{ return $_[0] }} method own ($x) {{ return $self }}
}}
package main;
sub q_sig {{ return Box->new->sig(Hat->new) }}
sub q_late {{ return Box->new->late(1, Hat->new) }}
sub q_taken {{ return Box->new->taken(Hat->new) }}
sub q_listed {{ return Box->new->listed(1, Hat->new) }}
sub q_placed {{ return Box->new->placed(Hat->new) }}
sub q_own {{ return Box->new->own(Hat->new) }}
"#
    );
    assert_eq!(
        returned(&src, ["q_sig", "q_late", "q_taken", "q_listed", "q_placed", "q_own"]),
        ["Hat", "Hat", "Hat", "Hat", "Hat", "Box"]
    );
}

/// `method (...) {...}` holds the object it is called on as a named one does.
#[test]
fn an_anonymous_method_holds_its_receiver_and_its_arguments() {
    let src = format!(
        r#"{CORE}class Box {{
  method arg {{ my $m = method ($x) {{ return $x }}; return $self->$m(Hat->new) }}
  method own {{ my $m = method ($x) {{ return $self }}; return $self->$m(Hat->new) }}
  method after {{ my $m = method {{ my $x = shift; return $x }}; my $y = shift; return $y }}
}}
package main;
sub q_arg {{ return Box->new->arg }}
sub q_own {{ return Box->new->own }}
sub q_after {{ return Box->new->after(Hat->new) }}
"#
    );
    assert_eq!(returned(&src, ["q_arg", "q_own", "q_after"]), ["Hat", "Box", "Hat"]);
}

/// A signature binds its parameters before the body takes anything off `@_`.
#[test]
fn a_signature_keeps_what_it_bound_past_a_shift() {
    let src = format!("{CORE}package main;\nsub first ($x) {{ shift; return $x }}\nsub q_first {{ return first(Hat->new) }}\n");
    assert_eq!(returned(&src, ["q_first"]), ["Hat"]);
}
