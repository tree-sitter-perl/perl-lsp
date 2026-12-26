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

/// A name in place of a sub is a method of the object: a child's own runs.
/// `nomethod` runs for an operator neither operand overloads, the left
/// one's first (perl 5.38 gives each of these).
#[test]
fn an_operator_runs_the_overload_perl_picks() {
    let classes = "package Named; use overload '-' => 'minus'; sub new { bless {}, shift } sub minus { Num->new }
package Child; our @ISA = ('Named'); sub minus { Diff->new }
package Any; use overload 'nomethod' => sub { Any->new }; sub new { bless {}, shift }
package Less; use overload '-=' => sub { Less->new }, '-' => sub { Plain->new }; sub new { bless {}, shift }
package main; ";
    for (body, class) in [
        ("return Child->new - 1", "Diff"),
        ("return 1 - Child->new", "Diff"),
        ("return Any->new - 1", "Any"),
        ("return Any->new - Num->new", "Diff"),
        ("return Plain->new - Any->new", "Any"),
        ("my $n = Less->new; $n -= 1; return $n", "Less"),
        ("my $n = 1; $n -= Less->new; return $n", "Plain"),
        ("my $n = Any->new; $n = $n - Num->new for 1 .. 3; return $n - Num->new", "Diff"),
    ] {
        assert_eq!(gives(&format!("{classes}{body}")), Some(object(class)), "{body}");
    }
    // The object a method runs on may be of a class below, so the parent's
    // answer holds the child's too, as it does where the method is called.
    let called = "package Spelt; use overload '-' => sub { $_[0]->minus }; sub new { bless {}, shift } sub minus { Num->new }
package Below; our @ISA = ('Spelt'); sub minus { Diff->new } package main; ";
    let either = gives(&format!("{called}return Spelt->new - 1"));
    assert_eq!(either.as_ref().map(crate::model::file_analysis::format_inferred_type).as_deref(), Some("Diff|Num"));
    assert_eq!(gives(&format!("{classes}return Named->new - 1")), either);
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
