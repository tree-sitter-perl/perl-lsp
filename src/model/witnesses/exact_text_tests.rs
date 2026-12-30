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

/// Sixteen texts are sixteen, as sixteen classes are; one more makes it any
/// string.
#[test]
fn a_seventeenth_text_is_any_string() {
    let pick = |n: usize| {
        let arms: String = ('a'..='q').take(n).map(|t| format!("$ENV{{{t}}} ? '{t}' : ")).collect();
        let src = format!("my $x = {arms}'a';\n");
        at_the_end(&analyze(&src), &src, "$x")
    };
    assert_eq!(pick(16), "'a'|'b'|'c'|'d'|'e'|'f'|'g'|'h'|'i'|'j'|'k'|'l'|'m'|'n'|'o'|'p'");
    assert_eq!(pick(17), "String");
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

/// A call passing one of the texts a sub writes answers those, and one
/// passing another that one too.
#[test]
fn another_text_passed_in_is_one_more_answer() {
    holds(
        r#"sub g { my ($x) = @_; return 'a' if $A; return 'b' if $B; return 'c' if $C; return 'd' if $D; return $x }
my $known = g('a');
my $fifth = g('e');
"#,
        &[("$known", "'a'|'b'|'c'|'d'"), ("$fifth", "'a'|'b'|'c'|'d'|'e'")],
    );
}

/// A call passes on several texts, one of them its own argument: it may be
/// one of the others.
#[test]
fn a_text_passed_among_four_others_may_be_one_of_them() {
    holds(
        r#"sub pick { my ($a, $b, $c, $d, $e) = @_; return $a if $A; return $b if $B; return $c if $C; return $d if $D; return $e }
sub with { my ($x) = @_; return pick($x, 'b', 'c', 'd', 'e') }
my $one = with('b');
my $new = with('a');
"#,
        &[("$one", "'b'|'c'|'d'|'e'"), ("$new", "'a'|'b'|'c'|'d'|'e'")],
    );
}

/// A sub that calls itself with other texts comes back with any of them.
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
        &[("$two", "'A'|'B'"), ("$many", "'A'|'B'|'C'|'D'|'E'"), ("$held", "{ op: 'A'|'B'|'C'|'D' }")],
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
        &[("$r", "{ op: 'list', sub?: { op?: 'list'|…, sub?: μT1. { op?: 'list'|…, sub?: T1, … }|…, … } }")],
    );
}

/// Where a value equal to `'read'` is known to be, it is `'read'`: what was
/// any string, or nothing typed, is that text, a chain of tests leaves the
/// texts it names, and where the test fails the text is no longer one of them.
#[test]
fn a_test_of_a_text_leaves_that_text() {
    holds(
        r#"my %class_for = (read => 'Reader', write => 'Writer');
my $known = $ENV{A} ? 'read' : 'write';
my ($untyped, $string) = (shift, "a$ENV{B}");
my ($one, $made, $either, $other, $not);
if ($untyped eq 'read') { $one = $untyped; $made = $class_for{$untyped}->new } else { exit }
if ($string eq 'read' || 'write' eq $string) { $either = $string } else { exit }
if ($known ne 'read') { $other = $known } else { exit }
for my $k (qw(a b c)) { next if $k eq 'b'; $not = $k }
"#,
        &[("$one", "'read'"), ("$made", "Reader"), ("$either", "'read'|'write'"), ("$other", "'write'"), ("$not", "Maybe<'a'|'c'>")],
    );
}

/// What a test of a text can't rule out stands: an object may overload `eq`,
/// a number is no text, and `undef` compares as `''`.
#[test]
fn a_test_of_a_text_keeps_what_may_equal_it() {
    holds(
        r#"sub same { my ($u) = @_; return $u if $u eq 'http'; return 0 }
sub blank { my ($u) = @_; return $u if $u eq ''; return 0 }
my $object = same(Uri->new);
my $number = same(3);
my $string = same("a$ENV{A}");
my $wrong = same('ftp');
my $undef = blank(undef);
my $unlike = same(undef);
"#,
        &[
            ("$object", "Numeric|Uri"),
            ("$number", "Numeric"),
            ("$string", "Numeric|'http'"),
            ("$wrong", "Numeric"),
            ("$undef", "Undef"),
            ("$unlike", "Numeric"),
        ],
    );
}

/// A test written after what it guards holds there, inside another's region
/// too, though it reads the value past where its own begins.
#[test]
fn a_test_after_what_it_guards_holds_there() {
    holds(
        "my $k = $ENV{A} ? 'a' : $ENV{B} ? 'b' : 'c';\nmy $got = 0;\nif ($k ne 'c') { $got = $k if $k eq 'a' }\n",
        &[("$got", "Numeric|'a'")],
    );
}

/// `$r eq 'HASH'` says what `$r` is, and still speaks for the `$x` whose
/// `ref` it holds.
#[test]
fn a_test_of_a_ref_string_says_both_what_it_is_and_what_it_names() {
    holds(
        "my $x = shift;\nmy $r = ref $x;\nmy ($text, $named);\nif ($r eq 'HASH') { $text = $r; $named = $x } else { exit }\n",
        &[("$text", "'HASH'"), ("$named", "HashRef")],
    );
}

/// A second test of the string asks which `ref` made it, not what the first
/// one left of it: inside the first, past one that left, and in a copy.
#[test]
fn a_ref_string_tested_twice_still_names_what_it_was_read_off() {
    holds(
        "my $x = shift;\nmy $r = ref $x;\nmy $inside;\n\
         if ($r eq 'ARRAY' || $r eq 'HASH') {\nif ($r eq 'ARRAY') { $inside = $x } else { exit }\n} else { exit }\n",
        &[("$inside", "ArrayRef")],
    );
    holds(
        "my $x = shift;\nmy $r = ref $x;\nexit if $r ne 'ARRAY' && $r ne 'HASH';\nmy $c = $r;\nmy $named;\nif ($c eq 'HASH') { $named = $x } else { exit }\n",
        &[("$named", "HashRef")],
    );
}
