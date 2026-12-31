//! How a call to a sub of the file ends, inferred from its body, and the
//! joins whose paths run past such a call (`docs/adr/cfg-tier.md` §Effects).

use super::*;
use crate::model::witnesses::{
    BagContext, Ends, ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment,
};

fn sub_id(fa: &FileAnalysis, name: &str) -> SymbolId {
    fa.symbols().iter().find(|s| s.name == name && matches!(s.kind, SymKind::Sub)).unwrap_or_else(|| panic!("sub {name}")).id
}

fn ends_of(fa: &FileAnalysis, name: &str) -> Ends {
    fa.symbol_ends(sub_id(fa, name))
}

/// The registry's own answer for `att`, before any public wrapper reads
/// "nothing" as the top.
fn raw_effects(fa: &FileAnalysis, att: &WitnessAttachment) -> ReducedValue {
    let ctx = BagContext {
        file: None,
        asked_in: None,
        scopes: &fa.scopes,
        symbols: fa.symbols(),
        pack: &Default::default(),
        imports: &fa.imports,
        index: crate::model::witnesses::IndexReads::new(None),
        package_parents: &fa.packages,
        rails: &fa.plugin.rails,
        containers: &[],
        plugin_code: crate::model::file_analysis::PluginCode::NONE,
        stands_in: None,
        row_of: None,
        equations: None,
        lattice: crate::model::conventions::lattice_for(&fa.language),
        member_spaces: crate::model::conventions::member_spaces_for(&fa.language),
        variable_holds: crate::model::conventions::conventions_of(&fa.language).variable_holds,
        iteration: &crate::model::conventions::conventions_of(&fa.language).iteration,
    };
    let q = ReducerQuery::new(att, Some(&ctx));
    ReducerRegistry::with_defaults().query(&fa.witnesses, &q)
}

/// A sub of the file that dies narrows past a call to it, as `die` does.
#[test]
fn a_local_die_helper_narrows_past_its_call() {
    let fa = build_fa(
        "sub fatal { my ($m) = @_; die $m }\nsub f {\nmy ($c) = @_;\nmy $x = $c ? Foo->new : undef;\nfatal('no') unless defined $x;\nreturn $x;\n}\n",
    );
    assert_eq!(ends_of(&fa, "fatal"), Ends::UNWINDS);
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 0)), Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

/// A sub of the file named like a dying builtin but that comes back is no
/// leave: past its call the value coming in stands.
#[test]
fn a_local_croak_that_returns_narrows_nothing() {
    let fa = build_fa(
        "sub croak { warn @_ }\nsub f {\nmy ($c) = @_;\nmy $x = $c ? Foo->new : undef;\ncroak('no') unless defined $x;\nreturn $x;\n}\n",
    );
    assert!(ends_of(&fa, "croak").contains(Ends::COMPLETES));
    let foo = InferredType::ClassName(ObjectOf::exactly("Foo"));
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 0)), Some(InferredType::Optional(Box::new(foo))));
}

/// A write on a path that runs into a call that never comes back reaches
/// no join.
#[test]
fn a_write_before_a_dying_call_reaches_no_join() {
    let fa = build_fa("sub fatal { die 'x' }\nsub f {\nmy ($c) = @_;\nmy $x = 1;\nif ($c) { $x = 'a'; fatal() }\nreturn $x;\n}\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 0)), Some(InferredType::Numeric));
}

/// A wrapper ends as what it calls does, through any number of hops.
#[test]
fn a_wrapper_of_a_dying_sub_does_not_come_back() {
    let fa = build_fa("sub fatal { die 'x' }\nsub wrap { fatal() }\nsub f {\nmy ($c) = @_;\nmy $x = 1;\nif ($c) { $x = 'a'; wrap() }\nreturn $x;\n}\n");
    assert!(!ends_of(&fa, "wrap").contains(Ends::COMPLETES));
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 0)), Some(InferredType::Numeric));
}

/// Merge condition (1): a three-sub cycle with no way out has no way of
/// ending, whichever sub the question starts from.
#[test]
fn a_cycle_with_no_way_out_never_comes_back_from_any_entry() {
    let fa = build_fa(
        "sub a { b() }\nsub b { c() }\nsub c { a() }\nsub f {\nmy ($k) = @_;\nmy $x = 1;\nif ($k) { $x = 'a'; a() } elsif ($k > 1) { $x = 'b'; b() } else { $x = 'c'; c() }\nreturn $x;\n}\n",
    );
    for name in ["a", "b", "c"] {
        assert_eq!(ends_of(&fa, name), Ends::empty(), "{name}");
    }
}

/// Merge condition (1), the memo half: a sub asked about while another is
/// assumed to have no way of ending is asked again once that one has its
/// answer. `b` comes back through `a`, which comes back on its own; the
/// path past `b()` must reach the join even though `b` was first worked
/// out inside `a`'s question.
#[test]
fn an_answer_made_under_a_cycle_assumption_is_not_reused() {
    let fa = build_fa(
        "sub a { return 1 if $_[0]; b() }\nsub b { a() }\nsub f {\nmy ($k) = @_;\nmy $x = 1;\nif ($k) { $x = 'a'; a() } elsif ($k > 1) { $x = Foo->new; b() }\nreturn $x;\n}\n",
    );
    assert!(ends_of(&fa, "a").contains(Ends::COMPLETES));
    assert!(ends_of(&fa, "b").contains(Ends::COMPLETES));
    let t = fa.inferred_type_via_bag("$x", Point::new(6, 0));
    assert!(format!("{t:?}").contains("Foo"), "the path past `b()` reaches the join: {t:?}");
}

/// Merge condition (2): a cycle with one sub that comes back on its own
/// comes back from every entry.
#[test]
fn a_cycle_with_a_base_case_comes_back() {
    let fa = build_fa(
        "sub a { b() }\nsub b { return 1 if $_[0]; c() }\nsub c { a() }\nsub f {\nmy ($k) = @_;\nmy $x = 1;\nif ($k) { $x = 'a'; a() }\nreturn $x;\n}\n",
    );
    for name in ["a", "b", "c"] {
        assert!(ends_of(&fa, name).contains(Ends::COMPLETES), "{name}");
    }
}

/// Merge condition (3): a chain of calls however long ends as its far end
/// does, and a call whose callee is an open set answers the top.
#[test]
fn a_long_chain_ends_as_its_end_and_an_open_set_answers_the_top() {
    let mut src = String::new();
    for i in 0..600 {
        src.push_str(&format!("sub s{i} {{ s{}() }}\n", i + 1));
    }
    src.push_str("sub s600 { die 'x' }\nsub f {\nmy ($k, $o) = @_;\nmy $x = 1;\nif ($k) { $x = 'a'; s0() }\n$o->m();\nreturn $x;\n}\n");
    let fa = build_fa(&src);
    assert_eq!(ends_of(&fa, "s600"), Ends::UNWINDS);
    assert_eq!(ends_of(&fa, "s0"), Ends::UNWINDS, "600 calls deep, the chain still dies where its end does");
    let call = fa.refs().iter().find(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "m").expect("$o->m");
    let span = fa.witnesses.all().iter().find(|w| w.span.start == Point::new(604, 0) && matches!(w.attachment, WitnessAttachment::Expr(_)));
    let at = span.map(|w| w.attachment.clone()).unwrap_or(WitnessAttachment::Expr(call.span));
    let ctx_ends = crate::model::witnesses::query_expr_ends(&fa.witnesses, &at, None);
    assert_eq!(ctx_ends, Ends::all(), "a receiver's dispatch is an open set");
}

/// Merge condition (4): an effect question always gets an effect answer:
/// nothing stated and a cycle member alike.
#[test]
fn no_effect_question_answers_nothing() {
    let fa = build_fa("sub quiet { 1 + }\nsub a { b() }\nsub b { a() }\nsub f {\nmy ($k) = @_;\nmy $x = 1;\nif ($k) { $x = 'a'; a() }\nreturn $x;\n}\n");
    for name in ["quiet", "a", "b", "f"] {
        let v = raw_effects(&fa, &WitnessAttachment::SymbolEffects(sub_id(&fa, name)));
        assert!(matches!(v, ReducedValue::Effects(_)), "{name}: {v:?}");
    }
    let v = raw_effects(&fa, &WitnessAttachment::SymbolEffects(sub_id(&fa, "quiet")));
    assert_eq!(v, ReducedValue::Effects(Ends::all()), "a body the parser could not read states nothing: the top");
}

/// A sub another file defines ends as that file alone says, read from the
/// index's resident table: one that dies there narrows past its call here;
/// one that comes back, or whose end runs through a callee elsewhere
/// again, does not. Re-registering the provider replaces its answer.
#[test]
fn a_sub_another_file_defines_ends_as_that_file_says() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;
    let provider = |body: &str| format!("package Util;\nuse Exporter 'import';\nour @EXPORT = ('fatal');\nsub fatal {{ {body} }}\n1;\n");
    let consumer = "package C;\nuse Util;\nsub f {\nmy ($c) = @_;\nmy $x = $c ? Foo->new : undef;\nfatal('no') unless defined $x;\nreturn $x;\n}\n";
    let fa = build_fa(consumer);
    let foo = InferredType::ClassName(ObjectOf::exactly("Foo"));
    let optional = Some(InferredType::Optional(Box::new(foo.clone())));
    let idx = ModuleIndex::new_for_test();
    let path = std::path::PathBuf::from("/tmp/Util.pm");
    let at = |idx: &ModuleIndex| fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(Point::new(6, 0)), Some(idx));
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 0)), optional, "with no index the call may come back");
    idx.register_workspace_module(path.clone(), Arc::new(build_fa(&provider("die @_"))));
    assert_eq!(at(&idx), Some(foo), "the provider's `fatal` dies");
    idx.register_workspace_module(path.clone(), Arc::new(build_fa(&provider("warn @_"))));
    assert_eq!(at(&idx), optional, "re-registered, it comes back");
    idx.register_workspace_module(path, Arc::new(build_fa(&provider("Other::bail(@_)"))));
    assert_eq!(at(&idx), optional, "its end runs through a callee elsewhere: the top");
}

/// A test whose only way out is past a call drops no path when the call
/// comes back, so past it the value coming in stands: the call's arm,
/// which the test proves undef, is no evidence that the value is undef.
#[test]
fn a_guard_left_only_through_a_returning_call_narrows_nothing() {
    let fa = build_fa("sub f {\nmy ($p) = @_;\nmy $x = $p->{x};\nif (!defined $x) { Other::warn_about('x') }\nreturn $x->id;\n}\n");
    let t = fa.inferred_type_via_bag("$x", Point::new(4, 7));
    assert!(!matches!(t, Some(InferredType::Undef) | Some(InferredType::Optional(_))), "{t:?}");
}

/// A method call gates like a function call: the receiver's class
/// resolves the name, and a method that dies narrows past its call.
#[test]
fn a_method_that_dies_narrows_past_its_call() {
    let fa = build_fa(
        "package P;\nsub fail { die $_[1] }\nsub f {\nmy ($self, $c) = @_;\nmy $x = $c ? Foo->new : undef;\n$self->fail('no') unless defined $x;\nreturn $x;\n}\n1;\n",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 0)), Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

/// The receiver may be any subclass of its class: an override that comes
/// back keeps the arm, as does a receiver whose class nothing says.
#[test]
fn an_override_that_returns_or_an_untyped_receiver_keeps_the_arm() {
    let foo = InferredType::ClassName(ObjectOf::exactly("Foo"));
    let optional = Some(InferredType::Optional(Box::new(foo)));
    let fa = build_fa(
        "package P;\nsub fail { die $_[1] }\nsub f {\nmy ($self, $c) = @_;\nmy $x = $c ? Foo->new : undef;\n$self->fail('no') unless defined $x;\nreturn $x;\n}\npackage Q;\nuse parent -norequire, 'P';\nsub fail { warn $_[1] }\n1;\n",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 0)), optional, "Q::fail comes back");
    let fa = build_fa(
        "package P;\nsub fail { die $_[1] }\nsub f {\nmy ($o, $c) = @_;\nmy $x = $c ? Foo->new : undef;\n$o->fail('no') unless defined $x;\nreturn $x;\n}\n1;\n",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 0)), optional, "$o may be anything");
}

/// Across files the index answers: an inherited method another file
/// defines ends as that file says, and an indexed subclass's override
/// joins the dispatch.
#[test]
fn a_method_another_file_defines_ends_as_that_file_says() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;
    let consumer = "package C;\nuse parent 'Base';\nsub f {\nmy ($self, $c) = @_;\nmy $x = $c ? Foo->new : undef;\n$self->fail('no') unless defined $x;\nreturn $x;\n}\n1;\n";
    let fa = build_fa(consumer);
    let foo = InferredType::ClassName(ObjectOf::exactly("Foo"));
    let optional = Some(InferredType::Optional(Box::new(foo.clone())));
    let idx = ModuleIndex::new_for_test();
    let at = |idx: &ModuleIndex| fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(Point::new(6, 0)), Some(idx));
    idx.register_workspace_module("/tmp/Base.pm".into(), Arc::new(build_fa("package Base;\nsub fail { die $_[1] }\n1;\n")));
    assert_eq!(at(&idx), Some(foo), "Base::fail dies");
    idx.register_workspace_module(
        "/tmp/D.pm".into(),
        Arc::new(build_fa("package D;\nuse parent -norequire, 'C';\nsub fail { warn $_[1] }\n1;\n")),
    );
    assert_eq!(at(&idx), optional, "D overrides it with one that comes back");
}

/// A bare call ends as the sub of the module its `use` line names: another
/// package of that file with a sub of the name is not asked.
#[test]
fn a_used_modules_sub_decides_the_gate_not_its_files_other_packages() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;
    let consumer = "package C;\nuse Util;\nsub f {\nmy ($c) = @_;\nmy $x = $c ? Foo->new : undef;\nfatal('no') unless defined $x;\nreturn $x;\n}\n";
    let fa = build_fa(consumer);
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(
        "/tmp/Util.pm".into(),
        Arc::new(build_fa("package Util;\nuse Exporter 'import';\nour @EXPORT = ('fatal');\nsub fatal { die @_ }\npackage Util::Soft;\nsub fatal { warn @_ }\n1;\n")),
    );
    assert_eq!(fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(Point::new(6, 0)), Some(&idx)), Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

/// A `die` whose message comes from a call that may or may not come back
/// still never completes: either the call leaves or `die` does.
#[test]
fn a_die_of_an_unknown_call_does_not_come_back() {
    let fa = build_fa("sub fail2 { die shortm(@_) }\nsub fail3 { die Nope::thing(@_) }\nsub fail4 { my $m = shortm(@_); die $m }\nsub back { shortm(@_); 1 }\n");
    for name in ["fail2", "fail3", "fail4"] {
        // Handing `@_` on lets the callee write the caller's scalars.
        assert_eq!(ends_of(&fa, name), Ends::UNWINDS | Ends::WRITES_ARGS, "{name}");
        let local = fa.local_ends(sub_id(&fa, name));
        assert!(!local.completes(), "{name}: this file alone decides it never comes back: {local:?}");
    }
    assert_eq!(
        fa.local_ends(sub_id(&fa, "back")),
        Ends::all(),
        "a sub that may come back may end any way its callee's file says"
    );
}

/// A glob that installs a named sub installs that sub: each name the loop
/// installs reads through to the sub of its own iteration.
#[test]
fn a_glob_installed_sub_ends_as_the_sub_it_names() {
    let fa = build_fa(
        "package Carp;\nour @EXPORT = qw(croak carp);\nsub croak { die @_ }\nsub carp { warn @_ }\n*{\"warnings::$_\"} = \\&$_ foreach @EXPORT;\n*shout = \\&croak;\nsub later { die 'x' }\n*{\"Other::$_\"} = \\&$_ for qw(later);\n1;\n",
    );
    let in_pkg = |pkg: &str, name: &str| {
        let s = fa.symbols().iter().find(|s| s.name == name && s.package.as_deref() == Some(pkg)).unwrap_or_else(|| panic!("{pkg}::{name}"));
        fa.symbol_ends(s.id)
    };
    assert_eq!(in_pkg("warnings", "croak"), Ends::UNWINDS, "warnings::croak is Carp::croak");
    assert!(in_pkg("warnings", "carp").completes(), "warnings::carp is Carp::carp");
    assert_eq!(in_pkg("Carp", "shout"), Ends::UNWINDS, "a single install pairs directly");
    assert_eq!(in_pkg("Other", "later"), Ends::UNWINDS, "the sub it names may be declared after the install");
    let alias = fa.symbols().iter().find(|s| s.name == "croak" && s.package.as_deref() == Some("warnings")).unwrap().id;
    assert!(!fa.local_ends(alias).completes(), "this file alone decides it");
}

/// A sub writes the scalars it is handed through every spelling of their
/// alias, not only `$_[n] = …`: a slice of `@_` assigned, a reference to
/// the element `shift` or `pop` takes off, a prototype that passes a
/// reference to it, `&f;`, which hands `@_` itself on; copies write nothing
/// back, nor does `defined &f`, which runs nothing.
#[test]
fn every_alias_of_the_arguments_lets_a_sub_write_them() {
    let fa = build_fa(
        "sub swap { @_[0, 1] = @_[1, 0]; return }\nsub fill { my $r = \\shift; $$r = 1; return }\nsub fill2 { my $r = \\pop @_; $$r = 1; return }\n\
         sub add(\\@@) { my $l = shift; push @$l, @_ }\nsub add2 :prototype(&\\@) { my ($c, $l) = @_; push @$l, $c->() }\nsub count($@) { my $n = shift; return $n }\n\
         sub copy { my @c = @_[0, 1]; my $x = shift; return }\n\
         sub hands { &f; return }\nsub asks { return defined &f }\nsub names { return \\(&f) }\n",
    );
    for name in ["hands", "swap", "fill", "fill2", "add", "add2"] {
        assert!(fa.symbol_ends(sub_id(&fa, name)).contains(Ends::WRITES_ARGS), "{name}");
    }
    for name in ["copy", "count", "asks", "names"] {
        assert!(!fa.symbol_ends(sub_id(&fa, name)).contains(Ends::WRITES_ARGS), "{name}");
    }
}
