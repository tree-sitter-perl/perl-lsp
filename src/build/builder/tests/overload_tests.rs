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
    InferredType::ClassName(crate::model::file_analysis::ObjectOf { class: class.into(), exact: true, supposed: false })
}

/// Each body gives what stands beside it; every one that does not is told.
fn each_gives(before: &str, rows: Vec<(&str, InferredType)>) {
    let wrong: Vec<_> = rows.into_iter().map(|(body, t)| (body, gives(&format!("{before}{body}")), Some(t))).filter(|(_, got, t)| got != t).collect();
    assert!(wrong.is_empty(), "(body, given, expected): {wrong:#?}");
}

fn open(t: InferredType) -> InferredType {
    InferredType::Open(Box::new(t), crate::solver::graph::Beside::Overload)
}

#[test]
fn an_operator_runs_the_overload_of_an_operands_class() {
    each_gives("", vec![
        ("return Num->new - 1", object("Diff")),
        ("return 1 - Num->new", object("Diff")),
        ("return Num->new + 1", object("Num")),
        ("return Num->new * 2", object("Num")),
        ("return Num->new . 'a'", object("Num")),
        ("return Kid->new - 1", object("Diff")),
        ("return Num->new ** 2", object("Num")),
        ("return Num->new % Diff->new", object("Diff")),
        ("return Plain->new x Num->new", object("Plain")),
        ("my $n = Num->new; $n -= 1; return $n", object("Diff")),
        ("my $n = Num->new; $n += 1; return $n", object("Num")),
        ("my $n = Num->new; $n++; return $n", object("Num")),
        ("my $n = Num->new; $n = $n + $_ for 1 .. 3; return $n", object("Num")),
    ]);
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
    each_gives(classes, vec![
        ("return Named->new - 1", object("Num")),
        ("return Child->new - 1", object("Diff")),
        ("return 1 - Child->new", object("Diff")),
        ("return Any->new - 1", object("Any")),
        ("return Any->new - Num->new", object("Diff")),
        ("return Plain->new - Any->new", object("Any")),
        ("my $n = Less->new; $n -= 1; return $n", object("Less")),
        ("my $n = 1; $n -= Less->new; return $n", object("Plain")),
        ("my $n = Any->new; $n = $n - Num->new for 1 .. 3; return $n - Num->new", object("Diff")),
    ]);
}

/// The operators of one operand, the named ones and the bitwise ones run an
/// overload as the rest do, some by way of another operator's (perl 5.38
/// gives each of these).
#[test]
fn every_operator_runs_its_overload() {
    let classes = "package All; use overload 'neg' => sub { Diff->new }, '!' => sub { Diff->new }, '~' => sub { Diff->new },
  'abs' => sub { Diff->new }, 'int' => sub { Diff->new }, 'sqrt' => sub { Diff->new }, 'atan2' => sub { Diff->new },
  '|' => sub { Diff->new }, '<<' => sub { Diff->new }, '==' => sub { Diff->new }, 'cmp' => sub { Diff->new }, '<=>' => sub { 0 };
sub new { bless {}, shift }
package Minus; use overload '-' => sub { Diff->new }, '<' => sub { 1 }; sub new { bless {}, shift }
package Any; use overload 'nomethod' => sub { Any->new }; sub new { bless {}, shift }
package Text; use overload '\"\"' => sub { 'text' }, 'nomethod' => sub { Text->new }; sub new { bless {}, shift }
package main; my $a = All->new; my $m = Minus->new; my $y = Any->new; my $t = Text->new; ";
    each_gives(classes, vec![
        ("return -$a", object("Diff")),
        ("return !$a", object("Diff")),
        ("return not $a", object("Diff")),
        ("return ~$a", object("Diff")),
        ("return abs($a)", object("Diff")),
        ("return int $a", object("Diff")),
        ("return sqrt($a)", object("Diff")),
        ("return atan2($a, 1)", object("Diff")),
        ("return atan2(1, $a)", object("Diff")),
        ("return $a | 1", object("Diff")),
        ("return 1 << $a", object("Diff")),
        ("return $a == 1", object("Diff")),
        ("return $a cmp 'x'", object("Diff")),
        ("$a |= 1; return $a", object("Diff")),
        // Unary minus is a subtraction where the class has no `neg`.
        ("return -$m", object("Diff")),
        ("return -$y", object("Any")),
        ("return sqrt($y)", object("Any")),
        ("$y++; return $y", object("Any")),
        ("return $t == 1", object("Text")),
    ]);
    each_gives(classes, vec![
        // An overloaded `<=>` answers `<`, whose value is still a boolean.
        ("return $a < 1", InferredType::Bool),
        ("return int $t", InferredType::Numeric),
        // A class that says how it reads as a string is joined as one.
        ("return $t . 'x'", InferredType::String),
        ("return !$t", InferredType::Bool),
    ]);
    // `abs` by way of `<` and `-` is the object where that is positive.
    let either = gives(&format!("{classes}return abs($m)"));
    assert_eq!(either.as_ref().map(crate::model::file_analysis::format_inferred_type).as_deref(), Some("Diff|Minus"));
}

/// An object that may be of a class below runs that class's overload, and
/// is the operator's own value where only another class has one.
#[test]
fn a_child_class_may_overload_what_its_parent_does_not() {
    let classes = "package Base; sub new { bless {}, shift } sub less { my $self = shift; return $self - 1 }
package Over; our @ISA = ('Base'); use overload '-' => sub { Diff->new }; package main; ";
    assert_eq!(gives(&format!("{classes}return Over->new->less")), Some(object("Diff")));
    assert_eq!(gives(&format!("{classes}return Base->new->less")), Some(InferredType::Numeric));
    let either = build_fa(&format!("{CLASSES}{classes}\n1;\n")).sub_return_type_at_arity("less", None);
    assert_eq!(either.as_ref().map(crate::model::file_analysis::format_inferred_type).as_deref(), Some("Numeric|Diff"));
}

#[test]
fn an_operator_no_operand_overloads_gives_its_own_value() {
    each_gives("", vec![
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
    ]);
    // A class whose parent nobody can read may overload anything.
    assert_eq!(gives("package Lost; our @ISA = ('Not::Here'); package main; return bless({}, 'Lost') - 1"), Some(open(InferredType::Numeric)));
}

/// The key a counting loop writes is one it reads first: it starts unset,
/// which an operator takes as its own zero.
#[test]
fn a_slot_an_operator_feeds_itself_holds_the_operators_value() {
    let read = gives("my $h = { id => 1 }; $h->{n} += 1 while $_[0]; return $h->{n}");
    assert_eq!(read, Some(InferredType::Hopefully(Box::new(InferredType::Numeric))));
}

/// A string an operator takes in a loop is the string, never the class it
/// names (perl: `'Num' - 1` is -1).
#[test]
fn a_loop_from_a_string_that_names_a_class_runs_no_overload() {
    let read = |body: &str| gives(body).as_ref().map(crate::model::file_analysis::format_inferred_type);
    assert_eq!(read("my $n = 'Num'; while ($_[0]) { $n = $n - 1 } return $n").as_deref(), Some("Numeric|'Num'"));
    assert_eq!(read("my $n = Num->new; while ($_[0]) { $n = $n + 1; $n = 'Num' if $_[1] } return $n").as_deref(), Some("Numeric|Num|'Num'"));
}

/// An object two `isa` tests prove of both classes runs the overload of the
/// one that has it (perl: a class with both as parents inherits it).
#[test]
fn an_object_of_two_classes_runs_the_overload_either_has() {
    let both = |test: &str| gives(&format!("my ($x) = @_; if ({test}) {{ return $x - 1 }} die"));
    assert_eq!(both("$x->isa('Plain') && $x->isa('Num')"), Some(object("Diff")));
    assert_eq!(both("$x->isa('Plain') && $x->isa('Diff')"), Some(InferredType::Numeric));
}

/// A handler is a method of the class nobody lists: every way to write the
/// list declares it.
#[test]
fn every_spelling_of_the_line_declares_the_handler() {
    let declared = |line: &str| {
        let fa = build_fa(&format!("package P; {line}; sub less {{ Diff->new }} sub new {{ bless {{}}, shift }}\npackage Diff; sub new {{ bless {{}}, shift }}\npackage main; sub probe {{ return P->new - 1 }}\n1;\n"));
        let hidden: Vec<_> = fa.symbols().named("(-").map(|s| (s.package.clone(), s.presentation.hide_in_outline)).collect();
        (hidden, fa.sub_return_type_at_arity("probe", None))
    };
    let one = vec![(Some("P".into()), true)];
    for line in ["use overload '-' => sub { Diff->new }", "use overload '-', \\&less", "use overload qw(- less)", "use overload ('-' => 'less')", "use if $] > 5, overload => '-' => 'less'"] {
        assert_eq!(declared(line), (one.clone(), Some(object("Diff"))), "{line}");
    }
    assert_eq!(declared("no overload '-'"), (vec![], Some(InferredType::Numeric)));
}
