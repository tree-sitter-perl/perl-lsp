//! `argument-breaks-sub`: a call that passes what the body of the sub it runs
//! dies on (`docs/adr/argument-needs.md`).

use super::chain_tests::cached_under;
use super::*;
use crate::index::module_index::ModuleIndex;

/// `line: argument: message` of each finding, over an index of `files`.
fn broken_in(src: &str, idx: &ModuleIndex) -> Vec<String> {
    let on = DiagnosticOptions { argument_breaks_sub: true, ..Default::default() };
    collect_diagnostics(&parse_analysis(src), idx, on)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "argument-breaks-sub"))
        .map(|d| {
            let line = src.lines().nth(d.range.start.line as usize).unwrap();
            let at = &line[d.range.start.character as usize..d.range.end.character as usize];
            format!("{}: {at}: {}", d.range.start.line, d.message)
        })
        .collect()
}

fn index_of(files: &[(&str, &str)]) -> ModuleIndex {
    let idx = ModuleIndex::new_for_test();
    for (name, src) in files {
        idx.insert_cache(name, Some(cached_under(name, src)));
    }
    idx
}

fn broken(src: &str) -> Vec<String> {
    broken_in(src, &ModuleIndex::new_for_test())
}

#[test]
fn an_argument_the_body_dies_on_is_flagged_at_the_call() {
    let src = r#"use strict;
sub show { my ($h, $n) = @_; return $h->{name} . $n }
sub first { my $list = shift; return $list->[0] }
sub run { my ($cb) = @_; return $cb->(1) }
sub ask { my $who = shift; my $z = $who->name; return 1 }
show('ann', {});
first({ a => 1 });
run([]);
ask({}); ask(undef);
show({ name => 1 }, 'x'); first([1]); run(sub { 1 }); ask('Folk');
"#;
    assert_eq!(
        broken(src),
        [
            "5: 'ann': argument 1 is 'ann', but 'show' uses it as a hash reference; this dies at runtime",
            "6: { a => 1 }: argument 1 is { a: Numeric }, but 'first' uses it as an array reference; this dies at runtime",
            "7: []: argument 1 is Sequence<>, but 'run' calls it; this dies at runtime",
            "8: {}: argument 1 is HashRef, but 'ask' calls 'name' on it; this dies at runtime",
            "8: undef: argument 1 is Undef, but 'ask' calls 'name' on it; this dies at runtime",
        ]
    );
}

/// Every call here comes back when perl runs it.
#[test]
fn a_call_that_comes_back_is_not_flagged() {
    let src = r#"use strict;
sub moved { shift; return $_[0]{x} }
moved(5, {});
sub written { my ($h) = @_; $h = {}; return $h->{x} }
written(5);
sub guarded { my ($h) = @_; return unless ref $h; return $h->{x} }
guarded(5);
sub loops { my ($h, @l) = @_; for (@l) { $h->{x} } 1 }
loops(5);
sub closed { my ($h) = @_; my $f = sub { $h->{x} }; 1 }
closed(5);
sub caught { my ($h) = @_; eval { $h->{x} }; 1 }
caught(5);
sub vivifies { my ($h) = @_; my $y = $h->{x}; 1 }
vivifies(undef);
sub loose { no strict 'refs'; my ($h) = @_; my $y = $h->{x}; 1 }
loose('a');
sub apply { my ($f, $x) = @_; $f->($x); 1 }
sub picky { my ($h) = @_; $h->{x} }
sub easy { 1 }
apply(rand() < 2 ? \&easy : \&picky, 5);
my $either = rand() < 0 ? 5 : {};
picky($either);
"#;
    assert_eq!(broken(src), Vec::<String>::new());
}

#[test]
fn an_argument_handed_on_is_held_to_what_the_next_sub_needs() {
    let src = r#"use strict;
sub inner { my ($h) = @_; return $h->{name} }
sub middle { my ($n, $h) = @_; return inner($h) }
sub outer { my ($h) = @_; return middle(1, $h) }
sub ping { my ($h, $n) = @_; my $x = $h->[0]; return $n ? $x : pong($h) }
sub pong { my ($h) = @_; return ping($h, 1) }
outer('ann');
pong('ann');
"#;
    assert_eq!(
        broken(src),
        [
            "6: 'ann': argument 1 is 'ann', but 'outer' hands it on to 'middle', which uses it as a hash reference; this dies at runtime",
            "7: 'ann': argument 1 is 'ann', but 'pong' hands it on to 'ping', which uses it as an array reference; this dies at runtime",
        ]
    );
}

#[test]
fn a_sub_of_another_file_is_held_against_and_followed_from_there() {
    let idx = index_of(&[
        ("Show", "package Show;\nuse Exporter 'import';\nour @EXPORT_OK = qw(show wrap);\nuse Deep qw(deep);\nsub show { my ($h) = @_; return $h->{name} }\nsub wrap { my ($n, $h) = @_; return deep($h) }\n1;\n"),
        ("Deep", "package Deep;\nuse Exporter 'import';\nour @EXPORT_OK = qw(deep);\nsub deep { my ($l) = @_; return Deep->at($l) }\nsub at { my ($class, $l) = @_; return $l->[0] }\n1;\n"),
    ]);
    let src = "use strict;\nuse Show qw(show wrap);\nshow('ann');\nwrap('ann', 'bob');\nShow::show('cat');\nshow({}); wrap('ann', []);\n";
    assert_eq!(
        broken_in(src, &idx),
        [
            "2: 'ann': argument 1 is 'ann', but 'show' uses it as a hash reference; this dies at runtime",
            "3: 'bob': argument 2 is 'bob', but 'wrap' hands it on to 'deep', which uses it as an array reference; this dies at runtime",
            "4: 'cat': argument 1 is 'cat', but 'Show::show' uses it as a hash reference; this dies at runtime",
        ]
    );
}

/// A method is held against where the receiver is of one class for sure: a
/// child may answer with its own.
#[test]
fn a_method_is_held_against_where_its_class_is_known() {
    let src = r#"package Base;
sub new { my $c = shift; return bless { a => 1 }, $c }
sub show { my ($self, $h) = @_; return $h->{x} }
sub wrap { my ($self, $h) = @_; return $self->show($h) }
package Kid; our @ISA = ('Base');
sub show { 1 }
package main;
Base->new->show(5);
Base->show(6);
Kid->new->show(7);
Kid->new->wrap(8);
sub any { my ($b) = @_; $b->isa('Base') or die; $b->show(9) }
"#;
    assert_eq!(
        broken(src),
        [
            "7: 5: argument 1 is Numeric, but 'show' uses it as a hash reference; this dies at runtime",
            "8: 6: argument 1 is Numeric, but 'show' uses it as a hash reference; this dies at runtime",
        ]
    );
}

/// `around` runs in the method's place, and may pass it something else.
#[test]
fn a_wrapped_method_is_not_held_against() {
    let src = r#"package Shop;
use Moo;
sub show { my ($self, $h) = @_; return $h->{x} }
sub bare { my ($self, $h) = @_; return $h->{x} }
sub hand { my ($self, $h) = @_; return Shop->show($h) }
around show => sub { my ($orig, $self, $n) = @_; return $self->$orig({ x => $n }) };
package main;
Shop->show(5);
Shop->hand(6);
Shop->bare(7);
"#;
    assert_eq!(broken_in(src, &moo_installed_index()), ["9: 7: argument 1 is Numeric, but 'bare' uses it as a hash reference; this dies at runtime"]);
}

/// A sub is held to its needs under every name a typeglob gives it.
#[test]
fn a_sub_called_by_a_globs_name_is_held_against() {
    let src = "use strict;\nsub show { my ($h) = @_; return $h->{name} }\n*display = \\&show;\ndisplay('ann');\n";
    assert_eq!(broken(src), ["3: 'ann': argument 1 is 'ann', but 'display' uses it as a hash reference; this dies at runtime"]);
}

/// Past a list no argument's place is known.
#[test]
fn an_argument_past_a_list_is_not_placed() {
    let src = "use strict;\nmy @more = (1, 2);\nsub show { my ($n, $h) = @_; return $h->{name} }\nshow(@more, 'ann');\nshow(1, 'bob');\n";
    assert_eq!(broken(src), ["4: 'bob': argument 2 is 'bob', but 'show' uses it as a hash reference; this dies at runtime"]);
}

/// What a file's subs need is solved again once that file says otherwise,
/// two files away included.
#[test]
fn a_saved_change_to_what_a_sub_needs_is_read() {
    let idx = ModuleIndex::new_for_test();
    let save = |name: &str, src: &str| {
        idx.register_workspace_resident(std::path::PathBuf::from(format!("/fake/{name}.pm")), std::sync::Arc::new(parse_analysis(src)));
    };
    save("Far", "package Far;\nsub take { my ($x) = @_; return $x->{a} }\n1;\n");
    save("Near", "package Near;\nsub pass { my ($x) = @_; return Far::take($x) }\n1;\n");
    let src = "use strict;\nuse Near;\nNear::pass([]);\n";
    assert_eq!(broken_in(src, &idx), ["2: []: argument 1 is Sequence<>, but 'Near::pass' hands it on to 'take', which uses it as a hash reference; this dies at runtime"]);
    save("Far", "package Far;\nsub take { my ($x) = @_; return $x->[0] }\n1;\n");
    assert_eq!(broken_in(src, &idx), Vec::<String>::new());
}

/// A chain of subs costs one visit to each, whoever is called.
#[test]
fn a_chain_of_subs_is_solved_once() {
    let mut src = String::from("use strict;\nsub f0 { my ($h) = @_; return $h->{x} }\n");
    for i in 1..=40 {
        src.push_str(&format!("sub f{i} {{ my ($h) = @_; return f{}($h) }}\n", i - 1));
    }
    src.push_str("f40({});\nf39({});\nf5({});\n");
    let (found, solved) = crate::util::ghost_stats::counted("needs.bodies_solved", || broken(&src));
    assert_eq!((found, solved), (Vec::new(), 41));
}
