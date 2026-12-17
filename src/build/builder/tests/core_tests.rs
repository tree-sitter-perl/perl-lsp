use crate::model::file_analysis::ReceiverPolicy;
use super::*;

#[test]
fn debug_moo_name_refs() {
    let src = std::fs::read_to_string("test_files/frameworks.pl").unwrap();
    let fa = build_fa(&src);
    for r in fa.refs() {
        if r.target_name == "name" || r.target_name == "new" {
            eprintln!(
                "REF: target={} kind={:?} span={:?} resolves_to={:?}",
                r.target_name, r.kind, r.span, r.resolved_symbol()
            );
        }
    }
    for s in fa.symbols() {
        if s.name == "name"
            || (matches!(s.kind, SymKind::HashKeyDef)
                && s.span.start.row > 5
                && s.span.start.row < 25)
        {
            eprintln!(
                "SYM: name={} kind={:?} span={:?} sel_span={:?} detail={:?}",
                s.name, s.kind, s.span, s.selection_span, s.detail
            );
        }
    }
}

/// A Mojo plugin that mints helpers with dynamically-built names — an
/// interpolated loop name (`"get_$name"`), the bare loop var (`$name`),
/// a `.`-concat (`'find_' . $name`), and a lexical-literal name (both
/// bare and interpolated) — must synthesize each concrete helper as a
/// real Method on the app surface. The name enumeration is structural
/// (loop var over a literal `qw` list, lexical assigned a literal);
/// nothing is executed. Each synthesized helper's selection span is the
/// registration `$app->helper(...)` name argument, so goto-def lands on
/// the call site (provenance, rule #9).
#[test]
fn plugin_mojo_helpers_dynamic_loop_names_synthesize() {
    let src = r#"
package MyApp::Plugin::Dyn;
use Mojo::Base 'Mojolicious::Plugin';
sub register {
    my ($self, $app) = @_;
    for my $name (qw(user order invoice)) {
        $app->helper("get_$name" => sub { my ($c) = @_; return 1; });
        $app->helper($name => sub { my ($c) = @_; return 2; });
        $app->helper('find_' . $name => sub { my ($c) = @_; return 3; });
    }
    my $one = 'single';
    $app->helper($one => sub { my ($c) = @_; return 4; });
    $app->helper("mk_$one" => sub { my ($c) = @_; return 5; });
    $app->helper("${one}_x" => sub { my ($c) = @_; return 6; });
}
1;
"#;
    let fa = build_fa(src);
    let mut names: Vec<&str> = fa
        .symbols()
        .iter()
        .filter(|s| matches!(&s.namespace, Namespace::Framework { id } if id == "mojo-helpers"))
        .map(|s| s.name.as_str())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "find_invoice", "find_order", "find_user", "get_invoice", "get_order", "get_user",
            "invoice", "mk_single", "order", "single", "single_x", "user",
        ],
        "every statically enumerable helper name (loop-var interpolation bare \
         and braced, bare loop var, concat, lexical literal) minted as a Method",
    );

    // Each helper is a real Method on the app surface, resolvable from any
    // controller/app via the synthetic-parent edge — same as a literal helper.
    for consumer in ["Mojolicious::Controller", "Mojolicious"] {
        for helper in ["get_order", "find_user", "mk_single"] {
            match fa.resolve_method_in_ancestors(consumer, helper, None) {
                Some(crate::model::file_analysis::MethodResolution::Local { class, .. }) => {
                    assert_eq!(class, crate::model::file_analysis::APP_SURFACE_CLASS);
                }
                other => panic!("{consumer}->{helper} should resolve to the app surface, got {other:?}"),
            }
        }
    }

    // Provenance: the interpolated helper's selection span is the name
    // argument at its own registration site (row 6 = the `"get_$name"`
    // line), NOT some other loop iteration's line — so goto-def lands on
    // the exact `$app->helper("get_$name" => …)` call.
    let get_order = fa
        .symbols()
        .iter()
        .find(|s| s.name == "get_order")
        .expect("get_order synthesized");
    assert_eq!(get_order.selection_span.start.row, 6, "selection span at the registration name");
    assert_eq!(get_order.span.start.row, 6, "extent span at the registration call");
}

/// Nested loops over two literal lists: the cross-product falls out of the
/// same interpolation fold (both loop vars are live in the constant table
/// when the inner body is walked), so `"${verb}_$obj"` mints every
/// verb×obj combination. No dedicated nested-loop machinery.
#[test]
fn plugin_mojo_helpers_nested_loop_cross_product() {
    let src = r#"
package P;
use Mojo::Base 'Mojolicious::Plugin';
sub register {
    my ($self, $app) = @_;
    for my $verb (qw(get set)) {
        for my $obj (qw(user post)) {
            $app->helper("${verb}_$obj" => sub { my ($c) = @_; return 1; });
        }
    }
}
1;
"#;
    let fa = build_fa(src);
    let mut names: Vec<&str> = fa
        .symbols()
        .iter()
        .filter(|s| matches!(&s.namespace, Namespace::Framework { id } if id == "mojo-helpers"))
        .map(|s| s.name.as_str())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["get_post", "get_user", "set_post", "set_user"],
        "nested loops mint the full verb×obj cross-product",
    );
}

/// A variable typed in an outer scope (both a plain `my $x = Foo->new`
/// assignment and a plugin-synthesized route-handler param) keeps its
/// type when captured by a nested closure body — the scope-chain walk
/// ascends through the closure boundary. The plugin case additionally
/// exercises the Mojo::Lite route form with an intermediate
/// default-values hash between the path and the handler sub
/// (`any '/x' => {k => ''} => sub ($c) {...}`): the route-decl query's
/// `@handler` capture must bind the trailing anonymous sub, not the
/// intervening hash — otherwise the param list is empty and no
/// controller type is synthesized (H8-1).
#[test]
fn closure_captured_typed_variable_survives_into_nested_sub() {
    // Plain assignment shape: outer `my $x = Foo->new` captured by an
    // inner `sub { $x->method }`.
    let plain = r#"
package Foo;
sub new { bless {}, shift }
sub method { return 42 }

package main;
my $x = Foo->new;
my $cb = sub {
    $x->method;
};
"#;
    let fa = build_fa(plain);
    // `$x` inside the closure body (row 8) resolves to Foo, same as at
    // its declaration (row 6).
    for (row, col) in [(6usize, 3usize), (8, 4)] {
        let ty = fa.inferred_type_via_bag("$x", Point::new(row, col));
        assert_eq!(
            ty.and_then(|t| t.class_name().map(str::to_string)),
            Some("Foo".to_string()),
            "plain-assignment typed $x should resolve to Foo at {row}:{col}",
        );
    }

    // Plugin-synthesized route param, with an intermediate defaults hash
    // between path and handler — the H8-1 shape.
    let route = r#"
use Mojolicious::Lite -signatures;

any '/*whatever' => {whatever => ''} => sub ($c) {
    $c->render(text => 'ok');
    my $cb = sub ($err) {
        $c->render(data => $err, status => 400);
    };
};
"#;
    let fa = build_fa(route);
    // `$c` in the outer route body (row 4) and inside the nested
    // `->catch`-style closure body (row 6) both resolve to the
    // controller.
    for (row, col) in [(4usize, 4usize), (6, 8)] {
        let ty = fa.inferred_type_via_bag("$c", Point::new(row, col));
        assert_eq!(
            ty.and_then(|t| t.class_name().map(str::to_string)),
            Some("Mojolicious::Controller".to_string()),
            "route-param typed $c should resolve to Mojolicious::Controller at {row}:{col} \
             (intermediate defaults hash must not steal the @handler capture)",
        );
    }
}

/// The honest boundary: a helper name that is NOT statically decidable —
/// a function call (`compute()`), or an interpolation over an unknown
/// variable (`"x_$unknown"`) — synthesizes NOTHING. No guess, no
/// fabricated symbol named `compute` / `x_$unknown`.
#[test]
fn plugin_mojo_helpers_undecidable_name_synthesizes_nothing() {
    let src = r#"
package MyApp::Plugin::Dyn;
use Mojo::Base 'Mojolicious::Plugin';
sub register {
    my ($self, $app) = @_;
    $app->helper(compute() => sub { my ($c) = @_; return 1; });
    $app->helper("x_$unknown" => sub { my ($c) = @_; return 2; });
    $app->helper($runtime => sub { my ($c) = @_; return 3; });
}
1;
"#;
    let fa = build_fa(src);
    let names: Vec<&str> = fa
        .symbols()
        .iter()
        .filter(|s| matches!(&s.namespace, Namespace::Framework { id } if id == "mojo-helpers"))
        .map(|s| s.name.as_str())
        .collect();
    assert!(
        names.is_empty(),
        "undecidable helper names must synthesize nothing, got {names:?}",
    );
}

// ---- varname-based extraction ----

/// Adversarial: every flavor of `foo` access (plain, element, slice,
/// KV slice, arraylen) must canonicalize to the underlying
/// `$foo`/`@foo`/`%foo` Variable symbol — NOT to "$foo" across the
/// board. TSP exposes the container kind via distinct node types
/// (`container_variable`, `slice_container_variable`,
/// `keyval_container_variable`, `arraylen`) + a `hash:`/`array:`
/// field on the parent. Our job is to route each to the correct
/// declared symbol.
#[test]
fn sigil_disambiguation_across_access_forms() {
    let src = "\
my ($foo, @foo, %foo);
$foo;
$foo[0];
$foo{hi};
@foo[0..1];
@foo{qw/hi there/};
$#foo;
%foo[0..1];
%foo{a};
";
    let fa = build_fa(src);

    // Three distinct declarations.
    let decls: std::collections::HashMap<&str, _> = fa
        .symbols()
        .iter()
        .filter(|s| {
            s.kind == SymKind::Variable
                && s.scope == ScopeId(0)
                && matches!(s.name.as_str(), "$foo" | "@foo" | "%foo")
        })
        .map(|s| (s.name.as_str(), s.id))
        .collect();
    assert!(decls.contains_key("$foo"), "missing scalar decl");
    assert!(decls.contains_key("@foo"), "missing array decl");
    assert!(decls.contains_key("%foo"), "missing hash decl");

    // Collect every Variable/ContainerAccess ref, keyed by the line
    // it sits on. Line 0 is the declaration — skip it.
    let mut refs_by_line: std::collections::HashMap<usize, Vec<&str>> = Default::default();
    for r in fa.refs() {
        if !matches!(r.kind, RefKind::Variable | RefKind::ContainerAccess) {
            continue;
        }
        if r.access == AccessKind::Declaration {
            continue;
        }
        refs_by_line
            .entry(r.span.start.row)
            .or_default()
            .push(r.target_name.as_str());
    }

    let expected: &[(usize, &str, &str)] = &[
        (1, "$foo", "$foo"),               // plain scalar
        (2, "$foo[0]", "@foo"),            // array element access
        (3, "$foo{hi}", "%foo"),           // hash element access
        (4, "@foo[0..1]", "@foo"),         // array slice
        (5, "@foo{qw/hi there/}", "%foo"), // hash slice — Perl semantic
        (6, "$#foo", "@foo"),              // arraylen
        (7, "%foo[0..1]", "@foo"),         // KV slice of array (5.20+)
        (8, "%foo{a}", "%foo"),            // KV slice of hash
    ];

    let mut failures: Vec<String> = Vec::new();
    for (line, form, want) in expected {
        let got = refs_by_line.get(line).cloned().unwrap_or_default();
        if got.as_slice() != [*want] {
            failures.push(format!(
                "  line {} `{}` → want [{}], got {:?}",
                line, form, want, got
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "sigil disambiguation failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn braced_var_declaration_names_match_bare_form() {
    // `my ${foo}` is just `my $foo`. Before the varname refactor we
    // stored the declared name as the full node text `${foo}`, so a
    // later `$foo` reference couldn't resolve to it. Now both share
    // the canonical `$foo` name.
    let fa = build_fa("my ${foo} = 1;\n$foo;\n");
    let decls: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Variable && s.name == "$foo")
        .collect();
    assert_eq!(
        decls.len(),
        1,
        "expected one $foo symbol, got {:?}",
        fa.symbols()
            .iter()
            .filter(|s| s.kind == SymKind::Variable)
            .map(|s| &s.name)
            .collect::<Vec<_>>()
    );
}

// ---- Scope tests ----

#[test]
fn test_file_scope() {
    let fa = build_fa("my $x = 1;");
    assert_eq!(fa.scopes.len(), 1);
    assert_eq!(fa.scopes[0].kind, ScopeKind::File);
}

#[test]
fn test_sub_creates_scope() {
    let fa = build_fa("sub foo { my $x = 1; }");
    let sub_scopes: Vec<_> = fa
        .scopes
        .iter()
        .filter(|s| matches!(&s.kind, ScopeKind::Sub { name } if name == "foo"))
        .collect();
    assert_eq!(sub_scopes.len(), 1);
    assert_eq!(sub_scopes[0].parent, Some(ScopeId(0))); // parent is file
}

#[test]
fn test_class_creates_scope() {
    let fa = build_fa("use v5.38;\nclass Point {\n    field $x :param;\n}");
    let class_scopes: Vec<_> = fa
        .scopes
        .iter()
        .filter(|s| matches!(&s.kind, ScopeKind::Class { name } if name == "Point"))
        .collect();
    assert_eq!(class_scopes.len(), 1);
    assert_eq!(class_scopes[0].package, Some("Point".to_string()));
}

#[test]
fn test_package_sets_scope_package() {
    let fa = build_fa("package Foo;\nsub bar { 1 }");
    // The sub scope should inherit package "Foo"
    let sub_scopes: Vec<_> = fa
        .scopes
        .iter()
        .filter(|s| matches!(&s.kind, ScopeKind::Sub { name } if name == "bar"))
        .collect();
    assert_eq!(sub_scopes.len(), 1);
    assert_eq!(sub_scopes[0].package, Some("Foo".to_string()));
}

#[test]
fn test_for_loop_scope() {
    let fa = build_fa("for my $i (1..10) { print $i; }");
    let for_scopes: Vec<_> = fa
        .scopes
        .iter()
        .filter(|s| matches!(&s.kind, ScopeKind::ForLoop { .. }))
        .collect();
    assert_eq!(for_scopes.len(), 1);
    // The variable is the block's: the list reads the names around the loop.
    assert_eq!(for_scopes[0].span.start.column, "for my $i (1..10) ".len());
}

#[test]
fn a_write_in_a_for_list_stands_past_the_loop() {
    let fa = build_fa("sub t { my $a = 1; for my $c ($a = 'x') { print $c } return $a }");
    assert_eq!(fa.sub_return_type_at_arity("t", None), Some(InferredType::String));
}

// ---- Symbol tests ----

#[test]
fn test_variable_symbol() {
    let fa = build_fa("my $x = 1;");
    let vars: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Variable && s.name == "$x")
        .collect();
    assert_eq!(vars.len(), 1);
    if let SymbolDetail::Variable { sigil, decl_kind, .. } = &vars[0].detail {
        assert_eq!(*sigil, '$');
        assert_eq!(*decl_kind, DeclKind::My);
    } else {
        panic!("expected Variable detail");
    }
}

#[test]
fn test_sub_symbol_with_params() {
    let fa = build_fa("sub connect($self, %opts) { }");
    let subs: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Sub && s.name == "connect")
        .collect();
    assert_eq!(subs.len(), 1);
    if let SymbolDetail::Sub {
        params, is_method, ..
    } = &subs[0].detail
    {
        assert!(!is_method);
        assert_eq!(params.len(), 2);
        assert_eq!(params[0].name, "$self");
        assert_eq!(params[1].name, "%opts");
        assert_eq!(params[1].pass, ParamPass::RestNamed);
    } else {
        panic!("expected Sub detail");
    }
}

/// Each signature parameter says how a call reaches it: `$x` by place,
/// `:$name` by name (its default kept), `@rest` the leftover places and
/// `%opts` the leftover pairs.
#[test]
fn signature_params_carry_how_a_call_passes_them() {
    let fa = build_fa("use v5.42;\nsub f($x, :$name, :$age = 3, @rest) {}\nsub g(:$k, %opts) {}\n");
    let params_of = |name: &str| match &fa.symbols().iter().find(|s| s.name == name).unwrap().detail {
        SymbolDetail::Sub { params, .. } => params.iter().map(|p| (p.name.clone(), p.default.clone(), p.pass)).collect::<Vec<_>>(),
        other => panic!("expected Sub detail, got {other:?}"),
    };
    assert_eq!(params_of("f"), vec![
        ("$x".to_string(), None, ParamPass::Positional),
        ("$name".to_string(), None, ParamPass::Named),
        ("$age".to_string(), Some("3".to_string()), ParamPass::Named),
        ("@rest".to_string(), None, ParamPass::RestPositional),
    ]);
    assert_eq!(params_of("g"), vec![
        ("$k".to_string(), None, ParamPass::Named),
        ("%opts".to_string(), None, ParamPass::RestNamed),
    ]);
    let arity = fa.symbols().iter().find(|s| s.name == "f").unwrap().param_arity().unwrap();
    assert_eq!((arity.total, arity.required, arity.variadic), (1, 1, true));
}

#[test]
fn test_legacy_sub_params() {
    let fa = build_fa("sub new {\n    my ($class, %args) = @_;\n}");
    let subs: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Sub && s.name == "new")
        .collect();
    assert_eq!(subs.len(), 1);
    if let SymbolDetail::Sub { params, .. } = &subs[0].detail {
        assert_eq!(params.len(), 2);
        assert_eq!(params[0].name, "$class");
        assert_eq!(params[1].name, "%args");
        assert_eq!(params[1].pass, ParamPass::RestNamed);
    } else {
        panic!("expected Sub detail");
    }
}

#[test]
fn test_package_symbol() {
    let fa = build_fa("package Foo;");
    let pkgs: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Package && s.name == "Foo")
        .collect();
    assert_eq!(pkgs.len(), 1);
}

#[test]
fn test_class_symbol() {
    let fa = build_fa("use v5.38;\nclass Point {\n    field $x :param;\n    field $y :param;\n    method magnitude() { }\n}");
    let classes: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Class && s.name == "Point")
        .collect();
    assert_eq!(classes.len(), 1);
    if let SymbolDetail::Class { fields, parent, .. } = &classes[0].detail {
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].name, "$x");
        assert_eq!(fields[1].name, "$y");
        assert!(fields[0].attributes.contains(&"param".to_string()));
        assert!(parent.is_none());
    } else {
        panic!("expected Class detail");
    }
}

#[test]
fn test_field_symbol() {
    let fa = build_fa("use v5.38;\nclass Point {\n    field $x :param;\n}");
    let fields: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Field)
        .collect();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name, "$x");
}

#[test]
fn test_field_reader_synthesizes_method() {
    let fa = build_fa(
        "use v5.38;\nclass Point {\n    field $x :param :reader;\n    field $y :param;\n}",
    );
    let methods: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Method)
        .collect();
    assert_eq!(
        methods.len(),
        1,
        "got: {:?}",
        methods.iter().map(|m| &m.name).collect::<Vec<_>>()
    );
    assert_eq!(methods[0].name, "x");
}

#[test]
fn test_implicit_self_in_method() {
    // $self is implicitly available in Perl 5.38 method blocks
    let source = "use v5.38;\nclass Point {\n    field $x :param :reader;\n    method magnitude () {\n        $self->x;\n    }\n}\n";
    let fa = build_fa(source);

    // $self should be resolvable as a variable inside the method
    let resolved = fa.resolve_variable("$self", Point::new(4, 8));
    assert!(
        resolved.is_some(),
        "$self should resolve inside method body"
    );
}

#[test]
fn test_implicit_self_type_inference() {
    // $self should be type-inferred to the enclosing class
    let source = "use v5.38;\nclass Point {\n    field $x :param :reader;\n    method magnitude () {\n        $self->x;\n    }\n}\n";
    let fa = build_fa(source);

    // Type inference: $self → Point
    let inferred = fa.inferred_type_via_bag("$self", Point::new(4, 8));
    assert!(inferred.is_some(), "$self type should be inferred");
    match inferred.unwrap() {
        InferredType::ClassName(name) => assert_eq!(name, "Point"),
        InferredType::FirstParam { package } => assert_eq!(package, "Point"),
        other => panic!("expected ClassName or FirstParam, got {:?}", other),
    }
}

#[test]
fn test_invocant_class_survives_nested_hash_access() {
    // A conventional invocant accessed as `$self->{k}` inside a nested block
    // observes HashRef *there*, but the invocant's ClassName lives on the sub
    // scope. Identity must dominate the inner-scope rep projection — no
    // framework needed (Perl method-ness is conventional). Regression: this
    // returned HashRef, so `$self->` completed a lone hash-key item instead
    // of the class's methods.
    let source = "package Widget;\n\
                  sub new { my $class = shift; bless {}, $class }\n\
                  sub helper { my ($self) = @_; return 1; }\n\
                  sub run {\n\
                  \x20   my ($self) = @_;\n\
                  \x20   {\n\
                  \x20       my $x = $self->{flag};\n\
                  \x20       $self->helper;\n\
                  \x20   }\n\
                  }\n";
    let fa = build_fa(source);
    // `$self` at the `$self->helper` call (row 7), inside the nested block,
    // after the `$self->{flag}` read on the previous line.
    let inferred = fa.inferred_type_via_bag("$self", Point::new(7, 8));
    match inferred {
        Some(InferredType::ClassName(name)) => assert_eq!(name, "Widget"),
        Some(InferredType::FirstParam { package }) => assert_eq!(package, "Widget"),
        other => panic!("expected Widget class identity, got {:?}", other),
    }
}

#[test]
fn test_invocant_class_survives_nested_hash_access_use_base() {
    // Same rule for a `use base` class (framework None) — the case Bugzilla's
    // `use base qw(Bugzilla::Object Exporter)` modules hit.
    let source = "package Bug;\n\
                  use base qw(Obj);\n\
                  sub thing { my ($self) = @_; return 1; }\n\
                  sub run {\n\
                  \x20   my ($self) = @_;\n\
                  \x20   if ($self->{error}) {\n\
                  \x20       $self->thing;\n\
                  \x20   }\n\
                  }\n";
    let fa = build_fa(source);
    let inferred = fa.inferred_type_via_bag("$self", Point::new(6, 8));
    match inferred {
        Some(InferredType::ClassName(name)) => assert_eq!(name, "Bug"),
        Some(InferredType::FirstParam { package }) => assert_eq!(package, "Bug"),
        other => panic!("expected Bug class identity, got {:?}", other),
    }
}

#[test]
fn test_genuine_inner_scope_hashref_binding_still_wins() {
    // Guard: identity-over-rep defers only a *rep-observation-only* inner
    // scope. An inner scope that actually BINDS the variable to a hashref
    // (`my $h = { ... }` in a closure) stays authoritative — `scope_binds_
    // variable` returns it immediately rather than falling out to any outer
    // class identity.
    let source = "package P;\n\
                  sub run {\n\
                  \x20   my ($self) = @_;\n\
                  \x20   my $cb = sub {\n\
                  \x20       my $h = { a => 1 };\n\
                  \x20       return $h->{a};\n\
                  \x20   };\n\
                  }\n";
    let fa = build_fa(source);
    // `$h` at its use (row 5, `return $h->{a}`) is the hashref literal.
    let inferred = fa.inferred_type_via_bag("$h", Point::new(5, 14));
    assert!(
        inferred.as_ref().is_some_and(|t| t.is_hash_shaped()),
        "an explicit inner-scope hashref binding must stay hash-shaped, got {:?}",
        inferred
    );
}

#[test]
fn test_self_completion_walks_ancestors_in_fallback() {
    // Untyped `$self` (the fallback path, no bag type — e.g. assigned via
    // `$class->SUPER::new`) must still resolve to the enclosing class AND walk
    // its ancestors, so inherited methods are offered, not just own ones.
    let source = "package Base;\nsub inherited_m { 1 }\npackage Child;\nuse parent -norequire, 'Base';\nsub own_m {\n  my $self = $class->SUPER::new;\n  $self->\n}\n";
    let fa = build_fa(source);
    let names: Vec<String> = fa
        .complete_methods("$self", Point::new(6, 9), None)
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(names.iter().any(|n| n == "own_m"), "own method missing: {names:?}");
    assert!(
        names.iter().any(|n| n == "inherited_m"),
        "inherited (ancestor) method missing from untyped-$self fallback: {names:?}"
    );
}

#[test]
fn test_self_completion_inside_method() {
    // $self-> inside a method should complete with sibling methods
    let source = "use v5.38;\nclass Point {\n    field $x :param :reader;\n    method magnitude () { }\n    method to_string () {\n        $self->;\n    }\n}\n";
    let fa = build_fa(source);

    let candidates = fa.complete_methods("$self", Point::new(5, 14), None);
    let names: Vec<&str> = candidates.iter().map(|c| c.label.as_str()).collect();
    assert!(
        names.contains(&"magnitude"),
        "missing magnitude, got: {:?}",
        names
    );
    assert!(
        names.contains(&"to_string"),
        "missing to_string, got: {:?}",
        names
    );
    assert!(names.contains(&"x"), "missing reader x, got: {:?}", names);
}

#[test]
fn test_field_writer_synthesizes_method() {
    let fa =
        build_fa("use v5.38;\nclass Point {\n    field $label :reader :writer = \"point\";\n}");
    let methods: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Method)
        .map(|s| s.name.clone())
        .collect();
    assert!(
        methods.contains(&"label".to_string()),
        "missing reader, got: {:?}",
        methods
    );
    assert!(
        methods.contains(&"set_label".to_string()),
        "missing writer, got: {:?}",
        methods
    );
}

#[test]
fn test_complete_methods_in_class() {
    let fa = build_fa("use v5.38;\nclass Point {\n    field $x :param :reader;\n    field $y :param;\n    method magnitude() { }\n    method to_string() { }\n}\nmy $p = Point->new(x => 1);\n$p->;\n");
    // $p-> is at line 8, col 4
    let candidates = fa.complete_methods("$p", Point::new(8, 4), None);
    let names: Vec<&str> = candidates.iter().map(|c| c.label.as_str()).collect();
    assert!(names.contains(&"new"), "missing new, got: {:?}", names);
    assert!(
        names.contains(&"magnitude"),
        "missing magnitude, got: {:?}",
        names
    );
    assert!(
        names.contains(&"to_string"),
        "missing to_string, got: {:?}",
        names
    );
    assert!(names.contains(&"x"), "missing reader x, got: {:?}", names);
}

#[test]
fn test_complete_methods_sample_file_layout() {
    // Matches sample.pl: class defined after package main, $p usage at end
    let source = r#"use v5.38;
class Point {
    field $x :param :reader;
    field $y :param;
    method magnitude () { }
    method to_string () { }
}
my $p = Point->new(x => 3, y => 4);
$p->;
"#;
    let fa = build_fa(source);

    // Check type inference resolved $p → Point
    let inferred = fa.inferred_type_via_bag("$p", Point::new(8, 4));
    assert!(inferred.is_some(), "type inference for $p should resolve");

    let candidates = fa.complete_methods("$p", Point::new(10, 4), None);
    let names: Vec<&str> = candidates.iter().map(|c| c.label.as_str()).collect();
    assert!(
        names.contains(&"magnitude"),
        "missing magnitude, got: {:?}",
        names
    );
    assert!(
        names.contains(&"to_string"),
        "missing to_string, got: {:?}",
        names
    );
    assert!(names.contains(&"x"), "missing reader x, got: {:?}", names);
}

#[test]
fn test_complete_methods_class_after_package_main() {
    // Real-world: package main; ... class Point {} ... $p->
    let source = r#"package main;
my $calc = Calculator->new();
1;
use v5.38;
class Point {
    field $x :param :reader;
    field $y :param;
    method magnitude () { }
    method to_string () { }
}
my $p = Point->new(x => 3, y => 4);
$p->;
"#;
    let fa = build_fa(source);

    let candidates = fa.complete_methods("$p", Point::new(11, 4), None);
    let names: Vec<&str> = candidates.iter().map(|c| c.label.as_str()).collect();
    assert!(names.contains(&"new"), "missing new, got: {:?}", names);
    assert!(
        names.contains(&"magnitude"),
        "missing magnitude, got: {:?}",
        names
    );
    assert!(
        names.contains(&"to_string"),
        "missing to_string, got: {:?}",
        names
    );
    assert!(names.contains(&"x"), "missing reader x, got: {:?}", names);
}

#[test]
fn test_complete_methods_flat_class() {
    // class Foo; (no block) — methods follow as siblings, like package
    let source = "use v5.38;\nclass Foo;\nmethod bar () { }\nmethod baz () { }\n";
    let fa = build_fa(source);
    let candidates = fa.complete_methods("Foo", Point::new(3, 0), None);
    let names: Vec<&str> = candidates.iter().map(|c| c.label.as_str()).collect();
    assert!(names.contains(&"bar"), "missing bar, got: {:?}", names);
    assert!(names.contains(&"baz"), "missing baz, got: {:?}", names);
}

#[test]
fn test_goto_def_method_after_package_main() {
    // go-to-def on $p->magnitude() should find the method, not the class
    let source = "package main;\n1;\nuse v5.38;\nclass Point {\n    field $x :param :reader;\n    method magnitude () { }\n}\nmy $p = Point->new(x => 3);\n$p->magnitude();\n";
    let fa = build_fa(source);
    // cursor on `magnitude` in `$p->magnitude()` — line 8, col 5
    let def = fa.find_definition(Point::new(8, 5), None);
    assert!(def.is_some(), "should find definition for magnitude");
    let span = def.unwrap();
    assert_eq!(
        span.start.row, 5,
        "should point to method declaration line, got row {}",
        span.start.row
    );
}

#[test]
fn test_field_reader_goto_def() {
    // go-to-def on $p->x should find the reader method, which points to the field
    let fa = build_fa("use v5.38;\nclass Point {\n    field $x :param :reader;\n    method mag() { }\n}\nmy $p = Point->new(x => 1);\n$p->x;");
    let def = fa.find_definition(Point::new(6, 5), None); // cursor on `x` in `$p->x`
    assert!(def.is_some(), "should find definition for reader method");
    // The reader method's selection_span points to the field declaration
    let span = def.unwrap();
    assert_eq!(span.start.row, 2, "should point to field declaration line");
}

/// NAV (a): goto-def on a method that does NOT exist on a known class
/// must be an honest miss (None), NEVER a confident jump to the
/// `package` decl. The `$self->{email}->method` shape used to over-type
/// the invocant to the enclosing class and then jump to its package
/// line when the method wasn't found — worse than a miss.
#[test]
fn test_goto_def_unknown_method_is_honest_miss_not_package_jump() {
    let source = "package Foo;\nsub new { bless { email => undef }, shift }\nsub to { my $self = shift; $self->{email}->totallyunknownmethod(1); }\n1;\n";
    let fa = build_fa(source);
    // `totallyunknownmethod` starts at row 2, col 43 (after the `->`).
    let def = fa.find_definition(Point::new(2, 48), None);
    assert!(
        def.is_none(),
        "unknown method must return None (honest miss), not jump to package decl; got {:?}",
        def
    );
}

/// NAV regression (iv): goto-def on a typed same-file method still
/// lands on the method declaration via the frozen dispatch edge.
#[test]
fn test_goto_def_typed_same_file_method_resolves() {
    let source = "package Widget;\nsub new { bless {}, shift }\nsub frobnicate { 1 }\nsub run { my $w = Widget->new; $w->frobnicate; }\n1;\n";
    let fa = build_fa(source);
    // `frobnicate` in `$w->frobnicate` — row 3. Find its column.
    let row = 3usize;
    let line = source.lines().nth(row).unwrap();
    let col = line.find("$w->frobnicate").unwrap() + "$w->".len() + 2;
    let def = fa.find_definition(Point::new(row, col), None);
    assert!(def.is_some(), "typed $w->frobnicate must resolve to the decl");
    assert_eq!(
        def.unwrap().start.row,
        2,
        "should land on `sub frobnicate` (row 2)"
    );
}

/// OVER-TYPING PIN: a hash element extracted to a scalar must NOT be
/// typed as the container's class. `my $h = $self->{helper}` carries
/// the value of `$self->{helper}`, whose type is independent of
/// `$self`'s class (Foo). The chain typer used to push a spurious
/// `TypeConstraint $h = Foo` because `$self->{helper}` resolved to
/// `$self`'s class. `$h` must be honest-UNTYPED (no real value type is
/// known), and `$h->do_thing` must be an honest miss — not a
/// confident-wrong jump to a Foo sub.
#[test]
fn test_hash_element_extracted_to_scalar_is_not_container_class() {
    let source = "package Foo;\nsub new { bless {}, shift }\nsub use_it { my $self = shift; $self->{helper} = Helper->new; my $h = $self->{helper}; $h->do_thing(); }\n1;\n";
    let fa = build_fa(source);

    // `$h` is declared on row 2. Probe just past its declaration.
    let line = source.lines().nth(2).unwrap();
    let h_decl_col = line.find("my $h").unwrap();
    let probe = tree_sitter::Point::new(2, h_decl_col + "my $h = $self->{helper}; ".len());

    let ty = fa.inferred_type_via_bag("$h", probe);
    assert!(
        !matches!(ty, Some(InferredType::ClassName(ref c)) if c == "Foo"),
        "$h must NOT be typed as the container's class Foo; got {:?}",
        ty
    );

    // goto-def on `$h->do_thing` must be an honest miss, never a jump
    // to a Foo sub.
    let do_thing_col = line.rfind("do_thing").unwrap();
    let def = fa.find_definition(tree_sitter::Point::new(2, do_thing_col + 1), None);
    assert!(
        def.is_none(),
        "$h->do_thing must be an honest miss, not a confident jump to a Foo sub; got {:?}",
        def
    );
}

/// A4 end-to-end (Step 3 consume join): a typed write into a slot, extracted
/// to a scalar, types the scalar via its `Holds` member — so a method call on it
/// resolves. Helper is defined here so resolution can complete (contrast the
/// honest-miss pin above, where it isn't).
#[test]
fn slot_type_write_then_extract_resolves_method() {
    let source = "package Helper;\nsub new { bless {}, shift }\nsub do_thing { 1 }\npackage Foo;\nsub new { bless {}, shift }\nsub use_it { my $self = shift; $self->{helper} = Helper->new; my $h = $self->{helper}; $h->do_thing(); }\n1;\n";
    let fa = build_fa(source);
    let line = source.lines().nth(5).unwrap();

    let probe = tree_sitter::Point::new(
        5,
        line.find("my $h").unwrap() + "my $h = $self->{helper}; ".len(),
    );
    let ty = fa.inferred_type_via_bag("$h", probe);
    // The slot is open (`Helper|…`): the class is its one known arm.
    assert_eq!(
        ty.as_ref().and_then(|t| match t.receiver_arms() { [one] => one.class_name(), _ => None }),
        Some("Helper"),
        "$h must type as Helper via the consumed slot value; got {:?}",
        ty
    );

    // An open receiver freezes no single edge; navigation reads its known
    // class through the receiver answer (goto-def resolves via the index).
    let call = fa.refs().iter().find(|r| r.target_name == "do_thing").expect("call ref");
    assert_eq!(
        fa.receiver_classes(call, None, crate::model::file_analysis::ReceiverPolicy::Navigate).hoped(),
        Some("Helper"),
        "$h->do_thing must dispatch on Helper"
    );
}


#[test]
fn test_use_symbol() {
    let fa = build_fa("use Foo::Bar;");
    let modules: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Module)
        .collect();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].name, "Foo::Bar");
}

/// The depth gate: a CST past `MAX_CST_DEPTH` gets NO analysis and SAYS SO
/// via a `cst-too-deep` diagnostic. Ordinary files far below the cap are
/// untouched.
///
/// The gate no longer stands between the walk and a stack overflow — the walk
/// is iterative, and `deep_file_gets_a_real_analysis` pins that a file well
/// past the old overflow depth is analyzed for real. What is pinned here is
/// the honest-degradation contract for input past the sanity bound.
#[test]
fn depth_gate_degrades_honestly() {
    let over = crate::build::builder::pipeline::MAX_CST_DEPTH + 10;
    let deep = format!("my $x =\n{}1{};\n1;\n", "[".repeat(over), "]".repeat(over));
    let fa = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || build_fa(&deep))
        .expect("spawn")
        .join()
        .expect("the gate must screen this without overflowing");
    assert!(fa.symbols().is_empty(), "gated file must carry no symbols");
    assert!(fa.refs().is_empty(), "gated file must carry no refs");
    assert_eq!(fa.plugin.diagnostics.len(), 1);
    let d = &fa.plugin.diagnostics[0];
    assert_eq!(d.code, "cst-too-deep");
    assert!(
        d.message.contains("analysis skipped"),
        "diagnostic must state the skip: {}",
        d.message
    );

    // Control: same shape under the cap analyzes normally.
    let shallow = "my $x = [[1]];\nsub greet { 1 }\n";
    let fa = build_fa(shallow);
    assert!(fa.plugin.diagnostics.is_empty());
    assert!(fa.symbols().iter().any(|s| s.name == "greet"));
}

/// The point of the iterative walk: a file far deeper than the recursive
/// descent could survive gets a REAL analysis, not the degraded one.
///
/// 4,000 nested `[` is ~2.2× the depth at which the recursive walk aborted
/// (measured: real analysis at 1,803, fatal stack overflow by 2,503, release
/// build, 2 MiB stack). Base-verify by reverting to the recursive walk — the
/// abort is a process abort, not a test failure, so a green run here is only
/// meaningful because that abort is what it replaced.
///
/// Runs on a 2 MiB stack explicitly, matching a rayon worker: the harness's
/// own thread size is not something this test should depend on.
#[test]
fn deep_file_gets_a_real_analysis() {
    const NEST: usize = 4_000;
    let src = format!("my $deep =\n{}42{};\nsub marker {{ 7 }}\n", "[".repeat(NEST), "]".repeat(NEST));
    let fa = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || build_fa(&src))
        .expect("spawn")
        .join()
        .expect("the walk must not overflow the stack");

    assert!(
        fa.plugin.diagnostics.iter().all(|d| d.code != "cst-too-deep"),
        "a file this deep must be analyzed, not refused: {:?}",
        fa.plugin.diagnostics
    );
    // Real analysis means the walk reached BOTH ends of the file: the
    // declaration before the deep literal and the sub after it.
    assert!(
        fa.symbols().iter().any(|s| s.name == "marker"),
        "the sub after the deep literal must be reached"
    );
    assert!(
        fa.refs().iter().any(|r| r.target_name == "$deep"),
        "the declaration before the deep literal must emit its ref"
    );
}


/// The two walks agree, over every Perl file checked into the repo.
///
/// This is the landed half of the equivalence proof. The other half is the
/// whole-suite sweep — `PERL_LSP_WALK_EQUIV=1 cargo test` re-builds every file
/// any test touches both ways — which covers far more visitor arms but has to
/// be asked for. This one runs by default, so the recursive descent stays
/// exercised and cannot quietly rot into something that no longer agrees.
///
/// Compared as serde projections rather than bincode bytes: `HashMap`
/// iteration order differs between two builds in one thread, and would report
/// differences that are not there. See `walk::assert_walks_agree`.
#[test]
fn walk_equivalence_over_repo_fixtures() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect_perl_files(root, &mut files, 0);
    assert!(
        files.len() > 50,
        "expected the repo's fixture corpus, found {} files",
        files.len()
    );

    let mut compared = 0usize;
    for path in &files {
        let Ok(src) = std::fs::read(path) else { continue };
        let tree = {
            let mut p = tree_sitter::Parser::new();
            p.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
            match p.parse(&src, None) {
                Some(t) => t,
                None => continue,
            }
        };
        // The deep fixtures are past what the recursive walk can survive at
        // all — that is the point of them, and `deep_file_gets_a_real_analysis`
        // is where they are covered.
        if crate::build::builder::pipeline::cst_depth(&tree) > 256 {
            continue;
        }
        let plugins = crate::build::plugin::default_plugin_registry();
        let iterative =
            crate::build::builder::walk::with_walk_mode(false, || {
                build_with_plugins(&tree, &src, plugins.clone())
            });
        let recursive =
            crate::build::builder::walk::with_walk_mode(true, || {
                build_with_plugins(&tree, &src, plugins.clone())
            });
        crate::build::builder::walk::assert_walks_agree(&iterative, || recursive);
        compared += 1;
    }
    assert!(compared > 50, "only {} files actually compared", compared);
}

fn collect_perl_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>, depth: usize) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            // `target/` is build output and `gold-corpus/local/` is the CPAN
            // substrate — neither is this repo's source, and both are huge.
            if name == "target" || name == "local" || name == ".git" {
                continue;
            }
            collect_perl_files(&path, out, depth + 1);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("pm") | Some("pl") | Some("t")
        ) {
            out.push(path);
        }
    }
}

// ---- builtin call keyword refs (rule 7) ----

/// A builtin call's keyword gets its own ref, bound to CORE. Without it,
/// `ref_at` at an invocant-position builtin (`shift->SUPER::new`) fell
/// through to the ENCLOSING MethodCall: goto-def answered the method from
/// a token nobody minted while references answered nothing — the
/// projection disagreement the consistency net carried as its KNOWN pair.
/// CORE (the namespace Perl itself gives builtins) keeps the identity from
/// ever cross-linking to a user sub of the same name, and rename declines
/// it: the language owns the name.
#[test]
fn builtin_call_keyword_gets_a_core_bound_ref() {
    let src = "my @x = (1);\nmy $a = shift @x;\nshift(@x)->foo;\nmy $u = uc($a);\nmy $t = time;\n";
    let fa = build_fa(src);
    let core_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| {
            matches!(r.kind, RefKind::FunctionCall) && r.resolved_package() == Some("CORE")
        })
        .map(|r| (r.target_name.as_str(), r.span.start.row, r.span.start.column))
        .collect();
    for want in [("shift", 1, 8), ("shift", 2, 0), ("uc", 3, 8), ("time", 4, 8)] {
        assert!(
            core_refs.contains(&want),
            "missing CORE-bound builtin ref {want:?}; got {core_refs:?}",
        );
    }

    // Narrowest-span (rule 7's tiebreaker): the invocant-position cursor
    // now resolves the BUILTIN, not the enclosing method call.
    let r = fa.ref_at(Point { row: 2, column: 2 }).expect("ref at invocant");
    assert_eq!(r.target_name, "shift", "invocant cursor claims the builtin: {:?}", r.kind);

    // And a builtin is not renameable — prepareRename must refuse rather
    // than offer to rewrite the language's own vocabulary.
    assert!(
        fa.rename_kind_at(Point { row: 2, column: 2 }, None).is_none(),
        "a CORE-bound builtin call must not mint a rename kind",
    );
}

#[test]
fn bare_block_is_a_lexical_scope() {
    let src = "my $x = 1;\n{\n    my $x = 2;\n    print $x;\n}\nprint $x;\n";
    let fa = build_fa(src);
    let outer = fa.resolve_variable("$x", Point::new(0, 3)).expect("outer decl").id;
    let inner = fa.resolve_variable("$x", Point::new(3, 10)).expect("inner decl").id;
    assert_ne!(outer, inner);
    assert_ne!(fa.symbol(outer).scope, fa.symbol(inner).scope, "block must mint its own scope");
    let bound = |row: usize, col: usize| {
        fa.refs()
            .iter()
            .find(|r| r.target_name == "$x" && matches!(r.kind, RefKind::Variable) && r.span.start == Point::new(row, col))
            .and_then(|r| r.resolved_symbol())
    };
    assert_eq!(bound(3, 10), Some(inner), "use inside the block binds to the block's decl");
    assert_eq!(bound(5, 6), Some(outer), "use after the block binds to the outer decl again");
}

#[test]
fn shift_consumes_the_argument_window() {
    let src = "package Foo;\nuse parent 'Bar';\nsub greet {\n    my $self = shift;\n    my $name = shift;\n    my $other = $_[0];\n    shift if $name;\n    my $late = $_[0];\n    return $name;\n}\nsub anon { my $s = shift; my $cb = sub { my $x = shift; $x }; $s }\n1;\n";
    let fa = build_fa(src);
    let class = |var: &str, row: usize| {
        fa.inferred_type_via_bag(var, Point::new(row, 60)).and_then(|t| t.class_name().map(str::to_string))
    };
    assert_eq!(class("$self", 3).as_deref(), Some("Foo"));
    assert_eq!(class("$name", 4), None, "the second shift is arg 1, not the invocant");
    assert_eq!(class("$other", 5), None, "$_[0] after two shifts is arg 2");
    assert_eq!(class("$late", 7), None, "a conditional shift opens the window");
    assert_eq!(class("$s", 10).as_deref(), Some("Foo"));
    assert_eq!(class("$x", 10), None, "an anon sub has its own @_");
    assert_eq!(fa.sub_return_type_at_arity("greet", None), Some(InferredType::Unknown), "greet returns arg 1, not Foo");
}

/// A sub body shares its Sub scope whether the sub is named or anonymous:
/// `my ($c) = @_` in a callback and `my ($s) = @_` in a named sub sit at
/// the same depth, so every parameter-anchored fact reads them the same
/// way. An anonymous body that opened its own Block scope put its
/// parameters one level deeper than a named sub's.
#[test]
fn anonymous_and_named_sub_bodies_share_their_sub_scope() {
    let fa = build_fa("my $cb = sub { my ($c) = @_; 1 };\nsub named { my ($s) = @_; 1 }\n");
    let scope_kind_of = |var: &str| {
        let sym = fa
            .symbols()
            .iter()
            .find(|s| s.name == var && matches!(s.kind, SymKind::Variable))
            .unwrap_or_else(|| panic!("{var} declared"));
        fa.scopes[sym.scope.0 as usize].kind.clone()
    };
    assert_eq!(scope_kind_of("$c"), ScopeKind::Sub { name: "(anon)".into() });
    assert_eq!(scope_kind_of("$s"), ScopeKind::Sub { name: "named".into() });
    assert!(
        !fa.scopes.iter().any(|s| matches!(s.kind, ScopeKind::Block)),
        "no Block scope for either body: {:?}",
        fa.scopes.iter().map(|s| &s.kind).collect::<Vec<_>>()
    );
}

/// Corinna `field` attributes reach the closed flag set through Perl's own
/// spelling table (`conventions::field_attribute_flag`), the way a pack's
/// reach it through `TryFrom<&str>`; the synthesis reads the flags, and a
/// spelling with no declaration fact stays display text.
#[test]
fn corinna_field_attributes_become_symbol_flags() {
    let fa = build_fa(
        "use v5.38;\nclass Point {\n    field $x :param :reader;\n    field $y :accessor :Foo;\n    field $z;\n}\n",
    );
    let flags_of = |name: &str| {
        fa.symbols()
            .iter()
            .find(|s| s.name == name && matches!(s.kind, SymKind::Field))
            .unwrap_or_else(|| panic!("{name} declared"))
            .flags
    };
    assert_eq!(flags_of("$x"), SymbolFlags::PARAM | SymbolFlags::READER);
    assert_eq!(flags_of("$y"), SymbolFlags::WRITER, ":accessor is a writer; :Foo mints no flag");
    assert_eq!(flags_of("$z"), SymbolFlags::empty());
    assert!(SymbolFlags::try_from("nonsense").is_err(), "an unknown spelling is an error, never a silent skip");
    assert_eq!(SymbolFlags::try_from("static").unwrap(), SymbolFlags::STATIC);
}

/// A callable's body scope names its owner, and each parameter carries the
/// token that binds it — both minted where the walk reads them, so the
/// binding-site and enclosing-callable questions are lookups, not scans.
#[test]
fn scopes_own_their_callable_and_params_carry_their_binding_site() {
    let fa = build_fa("sub named ($x, $y) { 1 }\nmy $cb = sub {\n    my ($c, $arg) = @_;\n    my $z = shift;\n    1;\n};\nsub old { my $s = shift; 1 }\n");
    let sub = |name: &str| {
        fa.symbols().iter().find(|s| s.name == name && matches!(s.kind, SymKind::Sub)).unwrap_or_else(|| panic!("{name}"))
    };
    let params_of = |name: &str| match &sub(name).detail {
        SymbolDetail::Sub { params, .. } => params.clone(),
        _ => panic!("{name} has params"),
    };
    // Signature params bind at their own token.
    let named = params_of("named");
    assert_eq!(named[0].binding_site, Some(Point { row: 0, column: 11 }));
    assert_eq!(named[1].binding_site, Some(Point { row: 0, column: 15 }));
    // `my (...) = @_` binds at the declared variable's token.
    let anon = params_of("(anon)");
    assert_eq!(anon[0].name, "$c");
    assert_eq!(anon[0].binding_site, Some(Point { row: 2, column: 8 }));
    assert_eq!(anon[1].binding_site, Some(Point { row: 2, column: 12 }));
    // `my $s = shift` binds at `$s`.
    assert_eq!(params_of("old")[0].binding_site, Some(Point { row: 6, column: 13 }));
    // Every callable's body scope owns it; the model twin reads through it.
    for name in ["named", "(anon)", "old"] {
        let owner = sub(name).id;
        let body = fa.scopes.iter().find(|s| s.owner == Some(owner)).unwrap_or_else(|| panic!("{name} body scope"));
        assert!(matches!(body.kind, ScopeKind::Sub { .. }));
        let first = params_of(name)[0].clone();
        assert_eq!(fa.binding_site_of(&first.name, body.id), first.binding_site);
    }
    assert_eq!(fa.enclosing_callable_at(Point { row: 3, column: 4 }).map(|s| s.name.as_str()), Some("(anon)"));
    assert!(fa.enclosing_callable_at(Point { row: 1, column: 0 }).is_none(), "top-level code has no callable");
}

/// A 120-step fluent chain builds on a 256 KiB stack — about 50
/// debug-build hops of raw recursion.
#[test]
fn a_fluent_chain_deeper_than_the_stack_builds() {
    let mut src = String::from(
        "package P;\nsub new { my $c = shift; return bless {}, $c }\n\
         sub step { my $s = shift; return $s }\npackage main;\nmy $r = P->new",
    );
    for _ in 0..120 {
        src.push_str("->step");
    }
    src.push_str(";\n");
    let steps = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let fa = build_fa(&src);
            fa.refs().iter().filter(|r| r.target_name == "step").count()
        })
        .expect("spawn")
        .join()
        .expect("a deep chain must not overflow the stack");
    assert_eq!(steps, 120);
}

/// Reading every receiver in one pass shares answers across refs. Each
/// must equal what a lone resolution of that ref answers, asked last first
/// from an empty memo, including through return-type cycles and chains past
/// the depth cap.
#[test]
fn pass_sharing_matches_lone_resolutions() {
    let mut srcs = vec![String::from(
        "package A; sub new { bless {}, shift } sub foo { my $s = shift; return $s->bar->foo } sub bar { my $s = shift; return $s->foo->bar }\npackage main; my $x = A->new->foo->bar->foo; my $y = A->new->bar->foo->bar->foo;\n",
    )];
    for n in [10usize, 140, 300] {
        let mut s = String::from("package P;\nsub new { my $c = shift; return bless {}, $c }\nsub step { my $s = shift; return $s }\nsub other { my $s = shift; return Q->new }\npackage Q; sub new { bless {}, shift } sub step { my $s = shift; return $s->other } sub other { P->new }\npackage main;\nmy $r = P->new");
        for i in 0..n {
            s.push_str(if i % 7 == 3 { "->other" } else { "->step" });
        }
        s.push_str(";\n");
        srcs.push(s);
    }
    for src in srcs {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || {
                let fa = build_fa(&src);
                let sites: Vec<&Ref> = fa.refs().iter().filter(|r| r.member_site().is_some()).collect();
                let lone: Vec<Option<String>> = sites
                    .iter()
                    .rev()
                    .map(|r| fa.receiver_classes(r, None, ReceiverPolicy::Navigate).single().map(str::to_string))
                    .collect();
                let shared: Vec<Option<String>> = {
                    let _pass = fa.query_pass(None);
                    let mut forward: Vec<Option<String>> = sites
                        .iter()
                        .map(|r| fa.receiver_classes(r, None, ReceiverPolicy::Navigate).single().map(str::to_string))
                        .collect();
                    forward.reverse();
                    forward
                };
                assert_eq!(shared, lone);
                let checked = sites.len();
                assert!(checked > 0);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

fn implicit_globals(fa: &FileAnalysis) -> Vec<(String, Option<String>, usize)> {
    fa.symbols()
        .iter()
        .filter(|s| matches!(s.detail, SymbolDetail::Variable { decl_kind: DeclKind::Implicit, .. }))
        .map(|s| (s.name.clone(), s.package.clone(), s.selection_span.start.row))
        .collect()
}

/// #116: an undeclared variable is a package global. One symbol per
/// `(package, name)`, anchored at the first use, with every use — bare and
/// qualified — bound to it; special variables never mint one.
#[test]
fn undeclared_variable_mints_one_implicit_global_per_package() {
    let src = "$a = 1;\n$a = 2;\n$abel = 3;\nprint \"$a $_ $0 $ENV{X} $main::abel\";\npackage Foo;\n$abel = 4;\n";
    let fa = build_fa(src);
    let mut globals = implicit_globals(&fa);
    globals.sort();
    assert_eq!(
        globals,
        vec![
            ("$a".to_string(), Some("main".to_string()), 0),
            ("$abel".to_string(), Some("Foo".to_string()), 5),
            ("$abel".to_string(), Some("main".to_string()), 2),
        ],
    );
    let main_abel = fa
        .symbols()
        .iter()
        .find(|s| s.name == "$abel" && s.package.as_deref() == Some("main"))
        .unwrap()
        .id;
    let bound_rows: Vec<usize> = fa
        .refs()
        .iter()
        .filter(|r| r.resolved_symbol() == Some(main_abel))
        .map(|r| r.span.start.row)
        .collect();
    assert_eq!(bound_rows, vec![2, 3], "the bare use and `$main::abel`");
    let a_uses = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "$a" && r.resolved_symbol().is_some())
        .count();
    assert_eq!(a_uses, 3);
}

/// `${name}` is `$name` — in code and in a string — so it binds the same
/// global, and rename rewrites inside the braces (a lexical's too).
#[test]
fn braced_spelling_is_the_same_variable() {
    let src = "$abel = 1;\nprint \"${abel}s\", ${abel};\nmy $x = 2;\nprint \"${x}y\";\n";
    let fa = build_fa(src);
    assert_eq!(implicit_globals(&fa), vec![("$abel".to_string(), Some("main".to_string()), 0)]);
    let abel = fa.symbols().iter().find(|s| s.name == "$abel").unwrap().id;
    let bound = fa.refs().iter().filter(|r| r.resolved_symbol() == Some(abel)).count();
    assert_eq!(bound, 3, "the bare use and both braced spellings");

    let edits = fa.rename_at(Point::new(2, 4), "$why").unwrap();
    let mut cols: Vec<(usize, usize, usize)> =
        edits.iter().map(|(s, _)| (s.start.row, s.start.column, s.end.column)).collect();
    cols.sort();
    assert_eq!(cols, vec![(2, 4, 5), (3, 9, 10)], "only the name token; braces survive");
    assert!(edits.iter().all(|(_, t)| t == "why"));
}

/// A symbolic reference to a constant name is the package variable it
/// names: a literal (`${"abel"}`) or a single-literal fold (`${$n}`), in
/// the package in force. It never reaches a lexical of the same name, and a
/// computed name binds nothing.
#[test]
fn symbolic_reference_to_a_constant_name_is_the_global() {
    let src = "$abel = 1;\nmy $n = 'abel';\n{ my $abel = 2; print ${\"abel\"}, ${$n}, ${\"ab$n\"}; }\nfor my $v ('abel', 'cain') { print ${$v} }\npackage Foo;\nour @q;\nprint @{\"q\"}, @{\"main::abel\"};\n";
    let fa = build_fa(src);
    let bound_to = |name: &str, pkg: &str| {
        let id = fa
            .symbols()
            .iter()
            .find(|s| {
                s.name == name
                    && s.package.as_deref() == Some(pkg)
                    && matches!(s.detail, SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_global())
            })
            .unwrap_or_else(|| panic!("{name} in {pkg}"))
            .id;
        let mut sites: Vec<(usize, usize)> = fa
            .refs()
            .iter()
            .filter(|r| r.resolved_symbol() == Some(id))
            .map(|r| (r.span.start.row, r.span.start.column))
            .collect();
        sites.sort();
        sites
    };
    assert_eq!(
        bound_to("$abel", "main"),
        vec![(0, 0), (2, 25), (2, 35), (3, 37)],
        "literal, fold and loop fold — not the lexical",
    );
    assert_eq!(bound_to("@q", "Foo"), vec![(5, 4), (6, 9)]);
    let folded_from = |at: Point, target: &str| {
        fa.refs()
            .iter()
            .find(|r| r.span.start == at && r.target_name == target)
            .unwrap()
            .folded_from
            .map(|s| (s.start.row, s.start.column))
    };
    assert_eq!(folded_from(Point::new(2, 35), "$main::abel"), Some((1, 9)), "rename source is the literal");
    // A fold with several values names each one, with no single rename source.
    assert_eq!(folded_from(Point::new(3, 37), "$main::cain"), None);
}

/// A deref's element/slice/`$#` access visits its operand: the variable
/// and the call inside get their refs (rename reaches them), the access
/// itself names no variable, and a constant name is the package aggregate.
#[test]
fn deref_container_access_visits_its_operand() {
    let src = "our @abel;\nmy $x = [];\nprint $$x[0], ${$x}[0], @$x[1], @{$x}{a}, %$x{a}, $$x{k}, $#$x, $#{$x};\nprint ${Foo->bar}[0], $#{Foo->bar}, ${\"abel\"}[0], $#{\"abel\"};\n";
    let fa = build_fa(src);
    assert!(implicit_globals(&fa).is_empty(), "{:?}", implicit_globals(&fa));
    let x = fa.symbols().iter().find(|s| s.name == "$x").unwrap().id;
    let x_uses = fa.refs().iter().filter(|r| r.resolved_symbol() == Some(x) && r.span.start.row == 2).count();
    assert_eq!(x_uses, 8, "every deref of `$x`");
    let bars = fa.refs().iter().filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "bar").count();
    assert_eq!(bars, 2, "the call inside each braced deref");
    let abel = fa.symbols().iter().find(|s| s.name == "@abel").unwrap().id;
    let abel_cols: Vec<usize> = fa
        .refs()
        .iter()
        .filter(|r| r.resolved_symbol() == Some(abel) && r.span.start.row == 3)
        .map(|r| r.span.start.column)
        .collect();
    assert_eq!(abel_cols, vec![39, 54], "each literal names `@main::abel`");
}

/// A declared variable never mints a global, and `use vars` declares.
#[test]
fn declared_variables_mint_no_implicit_global() {
    let src = "my $x = 1;\nour $y = 2;\nuse vars qw($v @w);\nfor my $i (1) { print $i }\nprint $x, $y, $v, @w;\n";
    let fa = build_fa(src);
    assert!(implicit_globals(&fa).is_empty(), "{:?}", implicit_globals(&fa));
    let v = fa.symbols().iter().find(|s| s.name == "$v").expect("use vars declares $v");
    assert!(matches!(v.detail, SymbolDetail::Variable { decl_kind: DeclKind::Our, .. }));
    assert_eq!(v.selection_span.start, tree_sitter::Point::new(2, 12));
}

/// The outline shows an undeclared global (it used to come back empty).
#[test]
fn outline_lists_undeclared_global() {
    let fa = build_fa("$a = 1;\n$a = 2;\nprint \"$a\";\n");
    let outline = fa.document_symbols();
    assert_eq!(outline.len(), 1);
    assert_eq!(outline[0].name, "$a");
    assert_eq!(outline[0].detail.as_deref(), Some("global"));
}

/// `our` is lexically scoped: a bare use after `package main;` still names
/// the earlier `our $v` of `package Foo;`, so it is no implicit global.
#[test]
fn our_from_an_earlier_package_is_not_an_implicit_global() {
    let fa = build_fa("package Foo;\nour $version = 1;\npackage main;\nprint $version;\n");
    assert!(implicit_globals(&fa).is_empty(), "{:?}", implicit_globals(&fa));
}

/// Perl names its constructor by convention; the builder reads the
/// convention where it mints the callable, and a `requires` marker is a
/// contract, so consumers ask the symbol for both.
#[test]
fn a_perl_constructor_and_a_requires_marker_are_flags() {
    use crate::model::file_analysis::SymbolFlags;
    let fa = build_fa("package R; use Moo::Role; requires 'fetch';\npackage C; sub new { bless {}, shift } sub newer {}\n");
    let flags = |name: &str| fa.symbols().iter().find(|s| s.name == name).unwrap().flags;
    assert!(fa.symbols().iter().find(|s| s.name == "new").unwrap().is_constructor());
    assert!(!flags("newer").contains(SymbolFlags::CONSTRUCTOR));
    assert!(flags("fetch").contains(SymbolFlags::CONTRACT));
}

fn param_names(fa: &FileAnalysis, sub: &str) -> Vec<String> {
    let sym = fa.symbols().iter().find(|s| s.name == sub).expect("sub");
    match &sym.detail {
        SymbolDetail::Sub { params, .. } => params.iter().map(|p| p.name.clone()).collect(),
        other => panic!("{other:?}"),
    }
}

/// A statement that leaves `@_` alone consumes no argument, so the
/// unpack after it still binds the next one (Moo's `import`:
/// `my $target = caller; my $class = shift;`). One that reads or hands on
/// `@_` ends the preamble.
#[test]
fn args_untouched_statements_do_not_end_the_unpack() {
    let fa = build_fa(
        "package Moo;\n\
         sub import { my $target = caller; my $class = shift; $class->make_class($target); }\n\
         sub make_class { 1 }\n\
         sub counted { my $n = scalar(@_); my $x = shift; }\n\
         sub handed { &other; my $x = shift; }\n\
         sub guarded { return unless defined $_[0]; my $x = shift; }\n",
    );
    assert_eq!(param_names(&fa, "import"), ["$class"]);
    assert!(fa.is_receiver_at("$class", Point::new(1, 60)), "the conventional invocant name settles it as the receiver");
    assert!(param_names(&fa, "counted").is_empty(), "`@_` read: the preamble ends");
    assert!(param_names(&fa, "handed").is_empty(), "`&other;` hands `@_` on");
    assert!(param_names(&fa, "guarded").is_empty(), "`$_[0]` read");
}

/// A special variable binds like any global, but Perl owns its name: its
/// uses are one identity, and rename declines it.
#[test]
fn special_variables_bind_but_never_rename() {
    let fa = build_fa("sub f { my $x = shift; print @_, $_[0]; for (@_) { print $_ } }\n");
    let at = |needle: &str, nth: usize| {
        let src = "sub f { my $x = shift; print @_, $_[0]; for (@_) { print $_ } }\n";
        let col = src.match_indices(needle).nth(nth).unwrap().0 + 1;
        tree_sitter::Point::new(0, col)
    };
    assert!(fa.rename_at(at("@_", 0), "args").is_none());
    assert!(fa.rename_at(at("$_ ", 0), "it").is_none());
    assert_eq!(fa.find_references(at("@_", 0), None).len(), 3, "both `@_` and `$_[0]` name `@_`");
    assert!(implicit_globals(&fa).is_empty(), "a special variable is a mention, not this file's global");
}
