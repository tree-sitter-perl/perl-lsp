//! A callable that calls itself on other arguments answers for those too
//! (`registry.rs`, `RoundCall`).

use crate::model::file_analysis::InferredType;
use crate::model::witnesses::ReadPoint;

/// What each of `names` holds at the end of `src`: the same whether they are
/// asked in the order given or in the reverse one.
fn at_the_end<const N: usize>(src: &str, names: [&str; N]) -> [InferredType; N] {
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    let ask = |order: &mut dyn Iterator<Item = usize>| {
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        let end = ReadPoint::position(tree_sitter::Point::new(src.lines().count(), 0));
        let mut held = names.map(|_| InferredType::Unknown);
        for i in order {
            held[i] = fa.inferred_type_via_bag_ctx(names[i], end, None).unwrap_or_else(|| panic!("{} has a type", names[i]));
        }
        held
    };
    let there = ask(&mut (0..N));
    assert_eq!(there, ask(&mut (0..N).rev()), "the order asked in");
    there
}

/// The values `t` may be, one by one.
fn arms(t: &InferredType) -> Vec<InferredType> {
    match t {
        InferredType::Open(t) => arms(t),
        InferredType::Union(all) => all.iter().cloned().collect(),
        one => vec![one.clone()],
    }
}

fn may_be_a_list(t: &InferredType) -> bool {
    arms(t).iter().any(|t| matches!(t, InferredType::Sequence(_)))
}

fn may_be_a_hash(t: &InferredType) -> bool {
    arms(t).iter().any(|t| matches!(t, InferredType::HashWithKeys { .. }))
}

/// Each sub calls itself on arguments of another type, and what it returns
/// is one of them. The first call's arguments alone would answer `String`.
#[test]
fn a_recursive_call_on_other_arguments_answers_for_those() {
    let [method, function, swapped, nested, pair] = at_the_end(
        r#"package R;
sub new { bless {}, shift }
sub wrap { my ($self, $x) = @_; return $x if ref $x; return $self->wrap([$x]) }
sub fwrap { my ($x) = @_; return $x if ref $x; return fwrap([$x]) }
sub swap { my ($x, $y, $n) = @_; return $x if !$n; return swap($y, $x, $n - 1) }
sub nest { my ($x, $n) = @_; return $x if !$n; return nest({ in => $x }, $n - 1) }
sub ping { my ($x) = @_; return $x if ref $x; return pong($x) }
sub pong { my ($x) = @_; return ping({ in => $x }) }
my $method = R->new->wrap('a');
my $function = fwrap('a');
my $swapped = swap('a', [1], 1);
my $nested = nest('a', 2);
my $pair = ping('a');
"#,
        ["$method", "$function", "$swapped", "$nested", "$pair"],
    );
    assert!(may_be_a_list(&method), "['a']: {method:?}");
    assert!(may_be_a_list(&function), "['a']: {function:?}");
    assert!(may_be_a_list(&swapped), "[1]: {swapped:?}");
    assert!(may_be_a_hash(&nested), "{{ in => {{ in => 'a' }} }}: {nested:?}");
    assert!(may_be_a_hash(&pair), "{{ in => 'a' }}: {pair:?}");
}

/// The body asks another sub about its argument before it calls itself on
/// that answer, so each round's arguments are read on the way to the next.
#[test]
fn a_recursive_call_on_what_a_helper_answers_ends() {
    let [deep] = at_the_end(
        r#"sub id { my ($v) = @_; return $v }
sub deep { my ($x, $n) = @_; my $y = id($x); return $y if !$n; return deep([$y], $n - 1) }
my $deep = deep('a', 2);
"#,
        ["$deep"],
    );
    assert!(may_be_a_list(&deep), "[['a']]: {deep:?}");
}

/// The inner call's receiver is known only once the outer one's answer is,
/// so the solver dispatches it, off the path the outer one is on.
#[test]
fn a_recursive_call_the_solver_dispatches_answers_for_its_own_arguments() {
    let [given] = at_the_end(
        r#"package Q;
sub new { bless {}, shift }
sub give {
    my ($self, $x) = @_;
    return { with => $x, by => $self } if ref $x;
    return $self->give({ $x => 1 })->{by}->give([$x]);
}
my $given = Q->new->give('a')->{with};
"#,
        ["$given"],
    );
    assert!(may_be_a_list(&given), "['a']: {given:?}");
}

/// A recursion whose arguments keep their types is one question, as if it
/// passed none.
#[test]
fn a_recursive_call_on_the_same_types_reads_the_call_it_is_in() {
    let [counted] = at_the_end(
        "sub count { my ($n) = @_; return $n if $n > 10; return count($n + 1) }\nmy $counted = count(1);\n",
        ["$counted"],
    );
    assert_eq!(counted, InferredType::Numeric);
}

/// A list nothing measured counts no place, so nothing says it is what the
/// first call passed. A body walked for that one alone never comes back.
/// (The solver's own dispatch of such a call: `stress/shapes`, `CoreNumber`.)
#[test]
fn a_recursive_call_on_an_unmeasured_list_answers_for_it() {
    let [spread] = at_the_end(
        r#"sub spread { my ($x) = @_; return $x if ref $x; my @y = map { [$_] } glob($x); return spread(@y) }
my @more = glob('*');
my $spread = spread('a', @more);
"#,
        ["$spread"],
    );
    assert_ne!(spread, InferredType::Never, "[...]");
}
