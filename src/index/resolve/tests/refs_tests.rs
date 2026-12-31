//! refs_to / references_mask_for across workspace + cross-file scenarios.

use super::*;

pub(super) fn parse(source: &str) -> FileAnalysis {
    use tree_sitter::Parser;
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

#[test]
fn test_refs_to_finds_sub_across_workspace_files() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_a = PathBuf::from("/tmp/resolve_test_a.pm");
    let path_b = PathBuf::from("/tmp/resolve_test_b.pm");

    // File A defines sub foo and exports it.
    let fa_a = parse("package A;\nour @EXPORT_OK = qw/foo/;\nsub foo { 42 }\n1;\n");
    idx.insert_workspace_for_test(path_a.clone(), fa_a);

    // File B imports foo from A and calls it.
    let fa_b = parse("package B;\nuse A qw/foo/;\nsub bar { foo(); }\n1;\n");
    idx.insert_workspace_for_test(path_b.clone(), fa_b);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "foo".to_string(),
            kind: TargetKind::Sub {
                package: Some("A".to_string()),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );

    // Expect at least the decl in A and the call in B.
    assert!(
        results
            .iter()
            .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_a))
                && r.access == AccessKind::Declaration),
        "expected declaration of foo in file A, got {:?}",
        results,
    );
    assert!(
        results
            .iter()
            .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_b))
                && r.access == AccessKind::Read),
        "expected call to foo in file B, got {:?}",
        results,
    );
}

/// Exporter::Extensible: `export(...)` + `:Export` register subs as
/// exports without `@EXPORT_OK`. A consumer's `use X 'name'` must fan
/// out to the def under `refs_to`.
#[test]
fn test_refs_to_exporter_extensible_cross_file() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_a = PathBuf::from("/tmp/resolve_ext_a.pm");
    let path_b = PathBuf::from("/tmp/resolve_ext_b.pm");

    let fa_a = parse(
        "package Ext;\nuse Exporter::Extensible -exporter_setup => 1;\nexport(qw/foo/);\nsub foo { 42 }\nsub bar :Export {}\n1;\n",
    );
    idx.insert_workspace_for_test(path_a.clone(), fa_a);

    let fa_b = parse("package C;\nuse Ext qw/foo/;\nsub baz { foo(); }\n1;\n");
    idx.insert_workspace_for_test(path_b.clone(), fa_b);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "foo".to_string(),
            kind: TargetKind::Sub { package: Some("Ext".to_string()) },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_a))
            && r.access == AccessKind::Declaration),
        "expected declaration of foo in Ext, got {:?}",
        results,
    );
    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_b))
            && r.access == AccessKind::Read),
        "expected call to foo in consumer, got {:?}",
        results,
    );
}

/// Exporter::Declare: `default_export name => sub {}` registers exports.
#[test]
fn test_refs_to_exporter_declare_cross_file() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_a = PathBuf::from("/tmp/resolve_decl_a.pm");
    let path_b = PathBuf::from("/tmp/resolve_decl_b.pm");

    let fa_a = parse(
        "package Decl;\nuse Exporter::Declare;\ndefault_export foo => sub { 42 };\nsub foo { 42 }\n1;\n",
    );
    idx.insert_workspace_for_test(path_a.clone(), fa_a);

    let fa_b = parse("package C;\nuse Decl qw/foo/;\nsub baz { foo(); }\n1;\n");
    idx.insert_workspace_for_test(path_b.clone(), fa_b);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "foo".to_string(),
            kind: TargetKind::Sub { package: Some("Decl".to_string()) },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_a))),
        "expected def of foo in Decl, got {:?}",
        results,
    );
    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_b))
            && r.access == AccessKind::Read),
        "expected call to foo in consumer, got {:?}",
        results,
    );
}

/// Importer consumer form: `use Importer 'Src' => qw/foo/` imports foo
/// from Src — the call must fan out to Src's def, not stop at Importer.
#[test]
fn test_refs_to_importer_consumer_cross_file() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_a = PathBuf::from("/tmp/resolve_imp_src.pm");
    let path_b = PathBuf::from("/tmp/resolve_imp_consumer.pm");

    let fa_a = parse("package Src::Mod;\nour @EXPORT_OK = qw/foo/;\nsub foo { 42 }\n1;\n");
    idx.insert_workspace_for_test(path_a.clone(), fa_a);

    let fa_b = parse(
        "package C;\nuse Importer 'Src::Mod' => qw/foo/;\nsub baz { foo(); }\n1;\n",
    );
    idx.insert_workspace_for_test(path_b.clone(), fa_b);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "foo".to_string(),
            kind: TargetKind::Sub { package: Some("Src::Mod".to_string()) },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_a))
            && r.access == AccessKind::Declaration),
        "expected decl of foo in Src::Mod, got {:?}",
        results,
    );
    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_b))),
        "expected import/call of foo in consumer pinned to Src::Mod, got {:?}",
        results,
    );
}

/// False-positive guard: a `sub export {}` in a non-exporter package
/// must not register phantom exports that pollute cross-file refs.
#[test]
fn test_refs_to_export_not_registered_without_use() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_a = PathBuf::from("/tmp/resolve_noexport.pm");
    let fa_a = parse("package Plain;\nsub export {}\nexport('phantom');\n1;\n");
    idx.insert_workspace_for_test(path_a.clone(), fa_a);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "phantom".to_string(),
            kind: TargetKind::Sub { package: Some("Plain".to_string()) },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    assert!(results.is_empty(), "no phantom export, got {:?}", results);
}

/// Adversarial #1: a dotted helper `users.create` and a route's
/// `Users#create` share a method name but live on different
/// classes. gr on one must NOT pick up the other.
///
/// Helper leaf lives on `Mojolicious::Controller::_Helper::users`.
/// Route target is `Users::create`. They only share a name.
#[test]
fn refs_to_helper_leaf_excludes_unrelated_route_with_same_method_name() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/helper_route_overlap.pm");

    let fa = parse(
        r#"
package MyApp;
use Mojolicious::Lite;

$app->helper('users.create', sub ($c, $user) {});
$app->routes->post('/users')->to(controller => 'Users', action => 'create');
"#,
    );
    idx.insert_workspace_for_test(path.clone(), fa);

    // gr on the helper's `create` leaf (class = _Helper::users).
    // Must NOT include the route's `create` ref (targets Users).
    let helper_results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "create".to_string(),
            kind: TargetKind::Method {
                class: "Mojolicious::Controller::_Helper::users".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    // Route's 'create' string sits at column ~67 on line 5
    // (0-indexed). Anything there is the route, not the helper.
    for r in &helper_results {
        let col = r.span.start.column;
        assert!(
            !(r.span.start.row == 5 && col > 50),
            "gr on helper leaf _Helper::users::create picked up the \
                 route's Users::create ref (line {}, col {}) — unrelated \
                 class, shouldn't appear",
            r.span.start.row,
            col,
        );
    }

    // Mirror: gr on the route's `create` target (class = Users).
    // Must NOT include the helper's Method declaration.
    let route_results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "create".to_string(),
            kind: TargetKind::Method {
                class: "Users".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    // Helper's 'create' leaf is at line 4 col ~13 (inside the
    // 'users.create' string — the plugin narrows spans to the leaf
    // segment).
    for r in &route_results {
        assert!(
            !(r.span.start.row == 4 && r.span.start.column < 30),
            "gr on route Users::create picked up the helper leaf \
                 _Helper::users::create (line {}, col {}) — unrelated class",
            r.span.start.row,
            r.span.start.column,
        );
    }
}

/// Adversarial #2: two plain Perl packages, each with its own
/// `run` method. `$f->run` targets `Foo::run`; `$b->run` targets
/// `Bar::run`. gr on Foo's run must not union with Bar's.
#[test]
fn refs_to_method_is_class_scoped_plain_packages() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/two_classes_same_method.pm");

    let fa = parse(
        r#"
package Foo;
sub new { bless {}, shift }
sub run { "foo" }

package Bar;
sub new { bless {}, shift }
sub run { "bar" }

package main;
my $f = Foo->new;
my $b = Bar->new;
$f->run;
$b->run;
1;
"#,
    );
    idx.insert_workspace_for_test(path.clone(), fa);

    let foo_results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "run".to_string(),
            kind: TargetKind::Method {
                class: "Foo".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    // Must include Foo::run decl and `$f->run` call. Must NOT
    // include Bar::run decl or `$b->run` call.
    let foo_lines: Vec<usize> = foo_results.iter().map(|r| r.span.start.row).collect();
    assert!(
        foo_lines.contains(&3), // `sub run` in package Foo
        "Foo::run decl (line 3) missing from Foo results: {:?}",
        foo_lines
    );
    assert!(
        foo_lines.contains(&12), // `$f->run` call
        "$f->run call (line 12) missing from Foo results: {:?}",
        foo_lines
    );
    assert!(
        !foo_lines.contains(&7), // `sub run` in package Bar
        "Bar::run decl (line 7) wrongly included in Foo results: {:?}",
        foo_lines
    );
    assert!(
        !foo_lines.contains(&13), // `$b->run` call
        "$b->run call (line 13) wrongly included in Foo results: {:?}",
        foo_lines
    );

    let bar_results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "run".to_string(),
            kind: TargetKind::Method {
                class: "Bar".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    let bar_lines: Vec<usize> = bar_results.iter().map(|r| r.span.start.row).collect();
    assert!(
        bar_lines.contains(&7),
        "Bar::run decl (line 7) missing from Bar results: {:?}",
        bar_lines
    );
    assert!(
        bar_lines.contains(&13),
        "$b->run call (line 13) missing from Bar results: {:?}",
        bar_lines
    );
    assert!(
        !bar_lines.contains(&3),
        "Foo::run decl (line 3) wrongly included in Bar results: {:?}",
        bar_lines
    );
    assert!(
        !bar_lines.contains(&12),
        "$f->run call (line 12) wrongly included in Bar results: {:?}",
        bar_lines
    );
}

/// NAV (b) repro (i): method references read the build-time-frozen
/// dispatch edge, not a query-time invocant re-derivation. An untyped
/// invocant (`my $w = COND ? external() : undef`) stamps NO edge, so its
/// `->frobnicate` sites are deterministically EXCLUDED, while the typed
/// `$self->frobnicate` (enclosing-class invocant) IS included. This is
/// the determinism the unification buys: no enriched-vs-workspace
/// divergence — the edge is frozen once per build.
#[test]
fn refs_to_method_excludes_untyped_invocant_includes_self() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/nav_untyped_invocant.pm");

    let fa = parse(
        r#"package Widget;
sub frobnicate { 1 }
sub run {
  my $self = shift;
  my $w = $ENV{X} ? external() : undef;
  $w->frobnicate;
  $w->frobnicate;
  $self->frobnicate;
}
1;
"#,
    );
    idx.insert_workspace_for_test(path.clone(), fa);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "frobnicate".to_string(),
            kind: TargetKind::Method {
                class: "Widget".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    let lines: Vec<usize> = results.iter().map(|r| r.span.start.row).collect();
    // def `sub frobnicate` (row 1) + `$self->frobnicate` (row 7).
    assert!(
        lines.contains(&1),
        "frobnicate decl (row 1) missing: {:?}",
        lines
    );
    assert!(
        lines.contains(&7),
        "$self->frobnicate (row 7) missing: {:?}",
        lines
    );
    // Both untyped `$w->frobnicate` sites (rows 5, 6) EXCLUDED.
    assert!(
        !lines.contains(&5) && !lines.contains(&6),
        "untyped $w->frobnicate sites (rows 5,6) wrongly included: {:?}",
        lines
    );
    // Exactly two hits: the decl + the one typed call.
    assert_eq!(
        results.len(),
        2,
        "expected exactly decl + $self call, got {:?}",
        lines
    );
}

/// NAV regression (iv): a typed same-file invocant (`my $w = Widget->new`)
/// still resolves fully — every `$w->frobnicate` site is matched via the
/// frozen edge. Guards against the unification dropping valid matches.
#[test]
fn refs_to_method_typed_same_file_invocant_resolves_fully() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/nav_typed_invocant.pm");

    let fa = parse(
        r#"package Widget;
sub new { bless {}, shift }
sub frobnicate { 1 }
sub run {
  my $w = Widget->new;
  $w->frobnicate;
  $w->frobnicate;
}
1;
"#,
    );
    idx.insert_workspace_for_test(path.clone(), fa);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "frobnicate".to_string(),
            kind: TargetKind::Method {
                class: "Widget".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    let lines: Vec<usize> = results.iter().map(|r| r.span.start.row).collect();
    assert!(lines.contains(&2), "frobnicate decl (row 2) missing: {:?}", lines);
    assert!(
        lines.iter().filter(|&&l| l == 5).count() == 1
            && lines.iter().filter(|&&l| l == 6).count() == 1,
        "both typed $w->frobnicate sites (rows 5,6) must resolve: {:?}",
        lines
    );
}

/// NAV honest-miss: a genuinely-untyped receiver — `my $x =
/// external(); $x->m()` — has no inferable class, so NO dispatch edge
/// is stamped, and goto-def returns `None`. It must NEVER jump to an
/// arbitrary same-named sub (the deleted same-name fallback). This is
/// the libwww case: `$ua->get` where `$ua` came from an opaque
/// constructor we can't see.
#[test]
fn goto_def_untyped_receiver_is_honest_miss() {
    use tree_sitter::{Parser, Point};
    let src = r#"package Foo;
sub m { 1 }
package main;
my $x = external();
$x->m();
"#;
    let mut parser = Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    // Cursor on `m` in `$x->m()`.
    let row = src.lines().position(|l| l.starts_with("$x->m")).unwrap();
    let col = "$x->".len();
    let def = fa.find_definition(Point::new(row, col), None);
    assert_eq!(
        def, None,
        "untyped `$x->m` (where $x = external()) must be an honest miss, \
         never a same-name jump to Foo::m. got: {:?}",
        def,
    );
}

/// NAV honest-miss, multi-candidate flood guard: two unrelated classes
/// both define `frob`. An untyped `$x->frob` must resolve to `None` —
/// no flood of arbitrary same-named subs. With the same-name fallback
/// gone, the absence of an edge is the only answer.
#[test]
fn goto_def_untyped_receiver_multi_candidate_no_flood() {
    use tree_sitter::{Parser, Point};
    let src = r#"package A;
sub frob { 1 }
package B;
sub frob { 2 }
package main;
my $x = make_something();
$x->frob;
"#;
    let mut parser = Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let row = src.lines().position(|l| l.starts_with("$x->frob")).unwrap();
    let col = "$x->".len();
    let def = fa.find_definition(Point::new(row, col), None);
    assert_eq!(
        def, None,
        "untyped `$x->frob` with two unrelated `frob` definitions must \
         be None — no same-name flood. got: {:?}",
        def,
    );
}

/// Adversarial #3: Corinna classes with same method name. Both
/// call shapes must class-resolve correctly:
///
///   (a) Variable-bound: `my $s = Sner->new; $s->hi` — `$s` gets
///       a ClassName(Sner) type constraint, so invocant resolution
///       finds the class via the variable-type flow.
///   (b) Inline chain: `Sner->new->hi` — the outer `->hi`'s
///       invocant is a `method_call_expression`. The build-time
///       `invocant_class` field on MethodCall refs is populated by
///       `resolve_invocant_class_tree`, which walks chain invocants
///       including `<Class>->new` constructors.
///
/// Critical invariant either way: no cross-linking between Sner
/// and Bler.
#[test]
fn refs_to_method_is_class_scoped_corinna() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/corinna_classes.pm");

    let fa = parse(
        r#"use v5.38;

class Sner {
    method hi {}
}
class Bler {
    method hi {}
}

my $s = Sner->new;
my $b = Bler->new;
$s->hi;
$b->hi;
Sner->new->hi;
Bler->new->hi;
1;
"#,
    );
    idx.insert_workspace_for_test(path.clone(), fa);

    let sner_results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "hi".to_string(),
            kind: TargetKind::Method {
                class: "Sner".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    let sner_lines: Vec<usize> = sner_results.iter().map(|r| r.span.start.row).collect();
    assert!(
        sner_lines.contains(&3),
        "Sner::hi decl missing: {:?}",
        sner_lines
    );
    assert!(
        sner_lines.contains(&11),
        "$s->hi (variable-bound) missing: {:?}",
        sner_lines
    );
    assert!(
        sner_lines.contains(&13),
        "Sner->new->hi (inline chain) missing — chain invocant resolution \
             via build-time invocant_class should cover this: {:?}",
        sner_lines
    );
    // No Bler anywhere in Sner results.
    assert!(
        !sner_lines.contains(&6),
        "Bler::hi decl wrongly in Sner results: {:?}",
        sner_lines
    );
    assert!(
        !sner_lines.contains(&12),
        "$b->hi wrongly in Sner results: {:?}",
        sner_lines
    );
    assert!(
        !sner_lines.contains(&14),
        "Bler->new->hi wrongly in Sner results: {:?}",
        sner_lines
    );

    let bler_results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "hi".to_string(),
            kind: TargetKind::Method {
                class: "Bler".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    let bler_lines: Vec<usize> = bler_results.iter().map(|r| r.span.start.row).collect();
    assert!(
        bler_lines.contains(&6),
        "Bler::hi decl missing: {:?}",
        bler_lines
    );
    assert!(bler_lines.contains(&12), "$b->hi missing: {:?}", bler_lines);
    assert!(
        bler_lines.contains(&14),
        "Bler->new->hi (inline chain) missing: {:?}",
        bler_lines
    );
    assert!(
        !bler_lines.contains(&3),
        "Sner::hi decl wrongly in Bler results: {:?}",
        bler_lines
    );
    assert!(
        !bler_lines.contains(&11),
        "$s->hi wrongly in Bler results: {:?}",
        bler_lines
    );
    assert!(
        !bler_lines.contains(&13),
        "Sner->new->hi wrongly in Bler results: {:?}",
        bler_lines
    );
}

/// ALL FOUR LSP paths (hover, gd, gr, rename) must class-scope
/// for two packages sharing a method name. Single resolver post
/// option-2 — `FileAnalysis::receiver_classes`
/// — but the four user-visible surfaces still each need their own
/// integration coverage:
///
///   1. find_definition (gd) — bag-routed via the helper, then
///      walks ancestors for cross-class fallback.
///   2. hover_info (K) — same helper; walks ancestors for the
///      "*from BaseClass*" provenance.
///   3. find_references / refs_to (gr) — iterates every MethodCall
///      ref and filters by helper-resolved invocant class.
///   4. rename_method_in_class — class-scopes edits to MethodCall
///      refs whose helper answer matches.
///
/// Classic copy-paste risk. This test drives all four LSP-visible
/// surfaces with a single Foo/Bar fixture and proves every path
/// stays on Foo when the cursor is on Foo, and on Bar when on
/// Bar. If any path drifts, its assertion fires.
#[test]
fn all_four_lsp_paths_class_scope_on_shared_method_name() {
    use crate::model::file_analysis::RenameKind;
    use tree_sitter::Parser;

    let src = r#"package Foo;
sub new { bless {}, shift }
sub run { "foo" }

package Bar;
sub new { bless {}, shift }
sub run { "bar" }

package main;
my $f = Foo->new;
my $b = Bar->new;
$f->run;
$b->run;
1;
"#;
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());

    // Line/col positions (0-indexed):
    //   line 2, col 4  — `sub run` decl in Foo
    //   line 6, col 4  — `sub run` decl in Bar
    //   line 11, col 4 — `$f->run` (cursor on "run"). Line text:
    //                    "$f->run;" → cols 0..1 = "$f", 2..3 = "->",
    //                    4..6 = "run".
    //   line 12, col 4 — `$b->run` (cursor on "run").
    let _run_in_foo_decl = tree_sitter::Point { row: 2, column: 4 };
    let _run_in_bar_decl = tree_sitter::Point { row: 6, column: 4 };
    let f_run_call = tree_sitter::Point { row: 11, column: 4 };
    let b_run_call = tree_sitter::Point { row: 12, column: 4 };

    // ---- (1) hover — cursor on `$f->run`. Must mention Foo, not Bar.
    let hover = fa
        .hover_info(f_run_call, src, None)
        .expect("hover on $f->run returns something");
    assert!(
        hover.contains("Foo"),
        "hover on $f->run should mention Foo; got: {:?}",
        hover
    );
    assert!(
        !hover.contains("Bar"),
        "hover on $f->run leaked Bar into the content: {:?}",
        hover
    );

    // Mirror: hover on $b->run mentions Bar, not Foo.
    let hover_b = fa
        .hover_info(b_run_call, src, None)
        .expect("hover on $b->run returns something");
    assert!(
        hover_b.contains("Bar"),
        "hover on $b->run should mention Bar; got: {:?}",
        hover_b
    );
    assert!(
        !hover_b.contains("Foo"),
        "hover on $b->run leaked Foo into the content: {:?}",
        hover_b
    );

    // ---- (2) goto-def — $f->run must jump to Foo::run (line 2), not Bar::run (line 6).
    let gd_f = fa
        .find_definition(f_run_call, None)
        .expect("gd on $f->run resolves");
    assert_eq!(
        gd_f.start.row, 2,
        "gd on $f->run jumped to line {} (expected 2 = Foo::run)",
        gd_f.start.row
    );

    let gd_b = fa
        .find_definition(b_run_call, None)
        .expect("gd on $b->run resolves");
    assert_eq!(
        gd_b.start.row, 6,
        "gd on $b->run jumped to line {} (expected 6 = Bar::run)",
        gd_b.start.row
    );

    // ---- (3) references — via rename_kind_at → TargetRef → refs_to.
    let target_from_f = match fa.rename_kind_at(f_run_call, None) {
        Some(RenameKind::Method { name, class, .. }) => TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name,
            kind: TargetKind::Method { class },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        other => panic!(
            "rename_kind_at($f->run) should be Method{{class=Foo}}, got {:?}",
            other
        ),
    };
    // Verify the class field was populated as Foo (not Bar, not missing).
    if let TargetKind::Method { ref class } = target_from_f.kind {
        assert_eq!(
            class, "Foo",
            "rename_kind_at($f->run) resolved class as {:?}, expected Foo",
            class
        );
    }

    // ---- (4) rename — BEFORE moving `fa` into the store. Rename
    // Foo::run to renamed_run. Must edit Foo::run decl + $f->run
    // call, NOT Bar::run or $b->run.
    let edits = fa.rename_method_in_class("run", "Foo", "renamed_run", None);
    let edit_lines: Vec<usize> = edits.iter().map(|(span, _)| span.start.row).collect();
    assert!(
        edit_lines.contains(&2),
        "rename Foo::run missed the decl: {:?}",
        edit_lines
    );
    assert!(
        edit_lines.contains(&11),
        "rename Foo::run missed the $f->run call: {:?}",
        edit_lines
    );
    assert!(
        !edit_lines.contains(&6),
        "rename Foo::run wrongly rewrote Bar::run decl: {:?}",
        edit_lines
    );
    assert!(
        !edit_lines.contains(&12),
        "rename Foo::run wrongly rewrote $b->run call: {:?}",
        edit_lines
    );

    // Move `fa` into the store for the refs_to walk.
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/lsp_paths_fixture.pm");
    idx.insert_workspace_for_test(path.clone(), fa);

    let foo_refs = refs_to(&store, Some(&idx), &target_from_f, RoleMask::EDITABLE);
    let foo_lines: Vec<usize> = foo_refs.iter().map(|r| r.span.start.row).collect();
    assert!(
        foo_lines.contains(&2), // Foo::run decl
        "gr(Foo::run) missed decl: {:?}",
        foo_lines
    );
    assert!(
        foo_lines.contains(&11), // $f->run call
        "gr(Foo::run) missed $f->run call: {:?}",
        foo_lines
    );
    assert!(
        !foo_lines.contains(&6), // Bar::run decl
        "gr(Foo::run) wrongly included Bar::run decl: {:?}",
        foo_lines
    );
    assert!(
        !foo_lines.contains(&12), // $b->run call
        "gr(Foo::run) wrongly included $b->run call: {:?}",
        foo_lines
    );
}

/// Adversarial: two plain packages each declare `sub hi` and
/// `@EXPORT_OK = qw/hi/`. The caller does `use Sner;` (which
/// imports NOTHING — no @EXPORT, only @EXPORT_OK) and
/// `use Bler qw/hi/` (explicit import). The bare `hi()` call
/// therefore resolves to Bler's, not Sner's.
///
/// All four LSP paths must stay on the imported one (Bler):
///   * hover on `hi()` mentions Bler, not Sner.
///   * gd on `hi()` jumps to `sub hi` in Bler.
///   * gr on `hi()` includes the call + Bler::hi decl only.
///   * rename rewrites Bler::hi + the call, NOT Sner::hi.
///
/// Currently RED. The cross-class fix I landed only covered
/// MethodCall refs; FunctionCall refs are still name-only, and
/// the five different resolvers all collapse same-named subs
/// across packages.
///
/// The structural fix: `RefKind::FunctionCall` needs
/// `resolved_package: Option<String>`, populated at build time
/// by consulting `Imports`. Every resolver (find_definition,
/// hover_info, rename_kind_at, refs_to, rename_sub) keys off
/// that field. Same shape as `invocant_class` on MethodCall.
#[test]
fn sub_refs_respect_import_graph_not_just_name() {
    use crate::model::file_analysis::RenameKind;
    use tree_sitter::Parser;

    // Note: tree-sitter-perl parses bare `hi;` (no parens) as a
    // plain bareword, not a function call — so we write `hi();`
    // here to get a real `function_call_expression`. The
    // import-graph concern this test exercises is independent
    // of the parens question.
    //
    // Three packages, each with `sub hi`:
    //   - Sner — has @EXPORT_OK=qw/hi/, `use Sner;` (no import list
    //     → imports nothing, only @EXPORT would auto-import).
    //   - Bler — has @EXPORT_OK=qw/hi/, `use Bler qw/hi/` imports
    //     `hi` explicitly. This is the one our `hi()` call hits.
    //   - Xler — has `sub hi` too but no @EXPORT/@EXPORT_OK and
    //     never `use`d. It's just *there* in the file, its `hi`
    //     is unreachable to the main call. Double-pin: name-only
    //     resolution would union all three; correct resolution
    //     ignores Xler entirely.
    let src = r#"package Sner {
    our @EXPORT_OK = qw/hi/;
    sub hi {}
}
package Bler {
    our @EXPORT_OK = qw/hi/;
    sub hi {}
}
package Xler {
    sub hi {}
}

use Sner;
use Bler qw/hi/;

hi();
"#;
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());

    // Positions (0-indexed rows; blank lines count):
    //   row 2  — `    sub hi {}` in Sner
    //   row 6  — `    sub hi {}` in Bler
    //   row 9  — `    sub hi {}` in Xler (unreachable — never imported)
    //   row 15 — `hi()` call
    let hi_call = tree_sitter::Point { row: 15, column: 0 };

    let kind = fa.rename_kind_at(hi_call, None);
    let hover = fa.hover_info(hi_call, src, None);
    let gd = fa.find_definition(hi_call, None);

    // Rename kind — for gr/rename construction.
    let target = match kind.as_ref() {
        Some(RenameKind::Function { name, package }) => TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: name.clone(),
            kind: TargetKind::Sub {
                package: package.clone(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        Some(RenameKind::Method { name, class, .. }) => TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: name.clone(),
            kind: TargetKind::Method {
                class: class.clone(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        other => panic!("unexpected rename_kind_at = {:?}", other),
    };

    let rename_edits = match &kind {
        Some(RenameKind::Function { name, package }) => {
            fa.rename_sub_in_package(name, package, "renamed_hi", None)
        }
        Some(RenameKind::Method { name, class, .. }) => {
            fa.rename_method_in_class(name, class, "renamed_hi", None)
        }
        _ => Vec::new(),
    };

    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/sub_import_fixture.pm");
    idx.insert_workspace_for_test(path.clone(), fa);
    let refs_result = refs_to(&store, Some(&idx), &target, RoleMask::EDITABLE);

    // ---- Collect all findings ----
    let mut failures: Vec<String> = Vec::new();

    // (1) hover: must mention Bler (imported source), not Sner or Xler.
    match &hover {
        Some(h) if h.contains("Bler") && !h.contains("Sner") && !h.contains("Xler") => { /* ok */ }
        Some(h) => failures.push(format!(
            "hover on `hi()` is ambiguous or names the wrong package; got: {:?} \
                 (should mention Bler; must not mention Sner or Xler)",
            h
        )),
        None => failures.push("hover on `hi()` returned None".into()),
    }

    // (2) gd: must jump to Bler::hi (row 6). Not Sner::hi (row 2), not Xler::hi (row 9).
    match gd {
        Some(s) if s.start.row == 6 => { /* ok */ }
        Some(s) if s.start.row == 2 => failures.push(format!(
            "gd jumped to Sner::hi (row 2) — \
                    should follow imports to Bler::hi (row 6)"
        )),
        Some(s) if s.start.row == 9 => failures.push(format!(
            "gd jumped to Xler::hi (row 9) — \
                    Xler isn't imported, it should be ignored"
        )),
        Some(s) => failures.push(format!(
            "gd jumped to row {} — expected row 6 (Bler::hi)",
            s.start.row
        )),
        None => failures.push("gd returned None".into()),
    }

    // (3) gr: should include Bler::hi decl (row 6) + `hi()` call (row 15).
    // Must NOT include Sner::hi decl (row 2) or Xler::hi decl (row 9).
    let ref_rows: Vec<usize> = refs_result.iter().map(|r| r.span.start.row).collect();
    if !ref_rows.contains(&15) {
        failures.push(format!("gr missed the hi() call at row 15: {:?}", ref_rows));
    }
    if !ref_rows.contains(&6) {
        failures.push(format!("gr missed Bler::hi decl at row 6: {:?}", ref_rows));
    }
    if ref_rows.contains(&2) {
        failures.push(format!(
            "gr wrongly unioned Sner::hi decl at row 2: {:?}",
            ref_rows
        ));
    }
    if ref_rows.contains(&9) {
        failures.push(format!(
            "gr wrongly unioned Xler::hi decl at row 9: {:?}",
            ref_rows
        ));
    }

    // (4) rename: should rewrite Bler::hi + hi() call; NOT Sner::hi or Xler::hi.
    let rename_rows: Vec<usize> = rename_edits.iter().map(|(s, _)| s.start.row).collect();
    if !rename_rows.contains(&15) {
        failures.push(format!(
            "rename missed hi() call at row 15: {:?}",
            rename_rows
        ));
    }
    if !rename_rows.contains(&6) {
        failures.push(format!(
            "rename missed Bler::hi decl at row 6: {:?}",
            rename_rows
        ));
    }
    if rename_rows.contains(&2) {
        failures.push(format!(
            "rename wrongly rewrote Sner::hi decl at row 2: {:?}",
            rename_rows
        ));
    }
    if rename_rows.contains(&9) {
        failures.push(format!(
            "rename wrongly rewrote Xler::hi decl at row 9: {:?}",
            rename_rows
        ));
    }

    assert!(
        failures.is_empty(),
        "import-graph-aware resolution broken across paths:\n  - {}",
        failures.join("\n  - "),
    );
}

/// Adversarial: documentHighlight (the in-editor "highlight all
/// references of this identifier" feature) must respect the
/// same class/package scoping as gr and rename. The mojo demo
/// shape — a helper `users.create` and a route with
/// `action => 'create'` — has two distinct `create` symbols in
/// one file. Cursor on one must NOT highlight the other.
#[test]
fn document_highlight_respects_scope_on_shared_method_name() {
    use tree_sitter::Parser;

    let src = r#"
package MyApp;
use Mojolicious::Lite;
use Mojolicious;

my $app = Mojolicious->new;
$app->helper('users.create' => sub ($c, $name, $email) {});

my $r = app->routes;
$r->post('/users')->to(controller => 'Users', action => 'create');

package Users;
sub create { }
"#;
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    // The route controller `'Users'` is a plugin-bridged token resolved at
    // query time; an (empty) index hands the highlights projection the plugin
    // resolver, which finds the local `package Users` owning `create`.
    let idx = crate::index::module_index::stub_index::with_mojo_stubs();
    let store = OpenDocs::new();
    let highlights_at = |pt: tree_sitter::Point| {
        resolve(
            &store,
            &fa,
            FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(PathBuf::from("/fake/dh_scope_test.pl"))),
            pt,
            Some(&idx),
            OverrideScope::default(),
        )
        .highlights()
    };

    // Lines (0-indexed; file starts with a blank row 0):
    //   row 6 — `$app->helper('users.create' => sub ...);`
    //   row 9 — `$r->post('/users')->to(controller => 'Users', action => 'create');`
    let line_helper = 6;
    let line_route = 9;

    let src_line = |n: usize| src.lines().nth(n).unwrap_or("");
    let helper_col = src_line(line_helper)
        .find("create")
        .expect("'create' on helper line");
    let route_col = src_line(line_route)
        .rfind("create")
        .expect("'create' on route line");

    // documentHighlight from the HELPER side: cursor inside
    // `users.create`. Must light up only helper-related spans,
    // NOT the route's `create` string at row 8.
    let helper_pt = tree_sitter::Point {
        row: line_helper,
        column: helper_col + 2,
    };
    let helper_highlights = highlights_at(helper_pt);
    let helper_rows: Vec<usize> = helper_highlights.iter().map(|l| l.span.start.row).collect();
    assert!(
        helper_rows.contains(&line_helper),
        "helper highlight missed its own site: {:?}",
        helper_rows
    );
    assert!(
        !helper_rows.contains(&line_route),
        "helper highlight leaked into the route line — class-scoping broken: {:?}",
        helper_rows
    );

    // Mirror: documentHighlight from the ROUTE side. Cursor on
    // 'create' in `action => 'create'`. Must light up the route
    // ref only, NOT the helper's `create` site at row 5.
    let route_pt = tree_sitter::Point {
        row: line_route,
        column: route_col + 2,
    };
    let route_highlights = highlights_at(route_pt);
    let route_rows: Vec<usize> = route_highlights.iter().map(|l| l.span.start.row).collect();
    assert!(
        route_rows.contains(&line_route),
        "route highlight missed its own site: {:?}",
        route_rows
    );
    assert!(
        !route_rows.contains(&line_helper),
        "route highlight leaked into the helper line — class-scoping broken: {:?}",
        route_rows
    );
}

/// Cross-file: gr on a `Users::create` method ref in one file
/// must find the definition in another workspace file AND every
/// call site across files — without cross-linking same-named
/// methods on unrelated classes.
#[test]
fn references_cross_file_method_respects_class_scope() {
    use crate::model::file_analysis::RenameKind;
    use tree_sitter::Parser;

    let store = OpenDocs::new();
    let idx = crate::index::module_index::stub_index::with_mojo_stubs();
    let parse_build = |source: &str| {
        let mut parser = Parser::new();
        parser
            .set_language(&ts_parser_perl::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        crate::build::builder::build(&tree, source.as_bytes())
    };

    // File 1: the route declaration.
    let f1_src = r#"
package MyApp;
use Mojolicious::Lite;

$app->helper('users.create' => sub ($c, $name) {});

my $r = app->routes;
$r->post('/users')->to(controller => 'Users', action => 'create');
"#;
    let f1 = parse_build(f1_src);
    idx.insert_workspace_for_test(PathBuf::from("/tmp/app.pm"), f1);

    // File 2: Users controller with `sub create`.
    let f2_src = r#"
package Users;
sub create {
    my ($self, %args) = @_;
    return { ok => 1 };
}

sub list { }
1;
"#;
    let f2 = parse_build(f2_src);
    idx.insert_workspace_for_test(PathBuf::from("/tmp/users.pm"), f2);

    // File 3: another caller that creates Users and invokes create.
    let f3_src = r#"
package Consumer;
use Users;
my $u = Users->new;
$u->create(name => 'alice');
1;
"#;
    let f3 = parse_build(f3_src);
    idx.insert_workspace_for_test(PathBuf::from("/tmp/consumer.pm"), f3);

    // The route controller `'Users'` is a plugin-bridged token; resolving
    // it to the `Users` class is a query-time job that needs the index
    // (the build-time freeze is intentionally skipped for bridged
    // invocants), so register `Users` and thread the index through.
    idx.register_workspace_module(
        PathBuf::from("/tmp/users.pm"),
        std::sync::Arc::new(parse_build(f2_src)),
    );

    // Probe: cursor on the route's 'create' action string in f1.
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let f1_tree = parser.parse(f1_src, None).unwrap();
    let f1_fa = crate::build::builder::build(&f1_tree, f1_src.as_bytes());
    // Row 7: `$r->post('/users')->to(controller => 'Users', action => 'create');`
    let route_row = 7usize;
    let line_route = f1_src.lines().nth(route_row).unwrap_or("");
    let create_col = line_route.rfind("create").expect("'create' on route line");
    let cursor = tree_sitter::Point {
        row: route_row,
        column: create_col + 2,
    };

    let kind = f1_fa.rename_kind_at(cursor, Some(&idx));
    let target = match kind {
        Some(RenameKind::Method { name, class, .. }) => TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name,
            kind: TargetKind::Method { class },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        other => panic!("expected Method, got {:?}", other),
    };
    // class must be "Users" — from the plugin's emitted invocant_class.
    if let TargetKind::Method { ref class } = target.kind {
        assert_eq!(class, "Users", "target class should be Users");
    }

    let refs = refs_to(&store, Some(&idx), &target, RoleMask::EDITABLE);

    // Collect (file-basename, row) for clarity.
    let hits: Vec<(String, usize)> = refs
        .iter()
        .map(|r| {
            let fname = match &r.key {
                FileKey::Path(p) => p.file_name().unwrap().to_str().unwrap().to_string(),
                FileKey::Url(u, _) => u.to_string(),
            };
            (fname, r.span.start.row)
        })
        .collect();

    // Expected:
    //   users.pm     — `sub create` decl (Users class)
    //   consumer.pm  — `$u->create(...)` call
    //   app.pm       — the route's 'create' ref at row 7
    let has_users_decl = hits.iter().any(|(f, _)| f == "users.pm");
    let has_consumer_call = hits.iter().any(|(f, _)| f == "consumer.pm");
    let has_route_ref = hits.iter().any(|(f, r)| f == "app.pm" && *r == route_row);

    assert!(
        has_users_decl,
        "gr missed Users::create decl (users.pm row 2): {:?}",
        hits
    );
    assert!(
        has_consumer_call,
        "gr missed $u->create caller (consumer.pm row 4): {:?}",
        hits
    );
    assert!(has_route_ref, "gr missed route ref in app.pm: {:?}", hits);

    // Must NOT include the helper's `users.create` in app.pm —
    // that's on a different class.
    let helper_row = f1_src
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("$app->helper"))
        .map(|(i, _)| i)
        .unwrap();
    let leaked_helper = hits.iter().any(|(f, r)| f == "app.pm" && *r == helper_row);
    assert!(
        !leaked_helper,
        "gr wrongly included the helper on a different class at row {}: {:?}",
        helper_row, hits
    );
}

#[test]
fn test_refs_to_empty_when_no_hits() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let fa = parse("package Only;\nsub bar { 1 }\n1;\n");
    idx.insert_workspace_for_test(PathBuf::from("/tmp/resolve_no_hits.pm"), fa);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "nonexistent".to_string(),
            kind: TargetKind::Sub { package: None },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    assert!(results.is_empty());
}

/// Phase 5: hash key references are emitted with owner resolved at build
/// time when the binding is local. refs_to then matches both the def and
/// the access in the same file via the HashKeyOfSub target.
///
/// Cross-file HashKeyAccess owners are currently resolved through the
/// enrichment path (which injects synthetic HashKeyDefs in the consumer
/// file); this test covers the same-file case that lands purely via phase
/// 5 build-time linking. A follow-up (enrichment rebuild of
/// refs_by_target) will close the cross-file consumer-access case.
#[test]
fn test_refs_to_finds_hash_key_def_and_access_same_file() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/resolve_hash_same.pm");

    let fa = parse(
            "package Lib;\nsub get_config { return { host => 1, port => 2 } }\nmy $cfg = get_config();\nmy $h = $cfg->{host};\n1;\n",
        );
    idx.insert_workspace_for_test(path.clone(), fa);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "host".to_string(),
            kind: TargetKind::HashKeyOfSub {
                package: Some("Lib".to_string()),
                name: "get_config".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );

    // Expect at least the HashKeyDef decl AND the HashKeyAccess (both in
    // the same file). Previously, the access required a tree argument to
    // resolve its owner — now it's linked at build time.
    let has_decl = results.iter().any(|r| r.access == AccessKind::Declaration);
    let has_access = results.iter().any(|r| r.access == AccessKind::Read);
    assert!(has_decl, "expected HashKeyDef decl, got {:?}", results);
    assert!(has_access, "expected HashKeyAccess, got {:?}", results);
}

/// Cross-file: the HashKeyDef is discoverable in a different file even
/// when the consumer's access site hasn't been enriched yet. This is a
/// partial cross-file fix — consumer-side access resolution still needs
/// enrichment to run in the consumer's FileAnalysis.
#[test]
fn test_refs_to_finds_cross_file_hash_key_def() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_lib = PathBuf::from("/tmp/resolve_hash_cross_lib.pm");

    let fa_lib = parse("package Lib;\nsub get_config { return { host => 1, port => 2 } }\n1;\n");
    idx.insert_workspace_for_test(path_lib.clone(), fa_lib);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "host".to_string(),
            kind: TargetKind::HashKeyOfSub {
                package: Some("Lib".to_string()),
                name: "get_config".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    assert!(
        results
            .iter()
            .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_lib))),
        "expected HashKeyDef match in Lib, got {:?}",
        results,
    );
}

/// THE bug the user caught: two different packages each with `sub X`
/// returning `{ key => ... }` must not cross-pollute. Before the
/// package-qualified `HashKeyOwner::Sub`, every file's `host` key would
/// show up regardless of which `get_config` defined it. Now only the
/// matching package's def does.
#[test]
fn test_refs_to_package_qualified_sub_owner_isolates_name_collisions() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_a = PathBuf::from("/tmp/resolve_pkg_a.pm");
    let path_b = PathBuf::from("/tmp/resolve_pkg_b.pm");

    // Two different packages, same sub name, same key name.
    let fa_a = parse("package Alpha;\nsub get_config { return { host => 'alpha' } }\n1;\n");
    idx.insert_workspace_for_test(path_a.clone(), fa_a);

    let fa_b = parse("package Beta;\nsub get_config { return { host => 'beta' } }\n1;\n");
    idx.insert_workspace_for_test(path_b.clone(), fa_b);

    // Query for `host` in Alpha's get_config — must NOT match Beta's.
    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "host".to_string(),
            kind: TargetKind::HashKeyOfSub {
                package: Some("Alpha".to_string()),
                name: "get_config".to_string(),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    assert!(
        results
            .iter()
            .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_a))),
        "expected Alpha hit, got {:?}",
        results,
    );
    assert!(
        !results
            .iter()
            .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_b))),
        "Beta's get_config must NOT show up in Alpha's references, got {:?}",
        results,
    );
}

/// Fully-qualified call (`A::foo()`) references must reach the def in
/// package A, even though the call's `target_name` is the whole path
/// `A::foo` while the symbol is keyed by the bare name `foo`. The
/// `resolved_package` qualifier pins package A.
#[test]
fn test_refs_to_qualified_call_resolves_to_def() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_a = PathBuf::from("/tmp/resolve_qual_a.pm");
    let path_b = PathBuf::from("/tmp/resolve_qual_b.pm");

    let fa_a = parse("package A;\nsub foo { 42 }\n1;\n");
    idx.insert_workspace_for_test(path_a.clone(), fa_a);

    // No import — the qualifier names the package directly.
    let fa_b = parse("package B;\nsub bar { A::foo(); A::foo() }\n1;\n");
    idx.insert_workspace_for_test(path_b.clone(), fa_b);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "foo".to_string(),
            kind: TargetKind::Sub {
                package: Some("A".to_string()),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );

    // Decl in A.
    assert!(
        results
            .iter()
            .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_a))),
        "expected the def in A, got {:?}",
        results,
    );
    // Both qualified call sites in B.
    let b_hits = results
        .iter()
        .filter(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_b)))
        .count();
    assert_eq!(b_hits, 2, "expected both A::foo() call sites, got {:?}", results);
}

/// A qualified call to package A's `foo` must not match a same-named
/// `foo` in package C — `resolved_package` isolates the qualifier.
#[test]
fn test_refs_to_qualified_call_isolates_package() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_b = PathBuf::from("/tmp/resolve_qual_iso_b.pm");

    let fa_b = parse("package B;\nsub bar { A::foo(); C::foo() }\n1;\n");
    idx.insert_workspace_for_test(path_b.clone(), fa_b);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "foo".to_string(),
            kind: TargetKind::Sub {
                package: Some("A".to_string()),
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );

    // Only the A::foo() site, never C::foo().
    let b_hits = results
        .iter()
        .filter(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_b)))
        .count();
    assert_eq!(b_hits, 1, "only A::foo() should match, got {:?}", results);
}

#[test]
fn test_refs_to_role_mask_excludes_workspace() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let fa = parse("package P;\nsub foo {}\n1;\n");
    idx.insert_workspace_for_test(PathBuf::from("/tmp/masked.pm"), fa);

    // OPEN-only mask should miss this workspace file.
    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "foo".to_string(),
            kind: TargetKind::Sub { package: None },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::OPEN,
    );
    assert!(results.is_empty());
}

/// Red-pin: cross-file `invocant_class` is set once at build time and
/// never refreshed. When a consumer file's `$b` invocant only becomes
/// typeable post-enrichment (because the producer's return type lives
/// in another file), the consumer's `$b->method()` MethodCall ref keeps
/// `invocant_class: None` forever — the bag learns the type but the
/// ref field doesn't get re-derived. `refs_to`'s
/// `(invocant_class, scope) match (Some(cn), Some(pkg)) => cn == pkg`
/// filter (resolve.rs:256-258) excludes unresolved invocants, so the
/// cross-file call site silently doesn't show up in references for the
/// target method.
///
/// Reproduces with two files:
///   - Producer B: exports `make_b`, which returns `bless {}, 'B'`.
///     `make_b`'s return type IS resolvable at build time (closed
///     under syntax) → `Symbol(make_b) → ClassName('B')` lands in B's
///     bag.
///   - Consumer A: `use B qw(make_b); my $b = make_b(); $b->touch();`.
///     At build time of A the imported sub's return type isn't
///     visible → `$b` untyped → `$b->touch()` ref's `invocant_class`
///     stays None.
///   - `enrich_imported_types_with_keys` on A does push a Variable
///     witness for `$b: ClassName('B')` (so `inferred_type_via_bag`
///     answers correctly) but does NOT re-fill the MethodCall ref's
///     `invocant_class`.
///   - `refs_to` for `B::touch` then misses A's call site.
///
/// Fix surface: either invalidate-and-rebuild the consumer when
/// upstream types arrive (heavy), or post-enrichment re-run
/// `apply_chain_typing_invocants` (or its FA-side equivalent) so refs
/// see the now-resolvable types. A query-time materializer that
/// resolves invocant from the bag on every refs_to read would also
/// work and avoids the cache-invalidation question.
#[test]
fn references_cross_file_invocant_resolved_post_enrichment() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let producer_src = r#"
package B;
use Exporter 'import';
our @EXPORT_OK = qw(make_b);

sub new    { return bless {}, shift }
sub make_b { return B->new }
sub touch  { 1 }
1;
"#;
    let consumer_src = r#"
use B qw(make_b);
my $b = make_b();
$b->touch();
1;
"#;

    let producer_path = PathBuf::from("/tmp/refs_xfile_b.pm");
    let consumer_path = PathBuf::from("/tmp/refs_xfile_a.pm");

    // Module index sees the producer so enrichment can resolve
    // `make_b`'s return type via cross-file scan.
    let idx = ModuleIndex::new_for_test();
    let producer_fa = parse(producer_src);
    idx.register_workspace_module(producer_path.clone(), Arc::new(producer_fa));

    // Build the consumer and enrich it. Post-enrichment, the bag
    // should know `$b: ClassName('B')` — verify that invariant first
    // so the test fails for the right reason.
    let mut consumer_fa = parse(consumer_src);
    consumer_fa.enrich_imported_types_with_keys(Some(&idx));
    let b_type = consumer_fa.inferred_type_via_bag_ctx(
        "$b",
        crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: 4, column: 0 }),
        Some(&idx),
    );
    assert_eq!(
        b_type.as_ref().and_then(|t| t.class_name()),
        Some("B"),
        "precondition: the index must type $$b as B; got {:?}",
        b_type,
    );

    // Build a OpenDocs over both files. `refs_to` reads
    // `invocant_class` directly off the consumer's MethodCall ref —
    // that field was populated at consumer-build time when B's types
    // weren't yet known.
    let store = OpenDocs::new();
    idx.insert_workspace_for_test(producer_path, parse(producer_src));
    idx.insert_workspace_for_test(consumer_path.clone(), consumer_fa);

    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "touch".to_string(),
        kind: TargetKind::Method { class: "B".to_string() },
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    let refs = refs_to(&store, Some(&idx), &target, RoleMask::WORKSPACE);
    let consumer_hit = refs.iter().any(|r| {
        matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&consumer_path))
    });
    assert!(
        consumer_hit,
        "refs_to(B::touch) missed consumer's $$b->touch() call site. \
         invocant_class on the MethodCall ref is None because the \
         consumer was built before B's return types were known, and \
         enrichment does not refresh ref fields. hits: {:?}",
        refs.iter().map(|r| (&r.key, r.span.start.row)).collect::<Vec<_>>(),
    );
}

/// Companion: the highlights projection (origin-narrowed references)
/// must match both `$b->touch()` sites once enrichment has typed
/// `$b: B`. Cursor on the first call; the second has the same None
/// build-time-resolved invocant_class — both should highlight.
#[test]
fn find_highlights_cross_file_invocant_resolved_post_enrichment() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let producer_src = r#"
package B;
use Exporter 'import';
our @EXPORT_OK = qw(make_b);

sub new    { return bless {}, shift }
sub make_b { return B->new }
sub touch  { 1 }
1;
"#;
    let consumer_src = r#"
use B qw(make_b);
my $b = make_b();
$b->touch();
$b->touch();
1;
"#;

    let producer_path = PathBuf::from("/tmp/highlights_xfile_b.pm");

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(producer_path, Arc::new(parse(producer_src)));

    let mut consumer_fa = parse(consumer_src);
    consumer_fa.enrich_imported_types_with_keys(Some(&idx));

    // Cursor on the first $b->touch() — column 4 lands on `t` of touch.
    // The origin rides a real tier (here WORKSPACE), as every queried
    // document does — a tierless origin is admitted by no mask.
    let consumer_path = PathBuf::from("/tmp/highlights_xfile_consumer.pl");
    let store = OpenDocs::new();
    idx.insert_workspace_for_test(consumer_path.clone(), consumer_fa.clone());
    let highlights = resolve(
        &store,
        &consumer_fa,
        FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(consumer_path)),
        tree_sitter::Point { row: 3, column: 4 },
        Some(&idx),
        OverrideScope::default(),
    )
    .highlights();

    assert_eq!(
        highlights.len(),
        2,
        "highlights should match both $$b->touch() sites once \
         enrichment has typed $$b: B. got {:?}",
        highlights,
    );
}

/// Multi-hop: producer's exported sub returns a class that inherits
/// from another. The consumer's `$x->ancestor_method()` call site
/// resolves to the parent class only after enrichment + ancestor
/// walk. Confirms the bag-only path composes with cross-file
/// inheritance resolution.
#[test]
fn refs_to_cross_file_invocant_inherited_method() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let parent_src = r#"
package P;
sub new { return bless {}, shift }
sub ping { "pong" }
1;
"#;
    let child_src = r#"
package C;
use parent 'P';
use Exporter 'import';
our @EXPORT_OK = qw(make_c);
sub make_c { return C->new }
1;
"#;
    let consumer_src = r#"
use C qw(make_c);
my $x = make_c();
$x->ping();
1;
"#;

    let parent_path = PathBuf::from("/tmp/multihop_p.pm");
    let child_path = PathBuf::from("/tmp/multihop_c.pm");
    let consumer_path = PathBuf::from("/tmp/multihop_consumer.pm");

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(parent_path.clone(), Arc::new(parse(parent_src)));
    idx.register_workspace_module(child_path.clone(), Arc::new(parse(child_src)));

    let mut consumer_fa = parse(consumer_src);
    consumer_fa.enrich_imported_types_with_keys(Some(&idx));

    // Sanity: $x types as C through the index.
    let x_type = consumer_fa.inferred_type_via_bag_ctx(
        "$x",
        crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: 4, column: 0 }),
        Some(&idx),
    );
    assert_eq!(
        x_type.as_ref().and_then(|t| t.class_name()),
        Some("C"),
        "precondition: the index must type $$x as C; got {:?}",
        x_type,
    );

    let store = OpenDocs::new();
    idx.insert_workspace_for_test(parent_path, parse(parent_src));
    idx.insert_workspace_for_test(child_path, parse(child_src));
    idx.insert_workspace_for_test(consumer_path.clone(), consumer_fa);

    // Target the parent's `ping` — refs_to uses class-keyed Method
    // matching, so `$x->ping()` (whose nearest invocant class is C)
    // doesn't directly equal P. Targeting `C::ping` (the inherited
    // shape) is what matches today.
    let refs = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "ping".to_string(),
            kind: TargetKind::Method { class: "C".to_string() },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::WORKSPACE,
    );
    assert!(
        refs.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&consumer_path))),
        "refs_to(C::ping) missed consumer's $$x->ping() call site \
         (multi-hop: $$x typed as C only post-enrichment). hits: {:?}",
        refs.iter().map(|r| (&r.key, r.span.start.row)).collect::<Vec<_>>(),
    );
}

/// Perf bench, gated on `--features perf_bench` so the default
/// `cargo test` never sees it (no `#[ignore]` count). Generates
/// a synthetic workspace with N files × M method-call sites and
/// measures `refs_to` wall time. Useful when changing the
/// invocant resolver — gut-check the cost. Run with:
///   cargo test --release --features perf_bench -- --nocapture \
///     bench_refs_to_invocant_resolution
#[cfg(feature = "perf_bench")]
#[test]
fn bench_refs_to_invocant_resolution() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;
    use std::time::Instant;

    const N_FILES: usize = 200;
    const M_CALLS: usize = 50;
    const R_REPS: usize = 50;

    // Producer: defines `B::touch` plus a constructor.
    let producer_src = r#"
package B;
use Exporter 'import';
our @EXPORT_OK = qw(make_b);

sub new    { return bless {}, shift }
sub make_b { return B->new }
sub touch  { 1 }
1;
"#;

    let store = OpenDocs::new();
    let idx = ModuleIndex::new_for_test();
    let producer_path = PathBuf::from("/tmp/bench_b.pm");
    idx.register_workspace_module(producer_path.clone(), Arc::new(parse(producer_src)));
    idx.insert_workspace_for_test(producer_path, parse(producer_src));

    // N consumer files, each with M method-call sites that mix:
    //  - $b->touch() (var invocant, cross-file enrichment)
    //  - B->touch() (bareword invocant)
    //  - $self->touch() (enclosing-class invocant)
    //  - $b->touch()->touch() (chain invocant)
    //  - make_b()->touch() (function-call invocant)
    for f in 0..N_FILES {
        let mut src = String::from(
            "package Consumer;\nuse B qw(make_b);\nsub run {\n  my $self = shift;\n  my $b = make_b();\n",
        );
        for c in 0..M_CALLS {
            match c % 5 {
                0 => src.push_str("  $b->touch();\n"),
                1 => src.push_str("  B->touch();\n"),
                2 => src.push_str("  $self->touch();\n"),
                3 => src.push_str("  $b->touch()->touch();\n"),
                _ => src.push_str("  make_b()->touch();\n"),
            }
        }
        src.push_str("}\n1;\n");
        let path = PathBuf::from(format!("/tmp/bench_consumer_{}.pm", f));
        let mut fa = parse(&src);
        fa.enrich_imported_types_with_keys(Some(&idx));
        idx.insert_workspace_for_test(path, fa);
    }

    let target = TargetRef {
        name: "touch".to_string(),
        kind: TargetKind::Method { class: "B".to_string() },
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };

    // Warm-up — JIT'd registry caches, lazy index allocs.
    let _ = refs_to(&store, Some(&idx), &target, RoleMask::WORKSPACE);

    let t0 = Instant::now();
    let mut total_hits: usize = 0;
    for _ in 0..R_REPS {
        let refs = refs_to(&store, Some(&idx), &target, RoleMask::WORKSPACE);
        total_hits += refs.len();
    }
    let elapsed = t0.elapsed();
    let per_call = elapsed / (R_REPS as u32);
    eprintln!(
        "BENCH refs_to: {} files × {} calls × {} reps = {} hits in {:?} ({:?}/call avg)",
        N_FILES, M_CALLS, R_REPS, total_hits, elapsed, per_call,
    );
}

/// Discriminator: a chain hop where the inner receiver's class is
/// only known via cross-file enrichment. Hybrid branch (cache + bag
/// fallback inside `invocant_class_of_method_call`) handles VARIABLE
/// invocants whose type comes from enrichment, but does NOT handle
/// CHAIN invocants (`$x->makeFoo()->ping()`) when the inner
/// `$x->makeFoo()` ref's invocant_class cache stayed None at build
/// time — the hybrid's bag fallback hits `receiver_value`
/// which doesn't know how to walk a chain at read time. Option 2's
/// helper recurses on the inner receiver via `call_ref_by_start`,
/// re-resolving fresh, so cross-file enrichment composes through
/// every chain hop.
///
/// Expected:
///   * Option 2 branch: passes (refs_to finds the consumer's chain hop).
///   * Hybrid branch: fails (chain hop's class stays unknown).
#[test]
fn refs_to_cross_file_chain_hop_post_enrichment() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    // Producer P — defines a class returning itself (so makeFoo's return is P).
    let producer_src = r#"
package P;
use Exporter 'import';
our @EXPORT_OK = qw(makeP);

sub new     { return bless {}, shift }
sub makeP   { return P->new }
sub makeFoo { return P->new }
sub ping    { 1 }
1;
"#;
    // Consumer A — uses P, builds a chain whose inner receiver
    // ($x) is typed only by cross-file enrichment.
    let consumer_src = r#"
use P qw(makeP);
my $x = makeP();
$x->makeFoo()->ping();
1;
"#;

    let producer_path = PathBuf::from("/tmp/chain_xfile_p.pm");
    let consumer_path = PathBuf::from("/tmp/chain_xfile_consumer.pm");

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(producer_path.clone(), Arc::new(parse(producer_src)));

    let mut consumer_fa = parse(consumer_src);
    consumer_fa.enrich_imported_types_with_keys(Some(&idx));

    // Sanity: $x types as P through the index.
    let x_type = consumer_fa.inferred_type_via_bag_ctx(
        "$x",
        crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: 4, column: 0 }),
        Some(&idx),
    );
    assert_eq!(
        x_type.as_ref().and_then(|t| t.class_name()),
        Some("P"),
        "precondition: the index must type $$x as P; got {:?}",
        x_type,
    );

    let store = OpenDocs::new();
    idx.insert_workspace_for_test(producer_path, parse(producer_src));
    idx.insert_workspace_for_test(consumer_path.clone(), consumer_fa);

    // refs_to(P::ping) — the consumer's `->ping()` is reachable
    // only by typing `$x->makeFoo()` (the chain hop's invocant)
    // through the cross-file P::makeFoo return type. Only works
    // if the helper resolves the chain hop fresh against the bag.
    let refs = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "ping".to_string(),
            kind: TargetKind::Method { class: "P".to_string() },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::WORKSPACE,
    );
    assert!(
        refs.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&consumer_path))),
        "refs_to(P::ping) missed the chain hop $$x->makeFoo()->ping(). \
         The inner $$x->makeFoo() invocant ($$x) was typed only by \
         cross-file enrichment; chain typing must compose through the \
         bag at read time. hits: {:?}",
        refs.iter().map(|r| (&r.key, r.span.start.row)).collect::<Vec<_>>(),
    );
}

/// Highlights chain-hop case: receiver class only known via cross-file
/// `Member` resolution (`$x->makeFoo()->ping()` — `makeFoo`
/// returns a cross-file class). The set's origin-narrowed projection
/// threads the index through the same invocant ladder references uses,
/// so both call sites group.
#[test]
fn find_highlights_cross_file_chain_hop_post_enrichment() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let producer_src = r#"
package P;
use Exporter 'import';
our @EXPORT_OK = qw(makeP);

sub new     { return bless {}, shift }
sub makeP   { return P->new }
sub makeFoo { return P->new }
sub ping    { 1 }
1;
"#;
    let consumer_src = r#"
use P qw(makeP);
my $x = makeP();
$x->makeFoo()->ping();
$x->makeFoo()->ping();
1;
"#;

    let producer_path = PathBuf::from("/tmp/highlights_chain_p.pm");
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(producer_path, Arc::new(parse(producer_src)));

    let mut consumer_fa = parse(consumer_src);
    consumer_fa.enrich_imported_types_with_keys(Some(&idx));

    // Cursor on the first `->ping()` — column 18 lands on `p` of ping.
    // The origin rides a real tier (here WORKSPACE), as every queried
    // document does — a tierless origin is admitted by no mask.
    let consumer_path = PathBuf::from("/tmp/highlights_chain_consumer.pl");
    let store = OpenDocs::new();
    idx.insert_workspace_for_test(consumer_path.clone(), consumer_fa.clone());
    let highlights = resolve(
        &store,
        &consumer_fa,
        FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(consumer_path)),
        tree_sitter::Point { row: 3, column: 18 },
        Some(&idx),
        OverrideScope::default(),
    )
    .highlights();

    // Both call sites of `->ping()` share the same chain receiver
    // shape; they must highlight together once chain typing
    // composes through the bag at read time.
    assert_eq!(
        highlights.len(),
        2,
        "highlights should match both $$x->makeFoo()->ping() sites \
         once chain typing through cross-file enrichment is threaded \
         via module_index. got {:?}",
        highlights,
    );
}

/// Minion task references fan out cross-file. `$minion->add_task('T' => sub)`
/// stamps a `Handler` owned by `Class("Minion")`; every dispatch site
/// (`enqueue`, and crm's tenant sugar) emits a `DispatchCall` ref carrying
/// the same `(name, owner)`. Pairing is owner+name only — the dispatcher
/// verb never enters the match — so `refs_to(TargetKind::Handler)` collects
/// the registration AND every caller across files. This is the resolve-side
/// contract the LSP `references` handler and the `--references` CLI both lean
/// on for "go to references on a minion task".
#[test]
fn refs_to_handler_fans_out_across_files() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_reg = PathBuf::from("/tmp/resolve_minion_reg.pm");
    let path_call = PathBuf::from("/tmp/resolve_minion_call.pm");

    // Registry file: add_task stamps the Handler (owner Class("Minion")).
    let fa_reg = parse(
        "package App::Tasks;\nuse Minion;\n\
sub setup ($minion) {\n  $minion->add_task('send_email' => sub ($job, $to) { 1 });\n}\n1;\n",
    );
    idx.insert_workspace_for_test(path_reg.clone(), fa_reg);

    // Caller file: plain enqueue dispatch site → DispatchCall ref.
    let fa_call = parse(
        "package App::Caller;\nuse Minion;\n\
sub fire ($minion) {\n  $minion->enqueue('send_email' => ['a@b']);\n}\n1;\n",
    );
    idx.insert_workspace_for_test(path_call.clone(), fa_call);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "send_email".to_string(),
            kind: TargetKind::Handler {
                owner: crate::model::file_analysis::HandlerOwner::Class("Minion".to_string()),
                name: "send_email".to_string(),
                qualifier: None,
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );

    assert!(
        results
            .iter()
            .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_reg))),
        "expected the add_task registration in the registry file, got {:?}",
        results,
    );
    assert!(
        results
            .iter()
            .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_call))),
        "expected the cross-file enqueue caller, got {:?}",
        results,
    );
}

/// A task's keys are the keys an `enqueue` passes it, across files:
/// `enqueue(mail => [timeout => 1])` names the key the task reads as
/// `$o{timeout}`, and the read finds the call's key back.
#[test]
fn a_task_takes_the_keys_its_enqueue_passes_across_files() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_reg = PathBuf::from("/tmp/resolve_minion_keys_reg.pm");
    let path_call = PathBuf::from("/tmp/resolve_minion_keys_call.pm");
    let fa_reg = parse(
        "package App::Tasks;\nuse Minion;\n\
sub setup ($minion) {\n  $minion->add_task(mail => sub ($job, %o) { $o{timeout} });\n}\n1;\n",
    );
    let fa_call = parse(
        "package App::Caller;\nuse Minion;\n\
sub fire ($minion) {\n  $minion->enqueue(mail => [timeout => 1]);\n}\n1;\n",
    );
    idx.insert_workspace_for_test(path_reg.clone(), fa_reg.clone());
    idx.insert_workspace_for_test(path_call.clone(), fa_call.clone());
    let key = |p: &PathBuf| FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(p));
    let at = |row, column| tree_sitter::Point { row, column };

    let defs = resolve(&store, &fa_call, key(&path_call), at(3, 28), Some(&idx), OverrideScope::default()).definitions();
    assert!(
        defs.iter().any(|d| file_key_eq(&d.key, &key(&path_reg)) && d.span.start == at(3, 48)),
        "the enqueued key lands on the task's read, got {defs:?}",
    );
    let refs = resolve(&store, &fa_reg, key(&path_reg), at(3, 48), Some(&idx), OverrideScope::default()).references();
    assert!(
        refs.iter().any(|r| file_key_eq(&r.key, &key(&path_call)) && r.span.start == at(3, 28)),
        "the task's key finds the enqueue that passes it, got {refs:?}",
    );
}

/// A hash written as a call's argument holds the keys of the parameter
/// that argument binds, and a callee's names start after its places.
#[test]
fn keys_link_by_place() {
    let store = OpenDocs::new();
    let path = PathBuf::from("/tmp/resolve_keys_by_place.pl");
    let fa = parse(
        "use strict;\n\
sub f { my ($x, $o) = @_; $o->{timeout} }\n\
f(1, {timeout => 1});\n\
sub g { my ($x, %a) = @_; $a{retries} }\n\
g(1, retries => 2);\n",
    );
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), fa.clone());
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(&path));
    let at = |row, column| tree_sitter::Point { row, column };
    let defs = resolve(&store, &fa, key.clone(), at(2, 6), Some(&idx), OverrideScope::default()).definitions();
    assert!(defs.iter().any(|d| d.span.start == at(1, 31)), "the hash's key lands on the parameter's read, got {defs:?}");
    let refs = resolve(&store, &fa, key.clone(), at(1, 31), Some(&idx), OverrideScope::default()).references();
    assert!(refs.iter().any(|r| r.span.start == at(2, 6)), "the read finds the call's key, got {refs:?}");
    let defs = resolve(&store, &fa, key, at(4, 5), Some(&idx), OverrideScope::default()).definitions();
    assert!(defs.iter().any(|d| d.span.start == at(3, 29)), "a name after a place lands on its read, got {defs:?}");
}

/// A subclass's constructor call passes the keys its parent declares, though
/// the subclass declares none of its own.
#[test]
fn a_subclass_new_passes_its_parent_s_constructor_keys() {
    let store = OpenDocs::new();
    let path = PathBuf::from("/tmp/resolve_subclass_new_keys.pl");
    let fa = parse(
        "package Foo;\nuse Moo;\nhas name => (is => 'ro');\n\
package Bar;\nuse Moo;\nextends 'Foo';\n\
package main;\nBar->new(name => 1);\n",
    );
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), fa.clone());
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(&path));
    let at = |row, column| tree_sitter::Point { row, column };
    let defs = resolve(&store, &fa, key.clone(), at(7, 10), Some(&idx), OverrideScope::default()).definitions();
    assert!(defs.iter().any(|d| d.span.start.row == 2), "the key lands on the parent's `has`, got {defs:?}");
    let refs = resolve(&store, &fa, key, at(2, 4), Some(&idx), OverrideScope::default()).references();
    assert!(refs.iter().any(|r| r.span.start == at(7, 9)), "the `has` finds the subclass's call, got {refs:?}");
}

/// The shapes that collect a call's names, and a slice's keys, link like
/// `my %args = @_; $args{k}` does.
#[test]
fn collecting_shapes_and_slices_take_the_call_s_keys() {
    let store = OpenDocs::new();
    let path = PathBuf::from("/tmp/resolve_collecting_shapes.pl");
    let fa = parse(
        "use strict;\n\
sub a { my $o = {@_}; $o->{timeout} }\n\
sub b { my %o = (retries => 3, @_); $o{timeout} }\n\
sub c { my $class = shift; my %o = @_ == 1 ? %{$_[0]} : @_; $o{timeout} }\n\
sub d { my %o = @_; my ($t) = @o{qw(timeout retries)}; }\n\
a(timeout => 1); b(timeout => 1); main->c(timeout => 1); d(timeout => 1);\n",
    );
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), fa.clone());
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(&path));
    let at = |row, column| tree_sitter::Point { row, column };
    for (call, read) in [(at(5, 3), at(1, 27)), (at(5, 20), at(2, 39)), (at(5, 43), at(3, 63)), (at(5, 60), at(4, 36))] {
        let defs = resolve(&store, &fa, key.clone(), call, Some(&idx), OverrideScope::default()).definitions();
        assert!(defs.iter().any(|d| d.span.start == read), "{call:?} lands on the read at {read:?}, got {defs:?}");
    }
}

/// A dotted helper's keys are the keys its chained call passes.
#[test]
fn a_dotted_helper_takes_the_keys_its_call_passes() {
    let store = OpenDocs::new();
    let path = PathBuf::from("/tmp/resolve_dotted_helper_keys.pl");
    let fa = parse(
        "use Mojolicious::Lite -signatures;\n\
helper 'users.fetch' => sub ($c, %o) { $o{timeout} };\n\
get '/' => sub ($c) { $c->users->fetch(timeout => 1) };\n",
    );
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(&path));
    let at = |row, column| tree_sitter::Point { row, column };
    let defs = resolve(&store, &fa, key.clone(), at(2, 39), None, OverrideScope::default()).definitions();
    assert!(defs.iter().any(|d| d.span.start == at(1, 42)), "the call's key lands on the helper's read, got {defs:?}");
}

/// A helper's callback held by a variable is the callable its write
/// passes: the call's keys land on the held sub's reads as on a written one.
#[test]
fn a_held_helper_callback_takes_the_keys_its_call_passes() {
    let store = OpenDocs::new();
    let path = PathBuf::from("/tmp/resolve_held_helper_keys.pl");
    let fa = parse(
        "use Mojolicious::Lite -signatures;\n\
my $fetch = sub ($c, %o) { $o{timeout} };\n\
helper fetch => $fetch;\n\
get '/' => sub ($c) { $c->fetch(timeout => 1) };\n",
    );
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(&path));
    let at = |row, column| tree_sitter::Point { row, column };
    let defs = resolve(&store, &fa, key.clone(), at(3, 32), None, OverrideScope::default()).definitions();
    assert!(defs.iter().any(|d| d.span.start == at(1, 30)), "the call's key lands on the held sub's read, got {defs:?}");
}

/// The query-time `ReceiverGated` gap closer: a Handler `refs_to` must
/// include a dispatch call-site in a NON-OPEN workspace file whose receiver
/// `isa Minion` only CROSS-FILE and which does NOT `use Minion` itself. The
/// emit-hook path can't fire (no `use Minion` trigger) and the file is never
/// enriched (workspace, not open), so nothing materializes a `DispatchCall`
/// ref. Under enrichment-eager promotion this call site was invisible
/// (the previously-`#[ignore]`d gap); query-time resolution of the gated
/// candidate against the cross-file `My::Minion isa Minion` chain surfaces
/// it. See `docs/adr/receiver-gated-dispatch.md`.
#[test]
fn refs_to_handler_finds_dispatch_in_unenriched_cross_file_subclass() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let store = OpenDocs::new();
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);

    // `My::Minion isa Minion`, established cross-file in the index.
    let minion_sub_path = PathBuf::from("/tmp/rg_my_minion.pm");
    let minion_sub_fa = parse("package My::Minion;\nuse parent 'Minion';\nsub new { bless {}, shift }\n1;\n");
    idx.register_workspace_module(minion_sub_path, Arc::new(minion_sub_fa));

    // Registry file (open/workspace): add_task stamps the Handler.
    let path_reg = PathBuf::from("/tmp/rg_minion_reg.pm");
    let fa_reg = parse(
        "package App::Tasks;\nuse Minion;\n\
sub setup ($minion) {\n  $minion->add_task('send_email' => sub ($job, $to) { 1 });\n}\n1;\n",
    );
    idx.insert_workspace_for_test(path_reg.clone(), fa_reg);

    // Caller: receiver is a cross-file Minion SUBCLASS, and the file does
    // NOT `use Minion`. Built without enrichment (insert_workspace_for_test mirrors
    // the indexer). No materialized DispatchCall ref — must resolve lazily.
    let path_call = PathBuf::from("/tmp/rg_minion_call.pm");
    let fa_call = parse(
        "package App::Worker;\n\
sub fire {\n  my $self = shift;\n  my $minion = My::Minion->new;\n  $minion->enqueue('send_email' => ['a@b']);\n}\n1;\n",
    );
    // Sanity: no DispatchCall ref was materialized at build (query-time path
    // is the only thing that can surface this site).
    assert!(
        !fa_call.refs().iter().any(|r|
            matches!(&r.kind, crate::model::file_analysis::RefKind::DispatchCall { .. })),
        "precondition: the caller must have NO materialized DispatchCall ref",
    );
    idx.insert_workspace_for_test(path_call.clone(), fa_call);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "send_email".to_string(),
            kind: TargetKind::Handler {
                owner: crate::model::file_analysis::HandlerOwner::Class("Minion".to_string()),
                name: "send_email".to_string(),
                qualifier: None,
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );

    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_reg))),
        "expected the add_task registration; got {:?}",
        results,
    );
    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_call))),
        "expected the cross-file enqueue call-site in the unenriched subclass \
         worker to surface via query-time gated resolution; got {:?}",
        results,
    );
}

/// A package that declares its exports via a runtime exporter setup
/// (Sub::Exporter) must let cross-file `refs_to` fan the defining sub
/// out to a consumer's `use X qw/name/` import and call site — the
/// same as a `@EXPORT_OK` sub. Models the export so the import resolves.
#[test]
fn refs_to_fans_runtime_exported_sub_to_consumer() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_def = PathBuf::from("/tmp/runtime_export_def.pm");
    let path_use = PathBuf::from("/tmp/runtime_export_use.pm");

    // Exporting package: names come from Sub::Exporter, not @EXPORT_OK.
    let fa_def = parse(
        "package Sugar::Sub;\n\
         use Sub::Exporter -setup => { exports => [qw/sweeten/] };\n\
         sub sweeten { 42 }\n1;\n",
    );
    idx.insert_workspace_for_test(path_def.clone(), fa_def);

    // Consumer imports and calls it.
    let fa_use = parse(
        "package Consumer;\n\
         use Sugar::Sub qw/sweeten/;\n\
         sub run { sweeten(); }\n1;\n",
    );
    idx.insert_workspace_for_test(path_use.clone(), fa_use);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "sweeten".to_string(),
            kind: TargetKind::Sub { package: Some("Sugar::Sub".to_string()) },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );

    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_def))
            && r.access == AccessKind::Declaration),
        "expected declaration of sweeten in the exporting package; got {:?}",
        results,
    );
    assert!(
        results.iter().any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&path_use))),
        "expected the consumer's import/call of sweeten to fan out; got {:?}",
        results,
    );
}

/// Bare `use Bank;` auto-imports `@EXPORT` — a fact the single-file walk
/// can't see, so the consumer's `make_account()` call is left
/// `resolved_package: None`. Both rename directions must still link source
/// and consumer: `refs_to` defers the call's package resolution to the
/// index at query time (`call_package`), the same lazy seam method
/// dispatch + deferred hash-key owners use. (The explicit-`qw/.../` case
/// already pins at build time — this is the implicit-export gap.)
#[test]
fn refs_to_links_implicit_export_to_bare_use_consumer() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let store = OpenDocs::new();
    let def = PathBuf::from("/tmp/impl_export_def.pm");
    let consumer = PathBuf::from("/tmp/impl_export_use.pl");

    let def_src = "package Bank;\n\
         use Exporter 'import';\n\
         our @EXPORT = ('make_account');\n\
         sub make_account { 1 }\n1;\n";
    // Bare `use Bank;` — no import list; `make_account` arrives via @EXPORT.
    let use_src = "use Bank;\nmy $a = make_account('Ada');\n";

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(def.clone(), Arc::new(parse(def_src)));

    idx.insert_workspace_for_test(def.clone(), parse(def_src));
    idx.insert_workspace_for_test(consumer.clone(), parse(use_src));

    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "make_account".to_string(),
        kind: TargetKind::Sub { package: Some("Bank".to_string()) },
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    let refs = refs_to(&store, Some(&idx), &target, RoleMask::EDITABLE);
    let hit = |p: &PathBuf| refs.iter().any(|r| matches!(&r.key, FileKey::Path(x) if *x == crate::util::canonical_path::CanonicalPath::resolve(p)));

    assert!(hit(&def), "missed Bank::make_account decl. hits: {:?}", refs);
    assert!(
        hit(&consumer),
        "missed bare-`use`-consumer's make_account() call (implicit @EXPORT). hits: {:?}",
        refs,
    );
}

/// A bare word is a call to what its name resolves to with the index,
/// whatever the build could see: a sub a bare `use` exports (`@EXPORT`),
/// one its package declares in another file. One that resolves nowhere is
/// no call.
#[test]
fn bareword_resolves_through_the_index() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let store = OpenDocs::new();
    let bank = PathBuf::from("/tmp/bareword_bank.pm");
    let app = PathBuf::from("/tmp/bareword_app.pm");
    let consumer = PathBuf::from("/tmp/bareword_use.pl");
    let bank_src = "package Bank;\nuse Exporter 'import';\nour @EXPORT = ('make_account');\nsub make_account { 1 }\n1;\n";
    let app_src = "package App;\nsub helper { 1 }\n1;\n";
    let use_src = "package App;\nuse Bank;\nmy $a = make_account;\nmy $b = helper;\nmy $c = STRAY;\nhelper();\n";

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(bank.clone(), Arc::new(parse(bank_src)));
    idx.register_workspace_module(app.clone(), Arc::new(parse(app_src)));
    idx.insert_workspace_for_test(bank.clone(), parse(bank_src));
    idx.insert_workspace_for_test(consumer.clone(), parse(use_src));

    let fa = parse(use_src);
    let word = |name: &str| fa.refs().iter().find(|r| r.target_name == name && r.kind == RefKind::Bareword).expect(name).clone();
    for name in ["make_account", "helper"] {
        assert!(fa.is_function_call(&word(name), Some(&idx)), "{name} is a call with the index");
        assert!(!fa.is_function_call(&word(name), None), "{name}'s declaration is in another file");
    }
    assert!(!fa.is_function_call(&word("STRAY"), Some(&idx)), "a word nothing declares calls nothing");

    let in_consumer = |package: &str, name: &str| -> Vec<usize> {
        let target = TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: name.to_string(),
            kind: TargetKind::Sub { package: Some(package.to_string()) },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        };
        let consumer = crate::util::canonical_path::CanonicalPath::resolve(&consumer);
        let mut rows: Vec<usize> = refs_to(&store, Some(&idx), &target, RoleMask::EDITABLE)
            .into_iter()
            .filter(|r| matches!(&r.key, FileKey::Path(x) if *x == consumer))
            .map(|r| r.span.start.row)
            .collect();
        rows.sort_unstable();
        rows
    };
    assert_eq!(in_consumer("Bank", "make_account"), vec![2], "references to Bank::make_account reach the bare word");
    assert_eq!(in_consumer("App", "helper"), vec![3, 5], "references to App::helper reach the bare word and the call");
}

/// A call to a sub nothing declares is still a call, with an identity of
/// its own; a bare word of that name calls nothing, so it is none of its
/// references.
#[test]
fn bareword_calling_nothing_is_no_reference_of_a_call() {
    use crate::model::file_analysis::RenameKind;

    let store = OpenDocs::new();
    let path = PathBuf::from("/tmp/bareword_stray.pl");
    let src = "STRAY();\nmy $x = STRAY;\n";
    let fa = parse(src);
    let identity = fa.rename_kind_at(tree_sitter::Point::new(0, 1), None);
    assert!(matches!(identity, Some(RenameKind::Function { ref name, package: None }) if name == "STRAY"), "{identity:?}");
    assert!(fa.rename_kind_at(tree_sitter::Point::new(1, 9), None).is_none());

    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path, parse(src));
    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "STRAY".to_string(),
        kind: TargetKind::Sub { package: None },
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    let rows: Vec<usize> = refs_to(&store, Some(&idx), &target, RoleMask::EDITABLE).iter().map(|r| r.span.start.row).collect();
    assert_eq!(rows, vec![0], "only the call");
}

/// A string a method takes as a class names one where the receiver is of the
/// class whose method the plugin speaks of, which only the index may say: the
/// receiver's class here inherits it in another file.
#[test]
fn a_string_passed_to_a_classes_method_is_a_reference_by_its_receiver() {
    use crate::build::plugin::{rhai_host, PluginRegistry};
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let plugin = r#"
        fn id() { "shop" }
        fn api() { 2 }
        fn language() { "perl" }
        fn triggers() { [] }
        fn class_names() {
            [#{ at: #{ "call": #{ target: #{ Method: #{ class: "Schema", name: "load" } }, place: #{ from_start: 0 } } }, inherits: false }]
        }
    "#;
    let mut plugins = PluginRegistry::new();
    let engine = Arc::new(rhai_host::make_engine());
    plugins.register(Box::new(rhai_host::RhaiPlugin::from_source(plugin, engine).expect("the plugin loads")));
    let plugins = Arc::new(plugins);
    let built = |src: &str| {
        let tree = crate::build::builder::create_parser().parse(src, None).unwrap();
        crate::build::builder::build_with_plugins(&tree, src.as_bytes(), plugins.clone())
    };

    let user_src = "my $schema = Shop::Schema->new;\n\
         $schema->load('Row');\n\
         my $disk = Disk->new;\n\
         $disk->load('Row');\n\
         $unknown->load('Row');\n\
         $schema->load(1, 'Row');\n";
    // A closed file is held without its witnesses, which type the receivers.
    let whole = built(user_src);
    let (held, surface) = (whole.clone(), crate::model::surface::Surface::project(&whole));
    let cache = crate::index::pack_bag_cache::PackBagCache::new(8 * 1024 * 1024, move |_: &std::path::Path, _: bool| Ok(whole.clone()));
    let idx = ModuleIndex::new_for_test().with_bag_cache(Arc::new(cache));
    for (path, src) in [
        ("/tmp/class_arg_row.pm", "package Row;\nsub new { bless {}, shift }\n1;\n"),
        ("/tmp/class_arg_schema.pm", "package Shop::Schema;\nuse parent -norequire, 'Schema';\nsub new { bless {}, shift }\n1;\n"),
        ("/tmp/class_arg_disk.pm", "package Disk;\nsub new { bless {}, shift }\nsub load { }\n1;\n"),
    ] {
        idx.insert_workspace_for_test(PathBuf::from(path), built(src));
        idx.register_workspace_module(PathBuf::from(path), Arc::new(built(src)));
    }
    let rows_only = crate::model::file_analysis::Residency::RowsOnly;
    let _ = idx.register_workspace_stripping(PathBuf::from("/tmp/class_arg_use.pl"), held, rows_only, surface);
    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "Row".to_string(),
        kind: TargetKind::Package,
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    let user = crate::util::canonical_path::CanonicalPath::resolve(&PathBuf::from("/tmp/class_arg_use.pl"));
    let rows: Vec<usize> = refs_to(&OpenDocs::new(), Some(&idx), &target, RoleMask::EDITABLE)
        .into_iter()
        .filter(|r| matches!(&r.key, FileKey::Path(x) if *x == user))
        .map(|r| r.span.start.row)
        .collect();
    assert_eq!(rows, [1], "the argument of Schema's method alone");
}

/// Cross-file return-hash key rename: a sub's `return { host => … }` key,
/// consumed in another file as `$c->{host}` where `$c = imported_sub()`.
/// Both directions must reach the producer's real def + the consumer access:
///   * owner identity is unified (producer package stamped on the consumer
///     access — `Sub{Some("Cfg"), get_config}` both sides);
///   * the consumer access in an UNENRICHED workspace file (owner `Variable`)
///     re-derives cross-file via `deferred_hash_key_owner`'s function-binding
///     arm, so a producer-origin rename doesn't depend on open-doc enrichment;
///   * no synthetic stub exists, so no phantom `0:0` decl appears.
#[test]
fn refs_to_links_return_hash_key_cross_file() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let store = OpenDocs::new();
    let prod = PathBuf::from("/tmp/rk_cfg.pm");
    let cons = PathBuf::from("/tmp/rk_consumer.pl");

    let prod_src = "package Cfg;\n\
         use Exporter 'import';\n\
         our @EXPORT = ('get_config');\n\
         sub get_config { return { host => 'h', port => 1 }; }\n1;\n";
    let cons_src = "use Cfg;\nmy $c = get_config();\nmy $h = $c->{host};\n";

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(prod.clone(), Arc::new(parse(prod_src)));
    idx.insert_workspace_for_test(prod.clone(), parse(prod_src));
    // Consumer stays UNENRICHED in the store (a workspace file), exercising the
    // deferred owner re-derivation rather than the eager enrichment fixup.
    idx.insert_workspace_for_test(cons.clone(), parse(cons_src));

    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "host".to_string(),
        kind: TargetKind::HashKeyOfSub {
            package: Some("Cfg".to_string()),
            name: "get_config".to_string(),
        },
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    assert!(target.supports_cross_file_rename(), "HashKeyOfSub must rename cross-file now");

    let refs = refs_to(&store, Some(&idx), &target, RoleMask::EDITABLE);
    let hit = |p: &PathBuf| refs.iter().any(|r| matches!(&r.key, FileKey::Path(x) if *x == crate::util::canonical_path::CanonicalPath::resolve(p)));
    assert!(hit(&prod), "missed producer's host def. hits: {:?}", refs);
    assert!(
        hit(&cons),
        "missed consumer's $c->{{host}} access (deferred cross-file owner). hits: {:?}",
        refs,
    );
    // The unified model has no zero-span synthetic stub → no phantom decl.
    assert!(
        !refs.iter().any(|r| r.span.start.row == 0 && r.span.start.column == 0),
        "phantom 0:0 edit must not appear. hits: {:?}",
        refs,
    );
    // `port` (sibling key, same sub) must stay out.
    assert_eq!(refs.len(), 2, "exactly producer def + consumer access. hits: {:?}", refs);
}

/// Cross-file plain-sub references: an exported sub defined in one
/// workspace file, imported and called from two others, plus an
/// unrelated same-named sub in a *different* package that must NOT
/// be collected. Mirrors the crm `info_to_task` case (def in
/// TaskInfo, callers in TaskProxy + tests). The def-site query is the
/// one the hand-rolled CLI walk used to miss — here exercised through
/// `refs_to`, the single path both backend and CLI now share.
#[test]
fn references_cross_file_sub_fans_out_and_stays_package_scoped() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let def = PathBuf::from("/tmp/xsub_def.pm");
    let caller1 = PathBuf::from("/tmp/xsub_c1.pm");
    let caller2 = PathBuf::from("/tmp/xsub_c2.pm");
    let decoy = PathBuf::from("/tmp/xsub_decoy.pm");

    idx.insert_workspace_for_test(
        def.clone(),
        parse("package TaskInfo;\nuse Exporter 'import';\nour @EXPORT_OK = qw/info_to_task/;\nsub info_to_task { 1 }\n1;\n"),
    );
    idx.insert_workspace_for_test(
        caller1.clone(),
        parse("package TaskProxy;\nuse TaskInfo qw/info_to_task/;\nsub run { info_to_task(); }\n1;\n"),
    );
    idx.insert_workspace_for_test(
        caller2.clone(),
        parse("use TaskInfo qw/info_to_task/;\ninfo_to_task();\n1;\n"),
    );
    // Decoy: a *different* package with a same-named sub, never imported.
    idx.insert_workspace_for_test(
        decoy.clone(),
        parse("package Other;\nsub info_to_task { 99 }\nsub use_it { info_to_task(); }\n1;\n"),
    );

    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "info_to_task".to_string(),
        kind: TargetKind::Sub { package: Some("TaskInfo".to_string()) },
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    let refs = refs_to(&store, Some(&idx), &target, RoleMask::EDITABLE);
    let hit = |p: &PathBuf| refs.iter().any(|r| matches!(&r.key, FileKey::Path(x) if *x == crate::util::canonical_path::CanonicalPath::resolve(p)));

    assert!(hit(&def), "missed TaskInfo def. hits: {:?}", refs);
    assert!(hit(&caller1), "missed TaskProxy caller. hits: {:?}", refs);
    assert!(hit(&caller2), "missed top-level caller. hits: {:?}", refs);
    assert!(
        !hit(&decoy),
        "cross-linked Other::info_to_task (unrelated package). hits: {:?}",
        refs,
    );
}

/// Cross-file method references via inheritance: a method defined on
/// a parent/role, called on a child instance (`$child->m()`) in
/// another file, must surface when the *parent* class is the target.
/// This is the crm role case (`GenericCo::Role::REST::success` called as
/// `$c->success` in every controller that `with`s the role) and the
/// `todays_rate`/`add_data` shape generally. The matcher uses
/// `member_rename_chain`, so the parent is on the invocant's
/// resolution chain; an unrelated class sharing the method name is
/// not, and stays out.
#[test]
fn references_cross_file_method_matches_inheriting_invocant() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    // Role/parent defines `success`; child consumes it via `use parent`.
    let role_src = "package Role::REST;\nsub success { 1 }\n1;\n";
    let child_src = "package Ctrl;\nuse parent 'Role::REST';\nsub find ($c) { $c->success(); }\n1;\n";
    // Decoy: an unrelated class with its own `success`, called on its
    // own instance — must NOT be attributed to Role::REST.
    let decoy_src = "package Loner;\nsub new { bless {}, shift }\nsub success { 0 }\nsub go { my $x = Loner->new; $x->success(); }\n1;\n";

    let role_path = PathBuf::from("/tmp/inh_role.pm");
    let child_path = PathBuf::from("/tmp/inh_child.pm");
    let decoy_path = PathBuf::from("/tmp/inh_decoy.pm");

    // Module index carries parents so the child's cross-file ancestor
    // walk reaches Role::REST.
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(role_path.clone(), Arc::new(parse(role_src)));
    idx.register_workspace_module(child_path.clone(), Arc::new(parse(child_src)));

    let store = OpenDocs::new();
    idx.insert_workspace_for_test(role_path.clone(), parse(role_src));
    idx.insert_workspace_for_test(child_path.clone(), parse(child_src));
    idx.insert_workspace_for_test(decoy_path.clone(), parse(decoy_src));

    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "success".to_string(),
        kind: TargetKind::Method { class: "Role::REST".to_string() },
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    let refs = refs_to(&store, Some(&idx), &target, RoleMask::EDITABLE);
    let hit = |p: &PathBuf| refs.iter().any(|r| matches!(&r.key, FileKey::Path(x) if *x == crate::util::canonical_path::CanonicalPath::resolve(p)));

    assert!(hit(&role_path), "missed Role::REST::success decl. hits: {:?}", refs);
    assert!(
        hit(&child_path),
        "missed $c->success() in child controller (inherited from Role::REST). hits: {:?}",
        refs,
    );
    assert!(
        !hit(&decoy_path),
        "cross-linked Loner::success (unrelated class, own method). hits: {:?}",
        refs,
    );
}

/// `references_mask_for`: a target declared in editable space (open or
/// workspace) scopes to EDITABLE so "find references" never scans
/// @INC; a target with no editable declaration widens to VISIBLE.
#[test]
fn references_mask_scopes_to_editable_for_project_symbols() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let def = PathBuf::from("/tmp/mask_def.pm");
    idx.insert_workspace_for_test(
        def.clone(),
        parse("package Proj;\nsub thing { 1 }\n1;\n"),
    );

    // Declared in the workspace → editable, no dep scan.
    let in_ws = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "thing".to_string(),
        kind: TargetKind::Sub { package: Some("Proj".to_string()) },
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    assert_eq!(
        references_mask_for(&store, Some(&idx), &in_ws).bits(),
        RoleMask::EDITABLE.bits(),
        "project-declared sub should scope to EDITABLE",
    );

    // No editable declaration anywhere → widen to VISIBLE so refs into
    // a dependency-defined symbol still surface.
    let dep_only = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "nowhere".to_string(),
        kind: TargetKind::Sub { package: Some("CPAN::Thing".to_string()) },
        method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    assert_eq!(
        references_mask_for(&store, Some(&idx), &dep_only).bits(),
        RoleMask::VISIBLE.bits(),
        "symbol with no editable decl should widen to VISIBLE",
    );
}


/// A Perl construction calls `new` by name, so a constructor's references
/// are retrieved under its name alone, never its classes'.
#[test]
fn a_perl_constructor_retrieves_under_its_name() {
    let fa = parse("package Base;\nsub new { bless {}, shift }\npackage Kid;\nuse parent -norequire, 'Base';\n1;\n");
    assert!(fa.symbols().iter().any(|s| s.name == "new" && s.is_constructor()));
    let target = TargetRef::method("new".into(), "Base".into(), None, &fa, None, OverrideScope::Dispatch);
    assert!(target.constructed_classes.is_empty());
    assert_eq!(target.retrieval_keys(fa.names()), ["new"]);
}

/// A key a callable takes is one entity across files: the callee's
/// collecting read declares it and every call site's key is a use, and the
/// identically named key the callable RETURNS is not part of it.
#[test]
fn refs_to_an_input_key_joins_the_read_and_the_calls_across_files() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let lib = PathBuf::from("/tmp/resolve_input_key_lib.pm");
    let app = PathBuf::from("/tmp/resolve_input_key_app.pl");
    idx.insert_workspace_for_test(
        lib.clone(),
        parse("package Lib;\nsub new { my ($class, %args) = @_; return bless { host => $args{host} }, $class }\n1;\n"),
    );
    idx.insert_workspace_for_test(app.clone(), parse("use Lib;\nmy $l = Lib->new(host => 'h');\n"));

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "host".to_string(),
            kind: TargetKind::HashKeyOfInput {
                package: Some("Lib".to_string()),
                name: "new".to_string(),
                slot: crate::model::file_analysis::InputSlot::Named,
            },
            method_classes: Default::default(), scope: OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    let in_file = |path: &PathBuf| {
        let want = crate::util::canonical_path::CanonicalPath::resolve(path);
        results.iter().filter(move |r| matches!(&r.key, FileKey::Path(p) if *p == want)).collect::<Vec<_>>()
    };
    let lib_line = "sub new { my ($class, %args) = @_; return bless { host => $args{host} }, $class }";
    let read_col = lib_line.find("$args{host}").unwrap() + "$args{".len();
    let lib_refs = in_file(&lib);
    assert!(lib_refs.iter().any(|r| (r.span.start.row, r.span.start.column) == (1, read_col)), "the read: {results:?}");
    let slot_col = lib_line.find("host").unwrap();
    assert!(!lib_refs.iter().any(|r| (r.span.start.row, r.span.start.column) == (1, slot_col)), "not the returned slot: {results:?}");
    assert_eq!(in_file(&app).len(), 1, "the call site's key: {results:?}");
}

/// A Moo class's `BUILDARGS` and `BUILD` read what its `new` is called with.
#[test]
fn a_moo_constructor_s_keys_reach_buildargs_and_build() {
    let store = OpenDocs::new();
    let path = PathBuf::from("/tmp/resolve_moo_build_keys.pl");
    let fa = parse(
        "package Foo; use Moo;\n\
sub BUILDARGS { my ($class, %args) = @_; return { t => $args{timeout} }; }\n\
sub BUILD { my ($self, $args) = @_; $args->{retries} }\n\
package main;\n\
Foo->new(timeout => 1, retries => 2);\n",
    );
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), fa.clone());
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(&path));
    let at = |row, column| tree_sitter::Point { row, column };
    for (call, read) in [(at(4, 10), at(1, 61)), (at(4, 24), at(2, 44))] {
        let defs = resolve(&store, &fa, key.clone(), call, Some(&idx), OverrideScope::default()).definitions();
        assert!(defs.iter().any(|d| d.span.start == read), "{call:?} lands on the read at {read:?}, got {defs:?}");
    }
}

/// `init_arg` spells an attribute's constructor key; `undef` mints none.
#[test]
fn init_arg_spells_the_constructor_key() {
    let store = OpenDocs::new();
    let path = PathBuf::from("/tmp/resolve_init_arg.pl");
    let fa = parse(
        "package Foo; use Moo;\n\
has _timeout => (is => 'ro', init_arg => 'timeout');\n\
has _cache => (is => 'ro', init_arg => undef);\n\
package main;\n\
Foo->new(timeout => 1, _timeout => 2, _cache => 3);\n",
    );
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), fa.clone());
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(&path));
    let at = |row, column| tree_sitter::Point { row, column };
    let defs = resolve(&store, &fa, key.clone(), at(4, 10), Some(&idx), OverrideScope::default()).definitions();
    assert!(defs.iter().any(|d| d.span.start == at(1, 42)), "the key lands on the init_arg string, got {defs:?}");
    for miss in [at(4, 24), at(4, 39)] {
        let defs = resolve(&store, &fa, key.clone(), miss, Some(&idx), OverrideScope::default()).definitions();
        assert!(!defs.iter().any(|d| d.span.start.row <= 2), "{miss:?} names no constructor key, got {defs:?}");
    }
}

/// A task registered by name takes the keys its enqueue passes: the
/// dispatch is a call of the named sub, wherever it is enqueued.
#[test]
fn a_named_task_takes_the_keys_its_enqueue_passes() {
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path_reg = PathBuf::from("/tmp/resolve_named_task_reg.pm");
    let path_call = PathBuf::from("/tmp/resolve_named_task_call.pm");
    let fa_reg = parse(
        "package App::Tasks;\nuse Minion;\n\
sub mail ($job, %o) { $o{timeout} }\n\
sub setup ($minion) { $minion->add_task(mail => \\&mail) }\n1;\n",
    );
    let fa_call = parse(
        "package App::Caller;\nuse Minion;\n\
sub fire ($minion) {\n  $minion->enqueue(mail => [timeout => 1]);\n}\n1;\n",
    );
    idx.insert_workspace_for_test(path_reg.clone(), fa_reg.clone());
    idx.insert_workspace_for_test(path_call.clone(), fa_call.clone());
    let key = |p: &PathBuf| FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(p));
    let at = |row, column| tree_sitter::Point { row, column };
    let defs = resolve(&store, &fa_call, key(&path_call), at(3, 28), Some(&idx), OverrideScope::default()).definitions();
    assert!(
        defs.iter().any(|d| file_key_eq(&d.key, &key(&path_reg)) && d.span.start == at(2, 25)),
        "the enqueued key lands on the named task's read, got {defs:?}",
    );
    let refs = resolve(&store, &fa_reg, key(&path_reg), at(2, 25), Some(&idx), OverrideScope::default()).references();
    assert!(
        refs.iter().any(|r| file_key_eq(&r.key, &key(&path_call)) && r.span.start == at(3, 28)),
        "the task's key finds the enqueue that passes it, got {refs:?}",
    );
}

/// The heatmap asks at every declaration. Those of one name share one
/// reading of its uses, and each still gets only its own.
#[test]
fn declarations_of_one_name_share_one_reading_of_its_uses() {
    let store = OpenDocs::new();
    let lib = PathBuf::from("/tmp/shared_walk_lib.pm");
    let user = PathBuf::from("/tmp/shared_walk_user.pl");
    let fa_lib = parse(
        "package Base; sub new { bless {}, shift }\nsub run { 1 }\n\
package Quiet; our @ISA = ('Base');\n\
package Loud; our @ISA = ('Base');\nsub run { 2 }\n\
package Other; sub new { bless {}, shift }\nsub run { 3 }\n1;\n",
    );
    let fa_user = parse("Base->new->run;\nQuiet->new->run;\nLoud->new->run;\nOther->new->run;\nOther::run();\n");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(lib.clone(), fa_lib.clone());
    idx.insert_workspace_for_test(user.clone(), fa_user);
    let shared = SharedWalks::new(&store, Some(&idx));
    let user = crate::util::canonical_path::CanonicalPath::resolve(&user);
    let uses_of = |row, scope| {
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(&lib));
        let image = resolve(&store, &fa_lib, key, tree_sitter::Point { row, column: 4 }, Some(&idx), scope).reference_image(&shared);
        let rows: Vec<usize> = image.locs.iter().filter(|l| l.access != AccessKind::Declaration).map(|l| l.span.start.row).collect();
        assert_eq!(image.uses_in(&user), rows.len(), "every use is in the user file");
        rows
    };
    assert_eq!(uses_of(1, OverrideScope::Dispatch), [0, 1], "Base's own, and through Quiet, which inherits it");
    assert_eq!(uses_of(4, OverrideScope::Dispatch), [2], "Loud's override");
    assert_eq!(uses_of(6, OverrideScope::Dispatch), [3, 4], "an unrelated class's method, and it called as a sub");
    assert_eq!(uses_of(1, OverrideScope::Hierarchy), [0, 1, 2], "the whole family");
    assert_eq!(shared.names_read(), 1, "`run` is read once for all four asks");
}

/// An accessor is its method and its constructor key: asked from the
/// declaration, both kinds of use count, each once.
#[test]
fn a_shared_walk_joins_the_spellings_of_an_accessor() {
    let store = OpenDocs::new();
    let lib = PathBuf::from("/tmp/shared_walk_accessor.pm");
    let user = PathBuf::from("/tmp/shared_walk_accessor_user.pl");
    let fa_lib = parse("package Point;\nuse Moo;\nhas x => (is => 'ro');\nhas y => (is => 'ro');\n1;\n");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(lib.clone(), fa_lib.clone());
    idx.insert_workspace_for_test(user.clone(), parse("my $p = Point->new(x => 1, y => 2);\n$p->x;\n$p->x;\n$p->y;\n"));
    let shared = SharedWalks::new(&store, Some(&idx));
    let user = crate::util::canonical_path::CanonicalPath::resolve(&user);
    let uses_of = |row| {
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(&lib));
        let at = tree_sitter::Point { row, column: 4 };
        resolve(&store, &fa_lib, key, at, Some(&idx), OverrideScope::default()).reference_image(&shared).uses_in(&user)
    };
    assert_eq!(uses_of(2), 3, "the key and two calls of `x`");
    assert_eq!(uses_of(3), 2, "the key and one call of `y`");
}

/// `$self->escape` runs the sub its class imported, so it is a use of that
/// sub: asked from the call or from the declaration, the answer is the same.
#[test]
fn references_of_an_imported_sub_include_its_method_calls() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let util = "package Util;\nour @EXPORT_OK = qw(escape);\nsub escape { 1 }\n1;\n";
    let class = "package K;\nuse Util qw(escape);\nsub new { bless {}, shift }\nsub go { my $self = shift; $self->escape }\n1;\n";
    // Its own `escape`, never Util's.
    let other = "package Other;\nsub new { bless {}, shift }\nsub escape { 1 }\nsub go { my $self = shift; $self->escape }\n1;\n";
    for (path, src) in [("/tmp/im_util.pm", util), ("/tmp/im_k.pm", class), ("/tmp/im_other.pm", other)] {
        idx.insert_workspace_for_test(PathBuf::from(path), parse(src));
    }
    for (src, row, column) in [(util, 2, 5), (class, 3, 35)] {
        let resolved = resolve_symbol(&parse(src), tree_sitter::Point { row, column }, Some(&idx));
        let Some(ResolvedTarget::Target(target)) = resolved else { panic!("got {resolved:?}") };
        let mut found: Vec<(String, usize)> = refs_to(&OpenDocs::new(), Some(&idx), &target, RoleMask::EDITABLE)
            .iter()
            .map(|r| {
                let FileKey::Path(p) = &r.key else { panic!("got {r:?}") };
                (p.file_name().unwrap().to_string_lossy().into_owned(), r.span.start.row)
            })
            .collect();
        found.sort();
        let want = [("im_k.pm", 1), ("im_k.pm", 3), ("im_util.pm", 1), ("im_util.pm", 2)];
        assert_eq!(found, want.map(|(f, r)| (f.to_string(), r)), "asked at {row}:{column}");
    }
}
