//! A callable that calls itself on other arguments answers for those too
//! (`registry.rs`, `RoundCall`).

use crate::solver::graph::Beside;
use crate::model::file_analysis::{InferredType, Span};
use crate::model::witnesses::{ReadPoint, ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment};

/// What each of `names` holds at the end of `src`.
fn at_the_end<const N: usize>(src: &str, names: [&str; N]) -> [InferredType; N] {
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let end = ReadPoint::position(tree_sitter::Point::new(src.lines().count(), 0));
    names.map(|name| fa.inferred_type_via_bag_ctx(name, end, None).unwrap_or_else(|| panic!("{name} has a type")))
}

/// The values `t` may be, one by one.
fn arms(t: &InferredType) -> Vec<InferredType> {
    match t {
        InferredType::Open(t, _) => arms(t),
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

/// A tree walk calls itself on each child and hands the results to a call
/// nothing types: its own value names none of them, so nothing but its frame's
/// close is left to solve the inner calls.
#[test]
fn a_recursive_call_the_answer_does_not_hold_is_still_solved() {
    let [rule, count] = at_the_end(
        r#"package R;
sub new { bless {}, shift }
sub rule { my ($self, $tests) = @_; my @kids = map { $self->rule($_) } @$tests; $self->{made}->(@kids); return R->new }
sub count { my ($tree) = @_; report(map { count($_) } @$tree); return 1 }
my $rule = R->new->rule([]);
my $count = count([]);
"#,
        ["$rule", "$count"],
    );
    assert_eq!(rule.class_name(), Some("R"), "{rule:?}");
    assert_eq!(count, InferredType::Numeric, "{count:?}");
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
        "sub count { my ($n) = @_; return $n if $n < 10; return count(length $n) }\nmy $counted = count(1);\n",
        ["$counted"],
    );
    assert_eq!(counted, InferredType::Numeric);
}

/// A list nothing measured counts no place, so nothing says it is what the
/// first call passed. A body walked for that one alone never comes back.
/// (The solver's own dispatch of such a call: `stress/shapes`, `EmptyRound`.)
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

/// `bround` is called with one argument, so it hands `objectify` three, and
/// `objectify` comes back round to itself through `new` and `round`, which
/// hands it a list nobody measured. Its body is the one being walked: walked
/// again for the other count, it read the `@a` of the call with three. What
/// `round`'s call answers is a list of anything, asked after `bround`'s.
#[test]
fn a_call_that_counts_its_arguments_otherwise_reads_none_of_the_outer_calls_variables() {
    let src = r#"package Big;
our @ISA = qw(Exporter);
sub accuracy {
    my $x = shift;
    $x = $x->bround($a) if $a;
}
sub new {
    my $self = shift;
    $self = $self->round(@r)
}
sub round {
    my ($class, $self, @args) = ref($_[0]) ? (ref($_[0]), @_) : objectify(1, @_);
    return $self->bnan() if defined $a && defined $p;
}
sub bround {
    my ($class, $x, @a) = ref($_[0]) ? (ref($_[0]), @_) : objectify(1, @_);
    my ($scale, $mode) = $x->_scale_a(@a);
    return $x if !defined $scale || $x->modify('bround');
}
sub objectify {
    my $count = shift;
    my @a = @_;
    $a[$i] = $a[0]->new($a[$i]);
    return @a;
}
"#;
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let _pass = fa.query_pass(None);
    let ctx = fa.bag_context(None);
    let ask = |text: &str| {
        let (row, line) = src.lines().enumerate().find(|(_, l)| l.contains(text)).expect("text");
        let from = line.find(text).expect("text");
        let span = Span { start: tree_sitter::Point::new(row, from), end: tree_sitter::Point::new(row, from + text.len()) };
        ReducerRegistry::with_defaults().query(&fa.witnesses, &ReducerQuery::new(&WitnessAttachment::Expr(span), Some(&ctx)))
    };
    assert_eq!(ask("$x->bround($a)"), ReducedValue::Type(InferredType::Open(Box::new(InferredType::ClassName("Big".into())), Beside::Anything)));
    let ReducedValue::Type(InferredType::Sequence(list)) = ask("objectify(1, @_)") else { panic!("a list") };
    assert!(list.slots().iter().all(|t| *t == InferredType::Unknown), "a list of anything: {list:?}");
}

/// What a class's key holds is asked without the reader's arguments, unless
/// the reader's own body writes them there: a setter gives back what it was
/// handed, and a getter handed something else says only what the key holds.
#[test]
fn a_method_answers_a_key_with_its_arguments_where_it_writes_them() {
    let [set, set_if, get] = at_the_end(
        r#"package E;
sub new { return bless {}, shift }
sub set { my ($self, $value) = @_; $self->{k} = $value; return $self->{k} }
sub set_if { my ($self, $value) = @_; $self->{j} = $value if @_ == 2; return $self->{j} }
sub fill { my ($self) = @_; $self->{i} = [] }
sub get { my ($self, $other) = @_; return $self->{i} }
my $set = E->new->set(1);
my $set_if = E->new->set_if('a');
my $get = E->new->get(1);
"#,
        ["$set", "$set_if", "$get"],
    );
    let open = |t: InferredType| InferredType::Open(Box::new(t), Beside::Anything);
    assert_eq!(set, open(InferredType::Numeric));
    assert_eq!(set_if, open(InferredType::text("a")));
    assert_eq!(get, open(InferredType::ArrayRef));
}

/// What sub `f` of `src` returns, asked for no call, as it is shown.
fn returned(src: &str) -> String {
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let t = fa.sub_return_type_at_arity_ctx("f", crate::model::witnesses::ArgCount::NoCall, None).expect("a type");
    fa.render_type(&t)
}

/// Each call passes the hash the calls before it wrote, none of them solved
/// yet. Walked once for each hash it may be passed, `f` had no end of walks
/// at four lines.
#[test]
fn calls_on_a_hash_their_own_answers_are_written_to_share_one_walk() {
    let src = "package R;
sub f {
    my ($h, $c) = @_;
    $h = { k => 1 } unless $h;
    $h->{k} = { a => f($h, 0) } if $c == 0;
    $h->{k} = { b => f($h, 1) } if $c == 1;
    $h->{k} = { c => f($h, 2) } if $c == 2;
    $h->{k} = { d => f($h, 3) } if $c == 3;
    return $h->{k};
}
1;
";
    assert_eq!(returned(src), "Numeric|{ a?: f(), b?: f(), c?: f(), d?: f(), … }|…");
}

/// `g` is not being walked when `f` calls it, but each of its walks comes
/// back to `f`: it is part of the recursion, and what each call passes reaches
/// the answer.
#[test]
fn calls_of_another_sub_of_the_recursion_share_one_walk_of_it() {
    let src = "package R;
sub f {
    my ($h, $c) = @_;
    $h = { k => 1 } unless $h;
    $h->{k} = g($h->{k}, 's') if $c == 0;
    $h->{k} = g($h->{k}, [2]) if $c == 1;
    $h->{k} = g($h->{k}, 3) if $c == 2;
    return $h->{k};
}
sub g {
    my ($x, $n) = @_;
    return $n if $x;
    return f($x, 1);
}
1;
";
    assert_eq!(returned(src), "Numeric|Sequence<Numeric|…, unknown…>|'s'|…");
}
