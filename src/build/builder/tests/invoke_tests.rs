//! A call's value is an `Invoke`: the callee looked up on the receiver,
//! with the receiver's full type and the call's own args substituted.

use super::*;

const PRELUDE: &str = "\
package Base;
sub new { my $class = shift; return bless {}, $class }
sub me { my $self = shift; return $self }
sub first { return $_[0] }
sub peer { return Base->new }
sub name {
    my $self = shift;
    return $self->{name} unless @_;
    $self->{name} = shift;
    return $self;
}
package Kid;
our @ISA = ('Base');
sub new { my $class = shift; my $self = $class->SUPER::new(@_); return $self }
package Foo;
";

fn returns(body: &str) -> Option<InferredType> {
    let src = format!("{PRELUDE}sub probe {{ {body} }}\n1;\n");
    build_fa(&src).sub_return_type_at_arity("probe", None)
}

fn class(t: Option<InferredType>) -> Option<String> {
    t.and_then(|t| t.class_name().map(str::to_string))
}

#[test]
fn a_fluent_call_returns_the_receivers_own_class() {
    // `me` is declared on Base; the receiver is a Kid, so the call is a Kid.
    for body in ["my $k = Kid->new; return $k->me;", "my $k = Kid->new; my $m = $k->me; return $m;"] {
        assert_eq!(class(returns(body)).as_deref(), Some("Kid"), "{body}");
    }
}

#[test]
fn the_receiver_binds_through_the_argument_window() {
    // `return $_[0]` reads the receiver out of `@_` at the call.
    assert_eq!(class(returns("my $k = Kid->new; return $k->first;")).as_deref(), Some("Kid"));
}

#[test]
fn super_looks_up_on_the_writers_parents_with_the_callers_receiver() {
    // `Kid::new` delegates to `Base::new` through SUPER, but blesses the Kid.
    assert_eq!(class(returns("return Kid->new;")).as_deref(), Some("Kid"));
}

#[test]
fn a_coderef_call_takes_its_first_arg_as_the_receiver() {
    let body = "my $cb = \\&Base::me; my $k = Kid->new; return $cb->($k);";
    assert_eq!(class(returns(body)).as_deref(), Some("Kid"));
}

#[test]
fn a_call_dispatches_on_its_own_arity() {
    // One arg picks the writer arm, which returns the receiver.
    assert_eq!(class(returns("my $k = Kid->new; return $k->name('x');")).as_deref(), Some("Kid"));
    // The getter arm returns the stored field, not the receiver.
    assert_eq!(class(returns("my $k = Kid->new; return $k->name;")), None);
}

#[test]
fn a_spread_argument_reaches_the_getter_and_the_writer() {
    // `@ARGV` may be empty or not: the zero-arg getter, or the fluent writer.
    let spread = returns("my $k = Kid->new; return $k->name(@ARGV);");
    assert_eq!(spread.as_ref().map(format_type_shape).as_deref(), Some("Kid|…"));
    assert_eq!(class(returns("my $k = Kid->new; return $k->name;")), None);
    // A list measured empty where the call reads it passes nothing.
    assert_eq!(class(returns("my $k = Kid->new; my @v; return $k->name(@v);")), None);
}

/// A parent constructor nothing here declares returns what it returns: the
/// receiver's class, or anything.
#[test]
fn a_constructor_whose_parent_is_unseen_builds_its_receiver_or_anything() {
    for src in [
        "package Orphan;\nour @ISA = ('Unseen::Base');\nsub new {\n  my $self = shift->SUPER::new;\n  return $self;\n}\n1;\n",
        "package Orphan;\nsub new {\n  my ($class, %p) = @_;\n  my $self = $class->SUPER::new(%p);\n  return $self;\n}\n1;\n",
        // A use as a hash says what the object is made of, never which
        // class blessed it: past it the rest is a hash ref that may be
        // blessed (`Orphan|HashRef`), which still dispatches open.
        "package Orphan;\nour @ISA = ('Unseen::Base');\nsub new {\n  my $self = shift->SUPER::new;\n  $self->{k} = 1;\n  return $self;\n}\n1;\n",
    ] {
        let fa = build_fa(src);
        let t = fa.sub_return_type_at_arity("new", None).expect("typed");
        assert!(t.dispatches_open(), "{t:?}");
        assert!(t.receiver_arms().iter().any(|a| a.class_name() == Some("Orphan")), "{t:?}");
    }
}

#[test]
fn a_method_name_held_in_a_variable_calls_that_method() {
    let body = "my $m = 'peer'; my $k = Kid->new; return $k->$m;";
    assert_eq!(class(returns(body)).as_deref(), Some("Base"));
}

#[test]
fn the_receiver_is_whatever_the_invocant_holds() {
    let src = format!(
        "{PRELUDE}package Kid;\n\
         sub viapkg {{ __PACKAGE__->first }}\n\
         sub viac {{ my $c = Kid->new; $c->first }}\n\
         sub viafold {{ my $k = 'Kid'; $k->first }}\n1;\n"
    );
    let fa = build_fa(&src);
    for sub in ["viapkg", "viac", "viafold"] {
        assert_eq!(class(fa.sub_return_type_at_arity(sub, None)).as_deref(), Some("Kid"), "{sub}");
    }
}

#[test]
fn a_postfix_deref_argument_spreads() {
    // `first` reads `$_[0]`, the receiver, only while the window is exact.
    let src = format!("{PRELUDE}sub probe {{ my $r = []; Base->first($r->@*) }}\n1;\n");
    let fa = build_fa(&src);
    assert_eq!(class(fa.sub_return_type_at_arity("probe", None)).as_deref(), Some("Base"));
}

/// Each free call's `Invoke`: (callee as written, resolved in this file,
/// which arguments spread), in source order.
fn free_calls(src: &str) -> Vec<(String, bool, Vec<bool>)> {
    use crate::model::witnesses::{CallArg, Callee, WitnessPayload};
    let mut out: Vec<_> = build_fa(src)
        .witnesses
        .all()
        .iter()
        .filter_map(|w| {
            let WitnessPayload::Invoke { callee, args, .. } = &w.payload else { return None };
            let (name, local) = match callee {
                Callee::Function { name, local, .. } => (name, local.is_some()),
                Callee::Bare { name, .. } => (name, false),
                _ => return None,
            };
            let spreads = args.iter().flatten().map(|a| matches!(a, CallArg::Spread(_))).collect();
            Some((w.span.start, name.clone(), local, spreads))
        })
        .collect();
    out.sort_by_key(|c| (c.0.row, c.0.column));
    out.dedup();
    out.into_iter().map(|(_, n, l, a)| (n, l, a)).collect()
}

#[test]
fn a_free_call_is_an_invoke_on_its_arguments() {
    // `later` is defined below its call, so it resolves after the walk.
    let src = "my @a;\nmy $x = later(1, @a);\nsub later { return Base->new }\n1;\n";
    assert_eq!(free_calls(src), vec![("later".into(), true, vec![false, true])]);
    let src = format!("{PRELUDE}sub probe {{ return later(1) }}\nsub later {{ return Kid->new }}\n1;\n");
    assert_eq!(class(build_fa(&src).sub_return_type_at_arity("probe", None)).as_deref(), Some("Kid"));
}

#[test]
fn a_call_nothing_reads_states_what_it_passes() {
    use crate::model::witnesses::{CallArg, WitnessAttachment, WitnessPayload};
    let src = "sub save { }\nsub save_all { save([1]) for @_; push @_, save([2]); return }\nmy $o = Base->new;\n$o->keep([3]);\nif (@ARGV) { save([4]) }\n1;\n";
    let fa = build_fa(src);
    let mut passed: Vec<_> = fa
        .witnesses
        .all()
        .iter()
        .filter_map(|w| match &w.payload {
            WitnessPayload::Invoke { args: Some(args), .. } => Some(args.clone()),
            _ => None,
        })
        .flatten()
        .filter_map(|a| match a {
            CallArg::One(WitnessAttachment::Expr(at)) => Some((at.start.row, at.start.column, fa.expr_type_whole(at, None).is_some_and(|t| t.is_array_shaped()))),
            _ => None,
        })
        .collect();
    passed.sort();
    passed.dedup();
    assert_eq!(passed, vec![(1, 20, true), (1, 47, true), (3, 9, true), (4, 18, true)]);
}

#[test]
fn a_callee_this_file_never_defines_is_looked_up_across_files() {
    let src = "my $x = imported(2);\nmy $y = Other::qualified(3);\nmy $z = join(',', 4);\n1;\n";
    assert_eq!(
        free_calls(src),
        vec![("imported".into(), false, vec![false])],
        "a qualified call names its package and a builtin is no sub, so neither asks who the package has the name from"
    );
}

#[test]
fn a_use_that_names_the_callee_binds_it_to_its_module() {
    use crate::model::witnesses::{Callee, WitnessPayload};
    // A named import binds the module's sub under the name it declares it
    // by; a bare `use` binds what the module exports, which only the index
    // knows, so that call asks with the package it is written in.
    let src = "use Carp qw(confess);\nuse String::Formatter stringf => { -as => 'fmt' };\nuse List::Util;\nmy $a = confess('x');\nmy $b = fmt('%s', 1);\nmy $c = first(1);\n1;\n";
    let mut calls: Vec<String> = build_fa(src)
        .witnesses
        .all()
        .iter()
        .filter_map(|w| match &w.payload {
            WitnessPayload::Invoke { callee: Callee::Package { package, name, .. }, .. } => Some(format!("{package}::{name}")),
            WitnessPayload::Invoke { callee: Callee::Bare { package, name }, .. } => Some(format!("{package}?{name}")),
            _ => None,
        })
        .collect();
    calls.sort();
    calls.dedup();
    assert_eq!(calls, vec!["Carp::confess", "String::Formatter::stringf", "main?first"]);
}

/// A word before an arrow may be a sub of another file, which only the index
/// says. A class this file declares, loads or inherits is not asked about.
#[test]
fn a_class_this_file_spells_is_not_asked_for_as_a_sub() {
    use crate::model::witnesses::{Callee, WitnessPayload};
    let src = "package A::Own;\nuse A::Loaded;\nuse parent -norequire, 'A::Up';\nsub f { A::Own->new; A::Loaded->new; A::Up->new; A::maybe->go }\n1;\n";
    let mut asked: Vec<String> = build_fa(src)
        .witnesses
        .all()
        .iter()
        .filter_map(|w| match &w.payload {
            WitnessPayload::Invoke { callee: Callee::Package { package, name, .. }, .. } => Some(format!("{package}::{name}")),
            _ => None,
        })
        .collect();
    asked.dedup();
    assert_eq!(asked, ["A::maybe"]);
}

// ---- A parameter read answers the call's argument ----

const PARAMS: &str = "\
package Cart;
sub new { my $class = shift; return bless {}, $class }
package Helper;
sub new { my $class = shift; return bless {}, $class }
sub named { my ($self, $x) = @_; $x }
sub shifted { my $self = shift; my $x = shift; return $x }
sub slot { return $_[1] }
sub sig_method($self, $x) { return $x }
package main;
sub ident { my ($o) = @_; $o }
sub copy_of { my ($obj) = @_; return bless { %$obj }, ref $obj }
sub second { my ($a, $b) = @_; return $b }
sub by_shift { my $first = shift; return $first }
sub by_slot { return $_[1] }
sub by_sig($p, $q) { return $q }
sub outer { my ($x) = @_; my $cb = sub { return $x }; return $cb->(Helper->new) }
";

fn param_returns(body: &str) -> Option<String> {
    let src = format!("{PARAMS}sub probe {{ {body} }}\n1;\n");
    class(build_fa(&src).sub_return_type_at_arity("probe", None))
}

#[test]
fn a_parameter_read_answers_the_calls_argument() {
    for (body, want) in [
        ("my $a = ident(Cart->new); return $a;", "Cart"),
        ("my $b = copy_of(Cart->new); return $b;", "Cart"),
        ("my $c = second(1, Cart->new); return $c;", "Cart"),
        ("my $obj = Helper->new; my $d = $obj->named(Cart->new); return $d;", "Cart"),
    ] {
        assert_eq!(param_returns(body).as_deref(), Some(want), "{body}");
    }
}

#[test]
fn every_parameter_binding_reads_the_same_window() {
    for (body, want) in [
        ("return by_shift(Cart->new);", "Cart"),
        ("return by_slot(1, Cart->new);", "Cart"),
        ("return by_sig(1, Cart->new);", "Cart"),
        ("my $h = Helper->new; return $h->shifted(Cart->new);", "Cart"),
        ("my $h = Helper->new; return $h->slot(Cart->new);", "Cart"),
        ("my $h = Helper->new; return $h->sig_method(Cart->new);", "Cart"),
    ] {
        assert_eq!(param_returns(body).as_deref(), Some(want), "{body}");
    }
}

#[test]
fn a_parameter_with_no_call_site_answers_as_before() {
    // With no call to bind them, the call-reading witnesses answer nothing:
    // every query reads exactly what it reads with them gone.
    let mut fa = build_fa(&format!("{PARAMS}1;\n"));
    let subs = ["ident", "copy_of", "second", "by_shift", "by_slot", "by_sig", "named", "shifted", "slot", "outer"];
    let vars = ["$o", "$obj", "$b", "$first", "$p", "$q", "$x"];
    // `unknown` and no answer say the same: nothing types the value.
    let said = |t: Option<InferredType>| t.filter(|t| !matches!(t, InferredType::Unknown));
    let probe = |fa: &FileAnalysis| {
        let returns: Vec<_> = subs.iter().map(|s| said(fa.sub_return_type_at_arity(s, None))).collect();
        let reads: Vec<_> = vars
            .iter()
            .map(|v| {
                let at = fa.symbols().iter().find(|s| s.name == *v).unwrap().selection_span.end;
                said(fa.inferred_type_via_bag(v, at))
            })
            .collect();
        (returns, reads)
    };
    let with = probe(&fa);
    for tag in ["arg_window", "signature_param"] {
        assert!(fa.witnesses.remove_by_source_tag(tag) > 0, "{tag}");
    }
    assert_eq!(with, probe(&fa));
}

#[test]
fn a_closure_call_binds_its_own_parameters_not_its_outer_subs() {
    // `$cb->(Helper->new)` passes to the closure; the closure's `$x` is
    // `outer`'s parameter, so the closure's argument never reaches it. A
    // window reads only the call its own callable was entered with, so
    // `outer`'s argument does not reach it through the closure either.
    assert_eq!(param_returns("return outer(Cart->new);"), None);
}

#[test]
fn a_call_passing_nothing_leaves_the_window_as_stated() {
    assert_eq!(param_returns("return ident();"), None);
    assert_eq!(param_returns("my @v; return second(@v);"), None);
}

/// A method is solved under its receiver's class as Self: a call from
/// outside on an object of the class and the body's own call through its
/// invocant ask one question, so the recursion closes at its first
/// recurrence whichever end asked first.
#[test]
fn an_outside_call_and_a_self_call_are_one_question() {
    use crate::model::file_analysis::format_type_shape;
    use crate::model::witnesses::{fold_memo_entries, FoldMemoScope, WitnessAttachment};
    // The parse of `t/self-rec.pl` in the receiver spike, with the tokens
    // on the object: an argument is part of the key, and here both calls
    // pass none.
    let src = "\
package Tree;
sub new { bless { tokens => [] }, shift }
sub parse {
  my ($self) = @_;
  my @left;
  while (@{ $self->{tokens} }) {
    my $t = shift @{ $self->{tokens} };
    if ($t eq '(') { my @r = $self->parse; @left = [ $t => [ @left, @r ] ] }
    else { push @left, [ -LIT => [$t] ] }
  }
  return @left;
}
package main;
my $tree = Tree->new;
my @ast = $tree->parse;
1;
";
    let fa = build_fa(src);
    let read = |var: &str, row: usize| {
        fa.inferred_type_via_bag(var, Point::new(row, 0)).as_ref().map(format_type_shape)
    };
    let fresh = (read("@ast", 15), read("@left", 10));
    let _scope = FoldMemoScope::enter();
    let outside = read("@ast", 15);
    let inside = read("@left", 10);
    assert_eq!((outside, inside), fresh, "the shared question changed an answer");
    let parse = WitnessAttachment::returns_of("Tree".to_string(), "parse".to_string());
    assert_eq!(fold_memo_entries(&parse), 1, "the outside call and the self-call were asked apart");
}

/// The Self a method is solved under is the caller's own value again when
/// the answer comes back: a fluent call returns the subclass the receiver
/// holds, through a chain and an inherited method alike.
#[test]
fn a_fluent_answer_settles_to_the_callers_own_value() {
    for body in [
        "my $k = Kid->new; return $k->name('y');",
        "my $k = Kid->new; return $k->name('y')->me;",
        "my $k = Kid->new; my $n = $k->name('y'); return $n->me;",
        "return Kid->new->me->name('y');",
    ] {
        let t = returns(body);
        assert_eq!(class(t.clone()).as_deref(), Some("Kid"), "{body}");
        assert!(!matches!(t, Some(InferredType::FirstParam { .. })), "{body}: the Self leaked out: {t:?}");
    }
}

/// `@_` is an array: what a sub takes off it or writes to it is what every
/// later read of it sees, `&second;` and `goto &second` among them. Each
/// want is perl's.
#[test]
fn an_edit_of_the_argument_array_is_a_write_like_any_other() {
    use crate::model::file_analysis::format_type_shape;
    for (edit, passed, want) in [
        ("unshift @_, 'p'; return &second", "P->new", "P"),
        ("unshift @_, 'p'; goto &second", "P->new", "P"),
        ("push @_, P->new; return &second", "1", "P"),
        ("@_ = ('x', @_); return &second", "P->new", "P"),
        ("$_[1] = P->new; return &second", "1", "P"),
        ("$_[1] //= P->new; return &second", "1", "P"),
        ("my $s = shift; unshift @_, 'p', $s; return &second", "P->new", "P"),
        ("unshift @_, 'p'; return $_[1]", "P->new", "P"),
        ("unshift @_, 'p'; my @x = @_; return $x[1]", "P->new", "P"),
        ("unshift @_, 'p'; my ($p, $q) = @_; return $q", "P->new", "P"),
        ("unshift @_, 'p'; shift; return shift", "P->new", "P"),
        ("@_ = (P->new); return shift", "", "P"),
        ("push @_, P->new; return pop", "1", "P"),
        ("shift; return &second", "1, 2, P->new", "P"),
        ("shift; return &second", "1, P->new", "Undef"),
        // A shift that runs once a pass, or on one path, takes its slot there.
        ("my $r = 'a'; while (@_) { my $k = shift; $r = $k } return $r", "1, P->new", "Hopefully<Numeric|P|'a'>"),
        ("my $r; while (my $k = shift) { $r = $k } return $r", "1, P->new", "Maybe<Numeric|P>"),
        ("shift if rand > 0.5; return shift", "1, P->new", "Numeric|P"),
    ] {
        let src = format!("package P; sub new {{ bless {{}}, shift }}\npackage main;\nsub second {{ return $_[1] }}\nsub f {{ {edit} }}\nsub top {{ return f({passed}) }}\n");
        let fa = build_fa(&src);
        let said = fa.sub_return_type_at_arity("top", None).as_ref().map_or_else(|| "-".into(), format_type_shape);
        assert_eq!(said, want, "{edit}");
    }
}

/// A method's own object is the object it was called on, wherever it ends
/// up: handed to another object's method and back, held in a hash another
/// class's method fills, or read out of a slot a call that comes back round
/// to itself, or a method of another object, fills. A plain call's object is
/// the first argument it passes. Handed back to the method that passed it, it
/// may still be of a child class.
#[test]
fn an_object_keeps_its_class_through_a_method_of_another() {
    use crate::model::file_analysis::format_type_shape;
    let classes = "package A;
sub new { my $c = shift; return bless {}, $c }
sub back { my ($s, $x) = @_; return $x }
sub info { my ($s) = @_; my $h = {}; $h->{me} = $s; return $h }
sub first { return $_[0] }
sub own { my ($s) = @_; return $s }
";
    let link = "sub link { my ($s) = @_; my $b = B->new; $b->{up} = $s; return 1 }\n";
    let lend = "sub lend { my ($s) = @_; my $b = B->new; $b->{to} = $s; return $b->{to} }\n";
    let hook = "sub hook { return 1 }\n";
    let cycle = "sub mk { my ($s) = @_; for my $i (1..3) { $s->{n} = $s->{t} } return $s }
sub turn { my ($s) = @_; return $s->{k} }
sub deep { my ($s) = @_; return $s->{t} = B->new->turn }
sub fill { my $s = A->new; $s->{k} = $s->mk }
";
    for (more, method, on, asked, want) in [
        ("", "my ($s) = @_; return B->new->back($s)", "C", "top", "C"),
        ("", "my ($s) = @_; my $b = B->new; return $b->info->{me}", "C", "top", "B"),
        ("", "my ($s) = @_; return $s->first", "C", "top", "C"),
        (cycle, "my ($s) = @_; return $s->deep", "A", "top", "A|…"),
        (link, "my ($s) = @_; return $s->{up}", "B", "top", "A|…"),
        (lend, "my ($s) = @_; return $s->lend(B->new)", "C", "top", "A|…"),
        ("", "return own(bless {}, 'X')", "A", "top", "X"),
        (hook, "my ($s) = @_; return A->new->back($s)->hook", "A", "m", "Numeric|Sequence<>"),
    ] {
        let src = format!("{classes}{more}sub m {{ {method} }}\npackage B; use parent -norequire, 'A';\npackage C; use parent -norequire, 'A';\nsub hook {{ return [] }}\npackage main;\nsub top {{ return {on}->new->m }}\n");
        let fa = build_fa(&src);
        let said = fa.sub_return_type_at_arity(asked, None).as_ref().map_or_else(|| "-".into(), format_type_shape);
        assert_eq!(said, want, "{method}");
    }
}
