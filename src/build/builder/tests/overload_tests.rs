//! An operator on an object runs what its class overloads it with
//! (`use overload`), and is the operator's own value on anything else.

use super::*;

const CLASSES: &str = "package Num;
my $first; BEGIN { $first = sub { $_[0] } }
use overload '-' => sub { Diff->new }, '+' => \\&add, '*' => 'mul', '+=' => sub { $_[0] }, '.' => sub { Num->new },
  '**' => $first, '%' => sub { $_[1] }, 'x' => sub { my ($own, $other) = @_; $other }, fallback => 1;
sub new { bless {}, shift }
sub add { Num->new }
sub mul { Num->new }
package Diff; sub new { bless {}, shift }
package Kid; our @ISA = ('Num');
package Plain; sub new { bless {}, shift }
package main;
";

fn gives(body: &str) -> Option<InferredType> {
    build_fa(&format!("{CLASSES}sub probe {{ {body} }}\n1;\n")).sub_return_type_at_arity("probe", None)
}

fn object(class: &str) -> InferredType {
    InferredType::ClassName(class.into())
}

fn open(t: InferredType) -> InferredType {
    InferredType::Open(Box::new(t))
}

#[test]
fn an_operator_runs_the_overload_of_an_operands_class() {
    for (body, class) in [
        ("return Num->new - 1", "Diff"),
        ("return 1 - Num->new", "Diff"),
        ("return Num->new + 1", "Num"),
        ("return Num->new * 2", "Num"),
        ("return Num->new . 'a'", "Num"),
        ("return Kid->new - 1", "Diff"),
        ("return Num->new ** 2", "Num"),
        ("return Num->new % Diff->new", "Diff"),
        ("return Plain->new x Num->new", "Plain"),
        ("my $n = Num->new; $n -= 1; return $n", "Diff"),
        ("my $n = Num->new; $n += 1; return $n", "Num"),
        ("my $n = Num->new; $n++; return $n", "Num"),
        ("my $n = Num->new; $n = $n + $_ for 1 .. 3; return $n", "Num"),
    ] {
        assert_eq!(gives(body), Some(object(class)), "{body}");
    }
}

#[test]
fn an_operator_no_operand_overloads_gives_its_own_value() {
    for (body, own) in [
        ("return Num->new / 2", InferredType::Numeric),
        ("return Plain->new - 1", InferredType::Numeric),
        ("return 3 - 1", InferredType::Numeric),
        ("return 'Num' - 1", InferredType::Numeric),
        ("my $n = 40; $n = $n - 1 while $n > 3; return $n", InferredType::Numeric),
        ("my $n; $n += 1 for 1 .. 3; return $n", InferredType::Optional(Box::new(InferredType::Numeric))),
        ("my $s; $s .= 'x' for 1 .. 3; return $s", InferredType::Optional(Box::new(InferredType::String))),
        // Nothing says what these are, so they may be objects too.
        ("my ($n) = @_; return $n - 1", open(InferredType::Numeric)),
        ("my ($n) = @_; return 'a' . $n", open(InferredType::String)),
    ] {
        assert_eq!(gives(body), Some(own), "{body}");
    }
    // A class whose parent nobody can read may overload anything.
    assert!(!gives("package Lost; our @ISA = ('Not::Here'); package main; return bless({}, 'Lost') - 1").is_some_and(|t| t.is_known()));
}

/// The key a counting loop writes is one it reads first: it starts unset,
/// which an operator takes as its own zero.
#[test]
fn a_slot_an_operator_feeds_itself_holds_the_operators_value() {
    let read = gives("my $h = { id => 1 }; $h->{n} += 1 while $_[0]; return $h->{n}");
    assert_eq!(read, Some(InferredType::Hopefully(Box::new(InferredType::Numeric))));
}

/// A plugin's method that is a written sub is run with the call it got, so
/// the sub's parameters are the call's arguments.
#[test]
fn a_registered_sub_reads_the_arguments_of_a_call_of_its_name() {
    let src = "package App;
use Mojo::Base 'Mojolicious';
sub startup { my $app = shift; $app->helper(second => sub { my ($c, $x) = @_; $x }); }
package Plain; sub new { bless {}, shift }
package main;
sub probe { return App->new->second(Plain->new) }
1;
";
    assert_eq!(build_fa(src).sub_return_type_at_arity("probe", None), Some(object("Plain")));
}
