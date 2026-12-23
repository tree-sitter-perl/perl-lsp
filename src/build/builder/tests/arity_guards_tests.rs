//! Which arm of an arity-guarded accessor a call reaches: the guard counts
//! what is left of `@_`, and a call's arity counts the list it passes,
//! spreads measured where the call is read.

use super::*;

const PRELUDE: &str = "\
package P;
sub new { bless {x => 1}, shift }
sub one { my $self = shift; return 'got' unless @_; $self->{x} = shift; return $self }
sub two { my ($self, $name) = (shift, shift); return 'got' unless @_; $self->{$name} = shift; return $self }
sub three { my $self = shift; my $a = shift; my $b = shift; return 'got' unless @_; return $self }
sub late { my $self = shift; my $n = shift if $_[0]; return 'got' unless @_; return $self }
sub br { my $self = shift; if ($_[0]) { shift } return 'got' unless @_; return $self }
sub hdr { my ($self, $name) = (shift, shift); return $self if @_; return undef unless $self->{$name}; return join ', ', 'a' }
sub one_get { my $self = shift; return $self if @_; return undef unless $self->{x}; return 'v' }
sub parts { shift->two(x => @_) }
sub fwd { my $self = shift; $self->one(@_) }
sub fixed { my $self = shift; return 'none' unless @_; return 'one' if @_ == 1; return $self }
sub opened { my $self = shift; if (@_) { $self->{k} or return undef; } return 'v' }
sub checked { my $self = shift; @_ > 0 && ref $_[0] ne 'HASH' and return; return 'v' }
package main;
";

fn returns(body: &str) -> Option<InferredType> {
    let src = format!("{PRELUDE}sub probe {{ {body} }}\n1;\n");
    build_fa(&src).sub_return_type_at_arity("probe", None)
}

fn is_string(t: &Option<InferredType>) -> bool {
    matches!(t, Some(InferredType::String))
}

fn is_p(t: &Option<InferredType>) -> bool {
    t.as_ref().and_then(|t| t.class_name()) == Some("P")
}

#[test]
fn two_shifts_before_the_guard_make_it_the_one_argument_arm() {
    assert!(is_string(&returns("my $o = P->new; return $o->two('x');")), "getter");
    assert!(is_p(&returns("my $o = P->new; return $o->two('x', 1);")), "setter");
}

#[test]
fn three_shifts_before_the_guard_make_it_the_two_argument_arm() {
    assert!(is_string(&returns("my $o = P->new; return $o->three(1, 2);")), "getter");
    assert!(is_p(&returns("my $o = P->new; return $o->three(1, 2, 3);")), "setter");
}

#[test]
fn a_shift_that_may_not_run_is_not_counted() {
    // `shift if …` and a shift in a branch may not run: the guard keeps the
    // band the invocant's shift gives.
    assert!(is_string(&returns("my $o = P->new; return $o->late;")), "modifier");
    assert!(is_string(&returns("my $o = P->new; return $o->br;")), "branch");
}

#[test]
fn one_shift_keeps_the_guard_as_written() {
    assert!(is_p(&returns("my $o = P->new; return $o->one(1);")), "setter");
    assert!(is_string(&returns("my $o = P->new; return $o->one;")), "getter");
}

#[test]
fn a_forwarded_argument_window_counts_the_callers_arguments() {
    // `parts` passes `x` and what is left of its own `@_`.
    assert!(is_string(&returns("my $o = P->new; return $o->parts;")), "getter");
    assert!(is_p(&returns("my $o = P->new; return $o->parts(1);")), "setter");
    assert!(is_string(&returns("my $o = P->new; return $o->fwd;")), "plain getter");
    assert!(is_p(&returns("my $o = P->new; return $o->fwd(1);")), "plain setter");
}

#[test]
fn an_unknown_call_counts_as_the_one_argument_it_is_written_as() {
    for method in ["one", "fwd"] {
        assert!(is_p(&returns(&format!("my $o = P->new; return $o->{method}($o->mystery);"))), "{method}");
        assert!(is_p(&returns(&format!("my $o = P->new; return $o->{method}(mystery());"))), "{method}");
    }
}

#[test]
fn a_spread_of_a_measured_list_counts_its_values() {
    assert_eq!(returns("my $o = P->new; my @p = (1); return $o->fixed(@p);"), Some(InferredType::String));
    assert!(is_p(&returns("my $o = P->new; my @p = (1, 2); return $o->fixed(@p);")), "two values");
    assert!(is_p(&returns("my $o = P->new; my %h = (a => 1); return $o->fixed(%h);")), "a hash's pairs");
}

#[test]
fn a_spread_of_an_unmeasured_list_gives_no_arity() {
    // `@ARGV` may hold any number of values: no arm is picked for it.
    let t = returns("my $o = P->new; return $o->fixed(@ARGV);");
    assert_ne!(t, Some(InferredType::String), "{t:?}");
}


#[test]
fn returns_in_one_band_join() {
    // Both getter returns run at the getter's arity: the answer is either.
    let optional_string = |t: Option<InferredType>| matches!(&t, Some(InferredType::Optional(inner)) if **inner == InferredType::String);
    let t = returns("my $o = P->new; return $o->hdr('x');");
    assert!(optional_string(t.clone()), "two shifts: {t:?}");
    let t = returns("my $o = P->new; return $o->one_get;");
    assert!(optional_string(t.clone()), "one shift: {t:?}");
    assert!(is_p(&returns("my $o = P->new; return $o->hdr('x', 1);")), "the setter arm stays its own");
}

#[test]
fn a_band_whose_return_may_be_skipped_falls_through() {
    // `if (@_) { … or return undef }`: a call with arguments may pass the
    // return and reach the one after the block.
    let t = returns("my $o = P->new; return $o->opened('x');");
    assert!(matches!(&t, Some(InferredType::Optional(inner)) if **inner == InferredType::String), "{t:?}");
}

#[test]
fn a_band_one_side_of_a_conjunction_guards_falls_through() {
    // `@_ > 0 && ref $_[0] ne 'HASH' and return`: one argument is needed for
    // the return, not enough for it; a hash argument reaches the next one.
    let t = returns("my $o = P->new; return $o->checked({});");
    assert!(matches!(&t, Some(InferredType::Optional(inner)) if **inner == InferredType::String), "{t:?}");
}

/// A range or a repeated group before an argument leaves its place counted
/// from the end alone, and the arity counts the values it gives; a repeated
/// string is one value.
#[test]
fn an_argument_that_makes_a_list_is_counted_as_one() {
    use crate::cst::{Field, Kind, NodeExt};
    let place = |first: &str| {
        let src = format!("f({first}, 'k', 1);");
        let tree = parse(&src);
        let mut node = tree.root_node();
        while !node.is(Kind::FunctionCallExpression) {
            node = node.named_child(0).expect("a call");
        }
        let args = crate::cst::list_elements(node.field(Field::Arguments).expect("arguments"));
        let place = crate::build::builder::extract::arg_places(&args)[1].clone();
        (place.from_start, place.from_end)
    };
    for list in ["1..3", "('q') x 3", "(('q')) x 3", "qw(q) x 3"] {
        assert_eq!(place(list), (None, Some(1)), "{list}");
    }
    for one in ["'q' x 3", "1 + 3"] {
        assert_eq!(place(one), (Some(1), Some(1)), "{one}");
    }
    for (args, two) in [("('q') x 1", false), ("('q') x 2", true), ("1..1", false), ("1..2", true), ("qw(a)", false), ("qw(a b)", true), ("map { $_ } 1, 2", true), ("$_[0] ? (1, 2) : (3, 4)", true)] {
        let t = returns(&format!("my $o = P->new; return $o->fixed({args});"));
        assert_eq!((is_p(&t), is_string(&t)), (two, !two), "{args}: {t:?}");
    }
}
