use crate::model::file_analysis::ReceiverPolicy;
use super::*;

// ---- Ref tests ----

#[test]
fn test_variable_ref() {
    let fa = build_fa("my $x = 1;\nprint $x;");
    let var_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "$x" && matches!(r.kind, RefKind::Variable))
        .collect();
    // One declaration ref + one read ref
    assert!(var_refs.len() >= 2, "got {} refs for $x", var_refs.len());
    assert!(var_refs.iter().any(|r| r.access == AccessKind::Declaration));
    assert!(var_refs.iter().any(|r| r.access == AccessKind::Read));
}

#[test]
fn test_function_call_ref() {
    let fa = build_fa("sub foo { }\nfoo();");
    let call_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "foo" && matches!(r.kind, RefKind::FunctionCall { .. }))
        .collect();
    assert_eq!(call_refs.len(), 1);
}

/// Rule #7: a call that appears as an *operand* of a larger expression
/// (string concatenation, ternary) must still emit its FunctionCall ref.
/// AWStats shape `print "<td>".Format_Number($x)."</td>"` parses the call
/// as a `function_call_expression` nested inside a `binary_expression`
/// (the concat) which is itself the `print` verb's argument. The generic
/// `_ => visit_children` traversal in `visit_node` reaches it; this test
/// pins that so a future grammar/traversal change can't silently regress
/// references to statement-level calls only.
#[test]
fn call_ref_in_concatenation_operand() {
    let fa = build_fa("sub Format_Number { }\nprint \"<td>\".Format_Number($x).\"</td>\";\n");
    let call_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "Format_Number" && matches!(r.kind, RefKind::FunctionCall { .. }))
        .collect();
    assert_eq!(
        call_refs.len(),
        1,
        "a call inside `.`-concatenation must emit exactly one FunctionCall ref"
    );
    // The ref must pin the *call name*, not the surrounding concat/print.
    assert!(call_refs[0].span.start.row == 1);
}

/// Rule #7: calls in both arms of a ternary are operands too.
#[test]
fn call_ref_in_ternary_operands() {
    let fa = build_fa("sub foo { }\nsub bar { }\nmy $y = $cond ? foo() : bar();\n");
    let foo_refs = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "foo" && matches!(r.kind, RefKind::FunctionCall { .. }))
        .count();
    let bar_refs = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "bar" && matches!(r.kind, RefKind::FunctionCall { .. }))
        .count();
    assert_eq!(foo_refs, 1, "ternary consequent call must emit a ref");
    assert_eq!(bar_refs, 1, "ternary alternative call must emit a ref");
}

/// Method calls nested in expression operands must also emit a MethodCall ref.
#[test]
fn method_call_ref_in_concatenation_operand() {
    let fa = build_fa("my $s = \"x\" . $obj->fmt($n) . \"y\";\n");
    let m_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "fmt" && matches!(r.kind, RefKind::MethodCall { .. }))
        .collect();
    assert_eq!(m_refs.len(), 1, "method call inside concat must emit one MethodCall ref");
}

/// AWStats-shaped fixture: a def plus N call sites, every call embedded in a
/// concatenation operand. Mirrors the real-world undercount (def→6 of 172).
/// Asserts the call-ref count equals the textual occurrence count and that a
/// bareword that is NOT a call (`Format_Number` as a hash key) is not counted.
#[test]
fn call_refs_count_across_expression_positions() {
    let src = "\
sub Format_Number { my $n = shift; return $n; }
print \"<td>\".Format_Number($a).\"</td>\";
print \"<td>\".Format_Number($b).\"</td><td>x</td>\";
my $r = \"a\" . Format_Number($c) . \"b\" . Format_Number($d);
my $t = $cond ? Format_Number($e) : 0;
my %h = (Format_Number => 1);
";
    let fa = build_fa(src);
    let call_refs = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "Format_Number" && matches!(r.kind, RefKind::FunctionCall { .. }))
        .count();
    // 5 genuine call sites (two single-call prints, two in one concat, one ternary).
    assert_eq!(
        call_refs, 5,
        "every call-position occurrence must emit a FunctionCall ref; the hash-key bareword must not"
    );
}

/// Regression guard: a plain statement-level call still emits exactly one
/// ref (no double-emission from the operand-traversal path).
#[test]
fn statement_level_call_emits_single_ref() {
    let fa = build_fa("sub debug { }\ndebug(\"hello\");\n");
    let call_refs = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "debug" && matches!(r.kind, RefKind::FunctionCall { .. }))
        .count();
    assert_eq!(call_refs, 1, "statement-level call must emit exactly one ref");
}

#[test]
fn test_method_call_ref() {
    let fa = build_fa("$obj->method();");
    let method_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "method" && matches!(r.kind, RefKind::MethodCall { .. }))
        .collect();
    assert_eq!(method_refs.len(), 1);
    if let RefKind::MethodCall { ref invocant, .. } = method_refs[0].kind {
        assert_eq!(invocant.as_name().unwrap(), "$obj");
    }
}

#[test]
fn test_hash_key_ref() {
    let fa = build_fa("my %h;\n$h{foo};");
    let key_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "foo" && matches!(r.kind, RefKind::HashKeyAccess { .. }))
        .collect();
    assert_eq!(key_refs.len(), 1);
}

// ---- Query tests ----

#[test]
fn test_scope_at() {
    let fa = build_fa("sub foo {\n    my $x = 1;\n}");
    // Point inside the sub body
    let scope = fa.scope_at(Point::new(1, 8)).unwrap();
    let s = fa.scope(scope);
    assert!(matches!(&s.kind, ScopeKind::Sub { name } if name == "foo"));
}

#[test]
fn test_resolve_variable() {
    let fa = build_fa("my $x = 1;\nsub foo {\n    my $x = 2;\n    print $x;\n}");
    // Inside the sub, $x should resolve to the inner declaration
    let sym = fa.resolve_variable("$x", Point::new(3, 10)).unwrap();
    // Inner $x is at line 2
    assert_eq!(sym.selection_span.start.row, 2);
}

#[test]
fn test_resolve_variable_outer() {
    let fa = build_fa("my $x = 1;\nsub foo {\n    print $x;\n}");
    // Inside the sub with no inner $x, should resolve to outer
    let sym = fa.resolve_variable("$x", Point::new(2, 10)).unwrap();
    assert_eq!(sym.selection_span.start.row, 0);
}

#[test]
fn test_type_inference_constructor() {
    let fa = build_fa("use v5.38;\nclass Point { }\nmy $p = Point->new();");
    let ty = fa.inferred_type_via_bag("$p", Point::new(2, 20));
    assert!(ty.is_some(), "should infer type for $p");
    if let Some(InferredType::ClassName(cn)) = ty {
        assert_eq!(cn.class, "Point");
    } else {
        panic!("expected ClassName, got {:?}", ty);
    }
}

#[test]
fn test_type_inference_first_param() {
    // The walk pushes a `FirstParam { package: "Calculator" }`
    // type-constraint, but the bag-aware query normalises it to
    // `ClassName("Calculator")` via the FrameworkAwareTypeFold
    // (FirstParam is an internal observation; consumers see the
    // class identity). That's the canonical answer the LSP
    // serves at any cursor position on `$self`.
    let fa = build_fa("package Calculator;\nsub new {\n    my ($self) = @_;\n}");
    let ty = fa.inferred_type_via_bag("$self", Point::new(2, 10));
    assert_eq!(ty, Some(InferredType::ClassName("Calculator".into())));
}

#[test]
fn test_bless_promotes_var_to_class() {
    // `my $self = {}; bless $self, $class;` — after the bless, $self is an
    // instance of the enclosing class, not a bare HashRef.
    let src = "package Point;\nsub new {\n  my $class = shift;\n  my $self = {};\n  bless $self, $class;\n  return $self;\n}\n";
    let fa = build_fa(src);
    // Query $self at the `return $self` line (after the bless).
    let ty = fa.inferred_type_via_bag("$self", Point::new(5, 9));
    assert_eq!(
        ty,
        Some(InferredType::ClassName("Point".into())),
        "post-bless $self should be ClassName(Point), got {:?}",
        ty
    );
}

#[test]
fn test_bless_fat_arrow_and_package() {
    // `bless $self => __PACKAGE__` form.
    let src = "package Widget;\nsub build {\n  my $self = {};\n  bless $self => __PACKAGE__;\n  return $self;\n}\n";
    let fa = build_fa(src);
    let ty = fa.inferred_type_via_bag("$self", Point::new(4, 9));
    assert_eq!(ty, Some(InferredType::ClassName(ObjectOf::exactly("Widget"))));
}

#[test]
fn test_bless_literal_class() {
    // `bless $self, "Other"` — explicit literal class wins.
    let src = "package Factory;\nsub mk {\n  my $self = {};\n  bless $self, \"Other\";\n  return $self;\n}\n";
    let fa = build_fa(src);
    let ty = fa.inferred_type_via_bag("$self", Point::new(4, 9));
    assert_eq!(ty, Some(InferredType::ClassName(ObjectOf::exactly("Other"))));
}

#[test]
fn test_return_bless_anon_hash_class() {
    // `return bless {}, $class` — the sub returns a ClassName instance even
    // though there's no variable to promote.
    let src = "package Maker;\nsub new {\n  my $class = shift;\n  return bless {}, $class;\n}\n";
    let fa = build_fa(src);
    let ty = fa.sub_return_type_at_arity("new", Some(0));
    assert_eq!(
        ty,
        Some(InferredType::ClassName("Maker".into())),
        "return bless should type the sub return, got {:?}",
        ty
    );
}

#[test]
fn test_self_hosting_fluent_computed_receiver_not_paren() {
    // DBIC self-hosting edge: a fluent verb analyzed inside its OWN package
    // does `(ref $self)->new(...)`. That computed receiver is not a literal
    // class — before the fix it froze as `ClassName("(")`, so `search` /
    // `search_rs` reported `raw_return_type: "("`.
    let src = "\
package My::ResultSet;
sub search_rs {
  my $self = shift;
  my $rs = (ref $self)->new($self->{attrs});
  return $rs;
}
sub search {
  my $self = shift;
  my $rs = $self->search_rs(@_);
  return $rs;
}
";
    let fa = build_fa(src);
    for sub in ["search", "search_rs"] {
        for arity in [None, Some(0u32), Some(1), Some(2)] {
            let ty = fa.sub_return_type_at_arity(sub, arity);
            // A `(` is never a type — a plain class name or None is fine.
            if let Some(InferredType::ClassName(ref c)) = ty {
                assert!(
                    crate::model::conventions::is_bareword_class_name(&c.class, &crate::model::conventions::PERL_SPELLINGS),
                    "{sub} at arity {arity:?} returned garbage ClassName({c:?})"
                );
            }
        }
    }
}

#[test]
fn test_statement_bless_receiver_types_sub_return() {
    // The Bugzilla::Object idiom: bless in STATEMENT position with a
    // receiver-derived class, returned as a separate statement. The sub's
    // return must type receiver-polymorphically — enclosing class as the
    // no-receiver fallback.
    let src = "package Base;\nsub new {\n  my $invocant = shift;\n  my $class = ref($invocant) || $invocant;\n  my $object = $class->_init(@_);\n  bless($object, $class) if $object;\n  return $object;\n}\nsub _init { return {} }\n";
    let fa = build_fa(src);
    let ty = fa.sub_return_type_at_arity("new", Some(0));
    assert_eq!(
        ty,
        Some(InferredType::ClassName("Base".into())),
        "statement bless with receiver class should type the ctor return, got {:?}",
        ty
    );
}

#[test]
fn test_inherited_statement_bless_ctor_types_to_subclass() {
    // `$class->new` through an inherited statement-bless ctor: the call
    // site's receiver substitutes, so `$self` types as the SUBCLASS.
    let src = "package Base;\nsub new {\n  my $class = shift;\n  my $object = {};\n  bless($object, $class);\n  return $object;\n}\n\npackage Kid;\nuse base qw(Base);\nsub check {\n  my ($class) = @_;\n  my $self = $class->new;\n  return $self;\n}\n";
    let fa = build_fa(src);
    let ty = fa.inferred_type_via_bag("$self", Point::new(13, 9));
    assert_eq!(
        ty,
        Some(InferredType::ClassName("Kid".into())),
        "inherited statement-bless ctor should type to the calling subclass, got {:?}",
        ty
    );
}

#[test]
fn test_inherited_assignment_bless_ctor_types_to_subclass() {
    // Same polymorphism through the assignment form
    // (`my $self = bless {}, $class; return $self`).
    let src = "package Base;\nsub new {\n  my $class = shift;\n  my $self = bless {}, $class;\n  return $self;\n}\n\npackage Kid;\nuse base qw(Base);\nsub check {\n  my ($class) = @_;\n  my $self = $class->new;\n  return $self;\n}\n";
    let fa = build_fa(src);
    let ty = fa.inferred_type_via_bag("$self", Point::new(12, 9));
    assert_eq!(
        ty,
        Some(InferredType::ClassName("Kid".into())),
        "inherited assignment-bless ctor should type to the calling subclass, got {:?}",
        ty
    );
}

#[test]
fn test_statement_bless_receiver_pre_bless_query_keeps_rep() {
    // Temporal honesty: before the bless statement the variable is still
    // the hashref `_init` returned; only queries PAST the bless see the
    // class.
    let src = "package Base;\nsub new {\n  my $class = shift;\n  my $object = {};\n  bless($object, $class);\n  return $object;\n}\n";
    let fa = build_fa(src);
    // Point on the `bless` line's variable read is fine — the witness is
    // at the bless span itself; probe the line BEFORE it.
    let pre = fa.inferred_type_via_bag("$object", Point::new(3, 18));
    assert_eq!(
        pre,
        Some(empty_hash_shape()),
        "pre-bless query must keep the rep type, got {:?}",
        pre
    );
}

#[test]
fn test_bless_into_ref_invocant_types_clone_return() {
    // `bless { ... }, ref $_[0]` (the clone idiom) blesses into the invocant's
    // class, so the implicit-return value types as the enclosing class.
    let src = "package DateTime;\nsub clone { bless { %{ $_[0] } }, ref $_[0] }\n";
    let fa = build_fa(src);
    let ty = fa.sub_return_type_at_arity("clone", Some(1));
    assert_eq!(
        ty,
        Some(InferredType::ClassName("DateTime".into())),
        "bless ..., ref $_[0] should type the clone return, got {:?}",
        ty
    );
}

#[test]
fn bodiless_declaration_is_a_symbol_marked_bodiless() {
    // `sub foo;` states that `P::foo` exists: a symbol, marked as having no
    // body, beside the bodied `sub foo { ... }` it may precede. Which of the
    // two a query lands on is resolution's call, not the build's.
    let fa = build_fa(
        "package P;\nsub foo;\nsub foo { my ($self, $x) = @_; $x }\nsub first(&@);\nsub pick :prototype($$);\nmethod m;\n",
    );
    let subs = |name: &str| -> Vec<(usize, bool)> {
        let mut rows: Vec<_> = fa
            .symbols()
            .iter()
            .filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method) && s.name == name)
            .map(|s| (s.span.start.row, s.flags.contains(SymbolFlags::BODILESS)))
            .collect();
        rows.sort_unstable();
        rows
    };
    assert_eq!(subs("foo"), vec![(1, true), (2, false)]);
    assert_eq!(subs("first"), vec![(3, true)]);
    assert_eq!(subs("m"), vec![(5, true)]);
    let first = fa.symbols().iter().find(|s| s.name == "first").unwrap();
    assert_eq!(first.package.as_deref(), Some("P"));
    assert_eq!(first.prototype(), Some("&@"));
    let pick = fa.symbols().iter().find(|s| s.name == "pick").unwrap();
    assert_eq!(pick.prototype(), Some("$$"), "the attribute spelling is the same fact");
    let m = fa.symbols().iter().find(|s| s.name == "m").unwrap();
    assert_eq!(m.kind, SymKind::Method);
}

#[test]
fn bodied_sub_keeps_its_prototype() {
    let fa = build_fa(
        "sub mymax(\\@) { my $r = shift; $r }\nsub plain { 1 }\nsub none :prototype() { 1 }\nsub bare :prototype { 1 }\n",
    );
    let proto = |name: &str| fa.symbols().iter().find(|s| s.name == name).and_then(|s| s.prototype().map(str::to_string));
    assert_eq!(proto("mymax").as_deref(), Some("\\@"));
    assert_eq!(proto("plain"), None);
    assert_eq!(proto("none").as_deref(), Some(""), "`:prototype()` is the empty prototype");
    assert_eq!(proto("bare"), None, "a bare `:prototype` states none");
}

#[test]
fn test_receiver_polymorphic_ctor_types_to_subclass() {
    // An inherited `bless {}, ref $class || $class` constructor returns whatever
    // class it was CALLED ON — Child->new is a Child, not a Base. The bless arm
    // emits ReturnExpr::ReceiverOr; the call's receiver substitutes.
    let fa = build_fa(
        "package Base;\nsub new { my $class = shift; bless {}, ref $class || $class }\npackage Child;\nuse parent -norequire, 'Base';\n",
    );
    assert_eq!(
        fa.find_method_return_type("Child", "new", None, Some(0)),
        Some(InferredType::ClassName("Child".into())),
        "Child->new (inherited ctor) must type as Child, not Base"
    );
    assert_eq!(
        fa.find_method_return_type("Base", "new", None, Some(0)),
        Some(InferredType::ClassName("Base".into())),
        "Base->new still types as Base"
    );
}

#[test]
fn a_parenthesized_bless_class_reads_like_a_bare_one() {
    // `bless $c, (ref $self || $self)` is DBIx::Class::Schema::clone's
    // spelling; parens around the class change nothing in Perl.
    let fa = build_fa(
        "package Base;\nsub new { my $class = shift; bless {}, (ref $class || $class) }\nsub clone { my $self = shift; my $c = {}; bless $c, (ref $self || $self); return $c }\nsub fixed { my $h = {}; bless $h, ('Base'); return $h }\npackage Child;\nuse parent -norequire, 'Base';\n",
    );
    for (class, method, want) in [
        ("Child", "new", ObjectOf::or_below("Child")),
        ("Child", "clone", ObjectOf::or_below("Child")),
        ("Base", "clone", ObjectOf::or_below("Base")),
        ("Base", "fixed", ObjectOf::exactly("Base")),
    ] {
        assert_eq!(
            fa.find_method_return_type(class, method, None, Some(0)),
            Some(InferredType::ClassName(want)),
            "{class}->{method}",
        );
    }
}

/// Past `bless $o, $c` the object is of the class `$c` names, known or not:
/// the class it had before answers none of its calls.
#[test]
fn a_bless_into_an_unknown_class_ends_the_old_one() {
    let fa = build_fa(
        "package A;
sub new { bless {}, shift }
sub k { 'a' }
sub unknown { my ($s, $c) = @_; my $o = A->new; bless $o => $c; return $o->k }
sub element { my ($s, $c) = @_; my $h = { i => A->new }; bless $h->{i}, $c; return $h->{i}->k }
sub named { my ($s, $c) = @_; my $h = { i => A->new }; bless $h->{i}, 'B'; return $h->{i}->k }
package B;
sub k { 5 }
",
    );
    for (method, want) in [("unknown", None), ("element", None), ("named", Some(InferredType::Numeric))] {
        let got = fa.find_method_return_type("A", method, None, Some(1)).filter(InferredType::is_known);
        assert_eq!(got, want, "A->{method}");
    }
}

/// A `bless` that may not run leaves the object it had or the new one, as a
/// conditional assignment does, and one of a loop's variable reaches the
/// list's elements.
#[test]
fn a_bless_joins_with_the_object_it_may_replace() {
    let fa = build_fa(
        "package A;
sub new { bless {}, shift }
sub k { 'a' }
sub known { my ($s, $c) = @_; my $o = A->new; bless $o, 'B' if $c; return $o->k }
sub unknown { my ($s, $c) = @_; my $o = A->new; $c and bless $o, $c; return $o->k }
sub looped { my @l = (A->new, A->new); for my $x (@l) { bless $x, 'B' } return $l[0]->k }
package B;
sub k { 5 }
",
    );
    for (method, want) in [("known", "Numeric|'a'"), ("unknown", "'a'|…"), ("looped", "Numeric|'a'")] {
        let got = fa.find_method_return_type("A", method, None, Some(1)).as_ref().map(crate::model::file_analysis::format_inferred_type);
        assert_eq!(got.as_deref(), Some(want), "A->{method}");
    }
}

#[test]
fn test_non_bless_hashref_stays_hashref() {
    // Regression: a hashref that's never blessed keeps its HashRef type.
    let src = "sub mk {\n  my $h = {};\n  return $h;\n}\n";
    let fa = build_fa(src);
    let ty = fa.inferred_type_via_bag("$h", Point::new(2, 9));
    // `return $h` moves the hash to the caller: it stays as written.
    assert_eq!(ty, Some(InferredType::HashWithKeys { keys: SharedKeys::new(Vec::new()), rest: None, form: crate::model::file_analysis::ListForm::Ref }), "unblessed hashref stays a hash");
}

/// Only a lexical the returning callable declared is moved by a return.
/// A captured name stays held outside the frame, so returning it is a copy:
/// it escapes, and a later read of it sees any key may have been written.
#[test]
fn a_returned_captured_hash_escapes() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("my %c = (a => 1);\nsub get { return \\%c }\nmy $v = $c{a};\nsub own { my %h = (a => 1); return \\%h }\n");
    let v = fa.inferred_type_via_bag("$v", Point::new(3, 0)).expect("typed");
    assert_eq!(format_type_shape(&v), "Numeric|…");
    let own = fa.sub_return_type_at_arity("own", None).expect("typed");
    assert_eq!(format_type_shape(&own), "{ a: Numeric }");
}

/// A value handed to a method as its invocant escapes there like any
/// argument: the method may write it, or hand it back to be written
/// (`my $o2 = $obj->set(1); $o2->{k} = 2` writes `$obj`).
#[test]
fn an_invocant_escapes_at_the_call() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("sub t { my $obj = { a => 1 }; my $o2 = $obj->set(1); return $obj }\n");
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    assert_eq!(format_type_shape(&t), "{ a?: Numeric|…, … }");
}

/// An escape reaches everything the value holds: a key read through the
/// escaped hash reads open however deep it goes.
#[test]
fn an_escape_reaches_what_the_value_holds() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("sub g { my %h = (inner => { k => 1 }); f(\\%h); my $k = $h{inner}{k}; return $k }\n");
    let k = fa.sub_return_type_at_arity("g", None).expect("typed");
    assert_eq!(format_type_shape(&k), "Numeric|…");
}

/// Opening what `%args` holds types the value `find` was called on, and that
/// asks for `%host`, which `$args{host}` leads back to: the value typed is one
/// still being solved. The answer is the hash with the key the test proved.
#[test]
fn an_escape_past_a_value_still_being_solved_is_answered() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa(
        r"my (%host, %guest);
sub scan {
    foreach my $h (keys %host) {
        foreach my $n (keys %{ $host{$h}->{nodes} }) { $guest{$n}->{conn} = $host{$h}->{conn}; }
    }
}
sub show {
    my %args = @_;
    if (not defined $args{view}) { $args{view} = $guest{ $args{node} }->{conn}->find(name => $args{node}); }
    if (not $args{view}->{config}) { return; }
    my $view = $args{view};
    foreach (@{ $view->layout->file }) {
        if ($_->type eq 'config') { $_->name =~ /(x)/; my $c = $host{ $args{host} }->{map}->{$1}; last; }
    }
}
",
    );
    let args = fa.inferred_type_via_bag("%args", Point::new(12, 80)).expect("typed");
    assert_eq!(format_type_shape(&args), "{ node?: unknown, view: HashRef, … }");
}

/// A list in a hash's slot opens where it is handed on, whether the hash
/// names the slot or a computed key may have written it: the sub may push.
#[test]
fn a_list_handed_on_from_a_slot_is_a_list_of_any_length() {
    use crate::model::file_analysis::format_type_shape;
    for (made, given, held) in [
        ("my %h = (d => ['T']);", "f($h{d})", "'T'"),
        ("my %h; $h{d} = ['T'];", "f($h{d})", "'T'"),
        ("my %h; $h{d} = ['T'];", "f(%h)", "'T'"),
        ("my %h = (d => ['T']); $h{$_[0]} = ['x'];", "f($h{d})", "'T'|'x'"),
    ] {
        let fa = build_fa(&format!("sub g {{ {made} {given}; return $h{{d}} }}\n"));
        let d = fa.sub_return_type_at_arity("g", None).expect("typed");
        assert_eq!(format_type_shape(&d), format!("Sequence<{held}|…, unknown…>|…"), "{made} {given}");
    }
}

/// An escape in one branch holds through that branch and leaves with it at
/// the join: a sibling branch never reads it, so the shape that branch's
/// guard narrowed to (`[]` past `ref eq 'ARRAY'`) is no stand-in for the
/// value there or past the join.
#[test]
fn an_escape_in_a_branch_stays_out_of_its_sibling() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("sub t { my ($c) = @_; my $v = $c ? [] : {}; if (ref $v eq 'ARRAY') { for (@$v) { $_ = 1 } } elsif (ref $v eq 'HASH') { my $k = $v; return $k } return $v }\n");
    let k = fa.inferred_type_via_bag("$k", Point::new(0, 138)).expect("the hash arm reads");
    assert!(k.is_hash_shaped(), "{}", format_type_shape(&k));
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    let t = format_type_shape(&t);
    // An array the loop writes reads `Sequence<…>` or, opened, `ArrayRef`;
    // the hash, opened, `HashRef`.
    assert!((t.contains("Sequence") || t.contains("ArrayRef")) && (t.contains('{') || t.contains("HashRef")), "both arms come back: {t}");
}

/// A write in an inner branch's test runs before both its arms, so neither
/// arm starts over from the value before the test; a start there would also
/// stand on past the outer arm holding it, into the outer `elsif`.
#[test]
fn a_write_in_an_inner_test_stays_in_its_outer_arm() {
    use crate::model::file_analysis::format_type_shape;
    let src = "sub t { my ($r, $c) = @_; if (ref $r eq 'HASH') { if ($r->{age} = $c) { 1 } else { 2 } } elsif (ref $r eq 'ARRAY') { my $k = $r; return $k } }\n";
    let fa = build_fa(src);
    let at = src.find("my $k").unwrap() + 20;
    let k = fa.inferred_type_via_bag("$k", Point::new(0, at)).expect("the array arm reads");
    assert!(!format_type_shape(&k).contains("HashRef") && !format_type_shape(&k).contains('{'), "{}", format_type_shape(&k));
}

/// An escape in an `elsif` arm comes out where the whole chain ends, which is
/// where the chain's own join stands: that arm must not read the join it feeds.
#[test]
fn an_escape_in_an_elsif_arm_comes_out_of_the_chain() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("sub t { my ($s, %p) = @_; if ($s->{a}) { return 1 } elsif ($p{b}) { my $q = $s } return $s }\n");
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    assert!(format_type_shape(&t).contains("HashRef"), "{}", format_type_shape(&t));
}

/// An `elsif` test reads the value entering the chain: a branch closing the
/// arm before it (a modifier whose test uses the variable) holds its joins
/// inside that arm.
#[test]
fn an_elsif_test_never_reads_the_arm_before_it() {
    let src = "sub t { my ($i) = @_; my ($f, $b); if (ref($i)) { $f = $i->[0]; $b = 0 if ($i->[2]); } elsif (defined($i)) { $f = $i } return $f }\n";
    let fa = build_fa(src);
    let at = src.find("defined($i)").unwrap() + 8;
    let i = fa.inferred_type_via_bag("$i", Point::new(0, at));
    assert!(!i.as_ref().is_some_and(|t| crate::model::file_analysis::format_type_shape(t).contains("ArrayRef")), "{i:?}");
}

/// A builtin's other arguments run before its edit: `push @{$m->{a}},
/// $m->{c}` reads `$m` as it was, not through the push it feeds.
#[test]
fn a_push_reads_its_arguments_before_it_edits() {
    let src = "sub t { my $m = { a => [], b => [] }; push @{$m->{a}}, $m->{c}; return $m->{b} }\n";
    let fa = build_fa(src);
    let at = src.find("return").unwrap();
    assert!(fa.inferred_type_via_bag("$m", Point::new(0, at)).is_some());
}

/// A C-style `for` with no test still runs its body with the value it was
/// entered with.
#[test]
fn a_for_with_no_test_enters_its_body() {
    let src = "sub t { my ($o) = @_; $o = {}; for (my $c = 1;; $c++) { my $t = $o; last if $c } return $o }\n";
    let fa = build_fa(src);
    let at = src.find("my $t = $o").unwrap() + 10;
    let o = fa.inferred_type_via_bag("$o", Point::new(0, at)).expect("the body reads the entering value");
    assert!(crate::model::file_analysis::format_type_shape(&o).contains('{'), "{}", crate::model::file_analysis::format_type_shape(&o));
}

/// A value read out of a container is the same value under a second name, so
/// a write through that name reaches the container: the copy-out records an
/// escape on what it copies, at the start of the read.
#[test]
fn a_write_through_a_copied_element_reaches_the_container() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("sub t { my $h = { inner => { a => 1 } }; my $x = $h->{inner}; $x->{k} = 'x'; return $h->{inner} }\n");
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    assert_ne!(format_type_shape(&t), "{ a: Numeric }");
    assert!(format_type_shape(&t).contains('…'), "{}", format_type_shape(&t));
}

/// foreach aliases its variable to each element: a write through `$_` reaches
/// the rows.
#[test]
fn a_foreach_write_reaches_the_rows() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("sub t { my @rows = ({ a => 1 }); for (@rows) { $_->{seen} = 1 } return $rows[0] }\n");
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    assert!(format_type_shape(&t).contains('…'), "{}", format_type_shape(&t));
}

/// The reverse: a write through the container is seen through the copy.
#[test]
fn a_write_through_the_container_reaches_the_copy() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("sub t { my $h = { inner => { k => 1 } }; my $x = $h->{inner}; $h->{inner}{k} = 'y'; return $x->{k} }\n");
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    assert_ne!(format_type_shape(&t), "Numeric");
}

/// A container that only takes values in (push) copies nothing out.
#[test]
fn a_push_copies_nothing_out() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("sub t { my %h = (a => 1); my @l; push @l, 2; $h{b} = 2; return \\%h }\n");
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    assert_eq!(format_type_shape(&t), "{ a: Numeric, b: Numeric }");
}

#[test]
fn a_write_after_a_closure_keeps_what_the_closure_may_write() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("sub t { my ($s) = @_; my %h; $s->each(sub { $h{a} = 'x' }); $h{b} = 1; return \\%h }\n");
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    // The closure may have written any key, so the hash is open, and a
    // write on an open value keeps its keys hoped. What the closure hands
    // back is what `$h{a}` holds, so whoever takes it may write there too:
    // `a` holds anything, which the open rest says already.
    assert_eq!(format_type_shape(&t), "{ b?: Numeric|…, … }");
}

#[test]
fn a_returned_literal_moves_only_what_the_sub_owns() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa("my @outer = (1); sub t { return { l => \\@outer } } sub u { $outer[0]{k} = 1; 1 } sub v { my @own = (1); return { l => \\@own } }\n");
    let t = fa.sub_return_type_at_arity("v", None).expect("typed");
    assert_eq!(format_type_shape(&t), "{ l: Sequence<Numeric> }");
    // `@outer` is not the sub's own: handing it out is a copy, an escape.
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    assert_eq!(format_type_shape(&t), "{ l: Sequence<Numeric|{ k: Numeric, … }|…, unknown…> }");
}

#[test]
fn a_call_opens_a_scalar_only_when_its_callee_may_write_it() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa(concat!(
        "sub pure { my ($v) = @_; length $v }\n",
        "sub bump { $_[0] = 5 }\n",
        "sub trim { $_[0] =~ s/^\\s+//; 1 }\n",
        "sub fwd { bump(@_) }\n",
        "sub tail { &bump; }\n",
        "sub copies { my $x = 'a'; pure($x); return $x }\n",
        "sub writes { my $x = 'a'; bump($x); return $x }\n",
        "sub edits { my $x = 'a'; trim($x); return $x }\n",
        "sub forwards { my $x = 'a'; fwd($x); return $x }\n",
        "sub tails { my $x = 'a'; tail($x); return $x }\n",
        "sub unseen { my $x = 'a'; nowhere($x); return $x }\n",
        "sub reads { read(STDIN, my $buf, 10); return $buf }\n",
        "sub stats { my $x = 'a'; r() if -d $x; r() if -e $x && -f -r $x; return $x }\n",
        "sub stats_part { my $h = { p => 'a' }; r() if -s $h->{p}; return $h->{p} }\n",
        "sub fresh { my $x; return $x }\n",
        "sub explicit { my $x = undef; return $x }\n",
    ));
    let ret = |n: &str| fa.sub_return_type_at_arity(n, None).map(|t| format_type_shape(&t));
    // A sub that copies its arguments first cannot write the caller's.
    assert_eq!(ret("copies").as_deref(), Some("'a'"));
    // `@_` holds the caller's scalars by alias.
    assert_eq!(ret("writes").as_deref(), Some("'a'|…"));
    assert_eq!(ret("edits").as_deref(), Some("'a'|…"));
    assert_eq!(ret("forwards").as_deref(), Some("'a'|…"));
    assert_eq!(ret("tails").as_deref(), Some("'a'|…"));
    // Code this file cannot see may write what it is handed.
    assert_eq!(ret("unseen").as_deref(), Some("'a'|…"));
    // A builtin writes the positions its row names.
    assert_ne!(ret("reads").as_deref(), Some("Undef"));
    // A file test asks about the name it is handed.
    assert_eq!(ret("stats").as_deref(), Some("'a'"));
    assert_eq!(ret("stats_part").as_deref(), Some("'a'"));
    assert_eq!(ret("fresh").as_deref(), Some("Undef"));
    assert_eq!(ret("explicit").as_deref(), Some("Undef"));
}

#[test]
fn a_method_call_opens_a_scalar_only_when_the_method_may_write_it() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa(concat!(
        "package A;\n",
        "sub meth { my ($c, $v) = @_; 1 }\n",
        "sub wr { my $c = shift; $_[0] = 1 }\n",
        "sub copies { my $x = 'a'; A->meth($x); return $x }\n",
        "sub writes { my $x = 'a'; A->wr($x); return $x }\n",
        "sub own { my $self = shift; my $x = 'a'; $self->meth($x); return $x }\n",
    ));
    let ret = |n: &str| fa.sub_return_type_at_arity(n, None).map(|t| format_type_shape(&t));
    assert_eq!(ret("copies").as_deref(), Some("'a'"));
    assert_eq!(ret("writes").as_deref(), Some("'a'|…"));
    // A call dispatched on a receiver's value may write what it is handed
    // until its callee is solved once per site (TODO(dispatched-arg-writes)).
    assert_eq!(ret("own").as_deref(), Some("'a'|…"));
}

// ---- Literal constructor extraction tests (via build_fa) ----

#[test]
fn test_extract_hashref_literal() {
    let fa = build_fa("my $href = {};");
    let ty = fa.inferred_type_via_bag("$href", Point::new(0, 14));
    assert_eq!(ty, Some(empty_hash_shape()), "empty hash ref literal");

    let fa = build_fa("my $href = { a => 1, b => 2 };");
    let ty = fa.inferred_type_via_bag("$href", Point::new(0, 30));
    assert!(
        ty.is_some_and(|t| t.is_hash_shaped()),
        "populated hash ref literal",
    );
}

#[test]
fn test_extract_arrayref_literal() {
    let fa = build_fa("my $aref = [];");
    let ty = fa.inferred_type_via_bag("$aref", Point::new(0, 14));
    assert_eq!(ty, Some(super::empty_list_shape()), "empty array ref literal");

    let fa = build_fa("my $aref = [1, 2, 3];");
    let ty = fa.inferred_type_via_bag("$aref", Point::new(0, 21));
    assert!(
        ty.is_some_and(|t| t.is_array_shaped()),
        "populated array ref literal",
    );
}

#[test]
fn test_extract_coderef_literal() {
    let fa = build_fa("my $cref = sub { 42 };");
    let ty = fa.inferred_type_via_bag("$cref", Point::new(0, 22));
    // Sub-literal CodeRef carries `return_edge: Some(_)` — the
    // body's last-expression span. Survives the `my $cref = ...`
    // binding so downstream callable-shape consumers can edge-chase
    // into the body's type. Opaque coderef tests below use `None`.
    assert!(
        matches!(ty, Some(InferredType::CodeRef { return_edge: Some(_) })),
        "anonymous sub: got {:?}",
        ty
    );
}

/// A scalar dereferenced as an aggregate holds a ref to one, in every
/// spelling: block or sigil, whole, element, slice or `$#`.
#[test]
fn deref_spellings_type_the_operand() {
    let fa = build_fa(
        "sub f {\nmy ($a1, $a2, $a3, $a4, $h1, $h2, $h3, $h4) = @_;\nprint $$a1[0], ${$a2}[0], @$a3[1], $#{$a4};\nprint $$h1{k}, ${$h2}{k}, @{$h3}{qw(a)}, %$h4{a};\nreturn;\n}\n",
    );
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(4, 0));
    for v in ["$a1", "$a2", "$a3", "$a4"] {
        assert_eq!(at(v), Some(InferredType::ArrayRef), "{v}");
    }
    for v in ["$h1", "$h2", "$h3", "$h4"] {
        assert_eq!(at(v), Some(InferredType::HashRef), "{v}");
    }
}

/// The same through an arrow: whole, element, slice, `$#*` and call.
#[test]
fn arrow_deref_spellings_type_the_operand() {
    let fa = build_fa(
        "sub f {\nmy ($a1, $a2, $a3, $a4, $h1, $h2, $h3, $h4, $c1) = @_;\nprint $a1->[0], $a2->@[0, 1], $a3->%[1], $a4->$#*;\nprint $h1->{k}, $h2->@{qw(a b)}, $h3->%{a}, $h4->%*, $c1->&*;\nreturn;\n}\n",
    );
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(4, 0));
    for v in ["$a1", "$a2", "$a3", "$a4"] {
        assert_eq!(at(v), Some(InferredType::ArrayRef), "{v}");
    }
    for v in ["$h1", "$h2", "$h3", "$h4"] {
        assert_eq!(at(v), Some(InferredType::HashRef), "{v}");
    }
    assert!(matches!(at("$c1"), Some(InferredType::CodeRef { .. })), "{:?}", at("$c1"));
}

/// A deref in a conditionally-run arm (postfix modifier, ternary branch,
/// short-circuit RHS) types its operand inside the arm only; one that always
/// runs — an arithmetic operand included — types it from there on.
#[test]
fn conditional_deref_types_its_arm_only() {
    let fa = build_fa(
        "sub f {\nmy ($a, $b, $c, $d, $e) = @_;\nmy @x = (@$a, $a) if $e;\nmy $y = $e ? $$b[0] : 0;\n$e && %$c;\nmy $n = @$d + 1;\nreturn;\n}\n",
    );
    let at = |v: &str, row: usize, col: usize| fa.inferred_type_via_bag(v, Point::new(row, col));
    // A modified statement runs after its condition (`@ctl.order.late`), so
    // past the construct the use stands from the statement's end, where its
    // arm ends too; inside the statement a later read still runs after the
    // use (`(@$a, $a)` reads left before right).
    assert_eq!(at("$a", 2, 14), Some(InferredType::ArrayRef), "later in the modified statement");
    for v in ["$a", "$c"] {
        assert_eq!(at(v, 6, 0), Some(InferredType::Unknown), "{v} past its arm");
    }
    // An element read vivifies its operand, a write that holds past the arm
    // on the path that ran it: `$b` may be the array it made.
    assert_eq!(at("$b", 6, 0), Some(InferredType::Open(Box::new(InferredType::ArrayRef), Beside::Anything)), "$b past its arm");
    assert_eq!(at("$d", 6, 0), Some(InferredType::ArrayRef));
}

/// Every use observes its operand on the same rule as a deref: a numeric,
/// string or builtin-argument use in an arm says nothing past the arm; a
/// use of a place observes the place; a use never overrides a value.
#[test]
fn every_use_observes_on_one_rule() {
    let fa = build_fa(
        "sub f {\nmy ($n, $s, $e, $self) = @_;\nmy $y = $e ? $n + 1 : 0;\nprint 1 if $e && $s eq 'x';\nmy @l = @{$self->{items}};\nmy $v = Foo->new; $v . '';\nreturn;\n}\n",
    );
    let at = |v: &str, row: usize, col: usize| fa.inferred_type_via_bag(v, Point::new(row, col));
    assert_eq!(at("$n", 2, 18), Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything)), "inside the arm");
    assert_eq!(at("$n", 6, 0), Some(InferredType::Unknown), "past the arm");
    assert_eq!(at("$s", 6, 0), Some(InferredType::Unknown), "past the short-circuit");
    use crate::model::file_analysis::{Binding, PathStep, Place, Slot, Slots};
    let self_sym = fa.symbols().iter().find(|s| s.name == "$self").expect("$self");
    let items = Place {
        root: Binding::Lexical(self_sym.id),
        path: vec![PathStep::Deref, PathStep::Hash(Slots::One(Slot::Const("items".into())))],
    };
    assert_eq!(fa.place_type_at(&items, crate::model::witnesses::ReadPoint::position(Point::new(6, 0)), None), Some(InferredType::ArrayRef));
    assert_eq!(at("$v", 6, 0).as_ref().and_then(|t| t.class_name()), Some("Foo"));
}

/// A write in a postfix modifier's condition runs whenever the statement
/// does; only the modified statement is the arm that may be skipped.
#[test]
fn a_rebind_in_a_postfix_condition_is_unconditional() {
    let fa = build_fa(
        "sub f {\nmy ($x, $y) = (1, 2);\nprint 1 if ($x = 'a');\n$y = 'b' if $x;\nreturn;\n}\n",
    );
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(4, 0));
    assert_eq!(at("$x"), Some(InferredType::text("a")));
    let either = crate::model::file_analysis::join_all(&[InferredType::Numeric, InferredType::text("b")], &crate::model::file_analysis::Unordered);
    assert_eq!(at("$y"), either, "the modified statement may not run: old or new");
}

/// Past a branch, a rebound variable is what every arm left it: an `else`
/// that writes too replaces the old value, an `elsif` chain without one
/// keeps it as a path.
#[test]
fn a_branch_joins_what_its_arms_leave() {
    let fa = build_fa(concat!(
        "sub f {\n",
        "my ($c, $d) = @_;\n",
        "my $x = 1; my $y = 1; my $z = 1;\n",
        "if ($c) { $x = 'a' } else { $x = 'b' }\n",
        "if ($c) { $y = 'a' } elsif ($d) { $y = [] }\n",
        "if ($c) { $z = 'a' }\n",
        "return;\n",
        "}\n",
    ));
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(6, 0));
    assert_eq!(at("$x").map(|t| format_type_shape(&t)).as_deref(), Some("'a'|'b'"), "either arm's string");
    let y = at("$y");
    assert!(matches!(&y, Some(InferredType::Union(u)) if u.len() == 3), "string, array or the old number: {y:?}");
    let z = at("$z");
    assert!(matches!(&z, Some(InferredType::Union(u)) if u.len() == 2), "string or the old number: {z:?}");
    // Inside an arm the arm's own value holds; the sibling arm never sees it.
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(3, 37)), Some(InferredType::text("b")));
}

/// A loop's head is what enters it or what each pass leaves; past it, what
/// its failed test or a `last` leaves. A write that reads its own old value
/// (`$n = $n->parent`) adds nothing the entering value does not.
#[test]
fn a_loop_joins_its_entry_its_passes_and_its_exits() {
    let fa = build_fa(concat!(
        "package Foo; sub new { bless {}, shift } sub parent { $_[0] }
",
        "sub f {
",
        "my ($c, $d, @l) = @_;
",
        "my $x = Foo->new; my $n = Foo->new; my $y = 1;
",
        "while ($c) { my $r = $x; $x = 'a'; $n = $n->parent; }
",
        "for my $i (@l) { $y = 'a'; last if $d; $y = []; }
",
        "OUTER: for my $i (@l) { for my $j (@l) { $c = []; next OUTER; } }
",
        "return;
",
        "}
",
    ));
    let union = |n: usize| move |t: &Option<InferredType>| matches!(t, Some(InferredType::Union(u)) if u.len() == n);
    let head = fa.inferred_type_via_bag("$x", Point::new(4, 22));
    assert!(union(2)(&head), "the first pass reads the entering Foo, a later one the string: {head:?}");
    assert!(union(2)(&fa.inferred_type_via_bag("$x", Point::new(5, 0))), "past the loop: either");
    assert_eq!(
        fa.inferred_type_via_bag("$n", Point::new(5, 0)),
        Some(InferredType::ClassName(ObjectOf::exactly("Foo"))),
        "a write of the value's own successor adds nothing"
    );
    let y = fa.inferred_type_via_bag("$y", Point::new(6, 0));
    assert!(union(3)(&y), "never ran (number), left at `last` (string), or ran out (array): {y:?}");
    let c = fa.inferred_type_via_bag("$c", Point::new(7, 0));
    assert!(union(2)(&c), "`next OUTER` carries the inner write out through the outer loop: {c:?}");
}

/// A recurrence that a pass round the loop leaves untyped (`$p = $p->{up}`)
/// makes the loop's value untyped: the walk up may end at nothing.
#[test]
fn a_recurrence_one_pass_leaves_untyped_is_untyped() {
    let fa = build_fa("package Foo; sub new { bless {}, shift }\nsub f {\nmy $p = Foo->new;\nwhile (defined $p) {\n$p = $p->{up};\n}\nreturn $p;\n}\n");
    let t = fa.inferred_type_via_bag("$p", Point::new(6, 0));
    assert!(!matches!(t, Some(InferredType::ClassName(_))), "{t:?}");
}

/// A state machine (a loop whose arms each step a recurrence) takes one
/// pass per join, not a pass inside every pass: cost grows with the states,
/// not exponentially in them.
#[test]
fn a_state_machine_loop_takes_one_pass_per_join() {
    let src = |states: usize| {
        let mut s = String::from("sub f {\nmy ($o) = @_;\nmy $t; my $u; my $skip; my $s = 0;\nwhile (defined(my $k = $o->next)) {\nif ($s == 0) { if ($k->a) { ++$s; $t = ''; } }\n");
        for i in 1..states {
            s.push_str(&format!("elsif ($s == {i}) {{ if ($k->b) {{ $t .= $k->c unless $skip; }} elsif ($k->d) {{ $skip = $k->e; }} elsif ($t eq 'x') {{ ++$s; $u = $t; }} else {{ --$s; $s = 0; }} }}\n"));
        }
        s + "}\nreturn $u;\n}\n"
    };
    let cost = |states| {
        let before = crate::model::witnesses::query_rec_bodies();
        let fa = build_fa(&src(states));
        for v in ["$t", "$u", "$s", "$skip"] {
            let _ = fa.inferred_type_via_bag(v, Point::new(states + 5, 0));
        }
        crate::model::witnesses::query_rec_bodies() - before
    };
        let (short, long) = (cost(4), cost(8));
    assert!(long < short * 4, "4 states reduced {short} attachments, 8 reduced {long}: superlinear");
}

/// A loop left where its test fails reads past the test, not inside what
/// the test proves where it holds.
#[test]
fn a_loop_exit_reads_past_its_failed_test() {
    let fa = build_fa("sub f {\nmy ($h, $n) = @_;\nmy $b;\nwhile (!defined($b) and $n < 9) {\n$b = g($h);\n}\nreturn $b;\n}\n");
    let t = fa.inferred_type_via_bag("$b", Point::new(6, 0));
    assert!(!matches!(t, Some(InferredType::Undef)), "the read may have filled it: {t:?}");
}

/// A step written right after the test starts where "just past the test"
/// lands: the failed test exits with the head's value, not the step's.
#[test]
fn a_loop_exit_reads_short_of_an_abutting_step() {
    let fa = build_fa("sub f {\nmy ($n) = @_;\nmy $x = undef;\nfor (my $i=0;$i<$n;$i++) { $x = 'a'; }\nreturn $x;\n}\n");
    let t = fa.inferred_type_via_bag("$x", Point::new(4, 0));
    assert_ne!(t, Some(InferredType::String), "a loop that never ran leaves it undef: {t:?}");
}

/// A `foreach`'s `continue` block ends every pass: it starts from the body's
/// end and each `next`, and what it writes is what the next pass and the
/// code past the loop read.
#[test]
fn a_foreach_continue_block_is_the_loops_step() {
    let fa = build_fa("sub f {\nmy $y = 1;\nfor my $x (1, 2) {\n$y;\n$y = {}; next if $x; $y = [];\n} continue {\n$y;\n$y = 'a';\n}\n$y;\n}\n");
    let at = |row| crate::model::file_analysis::format_inferred_type(&fa.inferred_type_via_bag("$y", Point::new(row, 0)).unwrap());
    assert_eq!(at(3), "Numeric|'a'", "a pass starts from the entry or the last step");
    assert_eq!(at(6), "ArrayRef|HashRef", "the step starts from the body's end or the `next`");
    assert_eq!(at(9), "Numeric|'a'", "past the loop");
}

/// A `foreach`'s own variable is in scope in the `continue` block, as the
/// pass left it; the body's lexicals are not.
#[test]
fn a_loops_own_variable_reaches_its_continue_block() {
    for head in ["for my $x (1, 2)", "while (my $x = shift @l)"] {
        let fa = build_fa(&format!("my $x = 'outer';\nmy @l = (1, 2);\n{head} {{ my $q = 1; if ($q) {{ $x = []; next }} $x = {{}}; }} continue {{\n$x; $q;\n}}\n"));
        let read = |name: &str| fa.refs().iter().find(|r| r.target_name == name && r.span.start.row == 3).unwrap();
        let declared = fa.symbol(read("$x").resolved_symbol().unwrap()).span.start.row;
        assert_eq!(declared, 2, "{head}: the loop's own `$x`");
        let other = read("$q").resolved_symbol().map(|s| fa.symbol(s).span.start.row);
        assert_ne!(other, Some(2), "{head}: `my $q` is the body's own");
        let t = crate::model::file_analysis::format_inferred_type(&fa.inferred_type_via_bag("$x", Point::new(3, 0)).unwrap());
        assert_eq!(t, "ArrayRef|HashRef", "{head}");
    }
}

/// A loop head whose entry read was cut answers only through itself
/// (`x = x ⊔ pass x`, least value nothing): it reads the top round the
/// loop, never nothing (Lean `entry_needed`).
#[test]
fn a_loop_head_with_no_entry_reads_the_top() {
    let fa = build_fa("sub merge {\nmy (@seqs) = @_;\nmy %tails;\nwhile (1) {\nmy $winner;\nforeach (@seqs) {\nnext if !@$_;\nif (!$winner) {\n$winner = $_->[0];\nshift @$_;\n$tails{$_->[0]}-- if @$_;\n}\nelsif ($_->[0] eq $winner) {\nshift @$_;\n$tails{$_->[0]}-- if @$_;\n}\n}\nlast unless $winner;\n}\nreturn \\%tails;\n}\n");
    for row in [8, 12] {
        let t = fa.inferred_type_via_bag("$_", Point::new(row, 2));
        assert!(t.as_ref().is_some_and(|t| t.receiver_arms().iter().any(|a| matches!(a, InferredType::ArrayRef | InferredType::Sequence(_)))), "row {row}: {t:?}");
    }
}

/// A reference taken to a list still being solved (`return \@g` in a sub
/// whose list a recursive call splices) is a term the solver applies: the
/// sub returns the list by reference. Every element is unknown here (`@_`,
/// and what `b` splices is `a`'s own), and a list by reference of any
/// length of unknown values is the solver's `ArrayRef`.
#[test]
fn a_reference_to_a_list_still_being_solved_is_the_list_by_reference() {
    let fa = build_fa("package T;\nsub a {\n  my @g = @_;\n  for my $i (reverse 0 .. $#g) {\n    if (ref $g[$i]) {\n      splice @g, $i, 1, b($g[$i]);\n    }\n  }\n  return \\@g;\n}\nsub b {\n  my ($x) = @_;\n  return @{ a(@$x) };\n}\n1;\n");
    let ty = fa.sub_return_type_at_arity("a", None);
    assert_eq!(ty, Some(InferredType::ArrayRef));
}

/// The inner of two nested loop heads of `var`, asked alone and asked after
/// the outer one, in one query pass each.
fn inner_head_alone_and_after_outer(src: &str, var: &str) -> (Option<InferredType>, Option<InferredType>) {
    use crate::model::witnesses::{JoinRole, ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment};
    let ask = |outer_first: bool| {
        let fa = build_fa(src);
        let _pass = fa.query_pass(None);
        let reg = ReducerRegistry::with_defaults();
        let ctx = fa.bag_context(None);
        let mut heads: Vec<WitnessAttachment> = fa
            .witnesses
            .attachments()
            .filter(|a| matches!(a, WitnessAttachment::Join { role: JoinRole::Head, place, .. } if place.path.is_empty() && matches!(place.root, crate::model::file_analysis::Binding::Lexical(id) if fa.symbol(id).name.ends_with(var))))
            .cloned()
            .collect();
        heads.sort_by_key(|a| match a {
            WitnessAttachment::Join { of, .. } => of.start,
            _ => unreachable!(),
        });
        let [outer, inner] = &heads[..] else { panic!("two heads: {heads:?}") };
        if outer_first {
            let _ = reg.query(&fa.witnesses, &ReducerQuery::new(outer, Some(&ctx)));
        }
        let answer = match reg.query(&fa.witnesses, &ReducerQuery::new(inner, Some(&ctx))) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::Effects(_) | ReducedValue::None => None,
        };
        answer
    };
    (ask(false), ask(true))
}

/// An inner loop's head asked before its outer loop's reads its entry round
/// the outer loop back to itself (`{} | x`): an entry by the `{}`, so the
/// head solves as when the outer loop was asked first.
#[test]
fn an_inner_loop_head_asked_first_reads_its_entry_round_the_outer_loop() {
    let src = "sub f {\n    my @seqs = @_;\n    my %tails;\n    while (1) {\n        my $cand;\n        foreach (@seqs) {\n            $cand = $_->[0];\n            next if $tails{$cand};\n            $tails{$_->[0]}-- if @$_;\n        }\n        last if !$cand;\n    }\n}\n";
    let (alone, after) = inner_head_alone_and_after_outer(src, "tails");
    assert!(matches!(&alone, Some(InferredType::HashWithKeys { .. })), "{alone:?}");
    assert_eq!(alone, after);
}

/// An inner loop's entry that holds only the enclosing loop's head (Path::Tiny's
/// `iterator`) is an entry if that head's own entry gives a value: the solve
/// says, and the head reads the list, not the top.
#[test]
fn an_inner_loop_entry_through_the_outer_head_is_solved() {
    let src = "package Path::Tiny;\nuse constant PATH => 0;\nsub iterator {\n    my $self = shift;\n    my $args = _get_args( shift, qw/recurse follow_symlinks/ );\n    my @dirs = $self;\n    my $current;\n    return sub {\n        my $next;\n        while (@dirs) {\n            if ( ref $dirs[0] eq 'Path::Tiny' ) {\n                if ( !-r $dirs[0] ) {\n                    shift @dirs and next;\n                }\n                $current = $dirs[0];\n                my $dh;\n                opendir( $dh, $current->[PATH] )\n                  or $self->_throw( 'opendir', $current->[PATH] );\n                $dirs[0] = $dh;\n                if ( -l $current->[PATH] && !$args->{follow_symlinks} ) {\n                    shift @dirs and next;\n                }\n            }\n            while ( defined( $next = readdir $dirs[0] ) ) {\n                next if $next eq '.' || $next eq '..';\n                my $path = $current->child($next);\n                push @dirs, $path\n                  if $args->{recurse} && -d $path && !( !$args->{follow_symlinks} && -l $path );\n                return $path;\n            }\n            shift @dirs;\n        }\n        return;\n    };\n}\n";
    let (alone, after) = inner_head_alone_and_after_outer(src, "dirs");
    assert!(matches!(&alone, Some(InferredType::Sequence(_))), "{alone:?}");
    assert_eq!(alone, after);
}

/// A loop head whose entry reads untyped (`my ($c, @l) = ()`) has an entry,
/// the top: pushed round the loop it is a list beside the `…`, never read
/// as a head with no entry.
#[test]
fn a_loop_head_with_an_untyped_entry_solves() {
    use crate::model::witnesses::{JoinRole, ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment};
    let fa = build_fa("sub f {\n  my ($t, @refs) = @_;\n  my ($c, @fin) = ();\n  foreach my $r (@refs) {\n    if (ref($r) eq 'F') {\n      push @fin, ${$r};\n    }\n  }\n  return @fin;\n}\n");
    let _pass = fa.query_pass(None);
    let reg = ReducerRegistry::with_defaults();
    let ctx = fa.bag_context(None);
    let head = fa
        .witnesses
        .attachments()
        .find(|a| matches!(a, WitnessAttachment::Join { role: JoinRole::Head, place, .. } if place.path.is_empty() && matches!(place.root, crate::model::file_analysis::Binding::Lexical(id) if fa.symbol(id).name.ends_with("fin"))))
        .cloned()
        .expect("a head");
    let t = match reg.query(&fa.witnesses, &ReducerQuery::new(&head, Some(&ctx))) {
        ReducedValue::Type(t) => Some(t),
        ReducedValue::Effects(_) | ReducedValue::None => None,
    };
    assert!(matches!(&t, Some(InferredType::Open(_, _))), "a list beside the top: {t:?}");
}

/// A loop's head join lands where its test starts, and the test's first
/// read is a use of the joined value, not of what came before it.
#[test]
fn a_loop_test_uses_the_value_its_head_joins() {
    let fa = build_fa("sub f {\nmy ($h) = @_;\nmy $b = '';\nif ($h) { $b = $h->{p}; }\nwhile ($b !~ m/x/) {\nprint 1;\n$b .= 'x';\n}\nreturn;\n}\n");
    assert_eq!(fa.inferred_type_via_bag("$b", Point::new(5, 0)), Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything)));
}

/// A variable declared in a loop's test is bound afresh each pass, so no
/// head join reads it from before its declaration; an inner loop's head
/// join, untyped, yields to its test's use as an untyped write would.
#[test]
fn a_loop_test_declaration_is_bound_each_pass() {
    let fa = build_fa("sub f {\nmy ($s) = @_;\nwhile (my ($a, $t) = $s->row()) {\nwhile ($t =~ /x(.*)/) {\nprint 1;\n$t = g();\n}\n}\n}\n");
    assert_eq!(fa.inferred_type_via_bag("$t", Point::new(3, 0)), Some(InferredType::Unknown), "nothing types the row's slot");
    assert_eq!(fa.inferred_type_via_bag("$t", Point::new(4, 0)), Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything)));
}

/// A ternary's arms are no scopes: the arm after the one that writes
/// starts from the value entering the ternary.
#[test]
fn a_ternary_arm_never_sees_its_siblings_write() {
    let fa = build_fa("sub f {\nmy ($c) = @_;\nmy $x = 1;\n$c ? ($x = 'a') : ($x + 0);\nreturn;\n}\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(3, 21)), Some(InferredType::Numeric), "the else arm reads the entering value");
    let past = fa.inferred_type_via_bag("$x", Point::new(4, 0));
    assert!(matches!(&past, Some(InferredType::Union(u)) if u.len() == 2), "string or the old number: {past:?}");
}

/// A postfix test runs before the statement it guards, so it reads the
/// value entering the statement, not the one the statement writes.
#[test]
fn a_postfix_test_reads_the_value_before_the_write() {
    let fa = build_fa("sub f {\nmy $x = 1;\n$x = 'a' unless $x;\nreturn;\n}\n");
    let x_ref = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "$x" && r.span.start.row == 2)
        .max_by_key(|r| r.span.start.column)
        .expect("the test's read");
    assert_eq!(fa.inferred_type_via_bag("$x", x_ref.span.start), Some(InferredType::Numeric));
}

/// `&$x` / `&{$x}` call a code ref; `$$x` / `*{$x}` deref a scalar or glob
/// ref, which the lattice has no type for.
#[test]
fn code_derefs_type_the_operand_and_scalar_or_glob_derefs_do_not() {
    let fa = build_fa(
        "sub f {\nmy ($c1, $c2, $s, $g) = @_;\n&$c1(1); &{$c2}(2); print $$s; print *{$g}{CODE};\nreturn;\n}\n",
    );
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(3, 0));
    for v in ["$c1", "$c2"] {
        assert!(matches!(at(v), Some(InferredType::CodeRef { .. })), "{v}: {:?}", at(v));
    }
    assert_eq!(at("$s"), Some(InferredType::Unknown));
    assert_eq!(at("$g"), Some(InferredType::Unknown));
}

#[test]
fn test_refgen_types_by_what_it_references() {
    // Only `\&name` is code: `\%h` and `\@a` are the containers they take, and a
    // scalar ref is nothing the lattice models.
    let fa = build_fa(
        "my %h; my @a; my $s;\nmy $hr = \\%h;\nmy $ar = \\@a;\nmy $sr = \\$s;\nmy $cr = \\&foo;\nmy $dr = \\my @z;\nsub foo { 1 }\n",
    );
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(6, 0));
    // `my %h` / `my @a` start empty; taking a reference hands them on,
    // so anything may be added.
    assert_eq!(at("$hr"), Some(super::escaped_empty_hash_shape()));
    assert_eq!(at("$ar"), Some(InferredType::ArrayRef));
    assert_eq!(at("$sr"), None);
    assert!(matches!(at("$cr"), Some(InferredType::CodeRef { return_edge: Some(_) })), "{:?}", at("$cr"));
    assert_eq!(at("$dr"), Some(InferredType::ArrayRef));
}

#[test]
fn test_extract_regexp_literal() {
    let fa = build_fa("my $re = qr/pattern/;");
    let ty = fa.inferred_type_via_bag("$re", Point::new(0, 21));
    assert_eq!(ty, Some(InferredType::Regexp), "qr// literal");
}

#[test]
fn test_extract_reassignment_type_change() {
    let fa = build_fa("my $x = {};\n$x = [];");
    // After line 0 → HashRef
    let ty = fa.inferred_type_via_bag("$x", Point::new(0, 11));
    assert_eq!(ty, Some(empty_hash_shape()), "initial hashref");
    // After line 1 → ArrayRef
    let ty = fa.inferred_type_via_bag("$x", Point::new(1, 8));
    assert_eq!(ty, Some(super::empty_list_shape()), "reassigned to arrayref");
}

#[test]
fn test_extract_constructor_still_works() {
    // Existing constructor detection should still work
    let fa = build_fa("my $obj = Foo->new();");
    let ty = fa.inferred_type_via_bag("$obj", Point::new(0, 21));
    assert_eq!(ty, Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

// ---- Operator-based type inference tests (Step 3) ----
// The variable holds an unknown call's answer: how it is used is then the
// only evidence. A bare `my $x;` holds undef, which a use does not change.

#[test]
fn test_arrow_hash_deref_infers_hashref() {
    let fa = build_fa("my $x = f();\n$x->{key};");
    let ty = fa.inferred_type_via_bag("$x", Point::new(1, 10));
    assert!(ty.is_some_and(|t| t.is_hash_shaped()), "hash-shaped");
}

#[test]
fn test_arrow_array_deref_infers_arrayref() {
    let fa = build_fa("my $x = f();\n$x->[0];");
    let ty = fa.inferred_type_via_bag("$x", Point::new(1, 8));
    assert!(ty.is_some_and(|t| t.is_array_shaped()), "array-shaped");
}

#[test]
fn test_arrow_code_deref_infers_coderef() {
    let fa = build_fa("my $x = f();\n$x->(1, 2);");
    let ty = fa.inferred_type_via_bag("$x", Point::new(1, 10));
    // Deref-context inference: `$x->(...)` says `$x` is a coderef
    // but reveals nothing about its body (the binding is opaque).
    assert_eq!(ty, Some(InferredType::CodeRef { return_edge: None }));
}

#[test]
fn test_coderef_call_propagates_return_type() {
    // `my $cb = sub { [1,2] }; my $r = $cb->();` — the literal's
    // `return_edge` (Expr(body_last)) rides through the binding,
    // and `$cb->()` should chase it: $r types as ArrayRef.
    // Anonymous-sub literal whose body's last expression is an
    // anonymous_array_expression — closed-under-syntax, so the
    // body span resolves to ArrayRef without name lookup.
    let fa = build_fa("my $cb = sub { [1,2] };\nmy $r = $cb->();\nmy $z;");
    let ty = fa.inferred_type_via_bag("$r", Point::new(2, 0));
    assert!(
        ty.as_ref().is_some_and(|t| t.is_array_shaped()),
        "coderef call must inherit the callable's return type via return_edge: got {:?}",
        ty,
    );
}

#[test]
fn test_postfix_array_deref_infers_arrayref() {
    let fa = build_fa("my $x = f();\nmy @a = $x->@*;\nmy $z;");
    let ty = fa.inferred_type_via_bag("$x", Point::new(2, 0));
    assert!(ty.is_some_and(|t| t.is_array_shaped()), "array-shaped");
}

#[test]
fn test_postfix_hash_deref_infers_hashref() {
    let fa = build_fa("my $y = f();\nmy %h = $y->%*;\nmy $z;");
    let ty = fa.inferred_type_via_bag("$y", Point::new(2, 0));
    assert!(ty.is_some_and(|t| t.is_hash_shaped()), "hash-shaped");
}

#[test]
fn test_binary_numeric_ops_infer_numeric() {
    let fa = build_fa("my $x = f();\nmy $a = $x + 1;\nmy $z;");
    let ty = fa.inferred_type_via_bag("$x", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything)), "+ operator");

    let fa = build_fa("my $x = f();\nmy $a = $x * 2;\nmy $z;");
    let ty = fa.inferred_type_via_bag("$x", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything)), "* operator");
}

#[test]
fn test_assignment_from_binary_numeric_infers_result() {
    let fa = build_fa("my $a = 1;\nmy $b = 2;\nmy $result = $a + $b;\n$result;");
    let ty = fa.inferred_type_via_bag("$result", Point::new(3, 0));
    assert_eq!(
        ty,
        Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Overload)),
        "$result = $a + $b is a number, or what an overloaded `+` gives"
    );
}

#[test]
fn test_assignment_from_string_concat_infers_result() {
    let fa = build_fa("my $a = 'x';\nmy $b = 'y';\nmy $s = $a . $b;\n$s;");
    let ty = fa.inferred_type_via_bag("$s", Point::new(3, 0));
    assert_eq!(
        ty,
        Some(InferredType::Open(Box::new(InferredType::String), Beside::Overload)),
        "$s = $a . $b is a string, or what an overloaded `.` gives"
    );
}

#[test]
fn test_string_concat_infers_string() {
    let fa = build_fa("my $s = f();\nmy $a = $s . \"x\";\nmy $z;");
    let ty = fa.inferred_type_via_bag("$s", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything)), ". operator");
}

#[test]
fn test_string_repeat_infers_string() {
    let fa = build_fa("my $s = f();\n$s x 3;\nmy $z;");
    let ty = fa.inferred_type_via_bag("$s", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything)), "x operator");
}

#[test]
fn test_numeric_comparison_infers_numeric() {
    let fa = build_fa("my $x = f();\nmy $y = f();\n$x == $y;\nmy $z;");
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(3, 0)),
        Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything))
    );
    assert_eq!(
        fa.inferred_type_via_bag("$y", Point::new(3, 0)),
        Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything))
    );
}

#[test]
fn test_string_comparison_infers_string() {
    let fa = build_fa("my $x = f();\nmy $y = f();\n$x eq $y;\nmy $z;");
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(3, 0)),
        Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything))
    );
    assert_eq!(
        fa.inferred_type_via_bag("$y", Point::new(3, 0)),
        Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything))
    );
}

/// An increment writes its scalar: past it the scalar holds the number the
/// operator makes, whatever it held.
#[test]
fn test_increment_infers_numeric() {
    let fa = build_fa("my $x = f();\n$x++;\nmy $z;");
    let ty = fa.inferred_type_via_bag("$x", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Overload)));
    let fa = build_fa("my $x;\n$x++;\nmy $z;");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(2, 0)), Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Overload)));
}

#[test]
fn test_regex_match_infers_string() {
    let fa = build_fa("my $s = f();\n$s =~ /pattern/;\nmy $z;");
    let ty = fa.inferred_type_via_bag("$s", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything)));
}

#[test]
fn test_preinc_infers_numeric() {
    let fa = build_fa("my $x = f();\n++$x;\nmy $z;");
    let ty = fa.inferred_type_via_bag("$x", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Overload)));
}

#[test]
fn test_block_array_deref_infers_arrayref() {
    let fa = build_fa("my $x = f();\nmy @items = @{$x};\nmy $z;");
    let ty = fa.inferred_type_via_bag("$x", Point::new(2, 0));
    assert!(ty.is_some_and(|t| t.is_array_shaped()), "array-shaped");
}

#[test]
fn test_block_hash_deref_infers_hashref() {
    let fa = build_fa("my $y = f();\nmy %t = %{$y};\nmy $z;");
    let ty = fa.inferred_type_via_bag("$y", Point::new(2, 0));
    assert!(ty.is_some_and(|t| t.is_hash_shaped()), "hash-shaped");
}

#[test]
fn test_block_code_deref_infers_coderef() {
    let fa = build_fa("my $z = f();\n&{$z}();\nmy $w;");
    let ty = fa.inferred_type_via_bag("$z", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::CodeRef { return_edge: None }));
}

#[test]
fn test_no_numeric_on_array_variable() {
    // @arr + 1 should NOT push Numeric on @arr: it stays the empty list
    // its bare declaration states.
    let fa = build_fa("my @arr;\nmy $n = @arr + 1;\nmy $z;");
    let ty = fa.inferred_type_via_bag("@arr", Point::new(2, 0));
    let empty = InferredType::Sequence(crate::model::file_analysis::Seq::new(Vec::new(), Vec::new(), ListForm::Values));
    assert_eq!(ty, Some(empty), "@arr should not get Numeric constraint");
}

// ---- Builtin type inference tests ----

#[test]
fn test_builtin_push_infers_arrayref() {
    // push @{$aref} triggers array_deref_expression which already infers ArrayRef
    let fa = build_fa("my $aref;\npush @{$aref}, 1;\nmy $z;");
    let ty = fa.inferred_type_via_bag("$aref", Point::new(2, 0));
    assert!(
        ty.is_some_and(|t| t.is_array_shaped()),
        "push deref should infer ArrayRef",
    );
}

#[test]
fn test_builtin_length_infers_string_arg() {
    let fa = build_fa("my $s = f();\nmy $n = length($s);\nmy $z;");
    let ty = fa.inferred_type_via_bag("$s", Point::new(2, 0));
    assert_eq!(
        ty,
        Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything)),
        "length arg should be String"
    );
}

#[test]
fn test_builtin_abs_infers_numeric_arg() {
    let fa = build_fa("my $x = f();\nmy $n = abs($x);\nmy $z;");
    let ty = fa.inferred_type_via_bag("$x", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything)), "abs arg should be Numeric");
}

#[test]
fn test_builtin_return_type_propagates() {
    let fa = build_fa("my $t = time();\n$t;");
    let ty = fa.inferred_type_via_bag("$t", Point::new(1, 0));
    assert_eq!(
        ty,
        Some(InferredType::Numeric),
        "time() should return Numeric"
    );
}

#[test]
fn eval_value_holds_the_die_path() {
    // perlfunc: a die inside eval leaves undef where one value is asked.
    let fa = build_fa("my $v = eval { join(',', @a) };\n$v;");
    assert_eq!(
        fa.inferred_type_via_bag("$v", Point::new(1, 0)),
        Some(InferredType::Optional(Box::new(InferredType::String))),
    );
    let fa = build_fa("my $v = do { join(',', @a) };\n$v;");
    assert_eq!(fa.inferred_type_via_bag("$v", Point::new(1, 0)), Some(InferredType::String), "do has no die path");
}

#[test]
fn builtins_that_can_fail_return_maybe() {
    // perlfunc: readlink fails, substr runs past the end, readline hits EOF,
    // readdir runs out, pos has no match.
    let maybe = |t| Some(InferredType::Optional(Box::new(t)));
    for (src, want) in [
        ("my $v = readlink('/x');\n$v;", maybe(InferredType::String)),
        ("my $v = substr('ab', 5, 1);\n$v;", maybe(InferredType::String)),
        ("my $v = readline(STDIN);\n$v;", maybe(InferredType::String)),
        ("my $v = pos($s);\n$v;", maybe(InferredType::Numeric)),
    ] {
        let fa = build_fa(src);
        assert_eq!(fa.inferred_type_via_bag("$v", Point::new(1, 0)), want, "{src}");
    }
}

/// What perl's own ops push (pp.c, pp_sys.c): a count, a process's number, a
/// flag, or undef where the call fails.
#[test]
fn a_builtin_with_one_kind_of_answer_says_it() {
    let maybe = |t| InferredType::Optional(Box::new(t));
    for (call, want) in [
        ("push @l, 1", InferredType::Numeric),
        ("unshift @l, 1", InferredType::Numeric),
        ("chomp($s)", InferredType::Numeric),
        ("unlink 'f'", InferredType::Numeric),
        ("system('ls')", InferredType::Numeric),
        ("fc 'A'", InferredType::String),
        ("close($fh)", InferredType::Bool),
        ("mkdir 'd'", InferredType::Bool),
        ("fork()", maybe(InferredType::Numeric)),
        ("open(my $f, '-|')", maybe(InferredType::Numeric)),
        ("sysread($fh, my $b, 9)", maybe(InferredType::Numeric)),
        ("getc($fh)", maybe(InferredType::String)),
        ("prototype('f')", maybe(InferredType::String)),
    ] {
        let fa = build_fa(&format!("my $v = {call};\n$v;"));
        assert_eq!(fa.inferred_type_via_bag("$v", Point::new(1, 0)), Some(want), "{call}");
    }
}

#[test]
fn test_builtin_join_return_type() {
    let fa = build_fa("my $s = join(',', @arr);\n$s;");
    let ty = fa.inferred_type_via_bag("$s", Point::new(1, 0));
    assert_eq!(
        ty,
        Some(InferredType::String),
        "join() should return String"
    );
}

#[test]
fn test_builtin_length_return_type() {
    let fa = build_fa("my $n = length('hello');\n$n;");
    let ty = fa.inferred_type_via_bag("$n", Point::new(1, 0));
    assert_eq!(
        ty,
        Some(InferredType::Numeric),
        "length() should return Numeric"
    );
}

// ---- Return type inference tests (Step 4) ----

#[test]
fn test_return_type_hashref() {
    let fa = build_fa("sub get_config {\n    return { host => \"localhost\" };\n}");
    assert!(
        fa.sub_return_type_at_arity("get_config", None).is_some_and(|t| t.is_hash_shaped()),
        "hash-shaped",
    );
}

#[test]
fn test_return_type_arrayref() {
    let fa = build_fa("sub get_tags {\n    return [1, 2, 3];\n}");
    assert!(
        fa.sub_return_type_at_arity("get_tags", None).is_some_and(|t| t.is_array_shaped()),
        "array-shaped",
    );
}

#[test]
fn test_return_type_coderef() {
    let fa = build_fa("sub get_handler {\n    return sub { 1 };\n}");
    let ty = fa.sub_return_type_at_arity("get_handler", None);
    // `return sub { 1 }` is a sub-literal — the returned CodeRef
    // carries `return_edge` to the body's last expression.
    assert!(
        matches!(ty, Some(InferredType::CodeRef { return_edge: Some(_) })),
        "got {:?}",
        ty
    );
}

#[test]
fn test_return_type_implicit_last_expr() {
    // No explicit return — last expression is the implicit return
    let fa = build_fa("sub get_data {\n    { key => \"val\" };\n}");
    assert!(
        fa.sub_return_type_at_arity("get_data", None).is_some_and(|t| t.is_hash_shaped()),
        "hash-shaped",
    );
}

#[test]
fn test_return_type_conflicting_returns_union() {
    // Two returns with different shapes → their union
    let fa = build_fa("sub ambiguous {\n    if (1) { return {} }\n    return [];\n}");
    let t = fa.sub_return_type_at_arity("ambiguous", None).unwrap();
    assert!(matches!(&t, InferredType::Union(arms) if arms.len() == 2), "got {t:?}");
}

#[test]
fn test_return_type_consistent_returns() {
    // Multiple returns all hashref → HashRef
    let fa =
        build_fa("sub consistent {\n    if (1) { return { a => 1 } }\n    return { b => 2 };\n}");
    assert!(
        fa.sub_return_type_at_arity("consistent", None).is_some_and(|t| t.is_hash_shaped()),
        "hash-shaped",
    );
}

#[test]
fn test_return_type_propagation_to_call_site() {
    let fa =
        build_fa("sub get_config {\n    return { host => 1 };\n}\nmy $cfg = get_config();\nmy $z;");
    assert!(
        fa.sub_return_type_at_arity("get_config", None).is_some_and(|t| t.is_hash_shaped()),
        "hash-shaped",
    );
    let ty = fa.inferred_type_via_bag("$cfg", Point::new(4, 0));
    assert!(
        ty.is_some_and(|t| t.is_hash_shaped()),
        "call site should get return type",
    );
}

#[test]
fn test_return_type_propagation_method_call() {
    let src = "package Calculator;\nsub new { bless {}, shift }\nsub add {\n    my ($self, $a, $b) = @_;\n    my $result = $a + $b;\n    return $result;\n}\npackage main;\nmy $calc = Calculator->new();\nmy $sum = $calc->add(2, 3);\n$sum;";
    let fa = build_fa(src);
    assert_eq!(
        fa.sub_return_type_at_arity("add", None),
        Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Overload)),
        "add should return Numeric"
    );
    let ty = fa.inferred_type_via_bag("$sum", Point::new(10, 0));
    assert_eq!(
        ty,
        Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Overload)),
        "$sum should be Numeric via method call binding"
    );
}

#[test]
fn test_return_type_constructor() {
    let fa = build_fa("package User;\nsub new { bless {}, shift }\npackage main;\nsub get_user {\n    return User->new();\n}");
    assert_eq!(
        fa.sub_return_type_at_arity("get_user", None),
        Some(InferredType::ClassName(ObjectOf::exactly("User")))
    );
}

#[test]
fn test_return_type_self_variable() {
    // `return $self` resolves through the witness bag to the canonical
    // class type. `FirstParam` (the body-internal observation) is
    // normalised to `ClassName` at the FrameworkAwareTypeFold boundary
    // — callers chaining off the return get the concrete class.
    let fa = build_fa("package Foo;\nsub new { bless {}, shift }\nsub clone {\n    my ($self) = @_;\n    return $self;\n}");
    assert_eq!(
        fa.sub_return_type_at_arity("clone", None),
        Some(InferredType::ClassName("Foo".into())),
    );
}

#[test]
fn test_return_type_bare_return_optional() {
    // Bare `return;` + typed return → Optional<typed>: `return unless …`
    // means the sub can yield undef (docs/adr/optional-types.md).
    let fa = build_fa("sub get_config {\n    return unless 1;\n    return { host => 1 };\n}");
    let t = fa.sub_return_type_at_arity("get_config", None);
    assert!(
        matches!(&t, Some(InferredType::Optional(inner)) if inner.is_hash_shaped()),
        "Optional<hash-shaped>, got {t:?}",
    );
}

#[test]
fn test_return_type_all_bare_returns() {
    // Every way out is a provable undef → the definitive `Undef`, not the
    // silent `None`. `None` means "no idea"; this sub is not unknown, it is
    // known to yield undef, and the method-on-undef and always-false-guard
    // diagnostics can only act on the difference.
    let fa = build_fa("sub noop {\n    return;\n}");
    assert_eq!(
        fa.sub_return_type_at_arity("noop", None),
        Some(InferredType::Undef)
    );
}

#[test]
fn test_return_type_all_undef_returns() {
    // `return undef` — the explicit spelling of the same fact.
    let fa = build_fa("sub nothing {\n    return undef;\n}");
    assert_eq!(
        fa.sub_return_type_at_arity("nothing", None),
        Some(InferredType::Undef)
    );
}

#[test]
fn test_return_type_all_empty_list_returns() {
    // `return ()` is the third spelling: it coerces to undef in scalar
    // context, and the return side must agree with the ternary side about
    // that (both read `stub_expression` as an undef arm).
    let fa = build_fa("sub empty {\n    return ();\n}");
    assert_eq!(
        fa.sub_return_type_at_arity("empty", None),
        Some(InferredType::Undef)
    );
}

#[test]
fn test_return_type_guard_clause_constructor_is_optional() {
    // The standard Perl constructor: a guard clause that bails with `return
    // undef`, then an implicit final `$self`. Both are ways OUT, so the sub
    // is `Optional<Class>`.
    //
    // This is the shape the old model could not type at all. A sub with any
    // explicit return was excluded from the implicit-return path, so its
    // fallthrough tail was never an arm and the fold saw only the bail-out.
    let fa = build_fa(
        "package Widget;\nsub new {\n    my $class = shift;\n    my $ok = check() or return undef;\n    my $self = bless {}, $class;\n    $self;\n}",
    );
    let t = fa.sub_return_type_at_arity("new", None);
    assert!(
        matches!(&t, Some(InferredType::Optional(inner)) if matches!(&**inner, InferredType::ClassName(c) if c.class == "Widget")),
        "Optional<Widget>, got {t:?}",
    );
}

#[test]
fn test_return_type_undef_tail_is_an_undef_arm() {
    // A tail can itself be undef. It is an undef ARM, classified by the same
    // vocabulary the return side uses — not a value arm that happens to type
    // as Undef. `sub f { undef }` and `sub f { return undef }` state one fact
    // and must not answer differently.
    for src in ["sub t { undef }", "sub t { () }"] {
        let fa = build_fa(src);
        assert_eq!(
            fa.sub_return_type_at_arity("t", None),
            Some(InferredType::Undef),
            "{src}",
        );
    }
}

#[test]
fn test_undef_arm_records_which_spelling_produced_it() {
    // All three coerce to undef in SCALAR context — which is why they share
    // one Fact family and one verdict today. They diverge in LIST context,
    // and that is only recoverable at the emission site, so the spelling
    // rides the Fact's key as a dormant payload.
    //
    // The grouping is the Perl one, and it is NOT by syntax: a bare
    // `return;` is the EMPTY list like `()`, not a one-element list like
    // `return undef`. That is exactly why `return;` is the recommended
    // spelling.
    use crate::model::witnesses::{tags, tags::UndefArm, WitnessPayload};
    let spellings = |src: &str| -> Vec<Option<UndefArm>> {
        build_fa(src)
            .witnesses
            .all()
            .iter()
            .filter_map(|w| match &w.payload {
                WitnessPayload::Fact { family, value, .. }
                    if family == tags::FACT_UNDEF_ARM =>
                {
                    Some(UndefArm::from_fact_value(value))
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(spellings("sub f { return undef }"), vec![Some(UndefArm::Scalar)]);
    assert_eq!(spellings("sub f { return () }"), vec![Some(UndefArm::EmptyList)]);
    assert_eq!(spellings("sub f { return; }"), vec![Some(UndefArm::EmptyList)]);
    // The tail spellings classify identically to the return spellings.
    assert_eq!(spellings("sub f { undef }"), vec![Some(UndefArm::Scalar)]);
    assert_eq!(spellings("sub f { () }"), vec![Some(UndefArm::EmptyList)]);
    // …and the verdict is unchanged by the distinction: still just Undef.
    for src in ["sub f { return undef }", "sub f { return () }", "sub f { return; }"] {
        assert_eq!(
            build_fa(src).sub_return_type_at_arity("f", None),
            Some(InferredType::Undef),
            "{src}",
        );
    }
}

#[test]
fn test_return_type_undef_arm_with_fallthrough_tail_not_undef() {
    // `return undef if $x; compute()` — the fallthrough tail is a way out
    // that the per-`return` walk never visits. The all-undef gate must not
    // fire: this sub returns compute()'s value whenever the guard fails,
    // and claiming `Undef` would be a confident lie rather than a miss.
    let fa = build_fa("sub gated {\n    my ($x) = @_;\n    return undef if $x;\n    compute();\n}");
    assert_ne!(
        fa.sub_return_type_at_arity("gated", None),
        Some(InferredType::Undef)
    );
}

#[test]
fn test_return_type_undef_arm_before_explicit_return_still_undef() {
    // The mirror image, and the reason the tail needs a real signal rather
    // than "is there a last expression": `compute()` here is a discarded
    // statement, NOT a way out — the sub always leaves through `return
    // undef`. Reading any trailing expression as a value arm would lose
    // this verdict.
    let fa = build_fa("sub always {\n    compute();\n    return undef;\n}");
    assert_eq!(
        fa.sub_return_type_at_arity("always", None),
        Some(InferredType::Undef)
    );
}

#[test]
fn test_return_type_undef_valued_arm_beside_an_untyped_arm_not_undef() {
    // `return $self->_log(..)` is a value arm whose value is undef; the
    // last arm calls something nothing types. Joining only the typed arms
    // said `Undef`, and `return if !$m; $m->Foo` then warned that a live
    // object's method call dies (Znuny's `_GetTransportModule`).
    let fa = build_fa(
        "package T;\nsub _log { return; }\nsub get {\n    my ($self, $y) = @_;\n    return if !$y;\n    \
         if ($y > 1) { return $self->_log('bad'); }\n    return $Kernel::OM->Get($y);\n}\n",
    );
    assert_eq!(fa.sub_return_type_at_arity("_log", None), Some(InferredType::Undef));
    assert_ne!(fa.sub_return_type_at_arity("get", None), Some(InferredType::Undef));
}

/// `package A` with a constructor, then `sub f` whose body is `body`.
fn tail_return(body: &str) -> Option<InferredType> {
    let src = format!("package A;\nsub new {{ bless {{}}, shift }}\nsub f {{\n    my $self = shift;\n    {body}\n}}\n");
    build_fa(&src).sub_return_type_at_arity("f", None)
}

#[test]
fn test_return_type_trailing_if_is_cond_and_block() {
    // perl compiles `if (C) {B}` to `C && B` (op.c `newCONDOP`): the sub
    // yields B's tail, or the falsy C. The tail must not fall back to the
    // statement before it (`my $self = shift`, the invocant).
    let a = || InferredType::ClassName(ObjectOf::exactly("A"));
    let opt_a = || Some(InferredType::Optional(Box::new(a())));
    assert_eq!(tail_return("if ($self->{x}) { A->new }"), opt_a());
    assert_eq!(tail_return("if ($self->{x}) { A->new } elsif ($self->{y}) { A->new }"), opt_a());
    assert_eq!(tail_return("if ($self->{x}) {} else { A->new }"), opt_a());
}

#[test]
fn test_return_type_trailing_if_else_is_its_branches() {
    // `if (C) {B} else {E}` is `C ? B : E`: no condition arm, and nested
    // chains contribute their own branch tails.
    let a = Some(InferredType::ClassName(ObjectOf::exactly("A")));
    assert_eq!(tail_return("if ($self->{x}) { A->new } else { A->new }"), a);
    assert_eq!(
        tail_return("if ($self->{x}) { if ($self->{y}) { A->new } else { A->new } } else { A->new }"),
        a,
    );
    assert_eq!(tail_return("if ($self->{x}) { A->new } else { return; }"), Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("A"))))));
}

#[test]
fn test_return_type_trailing_unless_yields_its_condition() {
    // `unless (C) {B}` is `C || B`: falling past it yields C's own (true)
    // value, not undef.
    assert_eq!(
        tail_return("my $o = A->new;\n    unless ($o) { A->new }"),
        Some(InferredType::ClassName(ObjectOf::exactly("A"))),
    );
}

#[test]
fn test_return_type_trailing_loop_is_undef() {
    // perlsub: a trailing loop's value is unspecified.
    for tail in ["for my $k (1, 2) { A->new }", "while ($self->{x}) { A->new }"] {
        assert_eq!(tail_return(tail), Some(InferredType::Undef), "{tail}");
    }
}

#[test]
fn test_return_type_trailing_bare_block_is_its_tail() {
    assert_eq!(tail_return("{ A->new }"), Some(InferredType::ClassName(ObjectOf::exactly("A"))));
}

#[test]
fn test_anon_sub_return_reads_the_same_tail_arms() {
    // A coderef's return is the anon sub's own return arms — a trailing
    // `if` is `C && B`, and a trailing comment is not the tail.
    let fa = build_fa(
        "package A;\nsub new { bless {}, shift }\nmy $cb = sub {\n    if ($_[0]) { A->new }\n    # done\n};\nmy $r = $cb->(1);\nprint $r;\n",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$r", Point::new(7, 6)),
        Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("A"))))),
    );
}

#[test]
fn test_return_type_tail_skips_trailing_comment() {
    // A comment after the last statement is not the tail.
    let fa = build_fa("package A;\nsub new { bless {}, shift }\nsub make {\n    A->new;\n    # done\n}");
    assert_eq!(
        fa.sub_return_type_at_arity("make", None),
        Some(InferredType::ClassName(ObjectOf::exactly("A"))),
    );
}

#[test]
fn test_return_type_empty_list_return_optional() {
    // `return ()` beside a typed arm lifts to Optional<T>, same as bare
    // `return;` — the `{T, undef}` join, not the all-undef verdict.
    let fa = build_fa("sub find {\n    return () unless 1;\n    return { row => 1 };\n}");
    let t = fa.sub_return_type_at_arity("find", None);
    assert!(
        matches!(&t, Some(InferredType::Optional(inner)) if inner.is_hash_shaped()),
        "Optional<hash-shaped>, got {t:?}",
    );
}

#[test]
fn test_return_type_undef_optional() {
    // return undef + typed return → Optional<typed>: the sub CAN return undef,
    // so its value is optional (docs/adr/optional-types.md). Bare `return;`
    // is still filtered (Phase 2) — see test_return_type_bare_return_filtered.
    let fa = build_fa("sub maybe {\n    return undef unless 1;\n    return { a => 1 };\n}");
    let t = fa.sub_return_type_at_arity("maybe", None);
    assert!(
        matches!(&t, Some(InferredType::Optional(inner)) if inner.is_hash_shaped()),
        "Optional<hash-shaped>, got {t:?}",
    );
}

// ---- resolve_expression_type tests ----

/// Find the first node of given kind at/after a point (searches all children).
fn find_node_at<'a>(
    node: tree_sitter::Node<'a>,
    point: Point,
    kind: &str,
) -> Option<tree_sitter::Node<'a>> {
    if node.kind() == kind && node.start_position() >= point {
        return Some(node);
    }
    for i in 0..node.child_count() {
        if let Some(child) = node.child(i) {
            if let Some(found) = find_node_at(child, point, kind) {
                return Some(found);
            }
        }
    }
    None
}

#[test]
fn test_resolve_expr_type_function_call() {
    let src = "sub get_config {\n    return { host => 1 };\n}\nget_config()->{host};\n";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    // Find the function_call_expression on line 3
    let call_node = find_node_at(
        tree.root_node(),
        Point::new(3, 0),
        "function_call_expression",
    )
    .expect("should find function_call_expression");
    let ty = crate::lsp::cursor_context::resolve_expression_type(&fa, call_node, src.as_bytes(), None);
    assert!(ty.is_some_and(|t| t.is_hash_shaped()), "hash-shaped");
}

#[test]
fn test_resolve_expr_type_method_call_return() {
    let src = "package Foo;\nsub new { bless {}, shift }\nsub get_bar {\n    return Bar->new();\n}\npackage Bar;\nsub new { bless {}, shift }\nsub do_thing { }\npackage main;\nmy $f = Foo->new();\n";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    // $f->get_bar() should resolve to Object(Bar)
    // First verify get_bar has the right return type
    assert_eq!(
        fa.sub_return_type_at_arity("get_bar", None),
        Some(InferredType::ClassName(ObjectOf::exactly("Bar")))
    );
}

#[test]
fn test_resolve_expr_type_scalar_variable() {
    let src = "my $x = {};\n$x;\n";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    // Find the scalar $x on line 1
    let scalar_node =
        find_node_at(tree.root_node(), Point::new(1, 0), "scalar").expect("should find scalar");
    let ty = crate::lsp::cursor_context::resolve_expression_type(&fa, scalar_node, src.as_bytes(), None);
    // `{}`, or past the file's end any hash beside it (`HashRef|{}`)
    let hashes = |t: &InferredType| match t {
        InferredType::Union(arms) => arms.iter().all(|a| a.is_hash_shaped()),
        t => t.is_hash_shaped(),
    };
    assert!(ty.is_some_and(|t| hashes(&t)), "hash-shaped");
}

#[test]
fn test_resolve_expr_type_chained_method() {
    let src = "package Foo;\nsub new { bless {}, shift }\nsub get_bar {\n    return Bar->new();\n}\npackage Bar;\nsub new { bless {}, shift }\nsub get_name {\n    return { name => 'test' };\n}\npackage main;\nmy $f = Foo->new();\n$f->get_bar()->get_name();\n";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    // Line 12: $f->get_bar()->get_name();
    // The outermost method_call_expression starts at column 0
    // Use descendant_for_point_range to find the node at the start of that line
    let node = tree
        .root_node()
        .descendant_for_point_range(Point::new(12, 0), Point::new(12, 25))
        .expect("should find node");
    // Walk up to find the outermost method_call_expression
    let mut n = node;
    while n.kind() != "method_call_expression"
        || n.parent()
            .map_or(false, |p| p.kind() == "method_call_expression")
    {
        n = match n.parent() {
            Some(p) => p,
            None => panic!("should find outermost method_call_expression"),
        };
    }
    assert_eq!(n.kind(), "method_call_expression");
    let ty = crate::lsp::cursor_context::resolve_expression_type(&fa, n, src.as_bytes(), None);
    assert!(ty.is_some_and(|t| t.is_hash_shaped()), "hash-shaped");
}

#[test]
fn test_resolve_expr_type_constructor() {
    let src = "package Foo;\nsub new { bless {}, shift }\npackage main;\nFoo->new();\n";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    let call = find_node_at(tree.root_node(), Point::new(3, 0), "method_call_expression")
        .expect("should find method_call_expression");
    let ty = crate::lsp::cursor_context::resolve_expression_type(&fa, call, src.as_bytes(), None);
    assert_eq!(ty, Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

#[test]
fn test_resolve_expr_type_triple_chain() {
    // $calc->get_self->get_config->{host} — no parens on method calls
    let src = "\
package Calculator;
sub new { bless {}, shift }
sub get_self {
    my ($self) = @_;
    return $self;
}
sub get_config {
    return { host => 'localhost', port => 5432 };
}
package main;
my $calc = Calculator->new();
$calc->get_self->get_config->{host};
";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());

    // Verify get_self returns an object type for Calculator
    let get_self_rt = fa.sub_return_type_at_arity("get_self", None);
    assert_eq!(
        get_self_rt.as_ref().and_then(|t| t.class_name()),
        Some("Calculator"),
        "get_self should return Calculator"
    );

    // Verify get_config returns HashRef
    let get_config_rt = fa.sub_return_type_at_arity("get_config", None);
    assert!(
        get_config_rt.is_some_and(|t| t.is_hash_shaped()),
        "get_config should return HashRef",
    );

    // The outermost expression is hash_element_expression wrapping the chain
    // Find the method_call_expression for get_config (inner chain)
    // Line 11: $calc->get_self->get_config->{host}
    let node = tree
        .root_node()
        .descendant_for_point_range(Point::new(11, 0), Point::new(11, 0))
        .expect("should find node");
    let mut n = node;
    // Walk up to find hash_element_expression
    loop {
        if n.kind() == "hash_element_expression" {
            break;
        }
        n = n.parent().expect("should find hash_element_expression");
    }
    // The base of hash_element_expression is the method chain
    let base = n.named_child(0).expect("should have base");
    assert_eq!(base.kind(), "method_call_expression");
    let ty = crate::lsp::cursor_context::resolve_expression_type(&fa, base, src.as_bytes(), None);
    assert!(
        ty.is_some_and(|t| t.is_hash_shaped()),
        "the chain $calc->get_self->get_config should resolve to HashRef",
    );
}

/// Acceptance for the unified, tree-free expression-type chase
/// (`docs/adr/bag-canonical.md`): the ref-keyed,
/// `tree: None` invocant-class path and the node-keyed
/// `resolve_expression_type` path must produce identical answers for
/// every invocant shape — scalar, chain, array-element, function-call,
/// and hash-element. Both now route through `expr_type_at_span`.
#[test]
fn invocant_class_and_resolve_expression_type_agree_tree_free() {
    let src = "\
package Foo;
sub new { bless {}, shift }
sub kid { return Foo->new(); }
sub cfg { return { host => 'x' }; }
package main;
sub mk { return Foo->new(); }
my $f = Foo->new();
my @arr;
push @arr, Foo->new();
my %h = (it => $f);
$f->kid();
$f->kid()->kid();
$arr[0]->kid();
mk()->kid();
$h{it}->kid();
";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());

    // For every MethodCall ref with an invocant span, the two paths
    // must agree. The invocant-class path takes no tree; the
    // expression-type path is fed the actual invocant CST node.
    let mut checked_shapes = 0;
    for r in fa.refs() {
        let RefKind::MethodCall { invocant_span: Some(sp), .. } = &r.kind else {
            continue;
        };
        let invocant_node = tree
            .root_node()
            .descendant_for_point_range(sp.start, sp.end)
            .expect("invocant span maps to a node");
        // Skip if the descendant doesn't exactly cover the invocant
        // (parser quirk for some shapes) — we only compare where both
        // paths see the same node.
        if invocant_node.start_position() != sp.start
            || invocant_node.end_position() != sp.end
        {
            continue;
        }
        let via_ref = fa.receiver_classes(r, None, ReceiverPolicy::Navigate).single().map(str::to_string);
        let via_node =
            crate::lsp::cursor_context::resolve_expression_type(&fa, invocant_node, src.as_bytes(), None)
                .and_then(|t| t.class_name().map(|s| s.to_string()));
        assert_eq!(
            via_ref, via_node,
            "invocant-class (tree-free) vs resolve_expression_type disagree \
             for invocant `{}` (kind {})",
            invocant_node.utf8_text(src.as_bytes()).unwrap_or("?"),
            invocant_node.kind(),
        );
        checked_shapes += 1;
    }
    // Sanity: the source exercises scalar / chain / array-element /
    // function-call / hash-element invocants, so we should have
    // compared several.
    assert!(
        checked_shapes >= 5,
        "expected to compare at least the 5 invocant shapes, got {}",
        checked_shapes,
    );

    // Spot-check the concrete answers so a mutual `None` regression
    // can't pass the agreement assert vacuously.
    let kid_on_scalar = fa.refs().iter().find(|r| {
        matches!(&r.kind, RefKind::MethodCall { invocant, .. } if invocant.as_name().is_some_and(|n| n == "$f"))
            && r.target_name == "kid"
    });
    assert_eq!(
        kid_on_scalar.and_then(|r| fa.receiver_classes(r, None, ReceiverPolicy::Navigate).single().map(str::to_string)).as_deref(),
        Some("Foo"),
        "scalar invocant `$f->kid` should type as Foo, tree-free",
    );
    let kid_on_array = fa.refs().iter().find(|r| {
        matches!(&r.kind, RefKind::MethodCall { invocant, .. } if *invocant == crate::model::conventions::Invocant::Expr)
            && r.target_name == "kid"
    });
    assert_eq!(
        kid_on_array.and_then(|r| fa.receiver_classes(r, None, ReceiverPolicy::Navigate).single().map(str::to_string)).as_deref(),
        Some("Foo"),
        "array-element invocant `$arr[0]->kid` should type as Foo, tree-free",
    );
}

#[test]
fn test_package_at() {
    let fa = build_fa("package Foo;\nsub bar { }");
    let pkg = fa.package_at(Point::new(1, 5));
    assert_eq!(pkg, Some("Foo"));
}

#[test]
fn test_variable_resolves_to() {
    let fa = build_fa("my $x = 1;\nprint $x;");
    let read_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "$x" && r.access == AccessKind::Read)
        .collect();
    assert!(!read_refs.is_empty());
    assert!(
        read_refs[0].resolved_symbol().is_some(),
        "read ref should resolve to declaration"
    );
}

#[test]
fn test_fold_ranges() {
    let fa = build_fa("sub foo {\n    my $x = 1;\n}\nsub bar {\n    my $y = 2;\n}");
    assert!(
        fa.fold_ranges.len() >= 2,
        "should have fold ranges for sub blocks, got {}",
        fa.fold_ranges.len()
    );
}

#[test]
fn test_visible_symbols() {
    let fa = build_fa("my $outer = 1;\nsub foo {\n    my $inner = 2;\n}");
    // Inside the sub, both $outer and $inner should be visible
    let visible = fa.visible_symbols(Point::new(2, 10));
    let names: Vec<&str> = visible.iter().map(|s| s.name.as_str()).collect();
    assert!(
        names.contains(&"$inner"),
        "should see $inner, got: {:?}",
        names
    );
    assert!(
        names.contains(&"$outer"),
        "should see $outer, got: {:?}",
        names
    );
}

#[test]
fn test_two_packages_scoped() {
    let fa = build_fa("package Foo;\nsub alpha { }\npackage Bar;\nsub beta { }");
    // At the beta sub, package should be "Bar"
    let pkg = fa.package_at(Point::new(3, 5));
    assert_eq!(pkg, Some("Bar"));
    // At the alpha sub, package should be "Foo"
    let pkg = fa.package_at(Point::new(1, 5));
    assert_eq!(pkg, Some("Foo"));
}

#[test]
fn test_block_scoped_package_reverts() {
    // A `package Inner;` inside a bare `{ }` block must NOT leak past the
    // block close — `sub o` after the block belongs to Outer.
    let src = "package Outer;\n{\n  package Inner;\n  sub i { }\n}\nsub o { }\n";
    let fa = build_fa(src);

    let o = fa.symbols().iter().find(|s| s.name == "o").expect("sub o");
    assert_eq!(o.package.as_deref(), Some("Outer"), "sub o must be in Outer, not Inner");

    let i = fa.symbols().iter().find(|s| s.name == "i").expect("sub i");
    assert_eq!(i.package.as_deref(), Some("Inner"), "sub i must be in Inner");

    // package_at must also revert: line 5 (`sub o`) is Outer.
    assert_eq!(fa.package_at(Point::new(5, 4)), Some("Outer"));
    // line 3 (`sub i`) is Inner.
    assert_eq!(fa.package_at(Point::new(3, 6)), Some("Inner"));
}

/// (namespace, start row, end row) of every lane section, in write order.
fn lane(fa: &FileAnalysis) -> Vec<(&str, usize, usize)> {
    fa.namespace_ranges.iter().map(|r| (r.namespace.as_str(), r.span.start.row, r.span.end.row)).collect()
}

#[test]
fn perl_lane_statement_forms_run_to_the_next_and_the_file_end() {
    let fa = build_fa("package A;\nsub a { }\npackage B;\nsub b { }\n");
    assert_eq!(lane(&fa), vec![("A", 0, 2), ("B", 2, 4)]);
    // In Perl the namespace in force IS the enclosing class.
    for (row, pkg) in [(1, "A"), (3, "B")] {
        assert_eq!(fa.package_at(Point::new(row, 5)), Some(pkg));
        assert_eq!(fa.namespace_at(Point::new(row, 5)), Some(pkg));
    }
}

#[test]
fn perl_lane_nested_statement_form_ends_at_its_block() {
    // `package Bar;` inside `package Foo { … }` runs to Foo's block close;
    // Foo answers before it, Outer after the block.
    let src = "package Outer;\npackage Foo {\n  sub f { }\n  package Bar;\n  sub g { }\n}\nsub o { }\n";
    let fa = build_fa(src);
    assert_eq!(lane(&fa), vec![("Outer", 0, 7), ("Foo", 1, 5), ("Bar", 3, 5)]);
    for (row, pkg) in [(2, "Foo"), (4, "Bar"), (6, "Outer")] {
        assert_eq!(fa.package_at(Point::new(row, 6)), Some(pkg), "row {row}");
        assert_eq!(fa.namespace_at(Point::new(row, 6)), Some(pkg), "row {row}");
    }
    let g = fa.symbols().iter().find(|s| s.name == "g").expect("sub g");
    assert_eq!(g.package.as_deref(), Some("Bar"));
}

#[test]
fn perl_file_without_a_package_is_main() {
    let fa = build_fa("sub a { }\n");
    assert!(fa.namespace_ranges.is_empty());
    assert_eq!(fa.package_at(Point::new(0, 5)), Some("main"));
    assert_eq!(fa.namespace_at(Point::new(0, 5)), None);
}

#[test]
fn namespace_lookup_prefers_the_narrower_section_on_a_tied_start() {
    use crate::model::file_analysis::{NamespaceRange, Nested, SectionKind};
    let range = |ns: &str, end: usize| NamespaceRange {
        namespace: ns.to_string(),
        span: Span { start: Point::new(0, 0), end: Point::new(end, 0) },
        kind: SectionKind::Block,
    };
    for ranges in [vec![range("Wide", 9), range("Narrow", 3)], vec![range("Narrow", 3), range("Wide", 9)]] {
        let ranges = Nested::from(ranges);
        assert_eq!(ranges.at(Point::new(1, 0)).map(|r| r.namespace.as_str()), Some("Narrow"));
    }
}

#[test]
fn test_non_block_package_unaffected() {
    // Regression: a normal statement-form `package Bar;` (no block) still
    // flows to end of file.
    let fa = build_fa("package Foo;\nsub a { }\npackage Bar;\nsub b { }\nsub c { }\n");
    let b = fa.symbols().iter().find(|s| s.name == "b").expect("sub b");
    let c = fa.symbols().iter().find(|s| s.name == "c").expect("sub c");
    assert_eq!(b.package.as_deref(), Some("Bar"));
    assert_eq!(c.package.as_deref(), Some("Bar"));
}

// ---- Qualified call names ----
//
// A qualifier is not decoration. `Foo::bar()` and `bar()` name different subs,
// and `CORE::stat()` names the builtin *precisely because* something else
// called `stat` is in scope. Dropping it made every qualified call bind to any
// same-named local sub, which inverts what the author wrote the qualifier to
// say — and the wrong type then propagated into the caller's return.

/// The declaring package's own name still binds: this is the case the strip
/// existed to serve, and it has to keep working.
#[test]
fn qualified_call_to_own_package_binds_locally() {
    let fa = build_fa(
        "package T;\nsub helper { return 'x' }\nsub probe { my $s = T::helper(); return $s; }\n",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$s", Point::new(2, 40)),
        Some(InferredType::text("x")),
    );
}

#[test]
fn unqualified_call_binds_locally() {
    let fa = build_fa(
        "package T;\nsub helper { return 'x' }\nsub probe { my $s = helper(); return $s; }\n",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$s", Point::new(2, 37)),
        Some(InferredType::text("x")),
    );
}

/// A qualifier naming a package this file does not declare must NOT reach a
/// same-named local sub — the bug this pair of tests pins.
#[test]
fn qualified_call_to_foreign_package_does_not_bind_to_local_sub() {
    let fa = build_fa(
        "package T;\nsub stat { return 'x' }\nsub probe { my $s = Data::Dumper::stat('/tmp'); return $s; }\n",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$s", Point::new(2, 55)),
        None,
        "Data::Dumper::stat must not resolve to T::stat",
    );
}

/// `CORE::stat` answers from the builtin's own row, as `stat` does where no
/// sub of the file takes the name.
#[test]
fn core_qualified_call_does_not_bind_to_local_sub() {
    let fa = build_fa(
        "package T;\nsub stat { return 'x' }\nsub probe { my $s = CORE::stat('/tmp'); return $s; }\n",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$s", Point::new(2, 47)),
        Some(InferredType::Bool),
        "CORE::stat names the builtin, never the local sub it is written to bypass",
    );
}

/// A builtin gives the same value under its own name and through `CORE::`.
#[test]
fn a_builtins_value_is_the_same_through_core() {
    let value = |call: &str| {
        let src = format!("sub f {{ my ($x, @q) = @_; my $v = {call}; return $v; }}\n");
        let read = src.find("return").unwrap();
        build_fa(&src).inferred_type_via_bag("$v", Point::new(0, read))
    };
    for (call, gives) in [
        ("oct($x)", InferredType::Numeric),
        ("length($x)", InferredType::Numeric),
        ("join(',', $x)", InferredType::String),
    ] {
        assert_eq!(value(call), Some(gives.clone()), "{call}");
        assert_eq!(value(&format!("CORE::{call}")), Some(gives), "CORE::{call}");
    }
}

/// What a builtin does with its operand it does through `CORE::` too, one
/// row for each thing one does. Each want covers what perl leaves in `$v`;
/// the file's own `shift` is what `CORE::` is written to bypass.
#[test]
fn a_builtin_called_through_core_does_what_its_row_says() {
    use crate::model::file_analysis::format_type_shape;
    for (body, want) in [
        // Takes a value off an end, or adds one.
        ("my @q = (Foo->new, 1); my $v = CORE::shift(@q);", "Foo"),
        ("my @q = (Foo->new, 1); CORE::shift(@q); my $v = $q[0];", "Numeric"),
        ("my $h = { l => [Foo->new, 1] }; CORE::shift(@{ $h->{l} }); my $v = $h->{l}[0];", "Numeric"),
        ("my @q; CORE::push(@q, Foo->new); my $v = $q[0];", "Foo"),
        // Handed nothing, it takes the object off the arguments.
        ("my $self = CORE::shift; my $v = $self;", "Stack"),
        ("my $self = CORE::shift(); my $v = $self;", "Stack"),
        // Lists its operand, or reads it as one value.
        ("my %h = (k => Foo->new); my ($v) = CORE::values(%h);", "Foo"),
        ("my @q = (Foo->new); my $v = CORE::scalar(@q);", "Numeric"),
        // Takes the element out of its container.
        ("my %h = (k => Foo->new); CORE::delete($h{k}); my $v = $h{k};", "Undef"),
        // Proves something of its operand.
        ("my $u; $u = Foo->new if $_[1]; die unless CORE::defined($u); my $v = $u;", "Foo"),
        ("my (undef, $v) = @_; CORE::length($v);", "String|…"),
        // Writes its operand, whole or in part, or runs text that may.
        ("my $v; CORE::open($v, '<', 'f');", "unknown"),
        ("my $v; CORE::substr($v, 0, 0, 'x');", "Maybe<String>"),
        ("my $v; CORE::eval($_[1]);", "unknown"),
    ] {
        let src = format!("package Foo; sub new {{ bless {{}}, shift }}\npackage Stack;\nsub shift {{ 1 }}\nsub f {{ {body}\nreturn; }}\n1;\n");
        let got = build_fa(&src).inferred_type_via_bag("$v", Point::new(4, 0));
        assert_eq!(got.as_ref().map(format_type_shape).as_deref(), Some(want), "{body}");
    }
}

/// `CORE::shift(@list)` takes off the list, not off the arguments: what it
/// gives is no object of the sub's own class.
#[test]
fn a_shift_of_a_list_through_core_is_not_the_receiver() {
    let fa = build_fa("package Stack;\nsub first {\n my ($self) = @_;\n my $it = CORE::shift(@{ $self->{items} });\n return $it; }\n1;\n");
    let it = fa.inferred_type_via_bag("$it", Point::new(4, 0));
    assert!(it.as_ref().and_then(|t| t.class_name()).is_none(), "{it:?}");
}

/// A tied container hands back what its class fetches, whether the call
/// declares it or finds it declared: no element of it is known missing.
#[test]
fn a_tied_container_is_open_where_the_call_declares_it() {
    for body in ["tie my %h, 'T'; my $z = $h{a};", "my %h; tie %h, 'T'; my $z = $h{a};", "tie my @a, 'T'; my $z = $a[0];", "tie(my %h, 'T') or die; my $z = $h{k};"] {
        let src = format!("sub f {{ {body}\nreturn $z; }}\n");
        let z = build_fa(&src).inferred_type_via_bag("$z", Point::new(1, 0));
        assert!(z.as_ref().is_none_or(|t| *t == InferredType::Unknown), "{body}: {z:?}");
    }
}

/// A `format` runs at its `write`, not where it stands, and a pattern's
/// escaped `(?{` is text: neither opens the variables in view.
#[test]
fn text_that_does_not_run_opens_nothing() {
    for (between, open) in [
        ("format STDOUT =\n@<<<\n$x\n.\n", false),
        ("print 1 if /\\(?{/;", false),
        ("print 1 if /[(?{]/;", false),
        ("print 1 if /a(?{ $x = 2 })/;", true),
        // Text run as code that holds a format says nothing of its lines.
        ("eval \"format STDOUT =\\n@<<<\\n\\$x\\n.\\n\";", true),
    ] {
        let src = format!("my $x = 1;\n{between}\n$x;\n");
        let x = build_fa(&src).inferred_type_via_bag("$x", Point::new(src.matches('\n').count() - 1, 0));
        assert_eq!(x != Some(InferredType::Numeric), open, "{between}: {x:?}");
    }
}

/// A file that declares no package is `main`, so the `main::` spelling of its
/// own subs still binds.
#[test]
fn main_qualified_call_binds_in_a_package_less_file() {
    let fa = build_fa("sub helper { return 'x' }\nsub probe { my $s = main::helper(); return $s; }\n");
    assert_eq!(
        fa.inferred_type_via_bag("$s", Point::new(1, 43)),
        Some(InferredType::text("x")),
    );
}

#[test]
fn test_indirect_object_call_is_a_method_call_on_its_class() {
    // Inside a class with its own `new`, `new Other::Pkg(...)` is still
    // `Other::Pkg->new(...)`: Perl reads it as a method call once the file
    // has named the package. A sub named like the class makes it a call.
    let fa = build_fa(
        "package Mine;\nuse Other::Pkg;\nsub new { bless {}, shift }\nsub Helper { 1 }\nsub go {\n    my $a = new Other::Pkg(1, 2);\n    my $b = new Other::Pkg;\n    my $c = new Helper(1);\n    return;\n}\n",
    );
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(8, 0));
    assert_eq!(at("$a"), Some(InferredType::ClassName(ObjectOf::exactly("Other::Pkg"))));
    assert_eq!(at("$b"), Some(InferredType::ClassName(ObjectOf::exactly("Other::Pkg"))));
    assert_ne!(at("$c"), Some(InferredType::ClassName("Helper".into())), "{:?}", at("$c"));
    let calls: Vec<_> = fa
        .refs()
        .iter()
        .filter_map(|r| match &r.kind {
            RefKind::MethodCall { invocant, .. } => Some((r.target_name.clone(), invocant.as_name()?.to_string())),
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec![("new".into(), "Other::Pkg".into()), ("new".into(), "Other::Pkg".into())]);
}

#[test]
fn test_method_on_the_invocant_param_keeps_the_callers_receiver() {
    // `$class->new` / `$class->SUPER::new` inside an inherited constructor
    // dispatch on whoever called it, so a subclass call site reads the
    // subclass, through every level of the chain.
    let fa = build_fa(
        "package Base;\nsub new { my $class = shift; return bless {}, $class; }\nsub make { my $class = shift; return $class->new; }\npackage Server;\nour @ISA = ('Base');\nsub new {\n    my $self = shift;\n    return $self if ref $self;\n    my $class = $self;\n    $self = $class->SUPER::new(@_);\n    return $self;\n}\npackage Daemon;\nour @ISA = ('Server');\nsub new {\n    my $self = shift;\n    my $class = $self;\n    $self = $class->SUPER::new;\n    return $self;\n}\nmy $d = Daemon->new;\nmy $m = Daemon->make;\n1;\n",
    );
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(22, 0));
    assert_eq!(at("$d"), Some(InferredType::ClassName(ObjectOf::exactly("Daemon"))));
    assert_eq!(at("$m"), Some(InferredType::ClassName(ObjectOf::exactly("Daemon"))));
}

#[test]
fn test_subclass_sub_called_as_a_function_takes_no_invocant() {
    // In a subclass every sub's first parameter is its invocant by
    // convention, unless the file calls the sub as a plain function, and
    // the call may come before or after the sub.
    let fa = build_fa(
        "package Base;\nsub new { bless {}, shift }\npackage R;\nuse base qw(Base);\nsub hook {\n    my ($self, $args) = @_;\n    _check($args);\n    return $self->_helper;\n}\nsub _check {\n    my ($flag) = @_;\n    return $flag;\n}\nsub _helper { my ($s) = @_; return $s; }\nsub _later { my ($t) = @_; return $t; }\n_later(1);\n1;\n",
    );
    assert_eq!(fa.inferred_type_via_bag("$flag", Point::new(10, 4)), Some(InferredType::Unknown));
    assert_eq!(fa.inferred_type_via_bag("$t", Point::new(14, 30)), Some(InferredType::Unknown));
    let s = fa.inferred_type_via_bag("$s", Point::new(13, 30));
    assert_eq!(s.as_ref().and_then(|t| t.class_name()), Some("R"), "{:?}", s);
}

#[test]
fn test_class_sub_first_param_is_the_invocant_in_any_class() {
    // The convention covers every class, not only subclasses: a package
    // that blesses (even below the sub) makes its subs methods, except one
    // the file calls as a plain function. A package that is no class
    // marks nothing.
    let fa = build_fa(
        "package P;\nsub name { my ($o) = @_; return $o->{name} }\nsub _fmt { my ($d) = @_; return $d }\nsub new { my $c = shift; my $s = bless {}, $c; _fmt($s); return $s }\npackage Util;\nsub trim { my ($x) = @_; return $x }\n1;\n",
    );
    let first_is_invocant = |sub: &str| {
        let sym = fa.symbols().iter().find(|s| s.name == sub).expect(sub);
        assert!(matches!(sym.detail, SymbolDetail::Sub { .. }), "{sub}: {:?}", sym.detail);
        fa.params_of(sym)[0].is_invocant()
    };
    assert!(first_is_invocant("name"));
    assert!(!first_is_invocant("_fmt"));
    assert!(!first_is_invocant("trim"));
}

#[test]
fn test_only_the_first_shift_of_a_class_sub_is_its_invocant() {
    // The class convention decides a sub's invocant after the walk; the
    // shifts the walk saw still consume it, so only the first shift (or
    // the head of `@_`) is the invocant, in a subclass and in a class that
    // only blesses.
    for pkg_head in ["use base 'Exporter';", "sub new { bless {}, shift }"] {
        let src = format!(
            "package Foo;\n{pkg_head}\nsub two {{\n    my $first = shift;\n    my $second = shift;\n    return $second;\n}}\nsub three {{\n    my $S = shift;\n    my ($x, $y) = @_;\n    return $x;\n}}\n1;\n"
        );
        let fa = build_fa(&src);
        let a = fa.inferred_type_via_bag("$first", Point::new(5, 4));
        assert_eq!(a.as_ref().and_then(|t| t.class_name()), Some("Foo"), "{pkg_head}: {:?}", a);
        assert_eq!(fa.inferred_type_via_bag("$second", Point::new(5, 4)), Some(InferredType::Unknown), "{pkg_head}");
        let s = fa.inferred_type_via_bag("$S", Point::new(10, 4));
        assert_eq!(s.as_ref().and_then(|t| t.class_name()), Some("Foo"), "{pkg_head}: {:?}", s);
        assert_eq!(fa.inferred_type_via_bag("$x", Point::new(10, 4)), Some(InferredType::Unknown), "{pkg_head}");
    }
}

#[test]
fn test_ref_eq_current_package_narrows_to_the_enclosing_class() {
    // Path::Tiny's `path`: a function whose early return hands back its
    // argument once `ref($p) eq __PACKAGE__` has proven it an object.
    let fa = build_fa(
        "package P;\nsub path {\n    my $p = shift;\n    if (!@_ && ref($p) eq __PACKAGE__ && !$p->[1]) {\n        return $p;\n    }\n    return _make($p);\n}\nsub _make { my $s = shift; bless [$s], __PACKAGE__; }\nsub other { return path('x'); }\n1;\n",
    );
    let p = fa.inferred_type_via_bag("$p", Point::new(4, 15));
    assert_eq!(p.as_ref().and_then(|t| t.class_name()), Some("P"), "{:?}", p);
    let ret = fa.sub_return_type_at_arity("path", None);
    assert_eq!(ret.as_ref().and_then(|t| t.class_name()), Some("P"), "{:?}", ret);
}

/// `STMT if G` / `STMT unless G` narrow STMT by G's polarity, exit or not;
/// an exit's fall-through keeps the opposite polarity.
#[test]
fn postfix_guard_narrows_the_statement_it_guards() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($h, $e) = @_;\n    print $h if ref($h) eq 'HASH';\n    print $h unless ref($h) eq 'HASH';\n    return $e if ref($e) eq 'ARRAY';\n    print $e;\n}\n",
    );
    assert_eq!(fa.inferred_type_via_bag("$h", Point::new(3, 10)), Some(InferredType::HashRef));
    assert_eq!(fa.inferred_type_via_bag("$h", Point::new(4, 10)), Some(InferredType::Unknown), "an untyped value that is no hash may be anything else");
    assert_eq!(fa.inferred_type_via_bag("$e", Point::new(5, 11)), Some(InferredType::ArrayRef), "the exit itself");
    assert_eq!(fa.inferred_type_via_bag("$e", Point::new(6, 10)), Some(InferredType::Unknown), "an untyped value that is no array may be anything else");
}

/// A failed test of the reference drops the kinds it passes and nothing
/// else: undef stays, and so does a class, whose value may be its name.
#[test]
fn a_failed_reference_test_drops_what_it_passes() {
    let kinds = |t: InferredType, body: &str| {
        let known = match t.without_hope() {
            InferredType::Optional(inner) => inner,
            t => t,
        };
        let mut arms: Vec<&str> = known
            .receiver_arms()
            .iter()
            .map(|a| match a {
                InferredType::Sequence(_) => "array",
                InferredType::HashWithKeys { .. } => "hash",
                InferredType::CodeRef { .. } => "code",
                InferredType::ClassName(_) => "object",
                a if a.is_string() => "string",
                InferredType::Undef => "undef",
                other => panic!("{body}: {other:?}"),
            })
            .collect();
        arms.extend((t.may_be_undef() && !arms.contains(&"undef")).then_some("undef"));
        arms.sort();
        arms.join(" ")
    };
    let rows = [
        ("READ;", "array code hash undef", "array object string undef"),
        ("if (ref $f eq 'ARRAY') { 1 } else { READ }", "code hash undef", "object string undef"),
        ("if (ref($f) ne 'ARRAY') { READ }", "code hash undef", "object string undef"),
        ("return if ref $f eq 'ARRAY'; READ;", "code hash undef", "object string undef"),
        ("ref $f eq 'ARRAY' ? 1 : READ;", "code hash undef", "object string undef"),
        ("reftype($f) eq 'HASH' ? 1 : READ;", "array code undef", "array object string undef"),
        ("if (ref $f eq 'ARRAY') { 1 } elsif (ref $f eq 'HASH') { 1 } else { READ }", "code undef", "object string undef"),
        ("if (!ref $f) { 1 } elsif (ref $f eq 'ARRAY') { 1 } else { READ }", "code hash", "object"),
        ("if (not ref $f) { 1 } elsif (ref $f eq 'ARRAY') { return } READ;", "code hash undef", "object string undef"),
        ("if (ref $f eq 'ARRAY') { 1 } elsif (ref $f eq 'HASH') { 1 } elsif (ref $f) { READ }", "code", "object"),
        // A last test that proves nothing more leaves what an earlier one did.
        ("if (!$f) { 1 } elsif ($g || !$f) { 1 } else { READ }", "array code hash", "array object string"),
        ("if (!defined $f) { 1 } elsif ($f) { READ }", "array code hash", "array object string"),
        ("if (!defined $f) { 1 } elsif (!$f) { return } READ;", "array code hash undef", "array object string undef"),
        ("if (!$f) { return } elsif (!$f) { return } READ;", "array code hash", "array object string"),
        ("if (ref $f eq 'ARRAY') { 1 } elsif (!$f) { 1 } else { READ }", "code hash", "object string"),
        ("if (!defined $f) { 1 } elsif (ref $f eq 'ARRAY') { 1 } elsif ($g || !defined $f) { 1 } else { READ }", "code hash", "object string"),
        ("if (ref $f eq 'ARRAY') { 1 } elsif (!defined $f) { 1 } else { READ }", "code hash", "object string"),
        ("if (!defined $f || ref $f eq 'ARRAY') { 1 } else { READ }", "code hash", "object string"),
        ("if (ref $f eq 'ARRAY' || !defined $f) { 1 } else { READ }", "code hash", "object string"),
        ("if (ref $f eq 'ARRAY') { 1 } elsif (defined $f) { READ }", "code hash", "object string"),
        ("return if ref $f eq 'ARRAY' || ref $f eq 'HASH'; READ;", "code undef", "object string undef"),
        ("return if ref $f && ref $f eq 'ARRAY'; READ;", "code hash undef", "object string undef"),
        ("return if $f && ref $f eq 'ARRAY'; READ;", "code hash undef", "object string undef"),
        ("return if defined $f && ref $f eq 'ARRAY'; READ;", "code hash undef", "object string undef"),
        ("return if $g && ref $f eq 'ARRAY'; READ;", "array code hash undef", "array object string undef"),
        ("return unless ref $f; READ;", "array code hash", "array object"),
        ("ref $f ? 1 : READ;", "undef", "object string undef"),
        ("blessed $f ? 1 : READ;", "array code hash undef", "array object string undef"),
        ("return unless !$f || ref $f ne 'ARRAY'; READ;", "code hash undef", "object string undef"),
    ];
    // Four kinds at a time: a value of more is untyped.
    let mut src = String::from(
        "package Obj;\nsub new { bless {}, shift }\npackage P;\nuse Scalar::Util qw(blessed reftype);\n\
         sub refs { my ($k) = @_; return [7] if $k == 1; return { a => 1 } if $k == 2; return sub { 1 } if $k == 3; return undef }\n\
         sub mixed { my ($k) = @_; return [7] if $k == 1; return Obj->new if $k == 4; return 'text' if $k == 5; return undef }\n",
    );
    let mut asked = Vec::new();
    for (body, of_refs, of_mixed) in rows {
        let at = body.find("READ").expect("the body reads somewhere");
        for (value, expected) in [("refs", of_refs), ("mixed", of_mixed)] {
            src += &format!("sub f{} {{ my $f = {value}(@_); my $g = $_[1];\n", asked.len());
            asked.push((body, expected, Point::new(src.lines().count(), at + 6)));
            src += &format!("{}\n}}\n", body.replace("READ", "print $f"));
        }
    }
    let fa = build_fa(&src);
    for (body, expected, at) in asked {
        let t = fa.inferred_type_via_bag("$f", at).expect(body);
        assert_eq!(kinds(t, body), expected, "{body}");
    }
}

/// A later test that can't hold of what an earlier one left proves nothing
/// more, and keeps what the earlier one proved.
#[test]
fn an_else_keeps_what_every_test_before_it_proved() {
    for (value, body, left) in [
        ("$_[0] ? 5 : undef", "if (!defined $x) { 1 } elsif (!$x) { 2 } else { READ }", "Numeric"),
        ("$_[0] ? 5 : undef", "if (!defined $x) { 1 } elsif ($x) { READ }", "Numeric"),
        ("$_[0] ? 5 : undef", "if (!defined $x) { return } elsif (!$x) { return } READ;", "Numeric"),
        ("$_[0] ? A->new : undef", "if (!$x) { 1 } elsif ($y || !$x) { 2 } else { READ }", "A"),
        ("$_[0] ? A->new : undef", "if (!$x) { 1 } elsif (ref $x eq 'HASH') { 2 } elsif ($y || !defined $x) { 3 } else { READ }", "A"),
        ("$_[0] ? A->new : {}", "if (ref $x eq 'HASH') { 1 } elsif (!$x) { 2 } else { READ }", "A"),
        ("$_[0] ? A->new : [1]", "if (ref $x eq 'ARRAY') { 1 } elsif (!defined $x) { 2 } else { READ }", "A"),
        ("$_[0] ? A->new : [1]", "if (ref $x eq 'ARRAY') { return } elsif (!defined $x) { return } READ;", "A"),
    ] {
        let fa = build_fa(&format!(
            "package A;\nsub new {{ bless {{}}, shift }}\npackage main;\nsub f {{ my $y = $_[1]; my $x = {value};\n{}\n}}\n",
            body.replace("READ", "print $x")
        ));
        let at = body.find("READ").expect("the body reads somewhere");
        let t = fa.inferred_type_via_bag("$x", Point::new(4, at + 6)).expect(body);
        assert_eq!(format_type_shape(&t), left, "{value}: {body}");
    }
}

/// The rest of a condition may say more of a value than the test that found
/// it set, and the arm keeps that.
#[test]
fn an_arm_keeps_what_the_rest_of_its_condition_showed() {
    for body in [
        "if (defined $x && $x->{id}) { READ }",
        "if (!$x) { 1 } elsif ($x && $x->{id}) { READ }",
        "if ($y) { 1 } elsif ($x && $x->{id}) { READ }",
    ] {
        let fa = build_fa(&format!("sub f {{ my ($o, $y) = @_; my $x = $o->get;\n{}\n}}\n", body.replace("READ", "print $x")));
        let at = body.find("READ").expect("the body reads somewhere");
        let t = fa.inferred_type_via_bag("$x", Point::new(1, at + 6)).expect(body);
        assert_eq!(format_type_shape(&t), "HashRef", "{body}");
    }
}

/// The solver reads the refusal as the registry does, for a value a loop
/// holds by name until it closes.
/// Nothing an arm does stands past a `return`, also one that hands out a choice.
#[test]
fn a_return_of_a_choice_leaves_the_arm_it_ends() {
    let fa = build_fa(concat!(
        "sub any { my ($k) = @_; return [7] if $k == 1; return { a => 1 } }\n",
        "sub f { my ($k) = @_; my $x = any($k); if (ref $x eq 'ARRAY') { return $k ? 1 : 2 }\n",
        "return $x }\n",
        "sub g { my ($k, $y) = @_; if ($k) { my $n = $y + 1; return $k ? 1 : 2 }\n",
        "return $y }\n",
    ));
    let x = fa.inferred_type_via_bag("$x", Point::new(2, 8)).expect("the hash is left");
    assert!(matches!(x, InferredType::HashWithKeys { .. }), "no array is left: {x:?}");
    // The sum the arm takes says nothing of the value past it.
    assert_eq!(fa.inferred_type_via_bag("$y", Point::new(4, 8)).filter(|t| t.is_known()), None);
}

#[test]
fn a_failed_reference_test_drops_what_it_passes_inside_a_loop() {
    let fa = build_fa(concat!(
        "sub f { my ($n) = @_; my $x = [1]; my $rest;\n",
        "while ($n--) { if (ref $x eq 'ARRAY') { $x = { a => $x } } else { $rest = $x; $x = 'done' } }\n",
        "return $rest }\n",
        "sub g { my ($n) = @_; my $x = [1]; my $refs = 0;\n",
        "while ($n--) { if (ref $x) { $refs = $x; $x = 'done' } else { $x = [$x] } }\n",
        "return $refs }\n",
    ));
    let ret = |n: &str| format_type_shape(&fa.sub_return_type_at_arity(n, None).expect(n));
    assert_eq!(ret("f"), "Maybe<{ a?: Sequence<Numeric|…, unknown…>|…, … }|'done'>");
    assert_eq!(ret("g"), "Numeric|Sequence<Numeric|'done'|…, unknown…>");
}

/// A path that skips a modified statement never ran it, so the facts its
/// guard proves over the statement are not on that path: past
/// `$x = {} if ref($x) eq 'ARRAY'` the variable is the new hash or
/// whatever it was that was no array, read as the block form reads it.
#[test]
fn a_modifier_guard_proves_nothing_on_the_path_that_skips_it() {
    let fa = build_fa(concat!(
        "sub modified { my ($item) = @_; $item = { label => 1 } if ref($item) eq 'ARRAY'; return $item }\n",
        "sub block { my ($item) = @_; if (ref($item) eq 'ARRAY') { $item = { label => 1 } } return $item }\n",
        "sub scalar { my ($item) = @_; $item = 5 if ref($item) eq 'HASH'; return $item }\n",
    ));
    let ret = |n: &str| fa.sub_return_type_at_arity(n, None).map(|t| format_type_shape(&t));
    assert_eq!(ret("block").as_deref(), Some("{ label: Numeric }|…"));
    assert_eq!(ret("modified"), ret("block"));
    assert_eq!(ret("scalar").as_deref(), Some("Numeric|…"));
}

/// The test of a modified statement runs first, so the path that skips
/// the statement leaves with what the test wrote: past
/// `$b = 5 if read($fh, $b, 10)`, `$b` may be what `read` put there.
#[test]
fn the_path_that_skips_a_modified_statement_keeps_its_tests_writes() {
    let fa = build_fa("sub g { my ($fh) = @_; my $b = {}; $b = 5 if read($fh, $b, 10); return $b }\n");
    let ret = fa.sub_return_type_at_arity("g", None).map(|t| format_type_shape(&t));
    assert_eq!(ret.as_deref(), Some("HashRef|Numeric|String"));
}

/// A deref of a value that may be missing and holds nothing typed when it
/// is there reads the empty container OR anything: never the empty one alone.
#[test]
fn a_deref_of_a_maybe_missing_untyped_value_is_not_empty() {
    let fa = build_fa("sub f { my ($c) = @_; my $h = {}; $h->{a} = g() if $c; my $j = $h->{a}; my %k = %$j; return \\%k }\n");
    let ret = fa.sub_return_type_at_arity("f", None).map(|t| format_type_shape(&t));
    assert!(ret.as_deref().is_some_and(|t| t.contains('…')), "{ret:?}");
}

/// `ref`/`reftype`/`blessed` return a tag naming the variable they were
/// asked of; comparing the tag to a literal guards that variable, whether
/// the call is inline or its result was kept (`my $ref = ref $x`).
#[test]
fn a_kept_ref_tag_guards_the_variable_it_names() {
    let fa = build_fa(
        "package P; use Scalar::Util qw(blessed);\nsub f {\n    my ($p, $q, $c, $d) = @_;\n    my $rp = ref $p;\n    if ($rp eq 'ARRAY') { print $p; }\n    my $kq = blessed $q;\n    print $q if $kq eq 'Foo';\n    print $c if blessed($c) eq 'Bar';\n    my $rd = Scalar::Util::reftype($d);\n    print $d if $rd eq 'Foo';\n    return;\n}\n",
    );
    let at = |v: &str, row: usize, col: usize| fa.inferred_type_via_bag(v, Point::new(row, col));
    assert_eq!(at("$p", 4, 33), Some(InferredType::ArrayRef));
    assert_eq!(at("$q", 6, 10).as_ref().and_then(|t| t.class_name()), Some("Foo"));
    assert_eq!(at("$c", 7, 10).as_ref().and_then(|t| t.class_name()), Some("Bar"));
    assert_eq!(at("$d", 9, 10), Some(InferredType::Unknown), "`reftype` never names a class");
    let here = |span| fa.witnesses.local(span).expect("a source");
    assert_eq!(at("$rp", 4, 0), Some(InferredType::RefTagOf {
        subject: Some("$p".into()),
        site: here(Span { start: Point::new(3, 13), end: Point::new(3, 19) }),
        via: crate::model::file_analysis::RefTagFn::Ref,
        of: None,
        names: None,
    }), "an argument may hold anything, and nothing is left to read later");
}

/// `blessed`/`reftype` are Scalar::Util's: a file's own `sub blessed`
/// reports nothing.
#[test]
fn a_ref_tag_function_is_the_one_its_library_exports() {
    let fa = build_fa(
        "package P;\nsub blessed { 1 }\nsub f {\n    my ($p) = @_;\n    print $p if blessed($p) eq 'Foo';\n    return;\n}\n",
    );
    assert_eq!(fa.inferred_type_via_bag("$p", Point::new(4, 10)), Some(InferredType::Unknown));
}

/// A tag says what its subject held when the tag was computed: a rebind
/// in between voids it, and a tag returned from another sub names that
/// sub's variable, never the caller's namesake.
#[test]
fn a_ref_tag_guards_nothing_once_its_subject_moves_or_its_sub_ends() {
    let fa = build_fa(
        "sub t { my $y = shift; return ref $y }\nsub f {\n    my ($x, $y) = @_;\n    my $r = ref $x;\n    $x = 1;\n    print $x if $r eq 'HASH';\n    my $s = t($x);\n    print $y if $s eq 'HASH';\n    return;\n}\n",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 10)), Some(InferredType::Numeric), "rebound since the tag");
    assert_eq!(fa.inferred_type_via_bag("$y", Point::new(7, 10)), Some(InferredType::Unknown), "another sub's tag");
    assert!(fa.sub_return_type_at_arity("t", None).is_some_and(|t| t.is_string()));
}

/// Every return arm of Getopt::Long::Descriptive's `_norm_imply` is a hash
/// ref once the `$ref eq 'HASH'` arm narrows `$what`.
#[test]
fn norm_imply_returns_a_hashref() {
    let fa = build_fa(
        "sub _norm_imply {\n  my ($what) = @_;\n  return { $what => 1 } unless my $ref = ref $what;\n  return $what                      if $ref eq 'HASH';\n  return { map { $_ => 1 } @$what } if $ref eq 'ARRAY';\n  die \"can't imply: $what\";\n}\n",
    );
    let ret = fa.sub_return_type_at_arity("_norm_imply", None);
    assert!(ret.as_ref().is_some_and(|t| t.is_hash_shaped()), "{ret:?}");
}

#[test]
fn test_indirect_object_call_reads_subs_of_the_current_package() {
    // Perl looks the class name up as a sub in the package in force at the
    // call: `sub Widget` in another package of the file leaves `new Widget`
    // a method call, while one in this package, or a sub imported into it
    // by name, makes it a function call.
    let fa = build_fa(
        "package Widget;\nsub new { bless {}, shift }\npackage Other;\nsub Widget { 1 }\npackage Gadget;\nsub new { bless {}, shift }\npackage Mine;\nsub go {\n    my $a = new Widget(1);\n    return;\n}\npackage Other;\nsub go {\n    my $b = new Widget(1);\n    return;\n}\npackage Third;\nuse Some::Lib qw(Gadget);\nsub go {\n    my $c = new Gadget(1);\n    return;\n}\npackage Fourth;\nsub go {\n    my $d = new Gadget(1);\n    return;\n}\n",
    );
    let calls: Vec<_> = fa
        .refs()
        .iter()
        .filter_map(|r| match &r.kind {
            RefKind::MethodCall { invocant, .. } => Some((r.span.start.row, invocant.as_name()?.to_string())),
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec![(8, "Widget".into()), (24, "Gadget".into())]);
}

#[test]
fn test_indirect_object_constructor_keys_bind_like_arrow_calls() {
    // `new Widget(name => 'x')` binds its constructor keys exactly as
    // `Widget->new(name => 'x')` does: one post-walk pass owns both.
    let fa = build_fa(
        "package Widget;\nuse Moo;\nhas name => (is => 'ro');\npackage main;\nmy $a = new Widget(name => 'x');\nmy $b = Widget->new(name => 'y');\n",
    );
    let owners: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "name")
        .filter_map(|r| match &r.kind {
            RefKind::HashKeyAccess { .. } => Some((r.span.start.row, fa.key_owner(r, None).single().cloned())),
            _ => None,
        })
        .collect();
    let want = Some(HashKeyOwner::named_input(Some("Widget".into()), "new"));
    assert_eq!(owners, vec![(4, want.clone()), (5, want)]);
}

// ── compile-time tokens (docs/adr/bag-canonical.md) ──

#[test]
fn current_sub_token_is_a_coderef_to_its_own_sub() {
    // `__SUB__->(…)` recurses: the call's return is the sub's own.
    let src = "package P;\nuse feature 'current_sub';\nsub count {\n    my ($n) = @_;\n    return 'done' unless $n;\n    my $r = __SUB__->($n - 1);\n    return $r;\n}\n";
    let fa = build_fa(src);
    assert_eq!(fa.inferred_type_via_bag("$r", Point::new(6, 11)), Some(InferredType::text("done")));
}

#[test]
fn current_sub_token_in_an_anonymous_sub_names_that_sub() {
    let src = "package P;\nuse feature 'current_sub';\nmy $f = sub {\n    my ($n) = @_;\n    return 42 unless $n;\n    my $r = __SUB__->($n - 1);\n    return $r;\n};\n";
    let fa = build_fa(src);
    assert_eq!(fa.inferred_type_via_bag("$r", Point::new(6, 11)), Some(InferredType::Numeric));
}

#[test]
fn file_and_line_tokens_type_as_string_and_number() {
    let src = "package P;\nsub f {\n    my $file = __FILE__;\n    my $line = __LINE__;\n    return;\n}\n";
    let fa = build_fa(src);
    assert_eq!(fa.inferred_type_via_bag("$file", Point::new(4, 4)), Some(InferredType::String));
    assert_eq!(fa.inferred_type_via_bag("$line", Point::new(4, 4)), Some(InferredType::Numeric));
}

#[test]
fn shift_spelled_with_the_argument_array_is_the_receiver() {
    // `shift @_` is the bare `shift` written out; both pull the receiver.
    for pull in ["shift", "shift @_", "shift(@_)"] {
        let fa = build_fa(&format!("package Calculator;\nsub add {{\n    my $self = {pull};\n    $self;\n}}"));
        let ty = fa.inferred_type_via_bag("$self", Point::new(3, 5));
        assert_eq!(ty, Some(InferredType::ClassName("Calculator".into())), "{pull}");
    }
}

/// A fact a write cuts ends just before the write: a read at the write's
/// own point (an arm's last statement, read where the arm ends) sees what
/// was written, not the use the right side made of the old value.
#[test]
fn a_use_in_the_right_side_ends_before_its_write() {
    let fa = build_fa(concat!(
        "sub mk { my ($ref) = @_; if (ref($ref) eq 'ARRAY') { $ref = { map { $_ => 1 } @$ref }; } return $ref }\n",
        "sub tail { my ($ref) = @_; if (ref($ref) eq 'ARRAY') { $ref = { map { $_ => 1 } @$ref } } return $ref }\n",
    ));
    let ret = |n: &str| fa.sub_return_type_at_arity(n, None).map(|t| format_type_shape(&t));
    assert!(ret("mk").is_some_and(|t| t.ends_with("|…") && t != "…"), "{:?}", ret("mk"));
    assert_eq!(ret("tail"), ret("mk"));
}

/// A call that may write a variable it was handed (`$_[0]` aliases it)
/// rebinds it: a use before the call says nothing of what it holds after.
#[test]
fn a_use_ends_at_a_call_that_may_write_its_subject() {
    let fa = build_fa(concat!(
        "sub kept { my ($class, $opts) = @_; my $v = $opts->{x}; return $opts }\n",
        "sub handed { my ($class, $opts) = @_; my $v = $opts->{x}; $class->setup($opts); return $opts }\n",
    ));
    let ret = |n: &str| fa.sub_return_type_at_arity(n, None).map(|t| format_type_shape(&t));
    assert_eq!(ret("kept").as_deref(), Some("HashRef"));
    assert_eq!(ret("handed").as_deref(), Some("HashRef|…"));
}

/// Hover on the operand of a use shows what the use demands of it: the
/// program dies there on anything else. A write the use's statement makes
/// (`$x->[0] = 1`) is not part of the answer, and the "may die" verdict
/// still reads the value that flows in.
#[test]
fn hover_on_a_use_operand_shows_what_the_use_demands() {
    let src = "sub f {\n    my ($r, $c) = @_;\n    for my $e (@{$r}) { $c->($e) }\n    my $x = [];\n    $x->[0] = 'a';\n}\n";
    let fa = build_fa(src);
    let hover = |row, column| fa.hover_info(Point::new(row, column), src, None).unwrap_or_default();
    assert!(hover(2, 17).contains("ArrayRef"), "{}", hover(2, 17));
    assert!(hover(2, 24).contains("CodeRef"), "{}", hover(2, 24));
    assert!(hover(4, 4).contains("Sequence&lt;>"), "{}", hover(4, 4));
    // The declaration reads what flows in: nothing is known of `$r` there.
    assert!(!hover(1, 8).contains("ArrayRef"), "{}", hover(1, 8));
}

/// A bare block runs where it stands: a write in it is what follows sees,
/// and a block whose body leaves ends the sub as its statements do.
#[test]
fn a_write_in_a_bare_block_reaches_past_it() {
    let fa = build_fa(
        "sub b { my $h = {}; { $h->{a} = 1; } return $h->{a} }\nsub f { my $h = {}; { $h = { a => 1 }; } return $h->{a} }\nsub l { my $h = 1; { last if $_[0]; $h = 'x'; } return $h }\n",
    );
    let ret = |s: &str| fa.sub_return_type_at_arity(s, None);
    assert_eq!(ret("b"), Some(InferredType::Numeric));
    assert_eq!(ret("f"), Some(InferredType::Numeric));
    let l = ret("l").map(|t| format_type_shape(&t)).unwrap_or_default();
    assert_eq!(l, "Numeric|'x'", "a `last` leaves with what stood there");
}

#[test]
fn a_write_in_a_do_block_or_callback_reaches_past_it() {
    let fa = build_fa(concat!(
        "sub a { my $h = {}; do { $h->{a} = 1 }; return $h->{a} }\n",
        "sub g { my $h = {}; my $x = do { $h->{a} = 1; 2 }; return $h }\n",
        "sub m { my $h = {}; map { $h->{a} = 1 } @_; return $h->{a} }\n",
        "sub n { my $h = 1; for (@_) { my @y = map { next if $_; $h = 'x' } @_; } return $h }\n",
        "sub o { my $h = 1; for (@_) { do { last if $_; $h = 'x' }; } return $h }\n",
    ));
    let ret = |s: &str| fa.sub_return_type_at_arity(s, None).map(|t| format_type_shape(&t)).unwrap_or_default();
    assert_eq!(ret("a"), "Numeric", "a `do` block runs once");
    assert!(ret("g").contains("a: Numeric"), "{}", ret("g"));
    assert_eq!(ret("m"), "Hopefully<Numeric>", "a callback may never run");
    for s in ["n", "o"] {
        let t = ret(s);
        assert!(t.contains("'x'") && t.contains("Numeric"), "a jump in {s} leaves the loop around: {t}");
    }
}

#[test]
fn a_guard_on_a_carried_key_reads_the_passes_that_set_it() {
    let fa = build_fa(concat!(
        "sub p { my ($k, $v); for (@_) { if (defined $k) { return $v } $k = 1; $v = { a => 1 } } return { b => 2 } }\n",
        "sub w { my ($k, $v); while (shift) { if (defined $k) { return $v } $k = 1; $v = { a => 1 } } return { b => 2 } }\n",
        "sub q { my ($k, $v); for (@_) { $k = $_; if (defined $k) { return $v } $v = { a => 1 } } return { b => 2 } }\n",
        "sub r { my ($k, $v); for (@_) { if (defined $k) { return $v } $k = 1 } $v = { a => 1 }; return { b => 2 } }\n",
    ));
    let ret = |s: &str| fa.sub_return_type_at_arity(s, None).map(|t| format_type_shape(&t)).unwrap_or_default();
    for s in ["p", "w"] {
        let t = ret(s);
        assert!(t.contains("a?: ") && !t.contains("Maybe") && !t.contains("Undef"), "{s}: only a pass that set $k reaches the guard: {t}");
    }
    // `$k` written in the pass before the guard: its entry is not the key.
    let q = ret("q");
    assert!(q.contains("Maybe") || q.contains("Undef"), "q: {q}");
    // `$v` the loop does not carry: nothing to partition, its entry stands.
    let r = ret("r");
    assert!(r.contains("Maybe") || r.contains("Undef"), "r: {r}");
}

#[test]
fn a_nested_anonymous_sub_returns_for_itself() {
    // Every anonymous sub is named `(anon)`: the inner one's `return;` and
    // its last statement are its own arms, not the outer sub's.
    let fa = build_fa("my $cb = sub { my $g = sub { return; }; my $h = sub { 'x' }; return 1 };\nmy $r = $cb->();\nmy $z;");
    let ty = fa.inferred_type_via_bag("$r", Point::new(2, 0));
    assert_eq!(ty, Some(InferredType::Numeric));
}

/// A push's values are read before it lands, a read nested in a value
/// included: `push @a, [@a]` copies `@a` as it was, not through the push
/// it feeds (that read closed to Never). The copy is an escape of `@a`'s
/// elements, and an escape opens every value a read finds past the latest
/// whole value of the place, the pushed copy among them.
#[test]
fn a_push_reads_a_container_nested_in_its_value_before_it_edits() {
    let src = "sub t { my @a = (1); push @a, [@a]; return \\@a }\n";
    let fa = build_fa(src);
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    assert_eq!(format_type_shape(&t), "Sequence<Numeric, Sequence<Numeric|…, unknown…>>");
}

/// Each spelling of "is this value of that class?" says so of what it asked
/// about where it holds.
#[test]
fn every_spelling_of_an_instance_test_narrows_what_it_asks_about() {
    for (test, holds) in [
        ("$x->isa('Foo')", "Foo"),
        ("UNIVERSAL::isa($x, 'Foo')", "Foo"),
        ("UNIVERSAL::isa($x => 'Foo')", "Foo"),
        ("UNIVERSAL::isa $x, 'Foo'", "Foo"),
        ("$x isa Foo", "Foo"),
        ("$x isa 'Foo'", "Foo"),
        ("$x isa __PACKAGE__", "Bar"),
        // As a function it asks what a reference refers to as well.
        ("UNIVERSAL::isa($x, 'ARRAY')", "ArrayRef"),
        // A class of that name, as a method.
        ("$x->isa('ARRAY')", "ARRAY"),
        // A constant's name, whose value is not read here.
        ("$x->isa(FOO)", "unknown"),
    ] {
        let fa = build_fa(&format!("package Bar;\nuse feature 'isa';\nsub f {{ my ($x) = @_;\nif ({test}) {{\n1 }} }}\n"));
        let got = fa.inferred_type_via_bag("$x", Point::new(4, 0)).as_ref().map(crate::model::file_analysis::format_inferred_type);
        assert_eq!(got.as_deref(), Some(holds), "{test}");
    }
}
