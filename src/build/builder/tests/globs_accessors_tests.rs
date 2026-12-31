use super::*;

// ---- Framework synthesis/detection: requires / Role::Tiny / DBIC ancestry /
//      mk_group_accessors / Mojo -base parent / has comma-form ----

#[test]
fn test_moo_role_requires_is_framework_import() {
    let fa = build_fa(
        "
package My::Role;
use Moo::Role;
requires 'must_implement';
",
    );
    assert!(
        fa.imports.keyword_names().contains("requires"),
        "Moo::Role exports `requires` — should register as a framework import"
    );
}

#[test]
fn test_moose_role_requires_is_framework_import() {
    let fa = build_fa(
        "
package My::Role;
use Moose::Role;
requires 'foo';
",
    );
    assert!(fa.imports.keyword_names().contains("requires"));
}

#[test]
fn test_role_tiny_behaves_like_moo_role() {
    let fa = build_fa(
        "
package My::Role;
use Role::Tiny;
requires 'bar';
with 'Other::Role';
",
    );
    assert!(
        fa.imports.keyword_names().contains("requires"),
        "Role::Tiny exports `requires`"
    );
    assert!(
        fa.imports.keyword_names().contains("with"),
        "Role::Tiny exports `with`"
    );
}

#[test]
fn test_role_tiny_with_behaves_like_moo_role() {
    let fa = build_fa(
        "
package My::Class;
use Role::Tiny::With;
with 'Some::Role';
",
    );
    assert!(fa.imports.keyword_names().contains("with"));
}

#[test]
fn test_dbic_two_level_ancestry_synthesizes_columns() {
    // Result → BaseResult → DBIx::Class::Core: the DBIC base is two hops up.
    // The shallow direct-parent check missed this; full-ancestry walk catches it.
    let fa = build_fa(
        "
package My::Schema::BaseResult;
use base 'DBIx::Class::Core';

package My::Schema::Result::User;
use base 'My::Schema::BaseResult';
__PACKAGE__->add_columns(qw/id username/);
",
    );
    let id: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "id" && s.kind == SymKind::Method)
        .collect();
    let username: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "username" && s.kind == SymKind::Method)
        .collect();
    assert_eq!(id.len(), 1, "2-level DBIC inheritance should synthesize `id`");
    assert_eq!(username.len(), 1, "and `username`");
}

#[test]
fn test_mk_group_accessors_synthesizes_methods() {
    let fa = build_fa(
        "
package My::Thing;
use base 'Class::Accessor::Grouped';
__PACKAGE__->mk_group_accessors('simple', qw/alpha beta/);
__PACKAGE__->mk_group_ro_accessors('inflated', 'gamma', 'delta');
",
    );
    for name in ["alpha", "beta", "gamma", "delta"] {
        let hits: Vec<_> = fa
            .symbols()
            .iter()
            .filter(|s| s.name == name && s.kind == SymKind::Method)
            .collect();
        assert_eq!(hits.len(), 1, "mk_group accessor `{name}` should be synthesized");
    }
    // The group name itself is NOT an accessor.
    assert!(
        !fa.symbols().iter().any(|s| s.name == "simple" && s.kind == SymKind::Method),
        "the leading group name must not become an accessor"
    );
}

#[test]
fn test_mk_classdata_synthesizes_method() {
    let fa = build_fa(
        "
package My::Thing;
use base 'Class::Accessor::Grouped';
__PACKAGE__->mk_classdata('config');
",
    );
    let hits: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "config" && s.kind == SymKind::Method)
        .collect();
    assert_eq!(hits.len(), 1, "mk_classdata should synthesize the named accessor");
}

#[test]
fn test_use_module_dash_base_registers_parent_and_mojo_behavior() {
    let fa = build_fa(
        "
package My::Emitter;
use Mojo::EventEmitter -base;
has 'value';
",
    );
    // The module imported with -base becomes a parent...
    assert!(
        fa.declared_parents("My::Emitter").iter().any(|p| p == "Mojo::EventEmitter"),
        "`use X -base` should register X as a parent"
    );
    // ...and Mojo::Base accessor synthesis (getter + setter) applies.
    let methods: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "value" && s.kind == SymKind::Method)
        .collect();
    assert_eq!(methods.len(), 2, "`-base` pulls Mojo::Base has-synthesis");
}

#[test]
fn test_mojo_base_dash_base_carries_mojo_base_as_parent() {
    let fa = build_fa(
        "
package My::Class;
use Mojo::Base -base;
has 'x';
",
    );
    assert!(
        fa.declared_parents("My::Class").iter().any(|p| p == "Mojo::Base"),
        "`Mojo::Base -base` should carry Mojo::Base itself as a parent so tap/attr/new resolve"
    );
}

#[test]
fn test_moo_has_comma_form_synthesizes_accessor() {
    // The comma-separated option form (not the fat-arrow `name => (...)` form).
    let fa = build_fa(
        "
package Foo;
use Moo;
has 'name', is => 'ro', default => sub { 1 };
has age => (is => 'rw');
",
    );
    let name_acc: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "name" && s.kind == SymKind::Method)
        .collect();
    assert_eq!(
        name_acc.len(),
        1,
        "comma-form `has 'name', is => 'ro'` should synthesize a `name` accessor"
    );
    // The fat-arrow form on the next line still works (no regression).
    // `is => 'rw'` synthesizes a getter + a writer (2 symbols named `age`).
    let age_acc: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "age" && s.kind == SymKind::Method)
        .collect();
    assert_eq!(age_acc.len(), 2, "fat-arrow rw form still synthesizes getter+setter");
    // `is`/`default` must not become phantom accessors.
    assert!(
        !fa.symbols().iter().any(|s| (s.name == "is" || s.name == "ro") && s.kind == SymKind::Method),
        "option keywords/values must not mint phantom methods in comma form"
    );
}

// ---- typeglob sub installation (CG-1) ----

fn has_sub(fa: &FileAnalysis, name: &str) -> bool {
    fa.symbols()
        .iter()
        .any(|s| s.name == name && s.kind == SymKind::Sub)
}

#[test]
fn glob_static_name_sub() {
    let fa = build_fa("*greet = sub { return 'hi' };\n");
    assert!(has_sub(&fa, "greet"), "static *name = sub {{...}} must mint a Sub symbol");
}

#[test]
fn glob_alias_to_existing_sub() {
    let fa = build_fa("*alias = \\&Other::func;\n*local_alias = \\&real;\n");
    assert!(has_sub(&fa, "alias"), "*name = \\&Other::func glob alias must mint a Sub symbol");
    assert!(has_sub(&fa, "local_alias"), "*name = \\&func glob alias must mint a Sub symbol");
}

#[test]
fn glob_qualified_name_installs_tail() {
    // `*Other::foo = sub {...}` installs `foo` into Other; the unqualified
    // tail is what local call sites / nav use.
    let fa = build_fa("*Other::foo = sub { 1 };\n");
    assert!(has_sub(&fa, "foo"), "qualified glob must register the unqualified tail");
    assert!(!has_sub(&fa, "Other::foo"), "must not register the fully-qualified string as a name");
}

#[test]
fn a_glob_named_with_the_package_token_installs_in_that_package() {
    let fa = build_fa("package G::H;\n*{__PACKAGE__ . '::cat'} = sub { 1 };\n");
    let cat = fa.symbols().named("cat").next().expect("installed");
    assert_eq!(cat.package.as_deref(), Some("G::H"));
}

#[test]
fn glob_loop_over_qw() {
    let src = "for my $m (qw/red green blue/) {\n  no strict 'refs';\n  *$m = sub { 1 };\n}\n";
    let fa = build_fa(src);
    for name in ["red", "green", "blue"] {
        assert!(has_sub(&fa, name), "loop-installed glob `{name}` must mint a Sub symbol");
    }
}

#[test]
fn glob_begin_constant_style() {
    let src = "BEGIN {\n  *_FORCE_WRITABLE = sub () { 1 };\n}\n";
    let fa = build_fa(src);
    assert!(
        has_sub(&fa, "_FORCE_WRITABLE"),
        "constant-style glob sub in BEGIN must mint a Sub symbol"
    );
}

#[test]
fn glob_literal_block_name() {
    let fa = build_fa("*{ 'is_thing' } = sub { 1 };\n");
    assert!(has_sub(&fa, "is_thing"), "`*{{ 'literal' }}` glob must mint a Sub symbol");
}

#[test]
fn glob_scalar_rhs_coderef() {
    let fa = build_fa("*handler = $coderef;\n");
    assert!(has_sub(&fa, "handler"), "*name = $coderef must mint a Sub symbol");
}

#[test]
fn glob_dynamic_name_skipped() {
    // Fully runtime name — no static derivation, must NOT fabricate a symbol.
    let fa = build_fa("*{ $runtime } = sub { 1 };\n");
    // The anon `sub {...}` RHS mints an `(anon)` Sub symbol; the glob install
    // itself must add no named Sub.
    assert!(
        !fa.symbols().iter().any(|s| s.kind == SymKind::Sub && s.name != "(anon)"),
        "fully-dynamic glob name must be skipped, not guessed"
    );
}

#[test]
fn glob_unfoldable_concat_skipped() {
    // `'is_' . $type` with an unknown $type is not derivable → skip.
    let fa = build_fa("*{ 'is_' . $type } = sub { 1 };\n");
    assert!(
        !fa.symbols().iter().any(|s| s.kind == SymKind::Sub && s.name.starts_with("is_")),
        "unfoldable concat name must be skipped, not guessed with a partial prefix"
    );
}

#[test]
fn glob_concat_with_loop_var_foldable() {
    // `'is_' . $kind` where $kind ranges over a qw list → derivable names.
    let src =
        "for my $kind (qw/foo bar/) {\n  *{ 'is_' . $kind } = sub { 1 };\n}\n";
    let fa = build_fa(src);
    assert!(has_sub(&fa, "is_foo"), "foldable concat over loop var must mint is_foo");
    assert!(has_sub(&fa, "is_bar"), "foldable concat over loop var must mint is_bar");
}

#[test]
fn normal_assignment_unaffected() {
    // Regression guard: a plain scalar assignment must not mint a Sub symbol,
    // and `my $x = sub {...}` is a lexical coderef, not a glob install.
    let fa = build_fa("my $x = 42;\nmy $cb = sub { 1 };\n");
    assert!(
        !fa.symbols().iter().any(|s| s.name == "x" && s.kind == SymKind::Sub),
        "plain scalar assignment must not mint a Sub symbol"
    );
    assert!(
        !fa.symbols().iter().any(|s| s.name == "cb" && s.kind == SymKind::Sub),
        "lexical `my $cb = sub {{...}}` must not be treated as a glob install"
    );
}

// ---- CG-3a: glob loop over a local literal-returning sub ----

#[test]
fn glob_loop_over_local_qw_sub() {
    // CGI.pm shape: the loop source is a same-file sub returning a qw list.
    // Each installed glob name must mint a Sub symbol.
    let src = "\
foreach my $tag (_all_html_tags()) {
  no strict 'refs';
  *$tag = sub { 1 };
}
sub _all_html_tags { return qw(div span br); }
";
    let fa = build_fa(src);
    for name in ["div", "span", "br"] {
        assert!(has_sub(&fa, name), "loop over local qw-returning sub must mint `{name}`");
    }
}

#[test]
fn glob_loop_over_local_list_sub() {
    // Same, but the local sub returns a bare parenthesized string list
    // (no `qw`, no explicit `return`).
    let src = "\
for my $m (_names()) {
  *$m = sub { 1 };
}
sub _names { ('alpha', 'beta') }
";
    let fa = build_fa(src);
    assert!(has_sub(&fa, "alpha"), "loop over local list-returning sub must mint alpha");
    assert!(has_sub(&fa, "beta"), "loop over local list-returning sub must mint beta");
}

#[test]
fn glob_loop_over_nonliteral_local_sub_skipped() {
    // The local sub's body is computed (not a literal list) → fold yields
    // nothing, loop var stays dynamic, no fabricated symbols.
    let src = "\
for my $m (_dynamic()) {
  *$m = sub { 1 };
}
sub _dynamic { return map { lc } @ARGV; }
";
    let fa = build_fa(src);
    assert!(
        !fa.symbols().iter().any(|s| s.kind == SymKind::Sub && s.name != "(anon)" && s.name != "_dynamic"),
        "non-literal local sub return must not synthesize glob names"
    );
}

#[test]
fn glob_loop_over_unknown_sub_skipped() {
    // Cross-file / undefined callee — no same-file body to fold. Skip.
    let src = "\
for my $m (Some::Other::tags()) {
  *$m = sub { 1 };
}
";
    let fa = build_fa(src);
    assert!(
        !fa.symbols().iter().any(|s| s.kind == SymKind::Sub && s.name != "(anon)"),
        "unresolvable loop-source sub must not synthesize glob names"
    );
}

// ---- CG-3b: cross-package glob injection via ->can ----

#[test]
fn glob_loop_can_rhs_synthesizes_under_current_pkg() {
    // DateTime::PP shape. `__PACKAGE__->can($sub)` is recognized as a
    // sub-producing RHS, and the symbol is minted under the unqualified TAIL
    // — never the fully-qualified string, which is what call sites and nav
    // look up. Which PACKAGE the tail is attributed to is a separate axis and
    // is pinned by `cross_package_glob_synthesizes_under_target_package`;
    // this test deliberately declares no package, so there is no target to
    // attribute to and only the tail is in question.
    let src = "\
for my $sub (qw/foo bar/) {
  *{ 'DateTime::' . $sub } = __PACKAGE__->can($sub);
}
";
    let fa = build_fa(src);
    assert!(has_sub(&fa, "foo"), "->can RHS over loop var must mint foo (tail)");
    assert!(has_sub(&fa, "bar"), "->can RHS over loop var must mint bar (tail)");
    assert!(!has_sub(&fa, "DateTime::foo"), "must not register the fully-qualified name");
}

#[test]
fn glob_can_on_package_invocant() {
    // `Pkg->can('name')` static target also qualifies as sub-producing.
    let fa = build_fa("*alias = Foo::Bar->can('helper');\n");
    assert!(has_sub(&fa, "alias"), "*name = Pkg->can(...) must mint a Sub symbol");
}

#[test]
fn glob_non_can_method_rhs_skipped() {
    // A method call that isn't `->can` is not known to yield a coderef → skip.
    let fa = build_fa("*thing = $obj->build_something();\n");
    assert!(!has_sub(&fa, "thing"), "non-can method RHS must not mint a Sub symbol");
}

// ---- mk_classdata in a statement-modifier loop ----

fn count_method(fa: &FileAnalysis, name: &str) -> usize {
    fa.symbols().iter().filter(|s| s.name == name && s.kind == SymKind::Method).count()
}

#[test]
fn mk_classdata_postfix_for_qw() {
    // Catalyst.pm:176 shape.
    let fa = build_fa(
        "\
package My::App;
use base 'Class::Accessor::Grouped';
__PACKAGE__->mk_classdata($_) for qw/setup_finished params/;
",
    );
    assert_eq!(count_method(&fa, "setup_finished"), 1, "loop mk_classdata must mint setup_finished once");
    assert_eq!(count_method(&fa, "params"), 1, "loop mk_classdata must mint params once");
}

#[test]
fn mk_classdata_postfix_for_list() {
    // `mk_classdata($_) for (LIST)` bare-call form (Controller.pm:123).
    let fa = build_fa(
        "\
package My::Controller;
use base 'Class::Accessor::Grouped';
mk_classdata($_) for ('action_namespace', 'path_prefix');
",
    );
    assert_eq!(count_method(&fa, "action_namespace"), 1, "bare-call loop must mint action_namespace");
    assert_eq!(count_method(&fa, "path_prefix"), 1, "bare-call loop must mint path_prefix");
}

#[test]
fn mk_classdata_postfix_for_nonliteral_skipped() {
    // Loop over an array variable → no literal names → no synthesis.
    let fa = build_fa(
        "\
package My::App;
use base 'Class::Accessor::Grouped';
__PACKAGE__->mk_classdata($_) for @dynamic_names;
",
    );
    assert!(
        !fa.symbols().iter().any(|s| s.kind == SymKind::Method),
        "non-literal loop list must not synthesize accessors"
    );
}

#[test]
fn postfix_for_non_accessor_call_synthesizes_nothing() {
    // Regression: a statement-modifier loop whose body is an unrelated call
    // must not mint any accessor symbol.
    let fa = build_fa(
        "\
package My::App;
print(\"$_\\n\") for qw/a b c/;
",
    );
    assert!(
        !fa.symbols().iter().any(|s| s.kind == SymKind::Method),
        "non-accessor postfix-for loop must not synthesize accessors"
    );
}

// ---- Class::Tiny accessor synthesis (CG-2) ----

#[test]
fn test_class_tiny_list_form_synthesizes_accessors() {
    let fa = build_fa(
        "
package Foo;
use Class::Tiny qw( resolvers cache );
",
    );
    for attr in ["resolvers", "cache"] {
        let acc: Vec<_> = fa
            .symbols()
            .iter()
            .filter(|s| s.name == attr && s.kind == SymKind::Method)
            .collect();
        assert_eq!(
            acc.len(),
            1,
            "Class::Tiny qw list should synthesize one rw accessor for `{attr}`"
        );
        // Constructor key so `Foo->new(resolvers => ...)` connects.
        let key_def: Vec<_> = fa
            .symbols()
            .iter()
            .filter(|s| s.name == attr && matches!(s.detail, SymbolDetail::HashKeyDef { .. }))
            .collect();
        assert!(
            !key_def.is_empty(),
            "Class::Tiny attr `{attr}` should mint a constructor HashKeyDef"
        );
        if let SymbolDetail::HashKeyDef { ref owner, .. } = key_def[0].detail {
            assert_eq!(
                owner,
                &HashKeyOwner::named_input(Some("Foo".to_string()), "new")
            );
        }
    }
}

#[test]
fn test_class_tiny_hashref_form_synthesizes_accessors_from_keys() {
    let fa = build_fa(
        "
package Foo;
use Class::Tiny {
  name => 'default',
  builder => sub { [] },
};
",
    );
    // Keys are accessors; default values (string / coderef) are NOT.
    for attr in ["name", "builder"] {
        let acc: Vec<_> = fa
            .symbols()
            .iter()
            .filter(|s| s.name == attr && s.kind == SymKind::Method)
            .collect();
        assert_eq!(
            acc.len(),
            1,
            "Class::Tiny hashref key `{attr}` should synthesize an accessor"
        );
    }
    // The default value `'default'` must not become an accessor.
    assert!(
        !fa.symbols()
            .iter()
            .any(|s| s.name == "default" && s.kind == SymKind::Method),
        "hashref default value must not mint a phantom accessor"
    );
}

#[test]
fn test_class_tiny_combined_list_and_hashref() {
    // `use Class::Tiny qw( ssn ), { name => undef };` — both shapes on one line.
    let fa = build_fa(
        "
package Foo;
use Class::Tiny qw( ssn ), { name => undef };
",
    );
    for attr in ["ssn", "name"] {
        assert!(
            fa.symbols()
                .iter()
                .any(|s| s.name == attr && s.kind == SymKind::Method),
            "combined qw+hashref form should synthesize accessor `{attr}`"
        );
    }
}

#[test]
fn test_non_class_tiny_use_unaffected() {
    // Regression: an unrelated `use X qw(...)` must NOT synthesize accessors.
    let fa = build_fa(
        "
package Foo;
use List::Util qw( max min );
",
    );
    assert!(
        !fa.symbols()
            .iter()
            .any(|s| (s.name == "max" || s.name == "min") && s.kind == SymKind::Method),
        "non-Class::Tiny use must not synthesize accessor methods"
    );
}

// ── Task A: rule #7 ref-emission for use-constant usages + export-list members ──

/// `use constant NAME => ...` usage sites (plain expr + call arg) each get a
/// FunctionCall ref back to the constant def, so goto-def and references work.
#[test]
fn const_usage_name_form_emits_function_call_ref() {
    let src = r#"
package QA::C;
use constant MAX_RETRIES => 5;
sub retry {
    my $limit = MAX_RETRIES;
    return _attempt($limit, MAX_RETRIES);
}
sub _attempt { return 1 }
"#;
    let fa = build_fa(src);
    let usages: Vec<&Ref> = fa
        .refs()
        .iter()
        .filter(|r| {
            r.target_name == "MAX_RETRIES"
                && fa.is_function_call(r, None)
                    && fa.call_package(r, None).as_deref() == Some("QA::C")
        })
        .collect();
    assert_eq!(
        usages.len(),
        2,
        "both MAX_RETRIES usages (plain + call-arg) should ref the const def; got {:?}",
        fa.refs()
            .iter()
            .filter(|r| r.target_name == "MAX_RETRIES")
            .collect::<Vec<_>>()
    );
}

/// Block form `use constant { TIMEOUT => 30, BACKOFF => 2 }` — usages of a
/// block-declared constant get the same FunctionCall ref.
#[test]
fn const_usage_block_form_emits_function_call_ref() {
    let src = r#"
package QA::C;
use constant {
    TIMEOUT => 30,
    BACKOFF => 2,
};
sub run {
    my $t = TIMEOUT;
    return $t + BACKOFF;
}
"#;
    let fa = build_fa(src);
    for name in ["TIMEOUT", "BACKOFF"] {
        let n = fa
            .refs()
            .iter()
            .filter(|r| {
                r.target_name == name
                    && fa.is_function_call(r, None)
            })
            .count();
        assert_eq!(n, 1, "{name} usage should ref the block-form const def");
    }
}

/// goto-def from a constant usage lands on the const def via `ref_at` +
/// `refs_to`; references on the const lists the def + every usage.
#[test]
fn const_usage_goto_def_and_references() {
    use crate::index::open_docs::OpenDocs;
    use crate::index::resolve::{refs_to, RoleMask, TargetKind, TargetRef};
    use std::path::PathBuf;

    let src = r#"package QA::C;
use constant MAX_RETRIES => 5;
sub retry {
    my $limit = MAX_RETRIES;
    return MAX_RETRIES;
}
"#;
    let fa = build_fa(src);

    // ref_at the first usage (`my $limit = MAX_RETRIES;`) is a FunctionCall
    // ref naming the const — that's the goto-def routing token.
    let usage_pt = Point::new(3, 16); // inside MAX_RETRIES on the `my $limit` line
    let r = fa
        .ref_at(usage_pt)
        .expect("a ref should sit on the constant usage");
    assert_eq!(r.target_name, "MAX_RETRIES");
    assert!(fa.is_function_call(r, None));

    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/qa_const.pm");
    idx.insert_workspace_for_test(path.clone(), fa);

    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "MAX_RETRIES".to_string(),
            kind: TargetKind::Sub {
                package: Some("QA::C".to_string()),
            },
            method_classes: Default::default(), scope: crate::index::resolve::OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    // def + 2 usages = 3 hits.
    assert_eq!(
        results.len(),
        3,
        "references on MAX_RETRIES should list the def and both usages; got {results:?}"
    );
}

/// Regression: a bareword that is NOT a declared constant is no call.
#[test]
fn non_constant_bareword_gets_no_const_ref() {
    let src = r#"
package QA::C;
use constant MAX_RETRIES => 5;
sub run {
    my $x = SOME_OTHER;
    return $x;
}
"#;
    let fa = build_fa(src);
    assert!(
        fa.refs()
            .iter()
            .filter(|r| r.target_name == "SOME_OTHER")
            .all(|r| !fa.is_function_call(r, None)),
        "a non-constant bareword must not read as a constant usage"
    );
}

/// `@EXPORT` / `@EXPORT_OK` / `%EXPORT_TAGS` member tokens that name a local
/// sub each get a FunctionCall ref to that sub (forward-declared subs work).
#[test]
fn export_list_members_ref_local_subs() {
    let src = r#"
package QA::E;
use Exporter 'import';
our @EXPORT      = qw(always_on);
our @EXPORT_OK   = qw(opt_a opt_b opt_c);
our %EXPORT_TAGS = (
    group_one => [qw(opt_a opt_b)],
    group_two => [qw(opt_c)],
);
sub always_on { 1 }
sub opt_a { 'a' }
sub opt_b { 'b' }
sub opt_c { 'c' }
"#;
    let fa = build_fa(src);
    let count = |name: &str| {
        fa.refs()
            .iter()
            .filter(|r| {
                r.target_name == name
                    && matches!(&r.kind, RefKind::FunctionCall)
                    && fa.call_package(r, None).as_deref() == Some("QA::E")
            })
            .count()
    };
    // always_on: 1 (@EXPORT). opt_a: @EXPORT_OK + %EXPORT_TAGS group_one = 2.
    // opt_b: @EXPORT_OK + group_one = 2. opt_c: @EXPORT_OK + group_two = 2.
    assert_eq!(count("always_on"), 1, "@EXPORT member should ref its sub");
    assert_eq!(count("opt_a"), 2, "opt_a appears in @EXPORT_OK and a tag array");
    assert_eq!(count("opt_b"), 2, "opt_b appears in @EXPORT_OK and a tag array");
    assert_eq!(count("opt_c"), 2, "opt_c appears in @EXPORT_OK and a tag array");
}

/// goto-def / references on an export-list member resolve to the sub def.
#[test]
fn export_member_goto_def_and_references() {
    use crate::index::open_docs::OpenDocs;
    use crate::index::resolve::{refs_to, RoleMask, TargetKind, TargetRef};
    use std::path::PathBuf;

    let src = r#"package QA::E;
use Exporter 'import';
our @EXPORT_OK = qw(opt_a opt_b);
sub opt_a { 'a' }
sub opt_b { 'b' }
"#;
    let fa = build_fa(src);

    // ref_at the `opt_a` token in the export list.
    let opt_a_def_span = fa
        .symbols()
        .iter()
        .find(|s| s.name == "opt_a")
        .map(|s| s.selection_span)
        .expect("opt_a sub symbol");
    // The export-list member ref must NOT be the def span itself.
    let export_ref = fa
        .refs()
        .iter()
        .find(|r| {
            r.target_name == "opt_a"
                && matches!(&r.kind, RefKind::FunctionCall { .. })
                && r.span != opt_a_def_span
        })
        .expect("an export-list FunctionCall ref for opt_a");
    let r = fa
        .ref_at(export_ref.span.start)
        .expect("ref_at the export member token");
    assert_eq!(r.target_name, "opt_a");

    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let path = PathBuf::from("/tmp/qa_export.pm");
    idx.insert_workspace_for_test(path.clone(), fa);
    let results = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "opt_a".to_string(),
            kind: TargetKind::Sub {
                package: Some("QA::E".to_string()),
            },
            method_classes: Default::default(), scope: crate::index::resolve::OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    // def + 1 export-list mention = 2.
    assert_eq!(
        results.len(),
        2,
        "references on opt_a should list the def and its @EXPORT_OK mention; got {results:?}"
    );
}

/// Regression: a `%EXPORT_TAGS` tag-NAME key (`group_one`) is NOT a sub, so it
/// gets no ref even though it sits in the export table.
#[test]
fn export_tag_name_key_gets_no_ref() {
    let src = r#"
package QA::E;
use Exporter 'import';
our %EXPORT_TAGS = (
    group_one => [qw(opt_a)],
);
sub opt_a { 'a' }
sub group_one { 'not a tag' }
"#;
    let fa = build_fa(src);
    // The fixture defines a sub literally named `group_one` to make the test
    // sharp: if the tag-name key were (wrongly) recorded as a member, it would
    // resolve to this sub. The key must still get no ref — only the value-array
    // member `opt_a` does.
    let group_one_refs = fa
        .refs()
        .iter()
        .filter(|r| {
            r.target_name == "group_one"
                && matches!(&r.kind, RefKind::FunctionCall { .. })
        })
        .count();
    assert_eq!(
        group_one_refs, 0,
        "a tag-name key must not be reffed even when a same-named sub exists"
    );
}

/// Package-qualified `@Pkg::EXPORT` / `@Pkg::EXPORT_OK` / `%Pkg::EXPORT_TAGS`
/// (Bugzilla's form) must populate the export surface exactly like the
/// `our @EXPORT` spelling. Without this, `use Bugzilla::Util;` resolves nothing
/// (the 1000+ Bugzilla FP cluster).
#[test]
fn qualified_export_globals_populate_surface() {
    let src = r#"
package Bugzilla::Util;
@Bugzilla::Util::EXPORT = qw(trick_taint detaint_natural);
@Bugzilla::Util::EXPORT_OK = qw(opt_util);
%Bugzilla::Util::EXPORT_TAGS = (all => [qw(trick_taint opt_util)]);
sub trick_taint { 1 }
sub detaint_natural { 2 }
sub opt_util { 3 }
"#;
    let fa = build_fa(src);
    assert!(
        fa.export.contains(&"trick_taint".to_string())
            && fa.export.contains(&"detaint_natural".to_string()),
        "qualified @Pkg::EXPORT must populate the default set; got export={:?}",
        fa.export,
    );
    assert!(
        fa.export_ok.contains(&"opt_util".to_string()),
        "qualified @Pkg::EXPORT_OK must populate the optional set; got export_ok={:?}",
        fa.export_ok,
    );
    // Tag membership is preserved per-tag for the `:tag` consumer selector.
    let surface = fa.export_surface();
    let all = surface.tag_members("all").expect("all tag present");
    assert!(
        all.contains(&"trick_taint") && all.contains(&"opt_util"),
        "qualified %Pkg::EXPORT_TAGS must record per-tag members; got {:?}",
        all,
    );
    // :DEFAULT is synthesized from @EXPORT.
    let default = surface.tag_members("DEFAULT").expect(":DEFAULT synthesized");
    assert!(
        default.contains(&"trick_taint") && default.contains(&"detaint_natural"),
        ":DEFAULT must equal @EXPORT; got {:?}",
        default,
    );
}

/// `%EXPORT_TAGS = ( all => [...] )` and the plain-comma `( 'all', [...] )`
/// fold identically — `=>` is just an autoquoting comma, so the tag key/value
/// pairing is positional. A `:all` import must bind the folded members in both
/// spellings.
#[test]
fn export_tags_plain_comma_folds_members() {
    for table in [
        "( all => [qw(foo bar)] )",
        "( 'all', [qw(foo bar)] )",
    ] {
        let src = format!(
            "package P;\nour %EXPORT_TAGS = {table};\nsub foo {{ 1 }}\nsub bar {{ 2 }}\n",
        );
        let fa = build_fa(&src);
        let surface = fa.export_surface();
        let all = surface
            .tag_members("all")
            .unwrap_or_else(|| panic!("`all` tag must fold for table `{table}`"));
        assert!(
            all.contains(&"foo") && all.contains(&"bar"),
            "table `{table}`: :all members foo+bar must fold; got {:?}",
            all,
        );
        assert!(
            fa.export_ok.contains(&"foo".to_string()),
            "table `{table}`: tag members join the export surface; got export_ok={:?}",
            fa.export_ok,
        );
    }
}

/// A constant invoked as a call (`MAX_RETRIES()`) is reffed once by the
/// function-call path; the bareword arm must not double-emit at that span.
#[test]
fn const_call_form_not_double_reffed() {
    let src = r#"
package QA::C;
use constant MAX_RETRIES => 5;
sub run { return MAX_RETRIES(); }
"#;
    let fa = build_fa(src);
    let n = fa
        .refs()
        .iter()
        .filter(|r| {
            r.target_name == "MAX_RETRIES" && matches!(&r.kind, RefKind::FunctionCall { .. })
        })
        .count();
    assert_eq!(n, 1, "MAX_RETRIES() call must get exactly one FunctionCall ref");
}

/// AutoLoader-backed package: subs after `__END__` live in the opaque
/// `data_section`, but they are runtime-live via AUTOLOAD. They must surface
/// as navigable Sub symbols with file-offset spans, with POD between them
/// skipped, and goto-def from an in-package caller must reach them.
#[test]
fn autoloader_data_section_subs_synthesized() {
    let src = "package My::AL;\n\
               use AutoLoader qw(AUTOLOAD);\n\
               sub uses_them { want_read(); }\n\
               1;\n\
               __END__\n\
               sub want_read { return 42 }\n\
               sub get_https { do_httpx2(GET => 1, @_) }\n\
               =pod\n\
               junk\n\
               =cut\n\
               sub after_pod ($;$) { return 1 }\n";
    let fa = build_fa(src);

    let names: std::collections::HashSet<&str> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Sub)
        .map(|s| s.name.as_str())
        .collect();
    assert!(names.contains("want_read"), "want_read must be synthesized");
    assert!(names.contains("get_https"), "get_https must be synthesized");
    assert!(names.contains("after_pod"), "sub after POD must be synthesized");

    // Spans land in the data section (row 5 = first sub after __END__).
    let want_read = fa
        .symbols()
        .iter()
        .find(|s| s.name == "want_read" && s.kind == SymKind::Sub)
        .expect("want_read symbol");
    assert_eq!(want_read.selection_span.start.row, 5, "want_read at file row 5");
    assert_eq!(want_read.package.as_deref(), Some("My::AL"));

    // Goto-def from the in-package caller reaches the data-section def.
    let def = fa.find_definition(Point::new(2, 16), None);
    assert_eq!(
        def.map(|s| s.start.row),
        Some(5),
        "goto-def on want_read() should land on the data-section sub"
    );
}

/// The gate: a package that does NOT use AutoLoader/SelfLoader must not have
/// its trailing `__END__` / `__DATA__` payload mined for subs — that text is
/// genuine data or POD, not code.
#[test]
fn non_autoloader_data_section_synthesizes_nothing() {
    let src = "package My::Plain;\n\
               use strict;\n\
               sub real_sub { 1 }\n\
               1;\n\
               __END__\n\
               sub looks_like_a_sub { return 99 }\n\
               =pod\n\
               docs\n\
               =cut\n\
               plain documentation text\n";
    let fa = build_fa(src);
    assert!(
        fa.symbols()
            .iter()
            .all(|s| s.name != "looks_like_a_sub"),
        "data-section subs must NOT be synthesized without AutoLoader/SelfLoader"
    );
    assert!(
        fa.symbols().iter().any(|s| s.name == "real_sub"),
        "the real pre-__END__ sub is still present"
    );
}

/// Inheritance-form gate: `use base 'AutoLoader'` (parents, not a direct
/// `use AutoLoader`) also enables data-section synthesis.
#[test]
fn autoloader_via_use_base_enables_synthesis() {
    let src = "package My::Sub;\n\
               use base 'AutoLoader';\n\
               1;\n\
               __END__\n\
               sub inherited_loader_sub { return 1 }\n";
    let fa = build_fa(src);
    assert!(
        fa.symbols()
            .iter()
            .any(|s| s.name == "inherited_loader_sub" && s.kind == SymKind::Sub),
        "use base 'AutoLoader' must enable data-section synthesis"
    );
}

/// CHAINED hashref-key ref: `$obj->get_config->{host}` — get_config's
/// return type is a known class (here a blessed Config), so the `host`
/// key is knowable and must get its own narrow HashKeyAccess ref owned
/// by that class. Without it, references/goto-def on `host` are dropped.
/// An `s///e` replacement is code the grammar reads as a string; the
/// post-walk chained-key pass reads its own parse, so the key inside gets
/// the same owned ref as one outside.
#[test]
fn chained_hash_key_inside_eval_replacement_is_owned() {
    let src = "\
package Config;
sub new { bless { host => 'localhost' }, shift }
package Foo;
sub new { bless {}, shift }
sub get_config { return Config->new() }
package main;
my $obj = Foo->new();
my $s = 'x';
$s =~ s/x/$obj->get_config->{host}/e;
";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    let owners: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "host" && r.span.start.row == 8)
        .filter(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }))
        .map(|r| fa.key_owner(r, None).single().cloned())
        .collect();
    assert_eq!(owners, [Some(HashKeyOwner::Class("Config".to_string()))]);
}

#[test]
fn chained_method_call_hash_key_emits_owned_ref() {
    let src = "\
package Config;
sub new { bless { host => 'localhost', port => 5432 }, shift }
package Foo;
sub new { bless {}, shift }
sub get_config { return Config->new() }
package main;
my $obj = Foo->new();
$obj->get_config->{host};
";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());

    // The `host` token (line 7, after `->{`) gets a HashKeyAccess ref
    // owned by Config — the chain receiver's class.
    let host_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "host" && matches!(r.kind, RefKind::HashKeyAccess { .. }))
        .collect();
    assert!(
        !host_refs.is_empty(),
        "chained hash-key access should emit a HashKeyAccess ref for 'host'"
    );
    let owner = host_refs
        .iter()
        .find_map(|r| fa.key_owner(r, None).single().cloned())
        .expect("chained hash-key ref should resolve an owner");
    assert_eq!(
        owner,
        HashKeyOwner::Class("Config".to_string()),
        "owner should be the chain receiver's class, got {:?}",
        owner
    );

    // Goto-def from the `host` token reaches the bless'd key in Config::new.
    let key_ref = host_refs[0];
    let def = fa.find_definition(key_ref.span.start, None);
    assert!(
        def.is_some(),
        "goto-def on chained `->{{host}}` should resolve to Config's key def"
    );
    assert_eq!(def.unwrap().start.row, 1, "host def is the bless key on line 1");
}

/// Plain-comma blessed hash keys (`bless { 'host', $h }`) emit HashKeyDef
/// symbols exactly like the fat-comma spelling — `collect_pair_keys` pairs
/// positionally, so the key is the even-position element regardless of the
/// separator that follows it.
#[test]
fn blessed_hash_plain_comma_keys_emit_hash_key_defs() {
    let src = "\
package Config;
sub new { bless { 'host', 'localhost', port => 5432 }, shift }
package main;
my $c = Config->new();
$c->{host};
$c->{port};
";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    // `bless { ... }` inside `sub new` owns its keys by the declaring sub
    // (Config::new) — the same owner the fat-comma spelling produces.
    let expected = HashKeyOwner::Sub { package: Some("Config".to_string()), name: "new".to_string() };
    for key in ["host", "port"] {
        assert!(
            fa.symbols().iter().any(|s| s.name == key
                && matches!(&s.detail, SymbolDetail::HashKeyDef { owner, .. } if *owner == expected)),
            "plain/fat-comma bless key `{key}` must emit a HashKeyDef owned by Config::new; got: {:?}",
            fa.symbols().iter()
                .filter(|s| matches!(s.detail, SymbolDetail::HashKeyDef { .. }))
                .map(|s| (s.name.clone(), s.detail.clone())).collect::<Vec<_>>(),
        );
    }
}

/// A `qw` list in a pair list is as many elements as it has words, in every
/// pair reader: its even words are keys at their own spans, and the pairs
/// after it keep their alignment.
#[test]
fn qw_words_in_a_lexical_hash_literal_are_keys() {
    let src = "my %conf = (qw(host localhost), port => 80);\n$conf{host};\n";
    let fa = build_fa(src);
    let written: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.span.start.row == 0)
        .filter(|r| matches!(&r.kind, RefKind::HashKeyAccess { var_text, .. } if var_text == "%conf"))
        .map(|r| (r.target_name.to_string(), r.span.start.column))
        .collect();
    assert_eq!(written, [("host".to_string(), 15), ("port".to_string(), 32)]);
}

#[test]
fn qw_words_in_a_blessed_hash_are_key_defs() {
    let src = "package Config;\nsub new { bless { qw(host localhost), port => 5432 }, shift }\n";
    let fa = build_fa(src);
    let defs: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| matches!(s.detail, SymbolDetail::HashKeyDef { .. }))
        .map(|s| (s.name.to_string(), s.selection_span.start.column))
        .collect();
    assert!(defs.contains(&("host".to_string(), 21)), "{defs:?}");
    assert!(defs.contains(&("port".to_string(), 38)), "{defs:?}");
    assert!(!defs.iter().any(|(n, _)| n == "localhost"), "a value word is no key: {defs:?}");
}

#[test]
fn qw_words_in_has_options_are_options() {
    let fa = build_fa("package Foo;\nuse Moo;\nhas n => (qw(is ro isa Int));\n1;\n");
    assert_eq!(fa.sub_return_type_at_arity("n", Some(0)), Some(InferredType::Numeric));
}

#[test]
fn qw_words_in_an_as_alias_rename() {
    let fa = build_fa("use ModX always_here => { qw(-as here) };\nhere();\n");
    let renamed = fa.imports.iter().flat_map(|i| i.imported_symbols().iter()).find(|s| s.local_name == "here");
    assert!(renamed.is_some_and(|s| s.remote() == "always_here"), "{:?}", fa.imports);
}

/// An untyped chain (`$obj->mystery->{host}` where `mystery` has no
/// resolvable return type) still records the key, bound to its call, and
/// answers no owner: honest about ignorance rather than a wrong-owner latch.
#[test]
fn untyped_chain_key_has_no_owner() {
    let src = "\
package main;
my $obj = bless {}, 'Foo';
$obj->totally_unknown_method->{host};
";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    let host_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "host" && matches!(r.kind, RefKind::HashKeyAccess { .. }))
        .collect();
    assert_eq!(host_refs.len(), 1, "the key is recorded, got {:?}", host_refs);
    assert!(host_refs[0].value_key_of().is_some(), "bound to the value it reads");
    assert_eq!(fa.key_owner(host_refs[0], None).single().cloned(), None, "untyped chain answers no owner");
}

/// CG-3b cross-package glob attribution: `*{ 'DateTime::' . $sub } = …`
/// inside `package DateTime::PP` synthesizes the tail (`_ymd2rd`) under
/// the *named* package (`DateTime`), not the file's own package.
#[test]
fn cross_package_glob_synthesizes_under_target_package() {
    let src = r#"package DateTime::PP;
sub _ymd2rd { 1 }
sub _rd2ymd { 2 }
my @subs = qw( _ymd2rd _rd2ymd );
for my $sub (@subs) {
    no strict 'refs';
    *{ 'DateTime::' . $sub } = __PACKAGE__->can($sub);
}
1;
"#;
    let fa = build_fa(src);
    for tail in ["_ymd2rd", "_rd2ymd"] {
        let under_datetime = fa.symbols().iter().any(|s| {
            s.name == tail
                && matches!(s.kind, SymKind::Sub)
                && s.package.as_deref() == Some("DateTime")
        });
        assert!(
            under_datetime,
            "glob-synthesized `{}` should be attributed to DateTime, symbols: {:?}",
            tail,
            fa.symbols()
                .iter()
                .filter(|s| s.name == tail)
                .map(|s| (&s.name, &s.package))
                .collect::<Vec<_>>()
        );
    }
    // The real definitions (under DateTime::PP) are untouched.
    assert!(
        fa.symbols().iter().any(|s| s.name == "_ymd2rd"
            && matches!(s.kind, SymKind::Sub)
            && s.package.as_deref() == Some("DateTime::PP")),
        "the original DateTime::PP::_ymd2rd sub must still exist"
    );
}

/// Pins ARBITRARY DEPTH for the chained hash-key owner: build-time owner
/// resolution must ride the recursive chain typer, so `host` carries the same
/// `Config` owner whether the chain is one hop or three.
#[test]
fn chained_method_call_hash_key_owned_at_arbitrary_depth() {
    let src = "\
package Config;
sub new { bless { host => 'localhost' }, shift }
package Foo;
sub new { bless {}, shift }
sub me { return $_[0] }
sub get_config { return Config->new() }
package main;
my $obj = Foo->new();
$obj->get_config->{host};
$obj->me->me->get_config->{host};
";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    let owners: Vec<_> = fa.refs().iter().filter_map(|r| match fa.key_owner(r, None).single().cloned() {
        Some(o) if r.target_name == "host" => Some(o),
        _ => None,
    }).collect();
    assert_eq!(owners.len(), 2, "both 1-hop and 3-hop chained ->{{host}} should emit an owned ref, got {:?}", owners);
    assert!(owners.iter().all(|o| *o == HashKeyOwner::Class("Config".to_string())), "every depth's owner must be Config, got {:?}", owners);
}

/// Mixed-depth chain: a method-call value, then a hash-key, then a method,
/// then a hash-key. `$obj->get_config->deep->cfg->{host}` — the final `host`
/// resolves through (method → typed value → method → key).
#[test]
fn chained_hash_key_mixed_depth_method_key() {
    let src = "\
package Inner;
sub new { bless { host => 'localhost' }, shift }
package Deep;
sub new { bless {}, shift }
sub cfg { return Inner->new() }
package Config;
sub new { bless {}, shift }
sub deep { return Deep->new() }
package Foo;
sub new { bless {}, shift }
sub get_config { return Config->new() }
package main;
my $obj = Foo->new();
$obj->get_config->deep->cfg->{host};
";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    let owners: Vec<_> = fa.refs().iter().filter_map(|r| match fa.key_owner(r, None).single().cloned() {
        Some(o) if r.target_name == "host" => Some(o),
        _ => None,
    }).collect();
    assert_eq!(owners, vec![HashKeyOwner::Class("Inner".to_string())],
        "mixed-depth chain must resolve host's owner to Inner, got {:?}", owners);
}

/// A chain whose last callee returns nothing typed: its keys are the keys
/// of that sub's result, the same owner a variable holding the call's value
/// gets (`my $v = $obj->mystery; $v->{host}`). One hop further the receiver
/// is untyped, so the callee is unknown and the key has no owner.
#[test]
fn chained_hash_key_untyped_return_matches_variable_spelling() {
    let src = "\
package Foo;
sub new { bless {}, shift }
sub mystery { return $_[0]->some_unknown_thing() }
package main;
my $obj = Foo->new();
$obj->mystery->{host};
my $v = $obj->mystery;
$v->{host};
$obj->mystery->mystery->{host};
";
    let tree = parse(src);
    let fa = build(&tree, src.as_bytes());
    let owner_on_row = |row: usize| {
        let r = fa
            .refs()
            .iter()
            .find(|r| r.target_name == "host" && r.span.start.row == row && matches!(r.kind, RefKind::HashKeyAccess { .. }))
            .expect("a key ref on the row");
        fa.key_owner(r, None).iter().next().cloned()
    };
    let mystery = Some(HashKeyOwner::Sub { package: Some("Foo".to_string()), name: "mystery".to_string() });
    assert_eq!(owner_on_row(5), mystery);
    assert_eq!(owner_on_row(7), mystery);
    assert_eq!(owner_on_row(8), None);
}

/// Regression: a same-package glob (`*name = sub {…}`, no `::` prefix)
/// still synthesizes under the current package.
#[test]
fn same_package_glob_synthesizes_under_current_package() {
    let src = r#"package Acme::Widget;
*frobnicate = sub { 42 };
1;
"#;
    let fa = build_fa(src);
    assert!(
        fa.symbols().iter().any(|s| s.name == "frobnicate"
            && matches!(s.kind, SymKind::Sub)
            && s.package.as_deref() == Some("Acme::Widget")),
        "same-package glob must stay under the current package, symbols: {:?}",
        fa.symbols()
            .iter()
            .filter(|s| s.name == "frobnicate")
            .map(|s| (&s.name, &s.package))
            .collect::<Vec<_>>()
    );
}

/// A `qw` word in value position is the string literal it is: each spelling
/// below types exactly as its quoted twin.
#[test]
fn qw_word_values_type_as_their_quoted_spelling() {
    let same = |qw: &str, quoted: &str, ask: &dyn Fn(&FileAnalysis) -> Option<InferredType>| {
        let (a, b) = (ask(&build_fa(qw)), ask(&build_fa(quoted)));
        assert!(a.is_some(), "{qw:?} untyped");
        assert_eq!(a, b, "{qw:?} vs {quoted:?}");
    };
    // A hash literal's shape: every key, each with its value.
    same(
        "sub f { my $h = { qw(host localhost), port => 80 }; $h }\n",
        "sub f { my $h = { host => 'localhost', port => 80 }; $h }\n",
        &|fa| fa.sub_return_type_at_arity("f", None),
    );
    // A `qw` list straddles pairs: its first word is a value, the next two
    // a key and its value.
    same(
        "sub f { my $h = { sner => qw/bler tell sneel/ }; $h }\n",
        "sub f { my $h = { sner => 'bler', tell => 'sneel' }; $h }\n",
        &|fa| fa.sub_return_type_at_arity("f", None),
    );
    // A key written by a lexical hash's list assignment.
    same(
        "my %conf = (qw(host localhost), port => 80);\nmy $h = $conf{host};\n",
        "my %conf = (host => 'localhost', port => 80);\nmy $h = $conf{host};\n",
        &|fa| fa.inferred_type_via_bag("$h", Point::new(2, 0)),
    );
    // A slot a constructor writes, read back through a method.
    same(
        "package C;\nsub new { bless { qw(name Bob) }, shift }\nsub name { $_[0]{name} }\n1;\n",
        "package C;\nsub new { bless { name => 'Bob' }, shift }\nsub name { $_[0]{name} }\n1;\n",
        &|fa| fa.sub_return_type_at_arity("name", None),
    );
}


/// What the module body `body` exports under `use M LIST` (`:tag`), or by
/// default and on request for the empty list.
fn exported(body: &str, tag: Option<&str>) -> Vec<String> {
    let fa = build_fa(&format!("package M;\n{body}\n1;\n"));
    let surface = fa.export_surface();
    let mut names: Vec<String> = match tag {
        Some(tag) => surface.tag_members(tag).unwrap_or_default().into_iter().map(str::to_string).collect(),
        None => surface.default_set().iter().chain(surface.optional_set()).cloned().collect(),
    };
    names.sort();
    names.dedup();
    names
}

#[test]
fn an_export_list_is_read_as_exporter_reads_it() {
    for (body, names) in [
        ("our @EXPORT = qw(&foo bar);", vec!["bar", "foo"]),
        ("our @EXPORT_OK = ('a'); push @EXPORT_OK, qw(&b $c);", vec!["$c", "a", "b"]),
        ("Readonly::Array our @EXPORT_OK => qw(a b);", vec!["a", "b"]),
    ] {
        assert_eq!(exported(body, None), names, "{body}");
    }
}

#[test]
fn an_export_list_may_be_built_from_other_lists() {
    for body in [
        "our %EXPORT_TAGS; $EXPORT_TAGS{v0} = [qw(a b)]; our @EXPORT = @{ $EXPORT_TAGS{v0} };",
        "my %t = (x => ['a'], y => ['b']); our @EXPORT_OK = map { @$_ } values %t;",
        "my %t = (x => ['a'], y => ['b']); our @EXPORT_OK = map { @{$_} } @t{qw(x y)}, values %t;",
        "my %t = (x => ['a']); push @{ $t{x} }, 'b'; our @EXPORT_OK = @{ $t{x} };",
        "my %t = (x => ['a', 'b']); my %all; @all{map { @$_ } values %t} = (); our @EXPORT = sort keys %all;",
        "my @l = qw(a b); our %EXPORT_TAGS = (all => \\@l);",
        "my %t = (x => ['a']); our %EXPORT_TAGS = (%t, y => ['b']);",
        "our @EXPORT_OK = grep { !/^_/ } qw(a b);",
        "our %EXPORT_TAGS = (x => ['a'], y => ['b']); push @{ $EXPORT_TAGS{all} }, @{ $EXPORT_TAGS{$_} } for keys %EXPORT_TAGS; our @EXPORT_OK = @{ $EXPORT_TAGS{all} };",
    ] {
        assert_eq!(exported(body, None), ["a", "b"], "{body}");
    }
}

#[test]
fn a_tag_holds_the_lists_it_names_as_they_end_up() {
    for (body, names) in [
        ("our @EXPORT_OK = ('a'); our %EXPORT_TAGS = (all => \\@EXPORT_OK); push @EXPORT_OK, 'b';", vec!["a", "b"]),
        ("our %EXPORT_TAGS = (all => [@EXPORT, @EXPORT_OK, 'c']); our @EXPORT = 'a'; our @EXPORT_OK = 'b';", vec!["a", "b", "c"]),
        ("our %EXPORT_TAGS = (x => ['a'], y => ['$b']); push @{ $EXPORT_TAGS{all} }, @{ $EXPORT_TAGS{$_} } for keys %EXPORT_TAGS;", vec!["$b", "a"]),
        ("our %EXPORT_TAGS; $EXPORT_TAGS{all} = ['a'];", vec!["a"]),
    ] {
        assert_eq!(exported(body, Some("all")), names, "{body}");
    }
}

#[test]
fn a_tag_brings_what_the_tags_in_it_bring() {
    for (body, tag, names) in [
        ("our %EXPORT_TAGS = (':form' => ['f'], ':cgi' => ['c'], ':std' => [qw(:form :cgi own)]);", "std", vec!["c", "f", "own"]),
        ("our %EXPORT_TAGS = (all => [':mid', 'a'], mid => ['-low', 'm'], low => ['l']);", "all", vec!["a", "l", "m"]),
        ("our %EXPORT_TAGS = (x => [':y', 'a'], y => [':x', 'b']);", "x", vec!["a", "b"]),
        ("our @EXPORT = ('d'); our %EXPORT_TAGS = (x => [':DEFAULT', 'a']);", "x", vec!["a", "d"]),
        ("our %EXPORT_TAGS = (x => [':nowhere', 'a']);", "x", vec!["a"]),
        ("use Sub::Exporter -setup => { exports => [qw(a b c)], groups => { some => ['a', '-rest'], rest => ['b'] } };", "some", vec!["a", "b"]),
        ("use Sub::Exporter -setup => { exports => [qw(a b)], groups => { most => ['-all'] } };", "most", vec!["a", "b"]),
        ("use Sub::Exporter -setup => { exports => [qw(a b)], groups => { most => ['-all'] } };", "all", vec!["a", "b"]),
    ] {
        assert_eq!(exported(body, Some(tag)), names, "{body}");
    }
}

/// A later write of the whole hash takes the earlier entries away, and a
/// write after the read adds nothing to it.
#[test]
fn a_list_reads_the_hash_as_it_stood() {
    let body = "my %t = (x => ['gone']); %t = (y => ['a']); our @EXPORT = map { @$_ } values %t; $t{z} = ['late'];";
    assert_eq!(exported(body, None), ["a"]);
}

/// Each entry is built from every one before it. `@EXPORT` reads the six
/// entries of `%t`, and each of `k5` to `k1` the ones before it, once:
/// 6 + 5 + 4 + 3 + 2 + 1. The list is read twice, as the array's own value and
/// as what the module exports. Read afresh each time, an entry doubles the next.
#[test]
fn a_table_built_from_itself_reads_each_entry_once() {
    let body = "my %t; $t{k0} = ['a'];
        $t{k1} = [map { @$_ } values %t];
        $t{k2} = [map { @$_ } values %t];
        $t{k3} = [map { @$_ } values %t];
        $t{k4} = [map { @$_ } values %t];
        $t{k5} = [map { @$_ } values %t];
        our @EXPORT = @{ $t{k5} };";
    let (names, read) = crate::util::ghost_stats::counted("names.table_entries_read", || exported(body, None));
    assert_eq!((names, read), (vec!["a".to_string()], 2 * 21));
}
