//! A file's call to its own sub reads that sub's stored row (`own_row`):
//! what it answers.

use crate::index::module_index::ModuleIndex;
use crate::model::file_analysis::{format_type_shape, FileAnalysis};

fn build(path: &str, src: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(src, None).unwrap();
    let mut fa = crate::build::builder::build(&tree, src.as_bytes());
    fa.set_origin(Some(std::path::Path::new(path)));
    fa
}

/// An index of `files`, keeping its stored rows in memory.
fn index(files: &[(&str, &str)]) -> ModuleIndex {
    let idx = ModuleIndex::new_for_test();
    for (path, src) in files {
        idx.insert_workspace_for_test((*path).into(), build(path, src));
    }
    idx
}

/// What `name` returns, called with no argument.
fn returns(fa: &FileAnalysis, idx: &ModuleIndex, name: &str) -> String {
    match fa.sub_return_type_at_arity_ctx(name, crate::model::witnesses::ArgCount::Exactly(0), Some(idx)) {
        Some(t) => format_type_shape(&t),
        None => "-".into(),
    }
}

fn returned(src: &str, name: &str) -> String {
    returns(&build("/w/T.pm", src), &index(&[("/w/T.pm", src)]), name)
}

/// The row is recorded with its arguments free, and each call is answered
/// with the arguments it passes.
#[test]
fn each_call_is_answered_with_its_own_arguments() {
    let src = "package T;\n\
        sub pair { my ($x, $y) = @_; return { a => $x, b => $y }; }\n\
        sub words { return pair('a', [1]) }\n\
        sub counts { return pair(1, {}) }\n1;\n";
    assert_eq!(returned(src, "words"), "{ a: 'a', b: Sequence<Numeric> }");
    assert_eq!(returned(src, "counts"), "{ a: Numeric, b: {  } }");
}

#[test]
fn a_sub_that_calls_itself_with_its_arguments_moved_round() {
    let src = "package T;\n\
        sub rot { my ($x, $y, $z, $n) = @_; return $x if !$n; return rot($y, $z, $x, $n - 1); }\n\
        sub start { return rot('a', [1], { b => 1 }, 2) }\n1;\n";
    assert_eq!(returned(src, "start"), "{ b?: Numeric|…, … }|Sequence<Numeric|…, unknown…>|'a'");
}

/// The row's own question is not the one its body asks when the method calls
/// itself: that one is held for the reader. Taken for the same, the call went
/// unanswered and only the other arm was left.
#[test]
fn a_method_that_calls_itself_on_its_receiver() {
    let src = "package T;\n\
        sub wrapped { my ($self, $x) = @_; return $x if ref $x; return $self->wrapped([$x]); }\n\
        sub unwrapped { my ($self, $x) = @_; return $x unless ref $x; return $self->unwrapped($x->[0]); }\n\
        sub wraps { return T->wrapped('a') }\n\
        sub unwraps { return T->unwrapped([1]) }\n1;\n";
    assert_eq!(returned(src, "wraps"), "Sequence<'a'>");
    assert_eq!(returned(src, "unwraps"), "Numeric");
    // Another file is answered the same.
    let other = "package U;\nsub wraps { return T->wrapped('a') }\n1;\n";
    let idx = index(&[("/w/T.pm", src), ("/w/U.pm", other)]);
    assert_eq!(returns(&build("/w/U.pm", other), &idx, "wraps"), "Sequence<'a'>");
}

#[test]
fn two_subs_that_call_each_other() {
    let src = "package T;\n\
        sub ev { my ($x, $y, $n) = @_; return $x unless $n; return od($y, $x, $n - 1); }\n\
        sub od { my ($x, $y, $n) = @_; return $x unless $n; return ev($y, $x, $n - 1); }\n\
        sub start { return ev('s', 1, 2) }\n1;\n";
    assert_eq!(returned(src, "start"), "Numeric|'s'");
}

/// Each call passes one argument more, so no two of them are the same
/// question.
const GROW: &str = "package T;\nsub grow { my @a = @_; return \\@a if $a[3]; return grow(@a, 'z'); }\nsub start { return grow([1]) }\n1;\n";

#[test]
fn a_sub_that_passes_itself_one_more_argument_each_time() {
    use crate::util::query_budget::{self as budget, Budgets};
    let other = "package U;\nsub start { return T::grow([1]) }\n1;\n";
    let idx = index(&[("/w/T.pm", GROW), ("/w/U.pm", other)]);
    for fa in [build("/w/T.pm", GROW), build("/w/U.pm", other)] {
        budget::with_budgets(Budgets::UNBOUNDED, || {
            let _query = budget::enter();
            assert_eq!(returns(&fa, &idx, "start"), "Sequence<Sequence<Numeric|…, unknown…>|…, ('z'|…)…>");
            let work = budget::used().work;
            assert!((1..2_000).contains(&work), "{work}");
        });
    }
}

/// A row says only what its own file knows of its key: a method no file
/// states, and a slot nothing here writes, are the reader's to answer. Said
/// in the row, they read as a sub that never returns.
#[test]
fn a_slot_nothing_writes_is_not_a_sub_that_never_returns() {
    let src = "package T;\nuse constant VOL => 0;\n\
        sub volume { my $self = shift; return $self->[VOL]; }\n\
        sub start { my $v = T->volume; return [$v]; }\n1;\n";
    assert_eq!(returned(src, "start"), "Sequence<unknown>");
}

/// The rows of the index are of the copy it holds. An open file that was
/// edited since answers from its own text.
#[test]
fn an_edited_file_answers_from_its_own_text() {
    let src = |body: &str| format!("package T;\nsub made {{ return {body} }}\nsub start {{ return made() }}\n1;\n");
    let idx = index(&[("/w/T.pm", &src("'a'"))]);
    assert_eq!(returns(&build("/w/T.pm", &src("'a'")), &idx, "start"), "'a'");
    assert_eq!(returns(&build("/w/T.pm", &src("[1]")), &idx, "start"), "Sequence<Numeric>");
}

/// A body reads the file's own variables as well as its arguments.
#[test]
fn a_sub_reads_the_variables_around_it() {
    let src = "package T;\nmy $limit = { max => 1 };\n\
        sub limit { return $limit }\nsub start { return limit() }\n1;\n";
    assert_eq!(returned(src, "start"), "{ max?: Numeric|…, … }");
}

/// A callback is the caller's: the row of the sub that calls it holds the
/// call, and each caller's own callback answers it.
#[test]
fn a_sub_answers_what_the_callback_it_is_passed_returns() {
    let src = r#"
package T;
sub hi { my ($x) = @_; return [$x] }
sub ap { my ($f) = @_; return $f->() }
sub with { my ($n, @a) = @_; return $n->(@a) }
sub named { my ($n) = @_; no strict 'refs'; return &$n(1) }
sub each_of { my ($l, $cb) = @_; my @o; for my $x (@$l) { push @o, $cb->($x) } return \@o }
sub or_default { my ($x, $d) = @_; return $x || $d->() }
sub on { my ($o, $cb) = @_; return $o->$cb(1) }
sub twice { my ($f) = @_; return ap($f) }
sub t_ap { return ap(sub { return {} }) }
sub t_other { return ap(sub { return 'x' }) }
sub t_with { return with(\&hi, 'a') }
sub t_named { return named(\&hi) }
sub t_each { return each_of(['a', 'b'], sub { return { v => $_[0] } }) }
sub t_or { return or_default(undef, sub { return {} }) }
sub t_on { return on('s', sub { my ($s, $n) = @_; return [$s, $n] }) }
sub t_twice { return twice(sub { return {} }) }
1;
"#;
    let names = ["t_ap", "t_other", "t_with", "t_named", "t_each", "t_or", "t_on", "t_twice"];
    let answers: Vec<String> = names.iter().map(|n| returned(src, n)).collect();
    let expected = ["{  }", "'x'", "Sequence<'a'>", "Sequence<Numeric>", "Sequence<{ v: 'a'|'b'|… }…>", "{  }", "Sequence<'s', Numeric>", "{  }"];
    assert_eq!(answers, expected);
}

/// What a slot holds is what its writers put there, whatever the sub that
/// reads it was called with.
#[test]
fn a_field_is_asked_without_its_askers_arguments() {
    let src = "package T;\nsub new { my $s = bless {}, shift; $s->{n} = 1; return $s }\n\
        sub n { my ($s, $x) = @_; return $s->{n} }\n\
        sub start { my $e = shift; my $t = T->new; return $t->n($e) }\n1;\n";
    let other = "package U;\nuse T;\nsub start { my $e = shift; my $t = T->new; return $t->n($e) }\n1;\n";
    let idx = index(&[("/w/T.pm", src), ("/w/U.pm", other)]);
    assert_eq!(returns(&build("/w/T.pm", src), &idx, "start"), "Numeric|…");
    assert_eq!(returns(&build("/w/U.pm", other), &idx, "start"), "Numeric|…");
}

/// `_new` on a subclass builds through the parent, which comes back round to
/// `_new`: that arm gives the parent's object beside the subclass's own its
/// other arm blesses. Class::MOP::Class builds so.
#[test]
fn an_arm_that_comes_back_round_on_another_class_is_kept() {
    let parent = "package P;\n\
        sub _new { my $class = shift; return P->init->obj if $class ne __PACKAGE__; return bless {}, $class }\n\
        sub init { my $class = shift; return $class->cons }\n\
        sub cons { my $class = shift; return $class->_new }\n\
        sub obj { my $self = shift; return $self }\n1;\n";
    let child = "package K;\nuse parent -norequire, 'P';\n1;\n";
    let user = "package U;\nuse P;\nuse K;\nsub made { return K->_new }\nsub direct { return P->init->obj }\n1;\n";
    let idx = index(&[("/w/P.pm", parent), ("/w/K.pm", child), ("/w/U.pm", user)]);
    let user = build("/w/U.pm", user);
    assert_eq!(returns(&user, &idx, "direct"), "P");
    assert_eq!(returns(&user, &idx, "made"), "K|P");
}

/// A sub that writes a slot with its argument and reads it back.
#[test]
fn a_slot_a_sub_writes_with_its_own_argument() {
    let src = "package T2;\nsub new { my $c = shift; return bless {}, $c }\n\
        sub put { my ($s, $x) = @_; $s->{n} = $x; return $s->{n} }\n\
        sub later { my ($s, $x) = @_; $s->{m} = $x; my $y = $s->{m}; return $y }\n\
        sub inside { my ($s, $x) = @_; $s->{z} = [$x]; return $s->{z} }\n\
        sub p1 { return T2->new->put(3) }\n\
        sub p2 { return T2->new->later(3) }\n\
        sub p3 { return T2->new->inside(3) }\n1;\n";
    assert_eq!(returned(src, "p1"), "Numeric|…");
    assert_eq!(returned(src, "p2"), "Numeric|…");
    assert_eq!(returned(src, "p3"), "Sequence<Numeric|…, unknown…>|…");
}

/// The `$self` a sub writes into another class's object is its own, whichever
/// file asks and whether or not the object is known when the slot is read.
#[test]
fn a_slot_another_class_writes_with_its_own_object() {
    let src = "package P;\nsub new { return bless {}, shift }\nsub held { my $self = shift; return $self->{held} }\n\
        package D;\nsub put { my $self = shift; my $p = P->new; $p->{held} = $self }\n\
        package P;\nsub here { return P->new->held }\n1;\n";
    let other = "package U;\nsub there { return P->new->held }\n1;\n";
    let idx = index(&[("/w/P.pm", src), ("/w/U.pm", other)]);
    assert_eq!(returns(&build("/w/P.pm", src), &idx, "here"), "D|…");
    assert_eq!(returns(&build("/w/U.pm", other), &idx, "there"), "D|…");
}

/// One pass asks the sub under two argument counts: the second is not
/// answered with what the first one kept.
#[test]
fn a_sub_asked_with_two_argument_counts_in_one_pass() {
    use crate::model::witnesses::ArgCount;
    let src = "package S;\nsub counted { return unless @_; return [1] }\n1;\n";
    let (fa, idx) = (build("/w/S.pm", src), index(&[("/w/S.pm", src)]));
    let _pass = fa.query_pass(Some(&idx));
    let asked = |n| fa.sub_return_type_at_arity_ctx("counted", ArgCount::Exactly(n), Some(&idx)).map(|t| format_type_shape(&t));
    assert_eq!(asked(0).as_deref(), Some("Undef"));
    assert_eq!(asked(1).as_deref(), Some("Sequence<Numeric>"));
    assert_eq!(asked(0).as_deref(), Some("Undef"));
}

#[cfg(any(feature = "python", feature = "php"))]
fn returned_in(lang: &str, path: &str, src: &str, name: &str) -> String {
    let build = || crate::build::language_driver::LanguageRegistry::compiled().for_id(lang).unwrap().analyze_with_path(src, Some(std::path::Path::new(path)));
    let idx = ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.into(), build());
    returns(&build(), &idx, name)
}

/// The object a method's row reads a member of is the caller's to name, so
/// the row holds the read until it has one.
#[cfg(feature = "python")]
#[test]
fn a_python_method_reads_a_member_of_its_object() {
    let src = "class T:\n    def __init__(self):\n        self.k = 3\n    \
        def getk(self):\n        return self.k\n    \
        def keep(self):\n        self.me = self\n        return self.me\n    \
        def wrap(self, x):\n        self.w = [x]\n        return self.w\n\n\
        def a():\n    return T().getk()\n\
        def b():\n    return T().keep()\n\
        def c():\n    return T().wrap(3)\n";
    assert_eq!(returned_in("python", "/w/t.py", src, "a"), "Numeric|…");
    assert_eq!(returned_in("python", "/w/t.py", src, "b"), "t.T|…");
    assert_eq!(returned_in("python", "/w/t.py", src, "c"), "Sequence<Numeric|…, unknown…>|…");
}

#[cfg(feature = "php")]
#[test]
fn a_php_method_reads_a_member_it_wrote_with_its_object() {
    let src = "<?php\nclass T {\n  public function keep() { $this->me = $this; return $this->me; }\n}\n\
        function a() { return (new T)->keep(); }\n";
    assert_eq!(returned_in("php", "/w/t.php", src, "a"), "T|…");
}

/// The questions answered to say what `start` of `user` returns, beside what
/// it does. `W` is a class of another file, each of whose `far0` to `far7`
/// takes thirty calls to answer.
fn asked_for(files: &str, user: &str) -> (String, u64) {
    let chain = |i: usize| -> String {
        let steps: String = (0..30).map(|j| format!("sub m{i}_{j} {{ my $s = shift; return $s->m{i}_{} }}\n", j + 1)).collect();
        format!("sub far{i} {{ my $s = shift; return $s->m{i}_0 }}\n{steps}sub m{i}_30 {{ return [1] }}\n")
    };
    let w = format!("package W;\n{}1;\n", (0..8).map(chain).collect::<String>());
    let idx = index(&[("/w/W.pm", &w), ("/w/T.pm", files), ("/w/U.pm", user)]);
    let user = build("/w/U.pm", user);
    let before = crate::model::witnesses::query_rec_bodies();
    let said = returns(&user, &idx, "start");
    (said, crate::model::witnesses::query_rec_bodies() - before)
}

/// An object keeps nothing of what is written into its keys, so who asks for
/// the object never asks what was written.
#[test]
fn what_is_written_into_an_object_is_not_asked_for() {
    let made = |writes: &str| {
        let t = format!("package T;\nsub new {{ my ($c, $x) = @_; my $o = bless {{}}, $c; {writes} return $o }}\n1;\n");
        asked_for(&t, "package U;\nsub start { return T->new(1) }\n1;\n")
    };
    let keys: String = (0..8).map(|i| format!("$o->{{k{i}}} = W->far{i}($x); ")).collect();
    let ((said, plain), (also, written)) = (made(""), made(&keys));
    assert_eq!((said.as_str(), also.as_str()), ("T", "T"));
    // What the row itself says of each write, and none of its thirty calls.
    assert!(written < plain + 8 * 10, "{written} questions where the object without the writes takes {plain}");
}

/// An answer that reads none of the arguments it was called with is every
/// call's, whatever they pass.
#[test]
fn an_answer_that_reads_no_argument_is_worked_out_once() {
    let t = "package T;\nsub fixed { return W->far0 }\n1;\n";
    let called = |calls: usize| {
        let of = ["1", "'a'", "[1]", "{ a => 1 }", "[[1]]", "sub { 1 }", "{ b => [1] }", "[{ a => 1 }]"];
        let list: String = of[..calls].iter().map(|a| format!("T::fixed({a}), ")).collect();
        asked_for(t, &format!("package U;\nsub start {{ return [{list}] }}\n1;\n"))
    };
    let ((_, one), (said, eight)) = (called(1), called(8));
    assert_eq!(said, "Sequence<Sequence<Numeric>, Sequence<Numeric>, Sequence<Numeric>, Sequence<Numeric>, 4 more>");
    assert!(eight < one + 7 * 10, "{eight} questions for eight calls, {one} for one");
}

/// What the front of a list holds waits for nothing behind it, however many
/// arguments the call passes.
#[test]
fn what_is_shifted_off_the_front_is_known_whatever_follows() {
    let src = "package T;\n\
        sub made { unshift @_, 'T'; my $class = shift; return bless {}, $class }\n\
        sub second { my ($first, @rest) = @_; unshift @rest, [1]; shift @rest; return shift @rest }\n\
        sub a { return made(1, 2) }\n\
        sub b { return second(1, 'z') }\n1;\n";
    assert_eq!(returned(src, "a"), "T");
    assert_eq!(returned(src, "b"), "'z'");
}

/// Each value taken off the front is the one the call passed there, however
/// many were taken off before it and whichever is asked for first.
#[test]
fn each_of_many_values_shifted_off_the_front_is_the_one_passed_there() {
    let src = "package T;\n\
        sub last_of { my $self = shift; my $one = shift; my $two = shift; my $three = shift; return $three }\n\
        sub all_of { my $self = shift; my $one = shift; my $two = shift; my $three = shift; return [$one, $two, $three] }\n\
        sub rest_of { my $self = shift; my $one = shift; my $two = shift; return $_[0] }\n\
        sub a { my ($self, @more) = @_; return $self->last_of('x', {}, 'z', @more) }\n\
        sub b { my ($self) = @_; return $self->all_of('x', 'y', 'z') }\n\
        sub c { return last_of(1, 'x', 'y', 'z') }\n\
        sub d { my ($self) = @_; return $self->rest_of('x', 'y', 'z') }\n1;\n";
    assert_eq!(returned(src, "a"), "'z'");
    assert_eq!(returned(src, "b"), "Sequence<'x', 'y', 'z'>");
    assert_eq!(returned(src, "c"), "'z'");
    assert_eq!(returned(src, "d"), "'z'");
}

/// The questions answered to say what `start` of `src` returns.
fn asked_of(src: &str) -> u64 {
    let before = crate::model::witnesses::query_rec_bodies();
    returned(src, "start");
    crate::model::witnesses::query_rec_bodies() - before
}

/// Cost: a sub that calls itself on N lines is read once for all the calls
/// that come back round, not once for each: a call read in place and one a
/// stored row holds are the same sub.
#[test]
fn a_line_that_calls_its_own_sub_costs_the_same_past_any_number_of_lines() {
    let bodies = |lines: usize| {
        let calls: String = (0..lines).map(|i| format!("  $h->{{k}} = slot($h->{{k}}, {i}) if $n == {i};\n")).collect();
        asked_of(&format!("package T;\nsub slot {{ my ($h, $n) = @_; $h = {{ k => 1 }} unless $h;\n{calls}  return $h->{{k}} }}\nsub start {{ return slot() }}\n1;\n"))
    };
    let (few, some, many) = (bodies(8), bodies(16), bodies(24));
    // Some 27 questions a line.
    assert!(some - few < 8 * 30 && many - some < 8 * 30, "{few}, {some}, {many}");
}

/// Cost: the same of a method, whose stored calls wait for its receiver, and
/// asked by a call that passes it nothing: a call all the same, whose body
/// the calls inside it come back round to. Twice the lines move twice the
/// bytes: one system holds the recursion, not one for each value `$h` has.
#[test]
fn a_line_that_calls_its_own_method_costs_the_same_past_any_number_of_lines() {
    let moved = |lines: usize| {
        let calls: String = (0..lines).map(|i| format!("  $h->{{k}} = {{ a{i} => $self->slot($h, {i}) }} if $n == {i};\n")).collect();
        let src = format!("package T;\nsub new {{ return bless {{}}, shift }}\nsub slot {{ my ($self, $h, $n) = @_; $h = {{ k => 1 }} unless $h;\n{calls}  return $h->{{k}} }}\nsub start {{ return T->new->slot }}\n1;\n");
        let _query = crate::util::query_budget::enter();
        returned(&src, "start");
        crate::util::query_budget::used().bytes
    };
    let (few, some, many) = (moved(8), moved(16), moved(32));
    // A system for each value of `$h` moves 334 MB at 16 lines.
    assert!(some < 1_000_000, "{some}");
    assert!(10 * (many - some) < 23 * (some - few), "{few}, {some}, {many}");
}

/// A method called with nothing is not the same method called with
/// something, inside itself as anywhere.
#[test]
fn a_method_called_with_nothing_calls_itself_with_something() {
    let src = "package T;\nsub new { return bless {}, shift }\n\
        sub m { my ($self, $x) = @_; return $x if @_ > 1; return $self->m([1]) }\n\
        sub start { return T->new->m }\n1;\n";
    assert_eq!(returned(src, "start"), "Sequence<Numeric>");
}

/// Cost: methods that all call each other are read in proportion to their
/// calls. Each one's row holds an answer over more unknowns than are listed
/// (`one_past_few`), which every call of it closes.
#[test]
fn methods_that_all_call_each_other_cost_what_their_calls_do() {
    let methods = 8;
    let subs: String = (0..methods)
        .map(|i| {
            let calls: String = (0..methods).filter(|j| *j != i).map(|j| format!("  $x = $x->m{j}(@r) if $r[{j}];\n")).collect();
            format!("sub m{i} {{ my ($x, @r) = @_;\n{calls}  return $x }}\n")
        })
        .collect();
    let src = format!("package T;\nsub new {{ return bless {{}}, shift }}\n{subs}sub start {{ return T->new->m0(1) }}\n1;\n");
    let _query = crate::util::query_budget::enter();
    assert_eq!(returned(&src, "start"), "T");
    let work = crate::util::query_budget::used().work;
    assert!(work < 100_000, "{work}");
}

/// A row that takes a reference to what one of its own calls gives, still
/// open when the row is stored: the list it is, held by reference.
#[test]
fn a_row_refers_to_what_its_call_gives() {
    let src = "package T;\nsub new { return bless {}, shift }\n\
        sub pair { my ($self, $x) = @_; return ($x, 1) }\n\
        sub opts { my ($self, $x) = @_; return (with => $x) }\n\
        sub list { my ($self, $o) = @_; my @l = $o->pair('a'); return \\@l }\n\
        sub keyed { my ($self, $o) = @_; my %h = $o->opts('a'); return \\%h }\n\
        sub a { return T->new->list(T->new) }\n\
        sub b { return T->new->keyed(T->new) }\n1;\n";
    assert_eq!(returned(src, "a"), "Sequence<'a', Numeric>");
    assert_eq!(returned(src, "b"), "{ with: 'a' }");
}

/// A row whose slot is written with what its own calls give, each write
/// growing what another left: the slot holds what every one of them puts in.
#[test]
fn a_row_holds_every_write_to_its_slot() {
    let src = "package T;\nsub new { return bless {}, shift }\n\
        sub name { my ($self) = @_; return 'n' }\n\
        sub open { my ($self) = @_; $self->{at} = { name => $self->name }; return $self }\n\
        sub mark { my ($self) = @_; $self->{at}{seen} = [$self->name]; return $self }\n\
        sub at { my ($self) = @_; return $self->{at} }\n\
        sub a { return T->new->open->mark->at }\n1;\n";
    assert_eq!(returned(src, "a"), "{ name?: 'n'|…, seen?: Sequence<'n'>|…, … }|…");
}

/// A class whose constructor fills a slot by asking the method that reads the
/// slot, for an object made from any other. The slot's other writers pass on
/// what the recursion has not solved yet, and that takes nothing from the
/// first one's answer. From Type::Tiny's `coercion`.
#[test]
fn a_slot_filled_by_the_method_that_reads_it_keeps_its_class() {
    let src = r#"package Kind;
sub new {
    my $class = shift;
    my %params = (@_ == 1) ? %{ $_[0] } : @_;
    for ('name') { $params{$_} = $params{$_} . '' }
    if (exists $params{parent}) {
        $params{parent} = ref($params{parent}) ? $params{parent} : any($params{parent});
        $params{coercion} = $params{parent}->coercion;
    }
    my $self = bless \%params, $class;
    if ($params{tmp}) { $self->coercion }
    elsif (ref($params{coercion}) eq 'ARRAY') { $self->{coercion} = $self->build_coercion }
    return $self;
}
sub coercion { $_[0]{coercion} ||= $_[0]->build_coercion }
sub build_coercion {
    my $self = shift;
    my $coercion = Coercion->new;
    $self->{on_build}->($coercion) if ref $self->{on_build};
    $coercion;
}
sub of {
    my $self = shift;
    my %options = (label => $self->namer->($self, @_));
    my $kind = $self->child(%options);
    $kind->{on_build} = sub { };
    return $kind;
}
sub child {
    my $self = shift;
    return __PACKAGE__->new(parent => $self, @_);
}
sub any {
    my $from = shift;
    my ($class, $options) = class_and_options($from);
    return $class->new(%$options);
}
sub class_and_options {
    my $from = shift;
    my %options;
    $options{parent} = any($from->parent) if $from->has_parent;
    return 'Kind' => \%options if $from->plain;
    return 'Kind::Class' => { class => $from->class };
}
package Kind::Class;
our @ISA = 'Kind::Constrained';
sub parent {
    my $self = shift;
    return [ map ref($self)->new(class => $_), @isa ];
}
package Kind::Constrained;
our @ISA = 'Kind';
sub new {
    my $proto = shift;
    my %options = (@_ == 1) ? %{ $_[0] } : @_;
    $proto->SUPER::new(%options);
}
"#;
    let idx = index(&[("/w/Kind.pm", src)]);
    assert_eq!(super::called_on_tests::asked(&idx, "Kind->new(name => 'x')->coercion"), "Coercion|…");
}

/// Methods that call each other in a ring, each passing the field it fills,
/// which none of them looks at: what one gives is what every call gets, so a
/// ring twice as long is twice the work.
#[test]
fn a_ring_whose_calls_differ_in_an_argument_nobody_reads_is_walked_once() {
    let work = |n: usize, takes: &str| {
        let ring: String = (0..n)
            .map(|i| format!("sub b{i} {{ {takes} $self->{{s{i}}} = $self->b{next}($h, $self->{{s{next}}}); return $self->{{s{i}}} || $h }}\n", next = (i + 1) % n))
            .collect();
        let src = format!("package Un;\nsub new {{ return bless {{ }}, shift }}\n{ring}1;\n");
        let fa = build("/w/Un.pm", &src);
        let idx = index(&[("/w/Un.pm", &src)]);
        let before = super::registry::query_rec_bodies();
        returns(&fa, &idx, "b0");
        super::registry::query_rec_bodies() - before
    };
    for takes in ["my ($self, $h) = @_;", "my $self = shift; my $h = shift;"] {
        let (short, long) = (work(5, takes), work(10, takes));
        assert!(long < short * 5 / 2, "{takes} 5 methods take {short}, 10 take {long}");
    }
}
