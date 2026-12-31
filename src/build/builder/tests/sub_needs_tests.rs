//! What a body needs of its arguments (`docs/adr/argument-needs.md`).

use super::*;
use crate::model::file_analysis::{ArgumentUse, HandedTo};
use crate::model::witnesses::RefRep;

/// Each row, `NAMES: SLOT USE, … > CALLEE SLOT:PLACE …, …`, in source order.
fn needs(src: &str) -> Vec<String> {
    let fa = build_fa(src);
    let to = |on: &HandedTo| match on {
        HandedTo::Here(row) => format!("row {row}"),
        HandedTo::Function { name, package, from, .. } => format!("{}?{name}", package.as_deref().unwrap_or(from)),
        HandedTo::Method { class, name } => format!("{class}->{name}"),
        HandedTo::OnArgument { slot, name } => format!("${slot}->{name}"),
        HandedTo::OnValue { at, name } => format!("({})->{name}", &src.lines().nth(at.start.row).unwrap()[at.start.column..at.end.column]),
    };
    let one = |k: &ArgumentUse| match k {
        ArgumentUse::Reference(u) => match u.rep {
            RefRep::Hash => "hash".to_string(),
            RefRep::Array => "array".to_string(),
            RefRep::Code => "code".to_string(),
        },
        ArgumentUse::Method(m) => format!("->{m}"),
        ArgumentUse::Declared(_) => unreachable!("a Perl body declares no type"),
    };
    fa.sub_needs
        .iter()
        .map(|s| {
            let uses: Vec<String> = s.uses.iter().map(|(slot, by)| format!("{slot} {}", one(by))).collect();
            let hands = s.hands.iter().map(|h| {
                let args: Vec<String> = h.args.iter().map(|(slot, at)| format!("{slot}:{at}")).collect();
                format!("> {} {}", to(&h.on), args.join(" "))
            });
            format!("{}: {}", s.names.join("|"), uses.into_iter().chain(hands).collect::<Vec<_>>().join(", "))
        })
        .collect()
}

#[test]
fn an_argument_is_needed_as_its_body_uses_it() {
    let src = "use strict;\n\
        sub a { my ($h, $l) = @_; return $h->{x} . $l->[0] }\n\
        sub b { my $f = shift; my $o = shift; $f->(1); $o->go; 1 }\n\
        sub c { return $_[1]{x} }\n\
        sub d { my $r = $_[0]; return \"@$r\" }\n";
    assert_eq!(needs(src), ["a: 0 hash, 1 array", "b: 0 code, 1 ->go", "c: 1 hash", "d: 0 array"]);
}

#[test]
fn a_use_some_run_does_not_make_is_no_need() {
    let src = "use strict;\n\
        sub guarded { my ($h) = @_; return unless ref $h; $h->{x} }\n\
        sub branch { my ($h, $o) = @_; if ($o) { $h->{x} } 1 }\n\
        sub each_one { my ($h, @l) = @_; for (@l) { $h->{x} } 1 }\n\
        sub later { my ($h) = @_; return sub { $h->{x} } }\n\
        sub caught { my ($h) = @_; eval { $h->{x} }; 1 }\n\
        sub either { my ($h) = @_; $h && $h->{x}; 1 }\n\
        sub named { my $f = shift; return defined &$f }\n";
    let mut found = needs(src);
    // `defined &$f` takes a name or a code reference, and dies on the rest.
    assert_eq!(found.pop().as_deref(), Some("named: 0 code"));
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_try_comes_back_from_what_dies_in_it() {
    let src = "use strict; use feature 'try';\nsub f { my ($h) = @_; try { $h->{x} } catch ($e) { } return 1 }\n";
    assert_eq!(needs(src), Vec::<String>::new());
}

#[test]
fn an_exit_that_makes_the_use_does_not_excuse_it() {
    let src = "use strict;\nsub a { my ($h) = @_; return $h->{x} }\nsub b { my ($h) = @_; return 1 if $h->{x}; 2 }\n";
    assert_eq!(needs(src), ["a: 0 hash", "b: 0 hash"]);
}

#[test]
fn a_value_written_over_is_not_the_argument() {
    let src = "use strict;\n\
        sub a { my ($h) = @_; $h = {}; $h->{x} }\n\
        sub b { $_[0] = {}; $_[0]{x} }\n\
        sub c { shift; $_[0]{x} }\n\
        sub d { splice @_, 0, 1; $_[0]{x} }\n\
        sub e { my $h = shift || {}; $h->{x} }\n\
        sub f { my ($h) = @_; $h->{x}; $h = 1 }\n";
    assert_eq!(needs(src), ["f: 0 hash"]);
}

/// The object a method was found on has what the method needs of it.
#[test]
fn a_stated_receiver_is_asked_nothing() {
    let src = "package A; use strict;\nsub m { my ($self, $o) = @_; $self->go; $self->{x}; $o->go }\n";
    assert_eq!(needs(src), ["m: 1 ->go"]);
}

#[test]
fn an_argument_handed_on_names_the_sub_as_the_call_does() {
    let src = "package A; use strict;\n\
        sub a { my ($h) = @_; b(1, $h); return 1 }\n\
        sub b { my ($n, $h) = @_; $h->{x} }\n\
        sub c { my ($h, $i, $j, $k) = @_; far($h); B::far($i); B->far($j); __PACKAGE__->near($k); 1 }\n\
        sub d { my ($o, $h, $i, $j) = @_; $o->m($h); nothing($i); f(@_, $j); 1 }\n\
        sub nothing { 1 }\n\
        sub e { my ($h) = @_; may_write($h); $h->{x} }\n\
        sub may_write { $_[0] = {} }\n";
    assert_eq!(needs(src), ["a: > row 1 0:1", "b: 1 hash", "c: > A?far 0:0, > B?far 1:0, > B->far 2:1, > A->near 3:1", "d: 0 ->m, > $0->m 1:1"]);
}

/// A method on a value says which value: another argument, the object the
/// method was found on, or what the file writes there.
#[test]
fn a_method_an_argument_is_handed_to_names_what_it_is_called_on() {
    let src = "package A; use strict;\n\
        sub a { my ($self, $u, $v) = @_; $self->b($v, $u); 1 }\n\
        sub c { my ($u) = @_; my $w = Far->new; $w->get($u, 1); 1 }\n\
        sub d { my ($o, $u) = @_; $o = Far->new; $o->get($u); 1 }\n\
        sub e { my ($o, $u) = @_; $o->{w}->get($u); 1 }\n";
    assert_eq!(needs(src), ["a: > $0->b 2:1 1:2", "c: > ($w)->get 0:1", "d: > ($o)->get 1:1", "e: 0 hash, > ($o->{w})->get 1:1"]);
}

/// A default that only fills in for a missing argument leaves one passed as
/// it is.
#[test]
fn a_default_for_a_missing_argument_leaves_the_need() {
    let src = "use v5.38;\n\
        sub a ($h = {}) { $h->{x} }\n\
        sub b ($h //= {}) { $h->{x} }\n\
        sub c ($h ||= {}) { $h->{x} }\n";
    assert_eq!(needs(src), ["a: 0 hash"]);
}

/// A body is one row, under every name a call may run it by.
#[test]
fn a_typeglob_names_the_body_it_installs() {
    let src = "package A; use strict; no strict 'refs';\nsub a { my ($h) = @_; use strict; $h->{x} }\n*b = \\&a;\n*c = sub { my ($l) = @_; use strict; $l->[0] };\n";
    let found = needs(src);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0], "a|b: 0 hash");
    assert!(found[1].ends_with("|c: 0 array"), "{found:?}");
}

/// A `method`'s receiver is place 0 though it writes no parameter for it,
/// and its body's `$_[0]` is the first argument.
#[test]
fn a_native_methods_arguments_start_past_its_receiver() {
    let src = "use v5.38; use experimental 'class';\nclass C {\n\
        method sig ($h, $l) { $h->{x}; $l->[0] }\n\
        method taken { my $h = shift; $h->{x} }\n\
        method placed { $_[0]->{x} }\n\
        method own { $self->{x} }\n\
        method on ($h) { $self->sig($h, []) }\n}\n";
    assert_eq!(needs(src), ["sig: 1 hash, 2 array", "taken: 1 hash", "placed: 1 hash", "on: > $0->sig 1:1"]);
}
