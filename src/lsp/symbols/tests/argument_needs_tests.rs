//! `argument-breaks-sub`: a call that passes what the body of the sub it runs
//! dies on (`docs/adr/argument-needs.md`).

use super::chain_tests::cached_under;
use super::*;
use crate::index::module_index::ModuleIndex;

/// `line: argument: message` of each finding, over an index of `files`.
fn broken_in(src: &str, idx: &ModuleIndex) -> Vec<String> {
    shown(&parse_analysis(src), src, idx)
}

fn shown(fa: &FileAnalysis, src: &str, idx: &ModuleIndex) -> Vec<String> {
    said_by("argument-breaks-sub", DiagnosticOptions::default(), fa, src, idx)
}

fn said_by(check: &str, options: DiagnosticOptions, fa: &FileAnalysis, src: &str, idx: &ModuleIndex) -> Vec<String> {
    collect_diagnostics(fa, idx, options)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == check))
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

/// The hint says which values die, and nothing where every one does (the
/// warning's), where only undef does, of a value nothing types, or where a
/// test before the call ruled the dying one out.
#[test]
fn an_argument_some_of_whose_values_the_body_dies_on_is_a_hint() {
    let src = r#"use strict;
sub show { my ($h) = @_; return $h->{name} }
sub ask { my $who = shift; return $who->name }
my ($who, $n) = @_;
show('by ' . $who);
ask($n + 1);
show($n ? { name => 1 } : [1]);
show('by ' . 'ann');
show($n ? { name => 1 } : undef);
show($who);
sub find { my ($n) = @_; return 0 if $n; return { name => 1 } }
my $found = find($n);
show($found);
exit if !ref $found;
show($found);
"#;
    let hints = |options| said_by("argument-may-break-sub", options, &parse_analysis(src), src, &ModuleIndex::new_for_test());
    assert_eq!(
        hints(DiagnosticOptions { argument_may_break_sub: true, ..Default::default() }),
        [
            "4: 'by ' . $who: argument 1 may be String, and 'show' dies on that, using it as a hash reference",
            "5: $n + 1: argument 1 may be Numeric, and 'ask' dies on that, calling 'name' on it",
            "6: $n ? { name => 1 } : [1]: argument 1 may be Sequence<Numeric>, and 'show' dies on that, using it as a hash reference",
            "12: $found: argument 1 may be Numeric, and 'show' dies on that, using it as a hash reference",
        ]
    );
    assert_eq!(hints(DiagnosticOptions::default()), [""; 0]);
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
            "5: 'ann': argument 1 is 'ann', and 'show' dies on it, using it as a hash reference",
            "6: { a => 1 }: argument 1 is { a: Numeric }, and 'first' dies on it, using it as an array reference",
            "7: []: argument 1 is Sequence<>, and 'run' dies on it, calling it",
            "8: {}: argument 1 is HashRef, and 'ask' dies on it, calling 'name' on it",
            "8: undef: argument 1 is Undef, and 'ask' dies on it, calling 'name' on it",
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
            "6: 'ann': argument 1 is 'ann', and 'outer' dies on it, handing it on to 'middle', which uses it as a hash reference",
            "7: 'ann': argument 1 is 'ann', and 'pong' dies on it, handing it on to 'ping', which uses it as an array reference",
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
            "2: 'ann': argument 1 is 'ann', and 'show' dies on it, using it as a hash reference",
            "3: 'bob': argument 2 is 'bob', and 'wrap' dies on it, handing it on to 'deep', which uses it as an array reference",
            "4: 'cat': argument 1 is 'cat', and 'Show::show' dies on it, using it as a hash reference",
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
            "7: 5: argument 1 is Numeric, and 'show' dies on it, using it as a hash reference",
            "8: 6: argument 1 is Numeric, and 'show' dies on it, using it as a hash reference",
        ]
    );
}

/// An object that may be of a class below is held to the method where every
/// class below answers with that one.
#[test]
fn a_method_no_child_replaces_is_held_against_on_any_object() {
    let src = r#"package Base;
sub new { my $c = shift; return bless {}, $c }
sub kept { my ($self, $h) = @_; return $h->{x} }
sub replaced { my ($self, $h) = @_; return $h->{x} }
sub run { my ($self) = @_; $self->kept(1); $self->replaced(2); $self->hand(3); $self->give(4) }
sub hand { my ($self, $h) = @_; return $self->kept($h) }
sub give { my ($self, $h) = @_; return $self->replaced($h) }
package Kid; our @ISA = ('Base');
sub replaced { my ($self, $h) = @_; $self->SUPER::replaced(5); return 1 }
"#;
    assert_eq!(
        broken(src),
        [
            "4: 1: argument 1 is Numeric, and 'kept' dies on it, using it as a hash reference",
            "4: 3: argument 1 is Numeric, and 'hand' dies on it, handing it on to 'kept', which uses it as a hash reference",
            "8: 5: argument 1 is Numeric, and 'SUPER::replaced' dies on it, using it as a hash reference",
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
    assert_eq!(broken_in(src, &moo_installed_index()), ["9: 7: argument 1 is Numeric, and 'bare' dies on it, using it as a hash reference"]);
}

/// A sub is held to its needs under every name a typeglob gives it.
#[test]
fn a_sub_called_by_a_globs_name_is_held_against() {
    let src = "use strict;\nsub show { my ($h) = @_; return $h->{name} }\n*display = \\&show;\ndisplay('ann');\n";
    assert_eq!(broken(src), ["3: 'ann': argument 1 is 'ann', and 'display' dies on it, using it as a hash reference"]);
}

/// Past a list no argument's place is known.
#[test]
fn an_argument_past_a_list_is_not_placed() {
    let src = "use strict;\nmy @more = (1, 2);\nsub show { my ($n, $h) = @_; return $h->{name} }\nshow(@more, 'ann');\nshow(1, 'bob');\n";
    assert_eq!(broken(src), ["4: 'bob': argument 2 is 'bob', and 'show' dies on it, using it as a hash reference"]);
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
    assert_eq!(broken_in(src, &idx), ["2: []: argument 1 is Sequence<>, and 'Near::pass' dies on it, handing it on to 'take', which uses it as a hash reference"]);
    save("Far", "package Far;\nsub take { my ($x) = @_; return $x->[0] }\n1;\n");
    assert_eq!(broken_in(src, &idx), Vec::<String>::new());
}

/// The sub an argument is handed on to may be a method of a value the body
/// makes, of the object it was found on, or of another argument.
#[test]
fn an_argument_is_followed_through_a_method_of_a_value() {
    let src = r#"package Far;
sub new { return bless {}, shift }
sub get { my ($self, $h) = @_; return $h->{x} }
package Near;
sub new { return bless { far => Far->new }, shift }
sub get { my ($self, $l) = @_; return $l->[0] }
sub made { my ($self, $v) = @_; my $f = Far->new; return $f->get($v) }
sub held { my ($self, $v) = @_; return $self->get($v) }
sub handed { my ($o, $v) = @_; return $o->get($v) }
sub twice { my ($v, $o) = @_; return handed($o, $v) }
package main;
Near->new->made([]);
Near->new->held({});
Near::handed(Far->new, []);
Near::handed(Near->new, []);
Near::twice({}, Near->new);
Near::twice({}, Far->new);
"#;
    assert_eq!(
        broken(src),
        [
            "11: []: argument 1 is Sequence<>, and 'made' dies on it, handing it on to 'get', which uses it as a hash reference",
            "12: {}: argument 1 is HashRef, and 'held' dies on it, handing it on to 'get', which uses it as an array reference",
            "13: []: argument 2 is Sequence<>, and 'Near::handed' dies on it, handing it on to 'get', which uses it as a hash reference",
            "15: {}: argument 1 is HashRef, and 'Near::twice' dies on it, handing it on to 'handed', which uses it as an array reference",
        ]
    );
}

/// A value of another file is typed off what that file stored: its whole
/// analysis is read once, for the row, and by nobody after.
#[test]
fn a_method_of_another_files_value_is_followed_off_its_rows() {
    let rows = std::sync::Arc::default();
    let check = || {
        let idx = ModuleIndex::keeping_rows_for_test(std::sync::Arc::clone(&rows));
        for (name, src) in [
            ("Far", "package Far;\nsub new { return bless {}, shift }\nsub get { my ($self, $h) = @_; return $h->{x} }\n1;\n"),
            ("Near", "package Near;\nuse Far;\nsub make { return Far->new }\nsub show { my ($v) = @_; my $f = make(); return $f->get($v) }\n1;\n"),
        ] {
            idx.insert_cache(name, Some(cached_under(name, src)));
        }
        broken_in("use strict;\nuse Near;\nNear::show([]);\nNear::show({});\n", &idx)
    };
    let want = vec!["2: []: argument 1 is Sequence<>, and 'Near::show' dies on it, handing it on to 'get', which uses it as a hash reference".to_string()];
    let counted = || crate::util::ghost_stats::counted("needs.receiver_solved", check);
    assert_eq!(counted(), (want.clone(), 1));
    assert_eq!(counted(), (want, 0));
}

/// An open file is checked again after a save elsewhere only where one of its
/// calls is then held to something else, two files away included.
#[test]
fn only_a_need_the_file_reads_calls_for_another_check() {
    let idx = ModuleIndex::new_for_test();
    let save = |name: &str, src: &str| {
        idx.register_workspace_resident(std::path::PathBuf::from(format!("/fake/{name}.pm")), std::sync::Arc::new(parse_analysis(src)))
    };
    let far = |take: &str, other: &str| format!("package Far;\nsub take {{ my ($x) = @_; {take} }}\nsub _other {{ my ($x) = @_; {other} }}\n1;\n");
    save("Far", &far("return $x->{a}", "return $x->{a}"));
    save("Near", "package Near;\nsub pass { my ($x) = @_; return Far::take($x) }\n1;\n");
    let mut open = parse_analysis("use strict;\nuse Near;\nNear::pass([]);\n");
    open.set_origin(Some(std::path::Path::new("/fake/open.pl")));
    let path = crate::util::canonical_path::CanonicalPath::resolve(std::path::Path::new("/fake/open.pl"));
    idx.mark_doc_open(path.as_path());
    let on = DiagnosticOptions::default();
    assert!(idx.needs_moved(&path, &open), "not checked yet");
    assert_eq!(collect_diagnostics(&open, &idx, on).len(), 1);

    assert!(save("Far", &far("return $x->{a}", "return $x->[0]")).dirty.may_move_needs());
    assert!(!idx.needs_moved(&path, &open), "`_other` is not what it calls");
    save("Far", &far("my $y = 1; return $x->{b}", "return $x->[0]"));
    assert!(!idx.needs_moved(&path, &open), "`take` still needs a hash");
    save("Far", &far("return $x->[0]", "return $x->[0]"));
    assert!(idx.needs_moved(&path, &open), "`take` needs an array now");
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

/// A slice through an arrow uses the reference as the older spelling does.
#[test]
fn a_slice_through_an_arrow_is_a_use() {
    let src = r#"use strict;
sub sigil { my ($h) = @_; my ($x) = @{$h}{qw(a b)}; return $x }
sub arrow { my ($h) = @_; my ($x) = $h->@{qw(a b)}; return $x }
sub pairs { my ($h) = @_; my %x = $h->%{qw(a b)}; return \%x }
sub array { my ($h) = @_; my ($x) = $h->@[0, 1]; return $x }
sub gone { my ($h) = @_; delete $h->@{qw(a b)}; return 1 }
sub last_one { my ($h) = @_; return $h->$#* }
sub run { my ($h) = @_; return $h->&* }
sub asks { my ($h) = @_; return defined $h->&* }
sigil('z'); arrow('z'); pairs('z'); array('z'); gone('z'); last_one('z'); run([]); asks('z');
"#;
    assert_eq!(
        broken(src),
        [
            "9: 'z': argument 1 is 'z', and 'sigil' dies on it, using it as a hash reference",
            "9: 'z': argument 1 is 'z', and 'arrow' dies on it, using it as a hash reference",
            "9: 'z': argument 1 is 'z', and 'pairs' dies on it, using it as a hash reference",
            "9: 'z': argument 1 is 'z', and 'array' dies on it, using it as an array reference",
            "9: 'z': argument 1 is 'z', and 'gone' dies on it, using it as a hash reference",
            "9: 'z': argument 1 is 'z', and 'last_one' dies on it, using it as an array reference",
            "9: []: argument 1 is Sequence<>, and 'run' dies on it, calling it",
        ]
    );
}

/// What an argument is does not wait on what is stored in it: no call whose
/// answer goes under a computed key is followed.
#[test]
fn what_an_argument_holds_is_not_asked() {
    let src = r#"use strict;
sub need { my ($h) = @_; return $h->{a} }
sub made { return { b => 1 } }
sub fill { my ($k, @l) = @_; my $o = {}; for (@l) { $o->{$k} = made($o); need($o) } return 1 }
"#;
    assert_eq!(crate::util::ghost_stats::counted("expr_hop.invoke", || broken(src)), (Vec::new(), 0));
}

/// A write to a part of an undef makes it a container, which the call passes.
#[test]
fn an_undef_a_write_made_a_hash_is_one() {
    let src = r#"use strict;
sub list { my ($l) = @_; return $l->[0] }
sub fill { my ($k) = @_; my $o; $o->{$k} = 1; return list($o) }
"#;
    let found = broken(src);
    assert!(matches!(&found[..], [one] if one.ends_with("and 'list' dies on it, using it as an array reference")), "{found:?}");
}

/// A reference the code makes is no object until something blesses it. perl
/// dies on every call flagged here and comes back from the others.
#[test]
fn a_method_on_a_value_that_is_no_object_is_flagged() {
    let src = r#"use strict;
sub show { my ($o) = @_; return $o->title }
sub knows { my ($o) = @_; return $o->can('title') }
sub adopt { bless $_[0], 'Kid' }
sub Kid::title { 1 }
sub UNIVERSAL::dump { 1 }
sub dumps { my ($o) = @_; return $o->dump }
my @l = (1, 2);
show([1, 2]);
show([]);
show(\@l);
show(sub { 1 });
show(\&show);
show(1 == 1);
knows([1]);
knows(sub { 1 });
knows(5); dumps(5);
my $blessed = bless [1], 'Kid'; show($blessed);
my $code = sub { 1 }; bless $code, 'Kid'; show($code);
my $adopted = [1]; adopt($adopted); show($adopted);
my $taken = sub { 1 }; adopt($taken); show($taken);
sub reads { my ($q, $l, $c) = @_; my $x = $l->[0]; $c->(1); show($l); show($c) }
"#;
    let said: Vec<String> = broken(src).iter().map(|b| b.split(": argument").next().unwrap().to_string()).collect();
    assert_eq!(
        said,
        [
            "8: [1, 2]", "9: []", "10: \\@l", "11: sub { 1 }", "12: \\&show", "13: 1 == 1", "14: [1]", "15: sub { 1 }",
        ]
    );
}

/// A container the code makes is no object whatever it holds, until it is
/// blessed; one known by its uses may be.
#[test]
fn a_method_on_a_container_filled_as_it_goes_is_flagged() {
    let src = r#"use strict;
sub show { my ($o) = @_; return $o->title }
sub fills {
    my ($given, @l) = @_;
    my %h = @l; my @p; push @p, $_ for @l;
    my $kept = [@l]; push @$kept, 1;
    show(\@p);
    show([@l]);
    show({ @l });
    show([map { $_ } @l]);
    show([split /,/, 'a,b']);
    show(\%h);
    show($kept);
    show([@$given]);
    adopt($p[0]); adopt(@l); show(\@l);
}
sub adopt { bless $_[0], 'Kid' }
sub blesses {
    my ($given, @l) = @_;
    bless \@l, 'Kid'; show(\@l);
    my @kid = (1); adopt(\@kid); show(\@kid);
    my %kid; bless \%kid, 'Kid'; show(\%kid);
    my $mine = [@l]; my $also = $mine; bless $also, 'Kid'; show($mine);
    my $same = \@{$given}; show($same);
    my $o = {}; $o->{$_} = 1 for @l; bless $o, 'Kid'; show($o);
    my $either = $given; $either = [@l] if @l; show($either);
    push @$given, 1; show($given);
}
sub Kid::title { 1 }
"#;
    let lines: Vec<String> = broken(src).iter().map(|b| b.split(':').next().unwrap().to_string()).collect();
    assert_eq!(lines, ["6", "7", "8", "9", "10", "11", "12", "13", "14"]);
}

/// The lines `show` is called on that perl dies at.
fn lines_flagged(found: &[String]) -> Vec<u32> {
    found.iter().map(|b| b.split(':').next().unwrap().parse().unwrap()).collect()
}

/// That the code made a container goes with it out of the sub that made it,
/// whatever it holds and however it is handed back.
#[test]
fn a_method_on_a_container_a_sub_returns_is_flagged() {
    let src = r#"use strict;
sub show { my ($o) = @_; return $o->title }
sub new { return bless {}, shift }
sub found { my @f = glob('*.bug'); return \@f }
sub copied { my @l = @_; return [@l] }
sub keyed { my %h = @_; return \%h }
sub merged { my %h = @_; return { %h } }
sub counted { my %n; $n{$_}++ for @_; return \%n }
sub again { my ($n) = @_; return $n ? again($n - 1) : [@_] }
sub handed { return found() }
sub listed { my ($self) = @_; my @f = glob('*.bug'); return \@f }
sub unpacked { my ($o) = @_; return [@$o] }
show(found());
show(copied(1));
show(keyed(1, 2));
show(merged(1, 2));
show(counted(1));
show(again(3));
show(handed());
show(main->new->listed);
show(unpacked(main->new));
my $kept = found(); show($kept);
"#;
    assert_eq!(lines_flagged(&broken(src)), [12, 13, 14, 15, 16, 17, 18, 19, 20, 21]);
}

/// perl comes back from every one of these: what the sub hands back was, or
/// may have been, blessed by somebody who held it whole.
#[test]
fn a_returned_container_somebody_may_have_blessed_is_not_flagged() {
    let src = r#"use strict;
sub show { my ($o) = @_; return $o->title }
sub Kid::title { 1 }
sub adopt { bless $_[0], 'Kid' }
sub adopt_up { bless $_[0]{up}, 'Kid' }
sub adopt_in { bless $_[0][0], 'Kid' }
my @list = (1);
sub mark { bless \@list, 'Kid' }
sub given { return \@list }
sub wiped { my ($s) = @_; %$s = (); return $s }
sub same { my ($s) = @_; return \%$s }
sub stored { my ($s) = @_; my @l = (1); $s->{l} = \@l; adopt($s->{l}); return \@l }
sub through { my $h = {}; $h->{kid} = { up => $h }; adopt_up($h->{kid}); return $h }
sub inside { my $h = {}; adopt_in([$h]); return $h }
sub closed { my @l = (1); my $c = sub { bless \@l, 'Kid' }; $c->(); return \@l }
sub either { my @l = (1); return @_ ? \@l : bless({}, 'Kid') }
mark();
show(given());
show(wiped(bless {}, 'Kid'));
show(same(bless {}, 'Kid'));
show(stored({}));
show(through());
show(inside());
show(closed());
show(either());
"#;
    assert_eq!(broken(src), Vec::<String>::new());
}

/// A sub of another file answers the same, its stored value included.
#[test]
fn a_method_on_a_container_another_files_sub_returns_is_flagged() {
    let far = "package Far;\nuse Exporter 'import';\nour @EXPORT_OK = qw(found handed kid);\nsub found { my @f = glob('*.bug'); return \\@f }\nsub handed { return found() }\nsub kid { my %h = @_; return bless \\%h, 'Far' }\nsub title { 1 }\n1;\n";
    let src = "use strict;\nuse Far qw(found handed kid);\nsub show { my ($o) = @_; return $o->title }\nshow(found());\nshow(handed());\nshow(kid(1, 2));\n";
    assert_eq!(lines_flagged(&broken_in(src, &index_of(&[("Far", far)]))), [3, 4]);
}

/// `autobox` runs a method on a plain value, to the end of its scope.
#[test]
fn a_method_under_autobox_is_no_need() {
    let src = r#"{ use autobox; sub boxed { my ($l) = @_; return $l->sum } }
sub plain { my ($l) = @_; return $l->sum }
boxed([1, 2]);
plain([1, 2]);
"#;
    assert_eq!(broken(src), ["3: [1, 2]: argument 1 is Sequence<Numeric, Numeric>, and 'plain' dies on it, calling 'sum' on it"]);
}

/// An argument stored in a part of a value leaves the variable that holds the
/// value as it was. perl dies on 'ann' and 'bob', and
/// on nothing else.
#[test]
fn an_argument_stored_in_a_part_of_a_value_is_not_the_value() {
    let src = r#"our ($n, $h);
sub element { my $this = shift; my $self = {}; ($self->{a}, $self->{b}) = @_; return $self->{a} }
element({}, 'test', 1);
sub single { my $l = []; ($l->[0]) = @_; return $l->[0] }
single('test');
sub sliced { my $o = {}; (@$o{qw(a b)}, my $z) = @_; return $o->{a} }
sliced('test', 1);
sub past { my $o = {}; (@$o{qw(a b)}, my $z) = @_; return $z->{k} }
past('test', 'x', {});
sub counted { my $n = @_; my ($h) = @_; return $n + $h->{k} }
counted({}, 'x'); counted('bob');
sub localized { my $o = {}; local ($o->{a}) = @_; return $o->{a} }
localized('test');
sub keeps { my $o = {}; ($o->{a}, my $x) = @_; return $x->{k} }
keeps('test', 'ann');
sub locals { local ($n, $h) = @_; return $h->{k} }
locals('test', 'ann');
"#;
    assert_eq!(
        broken(src),
        [
            "10: 'bob': argument 1 is 'bob', and 'counted' dies on it, using it as a hash reference",
            "14: 'ann': argument 2 is 'ann', and 'keeps' dies on it, using it as a hash reference",
            "16: 'ann': argument 2 is 'ann', and 'locals' dies on it, using it as a hash reference",
        ]
    );
}

#[cfg(feature = "php")]
mod declared {
    use super::*;

    const LIB: &str = r#"<?php
interface Walks {}
class Animal {}
class Dog extends Animal {}
class Car {}
class Kennel {
    public function __construct(array $dogs) {}
    public function add(Dog $dog, int $n = 1) {}
    public static function open(Kennel|array $of) {}
}
function names(array $of) {}
function pet(Animal $a) {}
function say(string $s) {}
function count_up(int $n) {}
function each_of(callable $f) {}
function walk(Walks $w) {}
function maybe(?Dog $dog) {}
function all(Dog ...$dogs) {}
/** @param Dog $dog */
function told($dog) {}
"#;

    /// `line: argument: message` of each finding in `src`, beside `LIB`.
    fn flagged(src: &str) -> Vec<String> {
        let driver = crate::build::language_driver::LanguageRegistry::compiled().for_id("php").unwrap();
        let idx = ModuleIndex::new_for_test();
        idx.insert_workspace_for_test("/w/Lib.php".into(), driver.analyze(LIB));
        idx.insert_workspace_for_test("/w/Ask.php".into(), driver.analyze(src));
        let mut asker = driver.analyze(src);
        asker.set_origin(Some(std::path::Path::new("/w/Ask.php")));
        shown(&asker, src, &idx)
    }

    /// PHP refuses each of these calls with a TypeError.
    #[test]
    fn an_argument_of_no_declared_type_is_flagged_at_the_call() {
        let src = r#"<?php
class Pound extends Kennel {
    function __construct() { parent::__construct('no'); }
}
names('a');
names(null);
pet(new Car);
new Kennel(new Dog);
$k = new Kennel([]);
$k->add(new Car, 2);
Kennel::open(5);
"#;
        assert_eq!(
            flagged(src),
            [
                "2: 'no': argument 1 is 'no', but '__construct' takes array",
                "4: 'a': argument 1 is 'a', but 'names' takes array",
                "5: null: argument 1 is null, but 'names' takes array",
                "6: new Car: argument 1 is Car, but 'pet' takes Animal",
                "7: new Dog: argument 1 is Dog, but 'Kennel' takes array",
                "9: new Car: argument 1 is Car, but 'add' takes Dog",
                "10: 5: argument 1 is int|float, but 'open' takes array|Kennel",
            ]
        );
    }

    /// PHP takes each of these, or may: a scalar it converts, a value that
    /// may be of the type, and one only a comment declares.
    #[test]
    fn an_argument_the_call_may_take_is_not_flagged() {
        let src = r#"<?php
function ask($unknown, Animal $animal, ?array $some, Walks $walks) {
    names($unknown);
    names($some);
    walk($animal);
    maybe($animal);
    pet($walks);
}
names([1]);
pet(new Dog);
say(5);
count_up('5');
say(null);
say(new Car);
each_of('strlen');
each_of([new Dog, 'bark']);
maybe(null);
all(new Dog, new Dog);
told(new Car);
"#;
        assert_eq!(flagged(src), [] as [&str; 0]);
    }
}

/// A `method` takes its arguments past the object it is called on, and what
/// they hold is nothing the class says.
#[test]
fn a_native_methods_arguments_are_checked_as_any_subs() {
    let src = r#"use v5.38; use experimental 'class';
class C {
    method show ($h) { return $h->{name} }
    method each ($row) { my $cb = method ($x) { $x->render }; $row->render; return $self->$cb($row) }
}
C->new->show(5);
C->new->show({ name => 1 });
"#;
    let all = collect_diagnostics(&parse_analysis(src), &ModuleIndex::new_for_test(), DiagnosticOptions::default());
    let said: Vec<_> = all.iter().map(|d| (d.range.start.line, d.message.as_str())).collect();
    assert_eq!(said, [(5, "argument 1 is Numeric, and 'show' dies on it, using it as a hash reference")]);
}
