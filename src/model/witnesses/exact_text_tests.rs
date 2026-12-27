//! A string literal's type is the text it spells (`docs/adr/union-types.md`).

use crate::model::file_analysis::{format_type_shape, FileAnalysis};
use crate::model::witnesses::{FoldMemoScope, ReadPoint};

fn analyze(src: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

fn at_the_end(fa: &FileAnalysis, src: &str, name: &str) -> String {
    let end = ReadPoint::position(tree_sitter::Point::new(src.lines().count(), 0));
    fa.inferred_type_via_bag_ctx(name, end, None).map_or_else(|| "-".into(), |t| format_type_shape(&t))
}

/// Each `(name, what it holds)` at the end of `src`, asked under one memo.
fn holds(src: &str, wants: &[(&str, &str)]) {
    let fa = analyze(src);
    let _scope = FoldMemoScope::enter();
    let wrong: Vec<String> = wants
        .iter()
        .filter_map(|(name, want)| {
            let got = at_the_end(&fa, src, name);
            (got != *want).then(|| format!("{name}: {got}, not {want}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_literal_is_the_text_it_spells() {
    holds(
        r#"my $single = 'a\'b';
my $double = "a\tb";
my $made = "a$single";
my $joined = 'a' . 'b';
my $either = $ENV{A} ? 'x' : 'y';
my $same = $ENV{A} ? 'x' : 'x';
my ($first, $second) = qw(red blue);
my ($escaped) = qw(a\)b);
my $key = { name => 'kim' }->{name};
"#,
        &[
            ("$single", "'a'b'"),
            ("$double", "'a\tb'"),
            ("$made", "String"),
            ("$joined", "String"),
            ("$either", "'x'|'y'"),
            ("$same", "'x'"),
            ("$first", "'red'"),
            ("$second", "'blue'"),
            ("$escaped", "String"),
            ("$key", "'kim'"),
        ],
    );
}

/// Four texts are four; a fifth makes it any string, whatever else the
/// value may be.
#[test]
fn past_the_width_cap_a_text_is_any_string() {
    let pick = |n: usize| {
        let arms: String = ["a", "b", "c", "d", "e"][..n].iter().map(|t| format!("$ENV{{{t}}} ? '{t}' : ")).collect();
        let src = format!("my $x = {arms}'a';\n");
        at_the_end(&analyze(&src), &src, "$x")
    };
    assert_eq!(pick(4), "'a'|'b'|'c'|'d'");
    assert_eq!(pick(5), "String");
}

#[test]
fn a_text_past_64_bytes_is_any_string() {
    let read = |n: usize| {
        let src = format!("my $x = '{}';\n", "a".repeat(n));
        at_the_end(&analyze(&src), &src, "$x")
    };
    assert_eq!(read(64), format!("'{}'", "a".repeat(64)));
    assert_eq!(read(65), "String");
}

/// A string blessed into, or called on, is the class it spells.
#[test]
fn a_text_names_the_class_it_is_blessed_into() {
    holds(
        r#"package Foo; sub new { return bless {}, shift } sub hi { 1 }
package main;
my $c = 'Foo';
my $var = bless {}, $c;
sub mk { my $k = 'Foo'; return bless {}, $k }
my $inside = mk();
my $d = $_[0] ? 'Foo' : 'Bar';
my $either = bless {}, $d;
sub mk2 { my $k = shift; return bless {}, $k }
my $passed = mk2('Foo');
my %h = (c => 'Foo');
my $slot = bless {}, $h{c};
sub mk3 { my $k = shift; my $s = {}; bless $s, $k; return $s }
my $stored = mk3('Foo');
"#,
        &[
            ("$var", "Foo"),
            ("$inside", "Foo"),
            ("$either", "Bar|Foo"),
            ("$passed", "Foo"),
            ("$slot", "Foo"),
            ("$stored", "Foo"),
        ],
    );
}

#[test]
fn a_text_names_the_class_it_is_called_on() {
    holds(
        r#"package Foo; sub new { return bless {}, shift } sub hi { 1 }
package main;
my $c = 'Foo';
my $var = $c->new;
my $d = $_[0] ? 'Foo' : 'Bar';
my $either = $d->new;
sub mk { my $k = shift; return $k->new }
my $passed = mk('Foo');
my %h = (c => 'Foo');
my $slot = $h{c}->new;
sub kind { 'Foo' }
my $answered = kind()->new;
"#,
        &[
            ("$var", "Foo"),
            ("$either", "Bar|Foo"),
            ("$passed", "Foo"),
            ("$slot", "Foo"),
            ("$answered", "Foo"),
        ],
    );
}

/// Each call answers for the text it passed, wherever the callee puts it.
#[test]
fn a_call_answers_with_the_texts_it_passed() {
    holds(
        r#"package R; sub new { bless {}, shift } sub same { return $_[1] } sub keep { my ($s, $n) = @_; return { name => $n } }
package main;
sub same { return $_[0] }
sub swap { my ($x, $y) = @_; return [$y, $x] }
sub pick { my ($x, $y) = @_; return $x if rand; return $y }
sub under { my ($h) = @_; return $h->{name} }
sub twice { my ($x) = @_; return same(same($x)) }
my ($a, $b) = (same('a'), same('b'));
my $swapped = swap('a', 'b');
my ($two, $one) = (pick('a', 'b'), pick('a', 'a'));
my $under = under({ name => 'kim' });
my $twice = twice('t');
my $method = R->new->same('m');
my $kept = R->new->keep('k');
"#,
        &[
            ("$a", "'a'"),
            ("$b", "'b'"),
            ("$swapped", "Sequence<'b', 'a'>"),
            ("$two", "'a'|'b'"),
            ("$one", "'a'"),
            ("$under", "'kim'"),
            ("$twice", "'t'"),
            ("$method", "'m'"),
            ("$kept", "{ name: 'k' }"),
        ],
    );
}

/// A sub that calls a method on its argument asks what the text says, so
/// each call has its own answer.
#[test]
fn a_callee_that_reads_the_text_answers_each_call_alone() {
    holds(
        r#"package Dog; sub new { bless {}, shift }
package Cat; sub new { bless {}, shift }
package main;
sub build { my ($k) = @_; return $k->new }
my ($dog, $cat) = (build('Dog'), build('Cat'));
"#,
        &[("$dog", "Dog"), ("$cat", "Cat")],
    );
}

/// A call passing one of the four texts a sub writes answers those four, and
/// one passing a fifth any string.
#[test]
fn a_fifth_text_passed_in_makes_the_answer_any_string() {
    holds(
        r#"sub g { my ($x) = @_; return 'a' if $A; return 'b' if $B; return 'c' if $C; return 'd' if $D; return $x }
my $known = g('a');
my $fifth = g('e');
"#,
        &[("$known", "'a'|'b'|'c'|'d'"), ("$fifth", "String")],
    );
}

/// A call passes on more texts than a union holds, one of them its own
/// argument: it may be one of the others.
#[test]
fn a_text_passed_among_four_others_may_be_one_of_them() {
    holds(
        r#"sub pick { my ($a, $b, $c, $d, $e) = @_; return $a if $A; return $b if $B; return $c if $C; return $d if $D; return $e }
sub with { my ($x) = @_; return pick($x, 'b', 'c', 'd', 'e') }
my $one = with('b');
my $new = with('a');
"#,
        &[("$one", "'b'|'c'|'d'|'e'"), ("$new", "String")],
    );
}

/// A sub that calls itself with other texts comes back with any of them, up
/// to the width cap.
#[test]
fn a_recursive_call_with_other_texts_may_answer_each() {
    holds(
        r#"sub f { my ($x) = @_; return $x if rand; return f('B') }
sub g { my ($x) = @_; return $x if $A; return g('B') if $B; return g('C') if $C; return g('D') if $D; return g('E') }
sub h { my ($x) = @_; return $x if $A; return h({ op => 'B' }) if $B; return h({ op => 'C' }) if $C; return h({ op => 'D' }) }
my $two = f('A');
my $many = g('A');
my $held = h({ op => 'A' });
"#,
        &[("$two", "'A'|'B'"), ("$many", "String"), ("$held", "{ op: 'A'|'B'|'C'|'D' }")],
    );
}

/// A sub that hands itself a hash holding its text loses nothing of what
/// the hash holds.
#[test]
fn a_recursive_sub_passed_a_text_in_a_hash_keeps_its_keys() {
    holds(
        r#"sub walk { my ($n) = @_; return $n if rand; return walk({ op => $n->{op}, sub => $n }) }
my $r = walk({ op => 'list' });
"#,
        &[("$r", "{ op: 'list', sub: Hopefully<{ op: Hopefully<'list'|…>, sub: Hopefully<μT1. { op: Hopefully<'list'|…>, sub: Hopefully<T1>, … }|…>, … }> }")],
    );
}
