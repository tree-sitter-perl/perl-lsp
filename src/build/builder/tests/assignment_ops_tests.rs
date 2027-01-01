//! The assignment operator decides what the target holds and what the
//! expression itself is worth (issue #201).

use super::*;

const PRELUDE: &str = "package Bar; sub new { bless {}, shift }\npackage Baz; sub new { bless {}, shift }\npackage Foo;\nsub cache { {} }\n";

fn returns(body: &str) -> Option<InferredType> {
    let src = format!("{PRELUDE}sub probe {{ {body} }}\n1;\n");
    build_fa(&src).sub_return_type_at_arity("probe", None)
}

fn class(t: Option<InferredType>) -> Option<String> {
    t.and_then(|t| t.class_name().map(str::to_string))
}

fn class_type(n: &str) -> InferredType {
    match n {
        "Numeric" => InferredType::Numeric,
        n => InferredType::ClassName(ObjectOf::exactly(n)),
    }
}

/// The union of two classes, as a fold that keeps both arms spells it.
fn either(a: &str, b: &str) -> InferredType {
    InferredType::Union(crate::model::file_analysis::UnionArms::unjoined(vec![class_type(a), class_type(b)]))
}

#[test]
fn an_assignment_is_worth_the_value_it_stores() {
    for body in [
        "my $s; return $s = Bar->new;",
        "my $s; return $s ||= Bar->new;",
        "my $s; return $s //= Bar->new;",
        "my $s = 1; return $s &&= Bar->new;",
        "my $h = shift; return $h->{k} = Bar->new;",
        "my $s; $s = Bar->new",
    ] {
        assert_eq!(class(returns(body)).as_deref(), Some("Bar"), "{body}");
    }
    // The memoized accessor reads the member it writes: a cycle, not an
    // untyped member. The slot is open to writes no file in hand makes, so
    // what it held before may be any true value.
    for body in [
        "my $self = shift; return $self->{k} ||= Bar->new;",
        "my $self = shift; my $o = $self->{k} //= Bar->new; return $o;",
    ] {
        assert_eq!(returns(body), Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("Bar"))), Beside::Anything)), "{body}");
    }
    // `cache` answers `{}`, and a key a closed hash lacks reads absent,
    // which `||` and `//` drop, leaving the floor.
    for body in ["return cache->{k} ||= Bar->new;", "return cache->{k} //= Bar->new;", "cache->{k} ||= Bar->new"] {
        assert_eq!(class(returns(body)).as_deref(), Some("Bar"), "{body}");
    }
    for (op, want) in [
        (".=", InferredType::String),
        ("x=", InferredType::String),
        ("+=", InferredType::Numeric),
        ("-=", InferredType::Numeric),
        ("*=", InferredType::Numeric),
        ("/=", InferredType::Numeric),
        ("%=", InferredType::Numeric),
        ("**=", InferredType::Numeric),
        ("<<=", InferredType::Numeric),
        (">>=", InferredType::Numeric),
    ] {
        let body = format!("return cache->{{k}} {op} Bar->new;");
        assert_eq!(returns(&body), Some(or_overloaded(want)), "{body}");
    }
    // Neither side is a number: Perl works on the characters, or runs
    // what `Bar` overloads.
    for op in ["|=", "&=", "^="] {
        let body = format!("return cache->{{k}} {op} Bar->new;");
        assert_eq!(returns(&body), Some(or_overloaded(number_or_text())), "{body}");
    }
}

fn number_or_text() -> InferredType {
    InferredType::Union(crate::model::file_analysis::UnionArms::unjoined(vec![InferredType::Numeric, InferredType::String]))
}

/// What an operator makes, or what the overload of an object's class gives:
/// the operand is no plain value by its text.
fn or_overloaded(t: InferredType) -> InferredType {
    InferredType::Open(Box::new(t), Beside::Overload)
}

#[test]
fn a_compound_operator_types_its_target_by_its_result() {
    for (body, want) in [
        (r#"my $s = "a"; $s .= 2; return $s"#, InferredType::String),
        (r#"my $s = "a"; $s .= Bar->new; return $s"#, InferredType::String),
        (r#"my $s = 1; $s += Bar->new; return $s"#, InferredType::Numeric),
        (r#"my $s = "a"; $s x= 3; return $s"#, InferredType::String),
        (r#"my $s = 1; $s .= "x"; return $s"#, InferredType::String),
        (r#"my $s = "a"; $s |= 1; return $s"#, InferredType::Numeric),
        (r#"my $s = 1; $s ^= "b"; return $s"#, InferredType::Numeric),
    ] {
        assert_eq!(returns(body), Some(want), "{body}");
    }
    // Two strings give a string, or a number under `use feature 'bitwise'`.
    for op in ["|=", "&=", "^="] {
        let body = format!(r#"my $s = "a"; $s {op} "b"; return $s"#);
        assert_eq!(returns(&body), Some(number_or_text()), "{body}");
    }
    assert_eq!(class(returns("my $s; $s ||= Baz->new; return $s")).as_deref(), Some("Baz"));
    assert_eq!(class(returns("my $s = Bar->new; $s &&= Baz->new; return $s")).as_deref(), Some("Baz"));
}

/// `my $was = $n++` writes `$n` where the edit ends, after the edit has read
/// it: the number is made of what `$n` held, not of itself.
#[test]
fn an_edit_that_is_assigned_reads_what_it_edits() {
    for edit in ["$n++", "$n--", "++$n", "--$n"] {
        for body in [format!("my $n = 1; my $was = {edit}; return $was;"), format!("my $n = 1; my $was = {edit}; return $n;")] {
            assert_eq!(returns(&body), Some(InferredType::Numeric), "{body}");
        }
    }
}

#[test]
fn a_fallback_assignment_is_its_short_circuit_spelling() {
    for op in ["||", "//"] {
        let compound = format!("my $s = Bar->new; $s {op}= Baz->new; return $s");
        // Writing the fallback says the author expects it to run, so the
        // arms join: either value can be what the target holds.
        assert_eq!(returns(&compound), Some(either("Bar", "Baz")), "{compound}");
        // An untypeable fallback leaves the join unknown.
        let untyped = format!("my $s = Bar->new; $s {op}= nothing(); return $s");
        assert_eq!(class(returns(&untyped)), None, "{untyped}");
    }
}

// `FalseObj` is false, so the real value is a `Foo`: the fallback is taken
// at its word rather than ruled out by the object's truthiness.
#[test]
fn an_overloaded_bool_reaches_the_fallback() {
    let src = "package FalseObj; use overload 'bool' => sub { 0 }; sub new { bless {}, shift }\n\
package Foo; sub new { bless {}, shift }\n\
sub probe { my $f = FalseObj->new; return $f || Foo->new }\n1;\n";
    let got = build_fa(src).sub_return_type_at_arity("probe", None);
    assert_eq!(got, Some(either("FalseObj", "Foo")));
}

#[test]
fn append_extends_the_constant_fold() {
    let method_targets = |src: &str| -> Vec<String> {
        build_fa(src)
            .refs()
            .iter()
            .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }))
            .map(|r| r.target_name.clone())
            .collect()
    };
    let got = method_targets("package Foo;\nsub f { my $m = 'pro'; $m .= 'cess'; Foo->new->$m() }\n");
    assert!(got.iter().any(|t| t == "process"), "{got:?}");
    assert!(!got.iter().any(|t| t == "cess" || t == "pro"), "{got:?}");

    let got = method_targets("package Foo;\nsub f { my $m = 'go'; $m x= 2; Foo->new->$m() }\n");
    assert!(!got.iter().any(|t| t == "go" || t == "gogo"), "a fold it can't name is dropped: {got:?}");
}


#[test]
fn a_plain_write_reads_the_value_it_replaces() {
    let mut bad = Vec::new();
    for body in [
        "my $s = Bar->new; $s = $s; return $s",
        "my $s = Bar->new; $s = $s->me; return $s",
        "my $s = Bar->new; $s = me($s); return $s",
        "my $s = Bar->new; $s = $s ? $s : Bar->new; return $s",
    ] {
        let src = format!(
            "package Bar; sub new {{ bless {{}}, shift }} sub me {{ Bar->new }}\npackage Foo;\nsub me {{ Bar->new }}\nsub probe {{ {body} }}\n1;\n"
        );
        let got = build_fa(&src).sub_return_type_at_arity("probe", None);
        if class(got.clone()).as_deref() != Some("Bar") {
            bad.push(format!("{body} => {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}


#[test]
fn compound_writes_compose_with_guards() {
    let src = "package Bar; sub new { bless {}, shift } sub me { Baz->new }\npackage Baz; sub new { bless {}, shift }\npackage Foo;\n\
sub maybe { return undef if $_[0]; Bar->new }\n\
sub g1 { my $x = shift; if ($x->isa('Bar')) { $x ||= Baz->new; return $x } }\n\
sub g2 { my $x = shift; if ($x->isa('Bar')) { $x = $x->me; return $x } }\n\
sub g3 { my $x = shift; if ($x->isa('Bar')) { $x .= 's'; return $x } }\n\
sub g4 { my $x; $x ||= Bar->new; return $x }\n\
sub g5 { my $x = maybe(1); $x //= Bar->new; return $x }\n\
sub g6 { my $x = maybe(1); return unless defined $x; $x ||= Baz->new; return $x }\n\
1;\n";
    let fa = build_fa(src);
    let ret = |s: &str| fa.sub_return_type_at_arity(s, None);
    let bar = || InferredType::ClassName(ObjectOf::exactly("Bar"));
    // The implicit read sees the guard's narrowing, and the arms join.
    // Each sub ENDS in its guard `if` with no `else`, which perl
    // compiles to `C && B`: a false guard falls through with C's falsy value,
    // so the return is optional.
    let opt = |t: InferredType| Some(InferredType::Optional(Box::new(t)));
    let bar_or_a_child = InferredType::ClassName("Bar".into());
    let baz = InferredType::ClassName(ObjectOf::exactly("Baz"));
    assert_eq!(ret("g1"), opt(InferredType::Union(crate::model::file_analysis::UnionArms::unjoined(vec![bar_or_a_child, baz]))));
    // The RHS reads the narrowed value; the write then ends the region.
    assert_eq!(ret("g2"), opt(InferredType::ClassName(ObjectOf::exactly("Baz"))));
    assert_eq!(ret("g3"), opt(InferredType::String));
    // `my $x;` is undef, so `||=` always takes the RHS.
    assert_eq!(ret("g4"), Some(bar()));
    // An optional LHS falls back to the RHS floor.
    assert_eq!(ret("g5"), Some(bar()));
    // `defined` strips the Optional up to the write, then the `||=` arms
    // join; the sub is Optional only because of its bare `return`.
    assert_eq!(ret("g6"), Some(InferredType::Optional(Box::new(either("Bar", "Baz")))));
}


#[test]
fn element_writes_extend_an_empty_hash() {
    for (body, want) in [
        ("my $h = {}; $h->{k} = Bar->new; return $h->{k};", Some("Bar")),
        ("my %h; $h{k} = Bar->new; return $h{k};", Some("Bar")),
        ("my %h = (); $h{k} = Bar->new; return $h{k};", Some("Bar")),
        // A key `{}` lacks reads absent, so `||=` and `//=` take the RHS.
        ("my $h = {}; $h->{k} ||= Bar->new; return $h->{k};", Some("Bar")),
        ("my $h = {}; $h->{k} //= Bar->new; return $h->{k};", Some("Bar")),
        // A write the walk can't pin to one key may be to any key.
        ("my $h = {}; $h->{$_} = Bar->new for 1; return $h->{k};", Some("Bar")),
    ] {
        assert_eq!(class(returns(body)).as_deref(), want, "{body}");
    }
    assert_eq!(
        returns("my $h = {}; $h->{k} = Bar->new; $h->{k} ||= Baz->new; return $h->{k};"),
        Some(either("Bar", "Baz")),
    );
    assert_eq!(returns("my $h = {}; $h->{k} .= 'x'; return $h->{k};"), Some(InferredType::String));
    // The memoized-accessor idiom on a file-level cache.
    let src = format!("{PRELUDE}my $cache = {{}};\nsub user {{ $cache->{{user}} ||= Bar->new }}\n1;\n");
    let got = build_fa(&src).sub_return_type_at_arity("user", None);
    assert_eq!(class(got).as_deref(), Some("Bar"));
}

// A shape nothing wrote has no keys, so every read misses one.
#[test]
fn an_empty_shape_reports_every_read_key() {
    let src = "package Foo;\nsub f { my %state; $state{seen} }\nsub g { {} }\nsub h { g()->{x} }\n1;\n";
    let fa = build_fa(src);
    let closed = fa.closed_shape_key_typos(None);
    assert_eq!(closed.len(), 1, "{closed:?}");
    assert_eq!(closed[0].key, "seen");
    assert!(closed[0].known_keys.is_empty());
    let projected = fa.projected_key_typos(None);
    assert_eq!(projected.len(), 1, "{projected:?}");
    assert_eq!(projected[0].key, "x");
}

// An exit fallback leaves the sub, so it never becomes the value: the
// variable holds the LHS made true. Webmin's MIME::Body, where an abstract
// `open` returns undef, read `$io` as undef.
#[test]
fn an_exit_fallback_contributes_no_value() {
    let src = "package Bar; sub new { bless {}, shift }\n\
package Foo;\n\
sub nothing { undef }\n\
sub maybe { return undef if $_[0]; Bar->new }\n\
sub a { my $x = nothing() || return (); $x }\n\
sub b { my $x = maybe(1) // die 'none'; $x }\n\
sub c { my $x = maybe(1) || return; $x }\n\
1;\n";
    let fa = build_fa(src);
    let ret = |s: &str| fa.sub_return_type_at_arity(s, None);
    let bar = || Some(InferredType::ClassName(ObjectOf::exactly("Bar")));
    // `a` only ever leaves through `return ()`, which a scalar call reads as
    // undef; `$x` itself never holds it.
    assert_eq!(ret("a"), Some(InferredType::Undef));
    let x = fa.inferred_type_via_bag("$x", tree_sitter::Point::new(4, src.lines().nth(4).unwrap().rfind("$x").unwrap()));
    assert!(!x.as_ref().is_some_and(|t| t.is_undef()), "{x:?}");
    assert_eq!(ret("b"), bar());
    // `c` also returns from the bare `return`.
    assert_eq!(ret("c"), Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("Bar"))))));
}

// Every declarator names its variable through the CST, so `state` and
// `local` fold like `my` and `our`.
#[test]
fn every_declarator_folds_its_constant() {
    for decl in ["my", "our", "state", "local"] {
        let src = format!("package Foo;\nsub f {{ {decl} $m = 'process'; Foo->new->$m() }}\n");
        let fa = build_fa(&src);
        let got: Vec<String> = fa
            .refs()
            .iter()
            .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }))
            .map(|r| r.target_name.clone())
            .collect();
        assert!(got.iter().any(|t| t == "process"), "{decl}: {got:?}");
    }
}


#[test]
fn a_written_element_is_a_drill_only_when_the_write_reads_it() {
    let src = "my $h = {}; my $x;\n$h->{a}++;\n$h->{b} ||= 1;\n$h->{c} = 1;\n($h->{d}, $x) = (1, 2);\npush @{$h->{e}}, 1;\n@{$h->{f}} = (1);\n";
    let fa = build_fa(src);
    let drilled = |row: usize| {
        let line = src.lines().nth(row).unwrap();
        let col = line.find("$h").unwrap();
        fa.witnesses.all().iter().any(|w| {
            matches!(&w.attachment, crate::model::witnesses::WitnessAttachment::Expr(s)
                if s.start == tree_sitter::Point::new(row, col) && s.end.column == col + 7)
        })
    };
    let got: Vec<bool> = (1..=6).map(drilled).collect();
    assert_eq!(got, vec![false, true, false, false, false, false]);
}

/// An arm that materializes to `Undef` (a call to a sub returning undef) is
/// an undef arm like a literal `return undef`: `Undef` is the join's bottom,
/// so it makes the value arms `Optional`, answers alone only when every way
/// out is undef, and never answers for an untyped value arm.
#[test]
fn a_call_returning_undef_is_an_undef_arm() {
    let pre = "package Foo;\nsub new { bless {}, shift }\nsub err { return undef }\n";
    let probe = |body: &str| {
        build_fa(&format!("{pre}sub probe {{ {body} }}\n1;\n")).sub_return_type_at_arity("probe", None)
    };
    let maybe_foo = Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("Foo")))));
    assert_eq!(probe("my ($c) = @_; return err() unless $c; return Foo->new;"), maybe_foo);
    assert_eq!(probe("my ($c) = @_; return $c ? err() : Foo->new;"), maybe_foo);
    assert_eq!(probe("my ($c) = @_; return err() unless $c; return err();"), Some(InferredType::Undef));
    // Webmin Convert/TNEF.pm `_build_data`: the untyped `$fd` arm may return
    // a value, so the undef call arm doesn't answer for the sub.
    assert_eq!(probe("my ($s, $fd) = @_; return err() unless $fd; return $fd;"), Some(InferredType::Unknown));
}

/// A write through a computed key (`$self->{types}{$n} = …`) says the slot
/// holds a hash, so a read of the slot is that hash, not an untyped member.
#[test]
fn a_nested_computed_key_write_types_the_slot_as_a_hash() {
    let src = "package Lib;\nsub new { bless {}, shift }\nsub add { my ($self, $n, $t) = @_; $self->{types}{$n} = $t; }\nsub probe { my $self = shift; return $self->{types} ||= {}; }\n1;\n";
    let t = build_fa(src).sub_return_type_at_arity("probe", None);
    assert!(
        // the computed key may be any key and `$t` any value: the hash of
        // anything, `HashRef`, or a shape with a rest
        t.as_ref().map(|t| match t { InferredType::Open(inner, _) => &**inner, t => t }).is_some_and(|t| t.is_any_hash() || matches!(t, InferredType::HashWithKeys { rest: Some(_), .. })),
        "{t:?}"
    );
}

// `delete`, `undef` and `local` leave what they act on without a value: the
// write `= undef` makes, which no type names, so the place reads untyped
// after it instead of keeping the value it held.
#[test]
fn a_reset_operator_writes_what_assigning_undef_writes() {
    for target in ["$x", "$h->{k}", "$h{k}", "$a->[0]"] {
        let decl = match target {
            "$x" => "my $x = Bar->new;",
            "$h{k}" => "my %h; $h{k} = Bar->new;",
            "$a->[0]" => "my $a = [Bar->new];",
            _ => "my $h = {}; $h->{k} = Bar->new;",
        };
        assert_eq!(class(returns(&format!("{decl} return {target};"))).as_deref(), Some("Bar"), "{target}");
        for reset in [format!("{target} = undef;"), format!("undef {target};"), format!("undef({target});")]
            .into_iter()
            .chain((target != "$x").then(|| format!("delete {target};")))
            .chain((target != "$x").then(|| format!("local {target};")))
        {
            let body = format!("{decl} {reset} return {target};");
            assert_eq!(class(returns(&body)), None, "{body}");
        }
    }
    // A reference to the key is a second name for it: whatever it may write
    // nobody follows, so the key is what it held, or a value nothing names.
    assert_eq!(
        returns("my $h = {}; $h->{k} = Bar->new; my $r = \\$h->{k}; return $h->{k};"),
        Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("Bar"))), Beside::Anything)),
    );
    // A reset in a branch may not run, so the key is what it held, or a
    // value nothing names; a delete there takes the key out, so it holds
    // what it held, if it is still there.
    assert_eq!(
        returns("my $h = {}; $h->{k} = Bar->new; undef $h->{k} if $_[0]; return $h->{k};"),
        Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("Bar"))), Beside::Anything)),
    );
    assert_eq!(
        returns("my $h = {}; $h->{k} = Bar->new; delete $h->{k} if $_[0]; return $h->{k};"),
        Some(InferredType::Hopefully(Box::new(InferredType::ClassName(ObjectOf::exactly("Bar"))))),
    );
}

// A key handed to a sub is aliased to its `$_[0]`: the call writes it
// only where the sub may write the arguments it is handed.
#[test]
fn a_key_handed_to_a_sub_is_written_only_by_a_sub_that_writes_its_arguments() {
    let keeps = "sub keep { my ($v) = @_; return 1 } my %h; $h{k} = Bar->new; keep($h{k}); return $h{k};";
    assert_eq!(returns(keeps), Some(InferredType::ClassName(ObjectOf::exactly("Bar"))), "{keeps}");
    let puts = "sub put { $_[0] = 1; return } my %h; $h{k} = Bar->new; put($h{k}); return $h{k};";
    assert_eq!(returns(puts), Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("Bar"))), Beside::Anything)), "{puts}");
}

#[test]
fn a_write_through_a_loop_alias_lands_what_it_wrote() {
    let src = "my $x = Bar->new; for my $a ($x) { $a = Baz->new } return $x;";
    assert_eq!(returns(src), Some(either("Bar", "Baz")), "{src}");
    let step = "my $x = Bar->new; for my $a ($x) { hi() } continue { $a = Baz->new } return $x;";
    assert_eq!(returns(step), Some(either("Bar", "Baz")), "{step}");
    let topic = "my $x = Bar->new; $_ = Baz->new for $x; return $x;";
    assert_eq!(returns(topic), Some(either("Bar", "Baz")), "{topic}");
}

#[test]
fn a_place_whose_second_name_escapes_opens_at_each_later_untraced_write() {
    let open = |src: &str| matches!(returns(src), Some(InferredType::Open(_, _)));
    let pre = "my @stash; sub keep { push @stash, $_[0]; return } sub poke { ${ $stash[0] } = Bar->new; return } sub hi { return 1 }";
    // A write through a reference may be the second name.
    let deref = format!("{pre} my $x; my $r = \\$x; $x = 1; $$r = Bar->new; return $x;");
    assert!(open(&deref), "{deref}");
    // A call may run whatever holds it.
    let call = format!("{pre} my $x; keep(\\$x); $x = 1; poke(); return $x;");
    assert!(open(&call), "{call}");
    // A loop runs a call written before the escape after it.
    let looped = format!("{pre} my $x = 1; while (hi()) {{ hi(); keep(\\$x); $x = 2; }} return $x;");
    assert!(open(&looped), "{looped}");
    // A write the file follows, with nothing untraced past it, closes it.
    let followed = format!("{pre} my $x; keep(\\$x); $x = 1; my $y = $x + 1; return $x;");
    assert!(!open(&followed), "{followed}");
    // Nothing escaped: a call writes nothing it was not handed.
    let kept = format!("{pre} my $x = 1; hi(); return $x;");
    assert!(!open(&kept), "{kept}");
}

#[test]
fn a_package_variable_opens_past_entry_and_each_untraced_write() {
    // Open swallows undef: `undef|…` reads as `unknown`.
    let open = |src: &str| matches!(returns(src), Some(InferredType::Open(_, _) | InferredType::Unknown));
    let pre = "sub hi { return 1 }";
    // Whatever ran before the sub may have set it.
    let entry = format!("{pre} our $G; return $G;");
    assert!(open(&entry), "{entry}");
    // A call may set it: the review's `$G = undef; setg(); $G->name`.
    let call = format!("{pre} our $G = undef; hi(); return $G;");
    let unset = format!("{pre} our $G = undef; return $G;");
    assert_eq!(returns(&unset), Some(InferredType::Undef), "{unset}");
    assert!(open(&call), "{call}");
    // A write the body follows, with no call past it, is what it holds.
    let followed = format!("{pre} our $G = Bar->new; return $G;");
    assert_eq!(class(returns(&followed)).as_deref(), Some("Bar"), "{followed}");
    // Asking an object about its class sets nothing, so the test still
    // speaks for the variable it asked about.
    for asked in ["$G->isa('Baz')", "UNIVERSAL::isa($G, 'Bar')", "$G->can('hi')"] {
        let asks = format!("{pre} our $G = Bar->new; {asked}; return $G;");
        assert_eq!(class(returns(&asks)).as_deref(), Some("Bar"), "{asks}");
    }
    let tested = format!("{pre} my ($o) = @_; $_ = 1; for (@$o) {{ if ($_->isa('Baz')) {{ return $_ }} }} die;");
    assert_eq!(class(returns(&tested)).as_deref(), Some("Baz"), "{tested}");
    // A topic a loop binds is the element until a call runs.
    let topic = format!("{pre} my @l = (Bar->new); for (@l) {{ return $_ }} return;");
    assert!(!open(&topic), "{topic}");
}

/// `$@` is set by the end of an `eval`, `$!` and its like by an operation
/// that may fail, and any package variable by text run as code: none of the
/// three is an assignment the file spells.
#[test]
fn what_perl_or_run_text_sets_opens_a_package_variable() {
    let v = |body: &str, var: &str| {
        let src = format!("package Bar; sub new {{ bless {{}}, shift }}\nour $G;\n{body}\n{var};\n");
        build_fa(&src).inferred_type_via_bag(var, Point::new(3, 0)).as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape)
    };
    for (body, var, want) in [
        ("$@ = ''; eval { die { code => 1 } };", "$@", "''|…"),
        ("$@ = ''; eval 'die';", "$@", "''|…"),
        ("$@ = ''; my $t = eval { 1 } || $@;", "$@", "''|…"),
        ("$! = 0; open(my $f, '<', 'x');", "$!", "Numeric|…"),
        ("$? = 0; my $o = `ls`;", "$?", "Numeric"),
        ("$. = 0; my $l = <STDIN>;", "$.", "Numeric|…"),
        ("$G = 1; eval '$G = Bar->new';", "$G", "Numeric|…"),
        ("$G = 1; my $c = '1'; eval $c;", "$G", "Numeric|…"),
        ("$G = 1; evalbytes('$G = 2');", "$G", "Numeric|…"),
        ("$G = 1; require Foo;", "$G", "Numeric|…"),
        ("$G = 1; my @l = sort by_g @x;", "$G", "Numeric|…"),
        ("$G = 1; $s =~ s/(a)/$1/ee;", "$G", "Numeric|…"),
        ("$! = 0; my @l = <*.c>;", "$!", "Numeric|…"),
        ("$G = 1; eval { dies() };", "$G", "Numeric|…"),
        // Each sets its own and nothing else.
        ("$G = 1; my @l = sort { $a <=> $b } @x;", "$G", "Numeric"),
        ("$G = 1; $s =~ s/(a)/$1/e;", "$G", "Numeric"),
        ("$G = 1; require 5.010;", "$G", "Numeric"),
        ("$G = 1; eval { die };", "$G", "Numeric"),
        ("$G = 1; open(my $f, '<', 'x');", "$G", "Numeric"),
        ("$@ = ''; open(my $f, '<', 'x');", "$@", "''"),
        ("$! = 0; my $d = defined $!;", "$!", "Numeric"),
        ("eval { die }; $@ = '';", "$@", "''"),
    ] {
        assert_eq!(v(body, var), want, "{body}");
    }
}

/// `$c // B` fails where `B` does, and where `$c` is set and false, which
/// never ran `B`.
#[test]
fn a_failed_defined_or_may_have_skipped_its_right_side() {
    for (test, want) in [("$c // ($v = undef)", "Maybe<Bar>"), ("$c || ($v = undef)", "Undef"), ("$c //= ($v = undef)", "Maybe<Bar>")] {
        let src = format!("package Bar; sub new {{ bless {{}}, shift }}\nsub f {{ my ($c) = @_; my $v = Bar->new; if ({test}) {{ 1 }} else {{\n$v;\n}} }}\n");
        let got = build_fa(&src).inferred_type_via_bag("$v", Point::new(2, 0)).as_ref().map(crate::model::file_analysis::format_type_shape);
        assert_eq!(got.as_deref(), Some(want), "{test}");
    }
}

/// An `eval` sets `$@` as it ends, whatever it is the last thing of and
/// however its body ends.
#[test]
fn an_eval_that_ends_what_holds_it_sets_its_error() {
    for body in [
        "eval { 1 };",
        "if ($_[0]) { eval { foo(); 1 } }",
        "for my $f (@_) { eval { die 'x' }; }",
        "my $r = $_[0] ? eval { dies() } : 0;",
        "$_[0] and eval '1';",
        // What the block itself stored is gone too.
        "eval { $@ = 1; die 'x' };",
    ] {
        let src = format!("sub foo {{ 1 }} sub dies {{ die 'x' }}\nsub f {{ $@ = undef; {body}\n$@;\n}}\n");
        assert_eq!(build_fa(&src).inferred_type_via_bag("$@", Point::new(2, 0)), Some(InferredType::Unknown), "{body}");
    }
    // It starts out empty in the block, whatever it held before.
    let src = "sub f { $@ = { a => 1 }; eval {\n$@;\n1 }; }\n";
    assert_ne!(build_fa(src).inferred_type_via_bag("$@", Point::new(1, 0)).map(|t| t.is_open()), Some(false));
}

/// `use English` gives Perl's own variables a second name, which is set where
/// they are; a variable that only shares the spelling is not.
#[test]
fn an_english_name_is_set_where_perl_sets_its_variable() {
    let past = |uses: &str, name: &str, site: &str| {
        let src = format!("{uses}\nsub f {{ my ($o) = @_; {name} = undef; {site}\n{name};\n}}\n");
        build_fa(&src).inferred_type_via_bag(name, Point::new(2, 0))
    };
    for (uses, name, site, want) in [
        ("use English;", "$EVAL_ERROR", "eval { die $o };", InferredType::Unknown),
        ("use English;", "$EVAL_ERROR", "close $o;", InferredType::Undef),
        ("use English;", "$ERRNO", "close $o;", InferredType::Unknown),
        ("use English;", "$ERRNO", "eval { 1 };", InferredType::Undef),
        ("use English;", "$PID", "eval { die $o };", InferredType::Undef),
        ("use English qw(-no_match_vars);", "$EVAL_ERROR", "eval { die $o };", InferredType::Unknown),
        ("use English qw($EVAL_ERROR);", "$EVAL_ERROR", "eval { die $o };", InferredType::Unknown),
        // No English, no second name.
        ("our $EVAL_ERROR;", "$EVAL_ERROR", "eval { die $o };", InferredType::Undef),
    ] {
        assert_eq!(past(uses, name, site), Some(want), "{uses} {name} = undef; {site}");
    }
}

#[test]
fn a_call_on_the_right_side_runs_before_its_store() {
    let pre = "my @stash; sub keep { push @stash, $_[0]; return }";
    // The store lands after the call it stores, in a nested block as well.
    let nested = format!("{pre} my $x; if (1) {{ keep(\\$x); $x = 1; keep(1); $x = Bar->new; return $x; }} return;");
    // `Bar` or the bare `return`'s undef, with no `…`.
    assert_eq!(returns(&nested), Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("Bar"))))), "{nested}");
    let package = format!("{pre} our $G; keep(1); $G = Bar->new; return $G;");
    assert_eq!(returns(&package), Some(InferredType::ClassName(ObjectOf::exactly("Bar"))), "{package}");
}

// A slot's right side is put off until a read opens it, and a later write
// into the slot looks into it: the right side is typed first, so the write
// lands on what the call returned (the key the call wrote stays, the key
// the write adds is there), never beside it or over an open value.
#[test]
fn a_write_into_a_slot_put_off_lands_on_its_typed_value() {
    let src = "package P;\nsub f { my %h; $h{l} = g(); $h{l}{k} = 1; return $h{l}; }\nsub g { return { a => 1 }; }\n1;\n";
    let t = build_fa(src).sub_return_type_at_arity("f", None);
    use crate::model::file_analysis::{Held, ListForm, SharedKeys};
    let key = |k: &str| (k.to_string(), Some(Held::new(InferredType::Numeric)));
    assert_eq!(
        t,
        Some(InferredType::HashWithKeys { keys: SharedKeys::in_order(vec![key("a"), key("k")]), rest: None, form: ListForm::Ref }),
        "{t:?}"
    );
}

/// `$x ||= f()` runs its right side only where the target's test sends it
/// there: what the right side writes, or never comes back from, is one path
/// of two.
#[test]
fn a_logical_assignment_runs_its_right_side_on_one_outcome() {
    let mut bad = Vec::new();
    for op in ["||=", "//=", "&&="] {
        for (body, want) in [
            // The right side dies: the statements after it still run.
            ("my $v; $f OP die 'no'; $v = Bar->new; return $v", class_type("Bar")),
            ("my $v; $f->{k} OP die 'no'; $v = Bar->new; return $v", class_type("Bar")),
            ("my $v; if ($n) { $f OP die 'no'; $v = Bar->new } else { return 1 } $v", either("Bar", "Numeric")),
            ("my $v = Baz->new; $f OP do { $v = Bar->new; 1 }; return $v", either("Baz", "Bar")),
        ] {
            let body = body.replace("OP", op);
            let got = returns(&format!("my ($f, $n) = @_; {body}"));
            if got.as_ref() != Some(&want) {
                bad.push(format!("{body}: {got:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The right side of `&&=` runs where the target is true, that of `||=`
/// where it is false.
#[test]
fn a_logical_assignment_narrows_its_target_on_its_right() {
    let at_read = |op: &str| {
        let src = format!("{PRELUDE}sub probe {{\nmy $s = $_[0] ? Bar->new : undef;\n$s {op}\n$s;\n}}\n");
        build_fa(&src).inferred_type_via_bag("$s", Point::new(7, 0))
    };
    assert_eq!(at_read("&&="), Some(InferredType::ClassName(ObjectOf::exactly("Bar"))));
    // A class may overload truth, so a failed test proves nothing of `Bar`.
    assert_eq!(at_read("||="), Some(InferredType::Optional(Box::new(class_type("Bar")))));
    assert_eq!(at_read("="), Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("Bar"))))));
}

/// A `shift` that may not run doesn't move the arity a later guard tests.
#[test]
fn a_shift_on_one_outcome_moves_no_arity_band() {
    for step in ["$f ||= shift", "$f || shift", "$f or shift", "$f ? shift : 1"] {
        let body = format!("my $self = shift; my $f = $self->{{f}}; {step}; return Bar->new unless @_; return Baz->new");
        let src = format!("{PRELUDE}sub probe {{ {body} }}\n1;\n");
        assert_eq!(class(build_fa(&src).sub_return_type_at_arity("probe", Some(0))).as_deref(), Some("Bar"), "{step}");
    }
}

/// A value handed to a call may have been written there; a value assigned
/// after that is a new one, which only a later hand-out opens, and a hash or
/// array assigned in place is still what its references hold. `fill` stores
/// `m`, `more` pushes. "open" is any answer that is not proven undef.
#[test]
fn an_escape_ends_with_the_value_it_opened() {
    let holds = |body: &str| {
        let src = format!(
            "package A; sub new {{ bless {{}}, shift }}\nsub fill {{ $_[0]{{m}} = A->new }}\nsub more {{ push @{{$_[0]}}, A->new }}\nsub f {{ {body} }}\n"
        );
        let fa = build_fa(&src);
        match fa.sub_return_type_at_arity("f", None) {
            Some(InferredType::Undef) => "Undef",
            _ => "open",
        }
    };
    for (body, want) in [
        ("my $c={}; fill($c); $c={n=>1}; fill($c); return $c->{m};", "open"),
        ("my $c={}; fill($c); $c={n=>1}; return $c->{m};", "Undef"),
        ("my $c; ($c)=({}); fill($c); ($c)=({n=>1}); fill($c); return $c->{m};", "open"),
        ("my $c={}; my @k; push @k,$c; $c={n=>1}; push @k,$c; $k[1]{m}=A->new; return $c->{m};", "open"),
        // A hash or array assigned whole is the one its references hold.
        ("my %c; fill(\\%c); %c=(n=>1); fill(\\%c); return $c{m};", "open"),
        ("my %c; my $r=\\%c; %c=(n=>1); fill($r); return $c{m};", "open"),
        ("my %c; my $r=\\%c; %c=(n=>1); $r->{m}=A->new; return $c{m};", "open"),
        ("my %c; %c=(n=>1); return $c{m};", "Undef"),
        ("my @c; my $r=\\@c; @c=(1); push @$r, A->new; return $c[1];", "open"),
        ("my @l; more(\\@l); @l=(); more(\\@l); return $l[0];", "open"),
        // A value held in an element, and the one that replaces it.
        ("my %h=(k=>{}); fill($h{k}); $h{k}={n=>1}; fill($h{k}); return $h{k}{m};", "open"),
        ("my $h={k=>{}}; fill($h->{k}); $h={k=>{}}; fill($h->{k}); return $h->{k}{m};", "open"),
        ("my %h=(k=>{},z=>{}); fill($h{k}); $h{z}={n=>1}; return $h{z}{m};", "Undef"),
        // An element's value typed only when it is read is opened too.
        ("my %h; $h{k}={n=>1}; fill($h{k}); return $h{k}{m};", "open"),
    ] {
        assert_eq!(holds(body), want, "{body}");
    }
}

/// A whole array or hash assigned through a reference is what the reference
/// holds from there on, by every spelling and wherever the reference is
/// kept. Each want is what perl leaves there.
#[test]
fn a_whole_write_through_a_reference_is_what_it_holds() {
    let holds = |body: &str| {
        let src = format!("package A; sub new {{ bless {{}}, shift }}\nsub f {{ {body} }}\n");
        let fa = build_fa(&src);
        fa.sub_return_type_at_arity("f", None).as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape)
    };
    for (body, want) in [
        ("my $c={ n=>undef }; %$c=(n=>A->new); return $c->{n};", "A"),
        ("my $c={ n=>undef }; $c->%* = (n=>A->new); return $c->{n};", "A"),
        ("my $c; %$c = (n=>A->new); return $c->{n};", "A"),
        ("my $c={ n=>A->new }; %$c=(); return $c->{n};", "Undef"),
        ("my $c={ n=>A->new }; undef %$c; return $c->{n};", "Undef"),
        ("my $l=[1]; @$l=(A->new); return $l->[0];", "A"),
        ("my $l=[1]; @{$l} = (A->new, 2); return $l->[1];", "Numeric"),
        ("my $l=[1]; my @s=(A->new); $l->@* = @s; return $l->[0];", "A"),
        ("my $l=[1]; @$l = (); return $l->[0];", "Undef"),
        // How many values a list nothing types gives, nothing says.
        ("my $l=[1]; @$l = zork(); return $l->[3];", "unknown"),
        ("my $l=[1]; my ($q)=@_; @$l = @$q; return $l->[3];", "unknown"),
        ("my $l=[A->new]; $l->$#* = 0; return $l->[0];", "A|…"),
        // The value is read before the container is emptied.
        ("my $c={ n=>A->new }; %$c = (%$c, m=>1); return $c->{n};", "A"),
        ("my $l=[3, 1]; @$l = sort @$l; return $l->[0];", "Numeric"),
        // Held in an element.
        ("my $h={ c=>{ n=>undef } }; %{$h->{c}} = (n=>A->new); return $h->{c}{n};", "A"),
        ("my $h={ l=>[1] }; $h->{l}->@* = (A->new); return $h->{l}[0];", "A"),
        // Where the write may not run, both.
        ("my $c={ n=>1 }; if ($_[0]) { %$c=(n=>A->new) } return $c->{n};", "Numeric|A"),
        // Several parts at once, through a block as through a bare scalar.
        ("my $c={ n=>undef }; @{$c}{qw(n m)}=(A->new,A->new); return $c->{n};", "unknown"),
        ("my $c={ n=>undef }; @$c{qw(n m)}=(A->new,A->new); return $c->{n};", "unknown"),
        ("my $l=[1]; (my $x, @$l) = (1, A->new); return $l->[0];", "unknown"),
        // Another holder of the container writes what it was given last.
        ("my $c={}; my @k=($c); %$c=(n=>1); $k[0]{n}=A->new; return $c->{n};", "Numeric|…"),
        // An object assigned whole is still the object.
        ("my $o = A->new; %$o = (n=>2); return $o;", "A"),
    ] {
        assert_eq!(holds(body), want, "{body}");
    }
}

/// An assignment whose value something else takes gives that value two
/// names: a write through either is seen by the other, and a key neither
/// wrote is still missing. Each want is what the two statements it stands
/// for (`$d = {}; $c = $d`) answer.
#[test]
fn an_assignment_hands_on_what_it_stores() {
    let holds = |body: &str| {
        let src = format!("package A; sub new {{ bless {{}}, shift }}\nsub fill {{ $_[0]{{m}} = A->new }}\nsub f {{ my ($k) = @_; my ($c, $d, @k); my $h = {{}}; {body} }}\n");
        let fa = build_fa(&src);
        fa.sub_return_type_at_arity("f", None).as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape)
    };
    // What nothing names may be missing as much as anything.
    const OPEN: &str = "unknown";
    for (body, want) in [
        // The names a chain gives one value.
        ("$c = $d = {}; fill($c); return $d->{m};", OPEN),
        ("$c = $d = {}; fill($d); return $c->{m};", OPEN),
        ("$c = $k ? ($d = {}) : {}; fill($d); return $c->{m};", OPEN),
        ("$c = do { $d = {} }; fill($d); return $c->{m};", OPEN),
        ("$h->{k} = my $e = {}; $e->{m} = A->new; return $h->{k}{m};", OPEN),
        ("my $e = $h->{$k} = {}; $h->{$k}{m} = A->new; return $e->{m};", OPEN),
        // Nothing but the chain's own names holds it: each reads the
        // other's writes, and no more.
        ("my $e = my $g = {}; $g->{m} = A->new; return $e->{m};", "Hopefully<A>"),
        ("my $e = my $g = {}; $g->{m} = A->new; return $e->{no};", "Undef"),
        ("my $e = $h->{k} = {}; $e->{m} = A->new; return $h->{k}{m};", "Hopefully<A>"),
        ("my $e = $h->{k} ||= {}; $h->{k}{m} = A->new; return $e->{m};", "Hopefully<A>"),
        // Handed to a call, a list or a loop.
        ("fill($c = {}); return $c->{m};", OPEN),
        ("fill($c ||= {}); return $c->{m};", OPEN),
        ("fill(my $e = {}); return $e->{m};", OPEN),
        ("fill($h->{x} = {}); return $h->{x}{m};", OPEN),
        ("push @k, $c = {}; fill($c); return $k[0]{m};", OPEN),
        ("my $r = [$c = {}]; fill($r->[0]); return $c->{m};", OPEN),
        ("for my $r (@{ $c ||= [{}] }) { fill($r) } return $c->[0]{m};", OPEN),
        ("for my $q ($c = undef) { $q = A->new } return $c;", "Maybe<A>"),
        ("my $r = \\(my $e = 5); return $e;", "Numeric|…"),
        // A test keeps no value, a return moves it, and a value with no
        // parts has nothing to open.
        ("if ($c = { a => 1 }) { return $c->{no} }", "Hopefully<Undef>"),
        ("return $c = { a => 1 };", "{ a: Numeric }"),
        ("$c = $d = 5; return $c;", "Numeric"),
        ("$c = $d = A->new; return $c;", "A"),
    ] {
        assert_eq!(holds(body), want, "{body}");
    }
}

/// `goto &f` runs `f` in the sub's place, so the caller gets what `f`
/// returns; it is no proof that the sub never comes back.
#[test]
fn a_sub_that_hands_over_to_another_returns_what_that_one_does() {
    let fa = build_fa(
        "sub g { return 1 }
sub f { goto &g }
sub early { if ($_[0]) { goto &g } return 'x' }
sub by_ref { my $c = \\&g; goto &$c }
sub picked { goto $_[0] }
sub again { my $n = 0; AGAIN: $n++; goto AGAIN if $n < 3; return $n }
sub used { my $x = f(); return $x }
sub after { f(); return 'x' }
sub picked_used { my $x = picked(\\&g); return 'x' }
",
    );
    for (sub, want) in [
        ("f", "Numeric"),
        ("early", "Numeric|'x'"),
        ("by_ref", "Numeric"),
        ("picked", "unknown"),
        ("again", "Numeric"),
        ("used", "Numeric"),
        ("after", "'x'"),
        ("picked_used", "'x'"),
    ] {
        let got = fa.sub_return_type_at_arity(sub, None).as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape);
        assert_eq!(got, want, "{sub}");
    }
}

/// A call by sigil runs its sub as a call by word does. With no parentheses
/// it runs on the caller's own `@_`, as the shifts before it left it.
#[test]
fn a_call_by_its_sigil_has_its_subs_value() {
    let fa = build_fa(
        "sub mk { return bless [], 'Mk' }
sub push { return 'mine' }
sub pick { return $_[1] ? [] : 'one' if @_ == 1; return { two => $_[1] } }
sub bare { &mk }
sub parens { &mk(1) }
sub empty { &mk() }
sub qualified { return &main::mk; }
sub held { my $c = \\&mk; return &$c(1) }
sub block { my $c = \\&mk; return &{ $c } }
sub not_builtin { return &push(1) }
sub rest { shift; &pick }
sub over { shift; goto &pick }
sub none { shift; return &pick() }
sub rest_two { return rest(1, 2) }
sub rest_three { return rest(1, 2, 3) }
sub over_three { return over(1, 2, 3) }
sub by_word { shift; return pick(@_) }
sub word_three { return by_word(1, 2, 3) }
",
    );
    let of = |sub: &str| fa.sub_return_type_at_arity(sub, None).as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape);
    for sub in ["bare", "parens", "empty", "qualified", "held", "block"] {
        assert_eq!(of(sub), "Mk", "{sub}");
    }
    assert_eq!(of("not_builtin"), "'mine'");
    assert_eq!(of("rest_three"), of("word_three"));
    assert_eq!(of("over_three"), of("word_three"));
    assert_ne!(of("rest_two"), of("rest_three"));
}

/// `*f = …` gives `f` another sub: one the file always runs takes the name
/// over, one it may not run or runs only in a call leaves a call either. A
/// sub that replaces itself and then calls its own name comes back.
#[test]
fn a_call_joins_every_sub_that_may_hold_its_name() {
    let src = "sub by_word { *by_word = sub { 1 }; return by_word(@_) }
sub by_goto { *by_goto = sub { 1 }; goto &by_goto }
sub calls_word { my $x = by_word(); if ($x) { print 'after' } return $x }
sub calls_goto { my $x = by_goto(); if ($x) { print 'after' } return $x }
sub dog { return 'Rex' }
sub cat { return [] }
sub pet { return 'Rex' }
*pet = \\&cat;
if ($ENV{A}) { *either = \\&dog } else { *either = \\&cat }
if ($ENV{A}) { *first_open = sub { 1 } } else { *first_open = \\&dog }
if ($ENV{A}) { *last_open = \\&dog } else { *last_open = sub { 1 } }
sub alone { return alone(@_) }
sub calls_alone { my $x = alone(); return $x }
";
    let fa = build_fa(src);
    let of = |sub: &str| fa.sub_return_type_at_arity(sub, None).as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape);
    let held = |sub: &str| {
        let line = src.lines().position(|l| l.starts_with(&format!("sub {sub} "))).unwrap();
        let column = src.lines().nth(line).unwrap().rfind("$x").unwrap();
        fa.inferred_type_via_bag("$x", Point::new(line, column))
    };
    // A sub that only calls itself gives nothing; one that also installs
    // another in its place gives what that gives.
    assert!(matches!(held("calls_alone"), None | Some(InferredType::Never)));
    for sub in ["calls_word", "calls_goto"] {
        assert!(!matches!(held(sub), None | Some(InferredType::Never)), "{sub}");
    }
    assert_eq!(of("pet"), "Sequence<>");
    assert_eq!(of("either"), "Sequence<>|'Rex'");
    assert_eq!(of("first_open"), "Numeric|'Rex'");
    assert_eq!(of("last_open"), "Numeric|'Rex'");
}

/// A paren round the stored value moves no store: the construct whose last
/// statement it is joins it as it joins the bare spelling.
#[test]
fn a_grouped_value_is_stored_inside_the_construct_it_ends() {
    let returns = |stored: &str| {
        [
            "for (1, 2) { push @f, STORED } return @f",
            "for (1, 2) { push @f, STORED; } return @f",
            "while ($_[0]) { unshift @f, STORED } return @f",
            "if ($_[0]) { push @f, STORED } return @f",
            "$_[0] and push @f, STORED; return @f",
            "for (1, 2) { $f[0] = STORED } return @f",
            "for (1, 2) { $h{k} = STORED } return \\%h",
            "for (1, 2) { $s = STORED } return $s",
            "if ($_[0]) { splice @f, 0, 0, STORED } return @f",
        ]
        .map(|body| {
            let fa = build_fa(&format!("sub f {{ my (@f, %h, $s); {} }}\n", body.replace("STORED", stored)));
            let t = fa.sub_return_type_at_arity("f", None);
            format!("{body}: {}", t.as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape))
        })
    };
    let bare = returns("3");
    assert!(bare.iter().all(|t| t.contains("Numeric")), "{bare:#?}");
    assert_eq!(returns("(3)"), bare);
    assert_eq!(returns("((3))"), bare);
    let choice = returns("$_[1] ? 3 : 4");
    assert_eq!(returns("($_[1] ? 3 : 4)"), choice);
}

/// A level a store goes through is made by it, however the store below it is
/// spelled; reading one is a read of a key the shape must have.
#[test]
fn a_level_a_store_goes_through_is_no_missing_key() {
    let missing = |body: &str| {
        let fa = build_fa(&format!("sub f {{ my $s = {{ D => 1 }}; {body} 1 }}\n"));
        fa.closed_shape_key_typos(None).into_iter().map(|t| t.key).collect::<Vec<_>>()
    };
    for stores in [
        "@{$s->{K}}{qw(a b)} = (1, 2);",
        "@{$s->{K}}[0, 1] = (1, 2);",
        "$s->{K}->@{qw(a b)} = (1, 2);",
        "${$s->{K}}[1] = 1;",
        "${$s->{K}}{a}{b} = 1;",
        "@{${$s->{K}}{a}}{qw(b)} = 1;",
        "$s->{K}[1]{b} = 1;",
        "push @{$s->{K}}, 1;",
    ] {
        assert!(missing(stores).is_empty(), "{stores} {:?}", missing(stores));
    }
    for reads in ["print @{$s->{K}}{qw(a b)};", "print ${$s->{K}}[1];", "my $x = $s->{K};"] {
        assert_eq!(missing(reads), ["K"], "{reads}");
    }
}
