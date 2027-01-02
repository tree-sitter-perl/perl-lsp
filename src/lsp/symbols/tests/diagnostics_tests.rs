use crate::model::checks::Check;
use super::*;
use crate::build::builder;

pub(in crate::lsp::symbols) fn parse_analysis(source: &str) -> FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    builder::build(&tree, source.as_bytes())
}

/// Build a CachedModule by parsing a synthesized Perl source listing the given exports.
/// Used by tests to seed ModuleIndex with known export lists without real @INC files.
pub(super) fn fake_cached(
    path: &str,
    exports: &[&str],
    exports_ok: &[&str],
) -> std::sync::Arc<crate::index::module_index::CachedModule> {
    let mut source = String::from("package Fake;\n");
    if !exports.is_empty() {
        source.push_str(&format!("our @EXPORT = qw({});\n", exports.join(" ")));
    }
    if !exports_ok.is_empty() {
        source.push_str(&format!("our @EXPORT_OK = qw({});\n", exports_ok.join(" ")));
    }
    for n in exports.iter().chain(exports_ok.iter()) {
        source.push_str(&format!("sub {} {{}}\n", n));
    }
    source.push_str("1;\n");
    std::sync::Arc::new(crate::index::module_index::CachedModule::new(
        crate::util::canonical_path::CanonicalPath::resolve(std::path::PathBuf::from(path)),
        std::sync::Arc::new(parse_analysis(&source)),
    ))
}

#[test]
fn test_diagnostics_skips_builtins() {
    let source = "use Carp qw(croak);\nprint 'hello';\ndie 'oops';\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    // print and die are builtins, croak is explicitly imported — no diagnostics
    assert!(
        diags.is_empty(),
        "Expected no diagnostics for builtins/imported, got: {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

/// The unified surface's drift pin: builtins the retired adapter allowlist
/// missed (`exp` was even TYPED by the builder's first-arg table while the
/// allowlist flagged it) must not produce unresolved-function hints.
#[test]
fn diagnostics_skip_builtins_the_old_allowlist_missed() {
    let source = "my $e = exp(1);\nmy $f = fc('A');\nmy $b = evalbytes('1');\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    assert!(
        diags.is_empty(),
        "exp/fc/evalbytes are builtins; got: {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

/// `new` rides the constructor CONVENTION (`conventions::is_constructor_name`),
/// not the builtin table — indirect-object `new Foo(...)` still never flags.
#[test]
fn diagnostics_skip_indirect_object_constructor() {
    let source = "my $obj = new Foo::Bar(1);\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    assert!(
        !diags.iter().any(|d| d.message.contains("'new'")),
        "indirect-object constructor call must not flag `new`: {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

#[test]
fn test_diagnostics_unresolved_function() {
    let source = "frobnicate();\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    assert_eq!(diags.len(), 1);
    // Quietest visible severity — unresolved barewords are often genuinely
    // dynamic (AUTOLOAD / runtime glob / uninstalled dep), so they shouldn't
    // dominate the Problems panel.
    assert_eq!(diags[0].severity, Some(DiagnosticSeverity::HINT));
    assert!(diags[0].message.contains("frobnicate"));
}

#[test]
fn unresolved_dispatch_fires_only_when_enabled_and_only_on_untyped_receiver() {
    use crate::lsp::symbols::DiagnosticOptions;
    // `$minion` is a non-self sub param with no type annotation — genuinely
    // untyped. The minion `enqueue` dispatch verb fires, but its receiver
    // can't be pinned to any class → `ReceiverUntyped`.
    let source = "package W;\nsub fire {\n  my ($self, $minion) = @_;\n  $minion->enqueue('send_email');\n}\n1;\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();

    // Off by default: no dispatch diagnostic.
    let default_diags = collect_diagnostics(&analysis, &module_index, Default::default());
    assert!(
        !default_diags.iter().any(|d|
            matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-dispatch")),
        "unresolved-dispatch must be off by default; got {:?}",
        default_diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );

    // Enabled: exactly one unresolved-dispatch on the untyped receiver.
    let on = DiagnosticOptions { unresolved_dispatch: true, ..Default::default() };
    let diags = collect_diagnostics(&analysis, &module_index, on);
    let dispatch_diags: Vec<_> = diags.iter().filter(|d|
        matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-dispatch")).collect();
    assert_eq!(
        dispatch_diags.len(), 1,
        "expected one unresolved-dispatch on the untyped receiver; got {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

#[test]
fn unresolved_dispatch_silent_on_does_not_apply() {
    use crate::lsp::symbols::DiagnosticOptions;
    // Receiver typed to a concrete, unrelated class → DoesNotApply, NOT a
    // typing gap. Even with the diagnostic enabled, it must stay silent.
    let source = "package W;\nsub fire {\n  my $x = Some::Other->new;\n  $x->enqueue('send_email');\n}\npackage Some::Other;\nsub new { bless {}, shift }\nsub enqueue { 1 }\n1;\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let on = DiagnosticOptions { unresolved_dispatch: true, ..Default::default() };
    let diags = collect_diagnostics(&analysis, &module_index, on);
    assert!(
        !diags.iter().any(|d|
            matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-dispatch")),
        "DoesNotApply (typed, unrelated receiver) must never diagnose; got {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

/// A class put in for the unknown part of a constructor's answer is never
/// warned about, and one that has the method speaks for the rest.
#[test]
fn a_constructor_known_in_part_raises_no_guess() {
    let source = "package Kid1;\nsub new { my $class = shift; return Thing::Unseen::build($class) }\nsub title { return [1] }\n\
        package Kid2;\nsub new { my $class = shift; return Meta2->new->mk($class) }\nsub title { return [1] }\n\
        package Meta2;\nsub new { my $c = shift; return bless {}, $c }\nsub mk { my ($s, $k) = @_; return $s->{x} if $s->{y}; return Meta2->new }\nsub describe { return 'd' }\n\
        package Lib;\nsub new { my $c = shift; return bless {}, $c }\npackage Holder;\nuse Moo;\nuse Types::Standard qw(InstanceOf);\nhas lib => (is => 'ro', isa => InstanceOf['Lib']);\n\
        package Part;\nour @ISA = ('Lib');\nsub new { my ($class, $o) = @_; return Thing::Unseen::f() if $o; return Holder->new->lib }\nsub only { return [1] }\n\
        package main;\nmy $one = Kid1->new;\n$one->describe;\nmy $two = Kid2->new;\n$two->title;\n$two->describe;\n$two->nowhere;\nmy $part = Part->new;\n$part->only;\n";
    let analysis = parse_analysis(source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let lacking: Vec<String> = collect_diagnostics(&analysis, &idx, DiagnosticOptions::default())
        .into_iter()
        .filter(|d| d.code == Some(NumberOrString::String("unresolved-method".into())))
        .map(|d| d.message)
        .collect();
    assert_eq!(lacking, ["'nowhere' is not defined in Meta2, which $two may be"]);
}

/// What Perl gives every class is found after the whole line of parents,
/// and what source adds to `UNIVERSAL` with it. `AUTOLOAD` and `DESTROY` are
/// no such methods: a class has one only where it is written.
#[test]
fn every_class_has_the_methods_of_universal() {
    let source = "package UNIVERSAL;\nsub dump { 1 }\npackage Dog;\nsub new { return bless {}, shift }\npackage main;\nmy $d = Dog->new;\n\
        $d->can('bark');\n$d->isa('Cat');\n$d->DOES('Pet');\nDog->VERSION(2);\nDog->import;\n$d->dump;\n$d->DESTROY;\n$d->bark;\n";
    let analysis = parse_analysis(source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let lacking: Vec<String> = collect_diagnostics(&analysis, &idx, DiagnosticOptions::default())
        .into_iter()
        .filter(|d| d.code == Some(NumberOrString::String("unresolved-method".into())))
        .map(|d| d.message)
        .collect();
    assert_eq!(lacking, ["'DESTROY' is not defined in Dog", "'bark' is not defined in Dog"]);

    let offered: Vec<String> = analysis.complete_methods_for_class("Dog", Some(&idx)).into_iter().map(|c| c.label).collect();
    assert_eq!(offered, ["new", "dump", "can", "isa", "DOES", "VERSION", "import", "unimport"]);
    assert!(analysis.complete_methods_for_class("Nowhere", Some(&idx)).is_empty(), "a name no class has gets nothing");
}

#[test]
fn test_diagnostics_skips_local_sub() {
    let source = "sub helper { 1 }\nhelper();\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    assert!(
        diags.is_empty(),
        "Locally defined sub should not produce diagnostic, got: {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

#[test]
fn test_diagnostics_skips_package_qualified() {
    let source = "Foo::Bar::baz();\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    assert!(
        diags.is_empty(),
        "Package-qualified calls should not produce diagnostic",
    );
}

// The `not` operator parses as `ambiguous_function_call_expression` because tree-sitter-perl
// has no dedicated node type for it; it must be suppressed by the builtins list, not by CST shape.
#[test]
fn test_diagnostics_no_unresolved_for_not_operator() {
    let source = "my $x = 1;\nmy $y = not $x;\nif (not $x) { }\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let not_diags: Vec<_> = diags.iter().filter(|d| d.message.contains("not")).collect();
    assert!(
        not_diags.is_empty(),
        "`not` should not produce an unresolved-function diagnostic; got: {:?}",
        not_diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

// SUPER::method calls store `target_name = "SUPER::method"` which can never be found
// by a literal MRO walk; the `::` guard must suppress the diagnostic.
#[test]
fn test_diagnostics_no_unresolved_for_super_method() {
    let source = r#"
package Animal;
sub speak { "..." }

package Dog;
use parent -norequire, 'Animal';
sub speak {
    my ($self) = @_;
    my $parent = $self->SUPER::speak();
    return "Woof! $parent";
}
1;
"#;
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let super_diags: Vec<_> = diags
        .iter()
        .filter(|d| d.message.contains("SUPER"))
        .collect();
    assert!(
        super_diags.is_empty(),
        "`SUPER::speak` should not produce an unresolved-method diagnostic; got: {:?}",
        super_diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

/// Codes of all diagnostics carrying a string code.
fn diag_codes(diags: &[Diagnostic]) -> Vec<String> {
    diags
        .iter()
        .filter_map(|d| match &d.code {
            Some(NumberOrString::String(c)) => Some(c.clone()),
            _ => None,
        })
        .collect()
}

fn undef_deref_diags(source: &str) -> Vec<Diagnostic> {
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    collect_diagnostics(&analysis, &module_index, Default::default())
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "undef-deref"))
        .collect()
}

// D1 — method/deref on a provably-`Undef` receiver. The three guard forms
// that drive a subject to the `Undef` bottom (docs/adr/narrowing-diagnostics.md).

#[test]
fn d1_undef_deref_else_of_if_defined() {
    // The `else` arm of `if (defined $x)` — $x is undef there.
    let src = r#"
package P;
sub f {
    my ($self, $x) = @_;
    if (defined $x) {
        return $x->name;
    } else {
        return $x->name;
    }
}
1;
"#;
    let diags = undef_deref_diags(src);
    assert_eq!(diags.len(), 1, "exactly the else-arm deref fires: {:?}", diag_codes(&undef_deref_diags(src)));
    assert_eq!(diags[0].severity, Some(DiagnosticSeverity::WARNING));
    assert!(diags[0].message.contains("$x"), "{}", diags[0].message);
}

/// A `use` line's list is `Module->import(LIST)`'s arguments: what it
/// references or aliases may come back written, as through any call
/// (Test2::API's `my $INST; use Test2::API::Instance(\$INST);`).
#[test]
fn a_use_line_hands_its_list_to_import() {
    for (handed, label) in [
        ("use Some::Mod(\\$x);", "reference"),
        ("use Some::Mod { into => \\$x };", "reference in a hash"),
        ("use Some::Mod $x;", "aliased scalar"),
    ] {
        let src = format!("package P;\nmy $x;\nsub peek {{ $x->name }}\n{handed}\nmy $n = $x->name;\n1;\n");
        assert_eq!(diag_codes(&undef_deref_diags(&src)), Vec::<String>::new(), "{label}: {src}");
    }
    // Nothing handed: the deref past the use line still reads undef.
    let src = "package P;\nmy $x;\nuse Some::Mod qw(a);\nmy $n = $x->name;\n1;\n";
    assert_eq!(undef_deref_diags(src).len(), 1, "{src}");
}

/// A list a constructor leaves empty and another method pushes onto is
/// not the empty list where a third reads it, whatever is pushed.
#[test]
fn d1_a_list_pushed_onto_elsewhere_proves_no_element_undef() {
    let src = r#"
package H;
use strict; use warnings;
sub new { my $c = shift; return bless { list => [] }, $c }
sub add { my ($self, $x) = @_; push @{$self->{list}}, $x; return $self }
sub first { my $self = shift; my $k = $self->{list}[0]; $k->baz; return }
1;
"#;
    assert!(undef_deref_diags(src).is_empty(), "{:?}", diag_codes(&undef_deref_diags(src)));
}

/// Nor is a list one path pushed a value nothing types onto: the path
/// that left it empty does not say what the other holds.
#[test]
fn d1_an_untyped_element_on_one_path_proves_no_element_undef() {
    let src = r#"
package H;
use strict; use warnings;
sub f { my ($c, $x) = @_; my @f; if ($c) { push @f, $x } my $k = $f[0]; $k->baz; return }
sub g { my ($c, $x) = @_; my $g = []; if ($c) { $g = [$x] } my $k = $g->[0]; $k->baz; return }
1;
"#;
    assert!(undef_deref_diags(src).is_empty(), "{:?}", diag_codes(&undef_deref_diags(src)));
}

/// A floor written against a value nothing types (`$o->zork // []`) says
/// the value is a list, not that it is the empty one: its first element
/// is no proven `undef` (Conch LegacyValidationResult.pm).
#[test]
fn d1_a_list_floor_against_an_unseen_value_proves_no_element_undef() {
    let src = r#"
package P;
sub f {
    my ($self) = @_;
    if (my $v = ($self->zork // [])->[0]) {
        return $v->name;
    }
    my $w = ($self->zork || [])->[0];
    return $w->name;
}
1;
"#;
    assert!(undef_deref_diags(src).is_empty(), "{:?}", diag_codes(&undef_deref_diags(src)));
}

#[test]
fn d1_undef_deref_after_return_if_defined() {
    // Fall-through after `return if defined $x` — $x is undef.
    let src = r#"
package P;
sub f {
    my ($self, $x) = @_;
    return if defined $x;
    $x->name;
}
1;
"#;
    let diags = undef_deref_diags(src);
    assert_eq!(diags.len(), 1, "fall-through deref fires");
}

#[test]
fn d1_undef_deref_unless_defined_body() {
    let src = r#"
package P;
sub f {
    my ($self, $x) = @_;
    unless (defined $x) {
        $x->name;
    }
}
1;
"#;
    let diags = undef_deref_diags(src);
    assert_eq!(diags.len(), 1, "unless-defined body deref fires");
}

#[test]
fn d1_element_deref_on_undef_autovivifies() {
    // `$x->{host}` on an undef `$x` makes `$x` a hash ref; nothing dies.
    let src = r#"
package P;
sub f {
    my ($self, $x) = @_;
    return if defined $x;
    return $x->{host};
}
1;
"#;
    assert!(undef_deref_diags(src).is_empty(), "an element deref autovivifies");
}

/// `sub f { my ($self, $x) = @_; return if defined $x; BODY }` under the
/// `autovivification` pragma line `PRAGMA`: the undef-deref count.
fn vivify_undef_derefs(pragma: &str, body: &str) -> usize {
    let src = format!(
        "package P;\n{pragma}\nsub g {{ 1 }}\nsub f {{\n    my ($self, $x, $k) = @_;\n    return if defined $x;\n    {body}\n}}\n1;\n"
    );
    undef_deref_diags(&src).len()
}

#[test]
fn d1_element_deref_dies_under_strict_no_autovivification() {
    // Each answer was checked against perl with autovivification 0.18.
    let strict_fetch = "no autovivification qw(strict fetch);";
    assert_eq!(vivify_undef_derefs(strict_fetch, "return $x->{host};"), 1);
    assert_eq!(vivify_undef_derefs(strict_fetch, "return $x->[0];"), 1);
    assert_eq!(vivify_undef_derefs(strict_fetch, "return $x->{$k};"), 1, "a dynamic key dies too");
    assert_eq!(vivify_undef_derefs(strict_fetch, "return $x->{a}{b};"), 1, "the inner access dies first");
    // Not a fetch: a store vivifies, `exists` is its own category.
    assert_eq!(vivify_undef_derefs(strict_fetch, "$x->{host} = 1;"), 0);
    assert_eq!(vivify_undef_derefs(strict_fetch, "return exists $x->{host};"), 0);
    // A sub's arguments are lvalues: fetch or store, so both must die.
    assert_eq!(vivify_undef_derefs(strict_fetch, "return g($x->{host});"), 0);
    assert_eq!(vivify_undef_derefs("no autovivification qw(strict fetch store);", "return g($x->{host});"), 1);
    // A store dies once its vivification is off, strict or not.
    assert_eq!(vivify_undef_derefs("no autovivification 'store';", "$x->{host} = 1;"), 1);
    assert_eq!(vivify_undef_derefs("no autovivification qw(strict exists);", "return exists $x->{host};"), 1);
}

#[test]
fn d1_element_deref_vivifies_without_strict_categories() {
    // Bare `no autovivification` yields undef instead of dying, and
    // `'strict'` alone names no category.
    assert_eq!(vivify_undef_derefs("no autovivification;", "return $x->{host};"), 0);
    assert_eq!(vivify_undef_derefs("no autovivification 'strict';", "return $x->{host};"), 0);
    // `no autovivification; no autovivification 'strict';` adds up.
    assert_eq!(vivify_undef_derefs("no autovivification; no autovivification 'strict';", "return $x->{host};"), 1);
}

#[test]
fn d1_autovivification_hints_are_lexical() {
    let strict_fetch = "no autovivification qw(strict fetch);";
    // A block's pragma ends with the block.
    assert_eq!(vivify_undef_derefs(&format!("{{ {strict_fetch} }}"), "return $x->{host};"), 0);
    // `use autovivification` turns the named bits back off, every bit
    // when it names none.
    assert_eq!(vivify_undef_derefs(strict_fetch, "use autovivification; return $x->{host};"), 0);
    assert_eq!(vivify_undef_derefs(strict_fetch, "use autovivification 'strict'; return $x->{host};"), 0);
    assert_eq!(vivify_undef_derefs(strict_fetch, "use autovivification 'store'; return $x->{host};"), 1);
}

#[test]
fn d1_no_undef_deref_in_guarded_branch() {
    // The defined branch strips Optional / leaves a live value — no warning.
    let src = r#"
package P;
sub f {
    my ($self, $x) = @_;
    if (defined $x) {
        return $x->name;
    }
    return;
}
1;
"#;
    assert!(
        undef_deref_diags(src).is_empty(),
        "guarded use must not warn: {:?}",
        undef_deref_diags(src).iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

#[test]
fn d1_no_undef_deref_without_guard() {
    // An ordinary untyped receiver is not `Undef` — D1 stays silent.
    let src = r#"
package P;
sub f {
    my ($self, $x) = @_;
    return $x->name;
}
1;
"#;
    assert!(undef_deref_diags(src).is_empty(), "no guard, no Undef, no warning");
}

#[test]
fn d1_a_postfix_condition_reads_before_its_statement() {
    // `$x->done` runs before the statement that writes `undef`: the
    // receiver is the object, not the value the statement leaves.
    let src = r#"
package P;
sub f {
    my $x = Foo->new;
    $x = undef if $x->done;
}
1;
"#;
    let diags = undef_deref_diags(src);
    assert!(diags.is_empty(), "{:?}", diags.iter().map(|d| &d.message).collect::<Vec<_>>());
}

#[test]
fn d1_a_postfix_condition_reads_none_of_its_statements_writes() {
    // `$c->ping` runs before the statement writes `$c`: its receiver is the
    // undef `my $c` starts with, never the `Foo` written.
    let src = r#"
package P;
sub f {
    my $c;
    $c = Foo->new unless $c->ping;
}
1;
"#;
    let analysis = parse_analysis(src);
    let undef: Vec<_> = analysis
        .deref_receiver_sites(None)
        .into_iter()
        .filter(|s| matches!(&s.form, crate::model::file_analysis::DerefForm::Method(m) if m == "ping"))
        .map(|s| analysis.deref_verdict(&s, None).undef)
        .collect();
    // A bare `my $c` holds undef until the statement writes it.
    assert_eq!(undef, [Some(crate::model::file_analysis::UndefAtDeref::Is)]);
}

// D8 — extend `unresolved-method` to cross-file-resolvable classes. A
// cached module whose internal package name IS the class queried (so
// resolution keys line up), unlike `fake_cached`'s always-`Fake` package.
/// An index where Moo is installed: a Moo class's chain ends at a
/// resolvable `Moo::Object` instead of an unresolved ancestor.
pub(super) fn moo_installed_index() -> crate::index::module_index::ModuleIndex {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_cache("Moo::Object", Some(cached_class("Moo::Object", &["new", "BUILDARGS", "does"])));
    idx
}

pub(super) fn cached_class(module: &str, methods: &[&str]) -> std::sync::Arc<crate::index::module_index::CachedModule> {
    let mut src = format!("package {};\n", module);
    for m in methods {
        src.push_str(&format!("sub {} {{}}\n", m));
    }
    src.push_str("1;\n");
    std::sync::Arc::new(crate::index::module_index::CachedModule::new(
        crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(format!("/fake/{}.pm", module.replace("::", "/")))),
        std::sync::Arc::new(parse_analysis(&src)),
    ))
}

/// A call's receiver is not what the sub holding the call was called on: a
/// chain that starts at `$self` is one step per call, however long.
#[test]
fn a_chain_on_self_is_walked_once() {
    let mut src: String = (0..8)
        .map(|i| format!("package S{i}; sub new {{ bless {{}}, shift }} sub step {{ return S{}->new }}\n", i + 1))
        .collect();
    src.push_str(
        "package S8; sub new { bless {}, shift }\npackage S0;\n\
         sub go { my $self = shift; $self->step->step->step->nope; return }\n",
    );
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = unresolved_method_diags(&src, &idx, DiagnosticOptions::default());
    assert_eq!(diags, ["'nope' is not defined in S3"]);
}

fn unresolved_method_diags(
    source: &str,
    idx: &crate::index::module_index::ModuleIndex,
    opts: DiagnosticOptions,
) -> Vec<String> {
    let analysis = parse_analysis(source);
    collect_diagnostics(&analysis, idx, opts)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-method"))
        .map(|d| d.message)
        .collect()
}

#[test]
fn d8_narrowed_local_class_fires_by_default() {
    // The local-class narrowing case is always-on (no flag) — the receiver
    // narrows to an in-file class that lacks the method.
    let src = r#"
package Foo;
sub real { 1 }
package Main;
sub g {
    my ($self, $x) = @_;
    if ($x->isa('Foo')) {
        $x->bogus;
    }
}
1;
"#;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = unresolved_method_diags(src, &idx, DiagnosticOptions::default());
    assert_eq!(diags.len(), 1, "local narrowed bogus fires by default: {:?}", diags);
    assert!(diags[0].contains("bogus") && diags[0].contains("Foo"), "{}", diags[0]);
}

#[test]
fn d8_narrowed_cross_file_class_gated_behind_flag() {
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if ($x->isa('My::Dep')) {
        $x->bogus;
    }
}
1;
"#;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_cache("My::Dep", Some(cached_class("My::Dep", &["known_method"])));

    // Default: cross-file extension off → no diagnostic.
    assert!(
        unresolved_method_diags(src, &idx, DiagnosticOptions::default()).is_empty(),
        "cross-file unresolved-method must stay silent without the opt-in",
    );

    // Opt-in: the cross-file class is known and lacks `bogus` → fires.
    let on = DiagnosticOptions { unresolved_method_cross_file: true, ..Default::default() };
    let diags = unresolved_method_diags(src, &idx, on);
    assert_eq!(diags.len(), 1, "opt-in cross-file bogus fires: {:?}", diags);
    assert!(diags[0].contains("My::Dep"), "{}", diags[0]);
}

#[test]
fn d8_cross_file_existing_method_does_not_fire() {
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if ($x->isa('My::Dep')) {
        $x->known_method;
    }
}
1;
"#;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_cache("My::Dep", Some(cached_class("My::Dep", &["known_method"])));
    let on = DiagnosticOptions { unresolved_method_cross_file: true, ..Default::default() };
    assert!(
        unresolved_method_diags(src, &idx, on).is_empty(),
        "a method that exists cross-file must not fire",
    );
}

#[test]
fn d8_unknown_class_stays_silent_even_with_flag() {
    // Not local, not cached — external/uninstalled. Even opt-in stays silent.
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if ($x->isa('Totally::Unknown')) {
        $x->bogus;
    }
}
1;
"#;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let on = DiagnosticOptions { unresolved_method_cross_file: true, ..Default::default() };
    assert!(
        unresolved_method_diags(src, &idx, on).is_empty(),
        "an unknown class is never flagged — we can't enumerate its methods",
    );
}

// D2 — unguarded `Optional<T>` dereference (opt-in). `maybe_get` returns
// `Optional<Foo>` via the bare-`return` idiom; an unguarded `$r->...` fires,
// a `defined`-guarded one does not.
fn optional_deref_diags(source: &str) -> Vec<Diagnostic> {
    let analysis = parse_analysis(source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let on = DiagnosticOptions { optional_deref: true, ..Default::default() };
    collect_diagnostics(&analysis, &idx, on)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "optional-deref"))
        .collect()
}

const OPTIONAL_SRC: &str = r#"
package Foo;
sub new { bless {}, shift }
sub name { "foo" }
package P;
sub maybe_get {
    my ($self) = @_;
    return unless $self->{ok};
    return Foo->new;
}
sub use_it {
    my ($self) = @_;
    my $r = $self->maybe_get;
    return $r->name;
}
1;
"#;

#[test]
fn d2_unguarded_optional_deref_fires_when_enabled() {
    let diags = optional_deref_diags(OPTIONAL_SRC);
    assert_eq!(diags.len(), 1, "unguarded Optional deref fires: {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>());
    assert_eq!(diags[0].severity, Some(DiagnosticSeverity::INFORMATION));
    assert!(diags[0].message.contains("may be undef"), "{}", diags[0].message);
}

#[test]
fn d2_off_by_default() {
    let analysis = parse_analysis(OPTIONAL_SRC);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &idx, DiagnosticOptions::default());
    assert!(
        !diags.iter().any(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "optional-deref")),
        "optional-deref must be silent without the opt-in",
    );
}

#[test]
fn d2_guarded_optional_does_not_fire() {
    // `defined` strips the Optional → no warning on the guarded use.
    let src = r#"
package Foo;
sub new { bless {}, shift }
sub name { "foo" }
package P;
sub maybe_get {
    my ($self) = @_;
    return unless $self->{ok};
    return Foo->new;
}
sub use_it {
    my ($self) = @_;
    my $r = $self->maybe_get;
    if (defined $r) {
        return $r->name;
    }
    return;
}
1;
"#;
    assert!(optional_deref_diags(src).is_empty(), "defined-guarded Optional must not fire");
}

#[test]
fn an_assignment_tested_for_truth_narrows_what_it_wrote() {
    // The test reads the value the assignment stored: where it held, the
    // scalar it wrote is defined, a `my` declared in the test included.
    let src = r#"
package Foo;
sub new { return rand() ? bless({}, shift) : undef }
sub name { "foo" }
package P;
sub use_it {
    my $l = Foo->new or die;
    $l->name;
    my $m;
    $m = Foo->new or die;
    $m->name;
    (my $n = Foo->new) || die;
    $n->name;
    if (my $p = Foo->new) { $p->name }
    my $q = Foo->new;
    $q->name;
}
1;
"#;
    let diags = optional_deref_diags(src);
    let messages: Vec<&String> = diags.iter().map(|d| &d.message).collect();
    assert!(messages.len() == 1 && messages[0].contains("'$q'"), "only the untested `$q` warns: {messages:?}");
}

#[test]
fn d2_quick_fix_inserts_defined_guard() {
    let analysis = parse_analysis(OPTIONAL_SRC);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let on = DiagnosticOptions { optional_deref: true, ..Default::default() };
    let diags = collect_diagnostics(&analysis, &idx, on);
    let uri = Url::parse("file:///t.pl").unwrap();
    let actions = code_actions(&diags, &analysis, &uri);
    let action = actions.iter().find_map(|a| match a {
        CodeActionOrCommand::CodeAction(ca) if ca.title.contains("return unless defined") => Some(ca),
        _ => None,
    });
    let action = action.expect("a guard quick-fix is offered");
    let edits = action.edit.as_ref().unwrap().changes.as_ref().unwrap().get(&uri).unwrap();
    assert_eq!(edits.len(), 1);
    assert!(
        edits[0].new_text.contains("return unless defined $r;"),
        "quick-fix inserts the guard: {:?}",
        edits[0].new_text,
    );
}

// misspelled-class — a class test naming a class nothing declares, beside one
// with nearly its name.
const SHAPES: &str = "package My::Token; sub new { bless {}, shift }\npackage My::Shape; sub new { bless {}, shift }\n\
    package My::Shape::Square; our @ISA = 'My::Shape';\npackage main;\n";

/// The diagnostics on `test`, each as the text it is on and its message.
fn class_test_diags(test: &str) -> Vec<(String, String)> {
    let source = format!("{SHAPES}{test}");
    let analysis = parse_analysis(&source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/fake/shapes.pl"), std::sync::Arc::new(parse_analysis(SHAPES)));
    let on = DiagnosticOptions { misspelled_class: true, ..Default::default() };
    collect_diagnostics(&analysis, &idx, on)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "misspelled-class"))
        .map(|d| {
            let line = source.lines().nth(d.range.start.line as usize).unwrap();
            (line[d.range.start.character as usize..d.range.end.character as usize].to_string(), d.message)
        })
        .collect()
}

#[test]
fn a_class_test_naming_no_class_says_which_was_meant() {
    let said = |name: &str| vec![(name.to_string(), format!("no class is named '{name}'; did you mean 'My::Shape::Square'?"))];
    // The same last part under a sibling namespace, in every spelling of the
    // test and wherever it stands.
    for test in [
        "print 1 if $x->isa('My::Token::Square');",
        "my $is = $x->DOES(\"My::Token::Square\");",
        "while ($x->isa('My::Token::Square')) { $x = $x->next }",
        "f()->isa('My::Token::Square') ? 1 : 0;",
        "UNIVERSAL::isa($x, 'My::Token::Square');",
        "UNIVERSAL::isa($x => 'My::Token::Square');",
        "print 1 if ref($x) eq 'My::Token::Square';",
        "print 1 if 'My::Token::Square' ne ref $_[0];",
        "print 1 if CORE::ref($x) eq 'My::Token::Square';",
        "print 1 if $x isa My::Token::Square;",
    ] {
        assert_eq!(class_test_diags(test), said("My::Token::Square"), "{test}");
    }
    assert_eq!(class_test_diags("$x->isa('My::Shape::square');"), said("My::Shape::square"), "case");
}

#[test]
fn a_class_test_is_quiet_without_a_near_name() {
    for test in [
        "$x->isa('My::Shape::Square');",
        // Nothing declares the namespace: a module not installed.
        "$x->isa('My::Other::Square');",
        "use My::Other; $x->isa('My::Other::Square');",
        "$x->isa('Your::Shape::Square');",
        // No declared class is close.
        "$x->isa('My::Shape::Circle');",
        "$x->isa('Shape');",
        // Made by its `@ISA`, with no `package` of its own.
        "@My::Token::Square::ISA = ('My::Token'); $x->isa('My::Token::Square');",
        // A reference type, not a class; and no class test at all.
        "print 1 if ref($x) eq 'HASH';",
        "print 1 if $x->kind eq 'My::Token::Square';",
        "$x->isa($class);",
        "$x->isa(\"My::Token::$kind\");",
    ] {
        assert!(class_test_diags(test).is_empty(), "{test}: {:?}", class_test_diags(test));
    }
}

#[test]
fn a_misspelled_class_is_off_by_default() {
    let analysis = parse_analysis(&format!("{SHAPES}$x->isa('My::Shape::square');"));
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/fake/shapes.pl"), std::sync::Arc::new(parse_analysis(SHAPES)));
    let diags = collect_diagnostics(&analysis, &idx, DiagnosticOptions::default());
    assert!(!diags.iter().any(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "misspelled-class")));
}

// D3 (redundant-guard) / D4 (contradictory-guard) — a guard whose outcome
// the lattice already fixes, given the subject's prior type.
fn guard_diags(source: &str) -> Vec<(String, String)> {
    let analysis = parse_analysis(source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let on = DiagnosticOptions { redundant_guard: true, ..Default::default() };
    collect_diagnostics(&analysis, &idx, on)
        .into_iter()
        .filter_map(|d| match &d.code {
            Some(NumberOrString::String(c))
                if c == "redundant-guard" || c == "contradictory-guard" =>
            {
                Some((c.clone(), d.message))
            }
            _ => None,
        })
        .collect()
}

/// `use Missing` asks for a class and declares none, so a parent only it
/// names stays unknown: the object may be an `Other` through it.
#[test]
fn a_used_parent_nothing_declares_leaves_the_guard_open() {
    for load in ["", "use Missing; "] {
        let source = format!(
            "package Other; sub new {{ bless {{}}, shift }}\npackage K; {load}our @ISA = ('Missing'); sub new {{ bless {{}}, shift }}\n\
             package main;\nmy $k = K->new;\nif ($k->isa('Other')) {{ print 1 }}\n"
        );
        assert!(guard_diags(&source).is_empty(), "{load:?}: {:?}", guard_diags(&source));
    }
}

#[test]
fn d3_defined_guard_on_confident_value_is_redundant() {
    let src = r#"
package Foo;
sub new { bless {}, shift }
sub name { "f" }
package Main;
sub g {
    my $x = Foo->new;
    if (defined $x) {
        return $x->name;
    }
    return;
}
1;
"#;
    let diags = guard_diags(src);
    assert_eq!(diags.len(), 1, "redundant defined guard: {:?}", diags);
    assert_eq!(diags[0].0, "redundant-guard");
}

#[test]
fn d4_defined_guard_on_undef_is_contradictory() {
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    return if defined $x;
    if (defined $x) {
        return 1;
    }
    return;
}
1;
"#;
    let diags = guard_diags(src);
    assert!(
        diags.iter().any(|(c, _)| c == "contradictory-guard"),
        "defined guard on a proven-undef subject is contradictory: {:?}",
        diags,
    );
}

#[test]
fn defined_guard_on_open_value_is_no_verdict() {
    // A string or number use reads an open value as `String|…`/`Numeric|…`;
    // the `…` may still be undef, so neither guard is decided.
    let src = r#"
package Main;
sub g {
    my ($c) = @_;
    my $out = $c;
    my $y = $out . "a";
    if (!defined($out)) { return 1; }
    my $z = $c + 1;
    return 2 unless defined $c;
    return 3;
}
1;
"#;
    let diags = guard_diags(src);
    assert!(diags.is_empty(), "an open value proves nothing: {:?}", diags);
}

#[test]
fn a_guessed_invocant_proves_nothing_to_a_guard() {
    // `default_sorter` is a sort callback, called through a code ref with
    // plain values: its first parameter is no `T`, whatever the package says.
    let src = r#"
package T;
sub new { my ($c) = @_; return bless { sorter => \&default_sorter }, $c }
sub sort_rows { my ($self, $a, $b) = @_; my $f = $self->{sorter}; return &$f($a, $b) }
sub default_sorter {
    my ($value1, $value2) = @_;
    if (ref($value1) && $value1->isa("T::Action")) { return 0 }
    return 1 if defined $value1;
    return lc($value1) cmp lc($value2);
}
package T::Action;
sub new { bless {}, shift }
1;
"#;
    let diags = guard_diags(src);
    assert!(diags.is_empty(), "a guessed invocant proves nothing: {:?}", diags);
}

/// A string is a symbolic reference under `no strict 'refs'`: what it names
/// is a package variable nothing here types, so nothing read through it is
/// surely missing. From Attribute::Handlers.
#[test]
fn a_symbolic_reference_reads_values_nothing_types() {
    for read in [
        "for my $x (@{ $n . '::ISA' }) { $x->can('m') }",
        "for my $x (@$n) { $x->can('m') }",
        "for my $x (@{ 'Foo::ISA' }) { $x->can('m') }",
        "$_->can('m') for map { $_ } @{ \"${n}::ISA\" };",
        "for my $x (keys %{ $n . '::' }) { $x->can('m') }",
        "my $x = ($n . '::h')->{a}; if ($x) { $x->can('m') }",
        "my $x = $n->[1]; if ($x) { $x->can('m') }",
        "$n->[0] = 1; for my $x (@$n) { $x->can('m') }",
    ] {
        let src = format!("package main;\nuse strict;\nsub f {{ no strict 'refs'; my $n = 'Foo'; {read} }}\n1;\n");
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{read}");
    }
}

/// What takes a sub without calling it looks a string up as the sub's name,
/// under `strict refs` too, so the string goes on past it. A call dies on
/// one. Each answer was checked against perl 5.38.
#[test]
fn a_string_passes_what_names_its_sub_and_dies_where_it_is_called() {
    for (used, dies) in [
        ("my $r = \\&$n;", false),
        ("my $r = \\&{ $n };", false),
        ("my @r = \\(&$n);", false),
        ("my @r = \\(&$n, &$n);", false),
        ("my $ok = defined &$n;", false),
        ("my $ok = defined(&{ $n });", false),
        ("my $ok = exists &$n;", false),
        ("undef &$n;", false),
        ("goto &$n if $_[0];", false),
        ("&$n;", true),
        ("&{ $n }();", true),
        ("$n->();", true),
        ("my $r = \\&$n();", true),
        ("my $ok = defined &$n();", true),
    ] {
        let src = format!("use strict;\nsub f {{ my $n = 'main'; {used}\n$n->can('m') }}\n");
        assert_eq!(never_runs_lines(&src), if dies { vec![2] } else { vec![] }, "{used}");
    }
}

/// Naming a sub takes an undef too, and leaves it one; `goto` and a call
/// die on it.
#[test]
fn an_undef_passes_what_names_its_sub() {
    for (used, dies) in [("my $r = \\&$n;", false), ("my $ok = defined &$n;", false), ("undef &$n;", false), ("goto &$n;", true), ("&$n;", true)] {
        let src = format!("use strict;\nsub f {{ my $n; {used}\n$n->can('m') }}\n");
        assert_eq!(never_runs_lines(&src), if dies { vec![2] } else { vec![] }, "{used}");
    }
}

/// The `never-runs` warnings a file raises, by 0-based line.
fn never_runs_lines(source: &str) -> Vec<u32> {
    let analysis = parse_analysis(source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    collect_diagnostics(&analysis, &idx, Default::default())
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "never-runs"))
        .map(|d| d.range.start.line)
        .collect()
}

/// A name a package's `use` lines bring from the package itself, straight or
/// round through another module, is declared nowhere: what a call of it gives
/// is unknown, and code that reads it runs.
#[test]
fn a_name_imported_round_in_a_circle_gives_an_unknown_value() {
    let shared = "use Exporter;\nour @ISA = 'Exporter';\nour @EXPORT = qw(check);\n";
    let user = "package A;\nuse V;\nsub f {\n  my (%arg) = check(@_);\n  my $spec = $arg{spec};\n  return $spec->{x};\n}\n1;\n";
    let straight = [("/p/V.pm", format!("package V;\n{shared}1;\n")), ("/p/VPP.pm", "package V;\nuse V;\n1;\n".to_string())];
    let round = [("/p/V.pm", format!("package V;\n{shared}use W;\n1;\n")), ("/p/W.pm", format!("package W;\n{shared}use V;\n1;\n"))];
    let declared = [("/p/V.pm", format!("package V;\n{shared}1;\n")), ("/p/VPP.pm", "package V;\nuse V;\nsub check { die 'no' }\n1;\n".to_string())];
    for (files, says) in [(straight, vec![]), (round, vec![]), (declared, vec![5])] {
        let idx = crate::index::module_index::ModuleIndex::new_for_test();
        for (path, source) in &files {
            let mut analysis = parse_analysis(source);
            analysis.set_origin(Some(std::path::Path::new(path)));
            idx.insert_workspace_for_test((*path).into(), analysis);
        }
        let found = collect_diagnostics(&parse_analysis(user), &idx, Default::default());
        let lines: Vec<u32> = found.iter().filter(|d| d.code == Some(NumberOrString::String("never-runs".into()))).map(|d| d.range.start.line).collect();
        assert_eq!(lines, says, "{files:?}");
    }
}

/// `new` is a method like any other: nothing gives a class one. A class that
/// inherits it, or whose `use` line may bring it, is left alone.
#[test]
fn a_class_with_no_new_is_told_so() {
    let maker = "package Maker;\nsub import {\n  my $into = caller;\n  *{\"${into}::new\"} = sub { bless {}, shift };\n}\n1;\n";
    for (class, says) in [
        ("package Bare; sub hi { 1 }", vec![1]),
        ("package Bare; sub new { bless {}, shift } sub hi { 1 }", vec![]),
        ("package Base; sub new { bless {}, shift } package Bare; our @ISA = 'Base'; sub hi { 1 }", vec![]),
        ("package Bare; use Moo; sub hi { 1 }", vec![]),
        ("package Bare; use parent 'Not::There'; sub hi { 1 }", vec![]),
        ("package Bare; use Maker; sub hi { 1 }", vec![]),
        ("package Base; use Maker; package Bare; our @ISA = 'Base'; sub hi { 1 }", vec![]),
        ("package Bare; use Maker (); sub hi { 1 }", vec![1]),
        ("package Bare; use Not::There; sub hi { 1 }", vec![]),
        ("package Bare; use strict; use warnings; use feature; sub hi { 1 }", vec![1]),
        ("use feature 'class'; class Bare { method hi { 1 } }", vec![]),
    ] {
        let idx = crate::index::module_index::ModuleIndex::new_for_test();
        let mut analysis = parse_analysis(maker);
        analysis.set_origin(Some(std::path::Path::new("/p/Maker.pm")));
        idx.insert_workspace_for_test("/p/Maker.pm".into(), analysis);
        let found = collect_diagnostics(&parse_analysis(&format!("{class}\npackage main; Bare->new;\n")), &idx, Default::default());
        let lines: Vec<u32> = found.iter().filter(|d| d.code == Some(NumberOrString::String("unresolved-method".into()))).map(|d| d.range.start.line).collect();
        assert_eq!(lines, says, "{class}");
    }
}

/// A sub put into a class the code computes may be the version an object of a
/// class below runs, whatever the class it is known by has. A class named
/// where the sub is put is no other class, and a file that names neither that
/// class nor one between them overrides nothing of it.
#[test]
fn a_sub_put_into_a_computed_class_may_be_the_version_that_runs() {
    let base = "package Base;\nsub new { bless {}, shift }\nsub parts { return }\nsub go {\n  my ($self) = @_;\n  for my $p ($self->parts) {\n    $p->run;\n  }\n}\n1;\n";
    for (uses, put, says) in [
        ("use Base ();", "*{\"${into}::parts\"} = sub { @l };", vec![]),
        ("use Base ();", "Sub::Install::install_sub({ code => sub { @l }, into => $into, as => 'parts' });", vec![]),
        ("use Base (); use Mojo::Util 'monkey_patch';", "monkey_patch $into, parts => sub { @l };", vec![]),
        ("", "*{\"${into}::parts\"} = sub { @l };", vec![6]),
        ("use Base ();", "*{\"${into}::others\"} = sub { @l };", vec![6]),
        ("use Base ();", "*{\"Other::parts\"} = sub { @l };", vec![6]),
    ] {
        let idx = crate::index::module_index::ModuleIndex::new_for_test();
        for (path, source) in [("/p/Base.pm", base.to_string()), ("/p/Setup.pm", format!("package Setup;\n{uses}\nsub import {{\n  my ($c, @l) = @_;\n  my $into = caller;\n  {put}\n}}\n1;\n"))] {
            let mut analysis = parse_analysis(&source);
            analysis.set_origin(Some(std::path::Path::new(path)));
            idx.insert_workspace_for_test(path.into(), analysis);
        }
        let found = collect_diagnostics(&parse_analysis(base), &idx, Default::default());
        let lines: Vec<u32> = found.iter().filter(|d| d.code == Some(NumberOrString::String("never-runs".into()))).map(|d| d.range.start.line).collect();
        assert_eq!(lines, says, "{uses} {put}");
    }
}

/// `while () { … }` tests nothing, so it goes round until a `last`: the
/// second loop has what the first one put in `@held`.
#[test]
fn a_loop_with_an_empty_test_goes_round() {
    let src = "my @in = ({ a => 1 }, { a => 2 });\nmy @held;\nwhile () { my $t = shift @in; last unless defined $t; push @held, $t }\nwhile () {\n  my $x = pop @held;\n  last unless defined $x;\n  print $x->{a};\n}\n";
    assert_eq!(never_runs_lines(src), [0u32; 0]);
}

/// Checked against a tied variable in perl 5.38: which of these reads it.
#[test]
fn a_comment_in_a_pattern_names_no_variable() {
    let read = |pattern: &str| undeclared_with(&[], &format!("use strict;\nmy $s = 'a';\nprint 1 if $s =~ {pattern};\n"));
    let none: [&str; 0] = [];
    assert_eq!(read("m{a # $gone @gone\n}x"), none);
    assert_eq!(read("s/a # $gone\n/$read/x"), ["$read"]);
    assert_eq!(read("qr/(?# $gone )$read/"), ["$read"]);
    assert_eq!(read("m{a # it is\n $read # $gone\n}xi"), ["$read"]);
    assert_eq!(read("/a # $read/"), ["$read"]);
    assert_eq!(read("/[#$read]/x"), ["$read"]);
    assert_eq!(read("/\\#$read/x"), ["$read"]);
    // Perl forgets it is inside `[…]` past a value it put in.
    assert_eq!(read("/[$read#$gone]/x"), ["$read"]);
}

/// `use File::stat;` puts an object where Perl's `stat` gives a list, whose
/// index a scalar has none of. `use File::stat ();` puts nothing.
#[test]
fn a_bare_use_puts_the_modules_function_where_perls_was() {
    let read = |line: &str| never_runs_lines(&format!("{line}\nif (my $st = stat $0) {{\n  if (my $at = $st->[9] // $st->[8]) {{ print 1; }}\n}}\n"));
    assert_eq!(read("use File::stat;"), [0u32; 0]);
    assert_eq!(read("use File::stat ();"), [2]);
}

/// A block a prototype reads as a sub runs when its callee calls it, so it
/// sees what the code past the call wrote, as `cv sub { … }` does. Read as
/// opening where the sub is made, it saw `@res` as it stood there, empty,
/// and its loop never ran. From AnyEvent::Socket.
#[test]
fn a_block_first_argument_sees_what_is_written_after_the_call() {
    let run = "my @res;\nmy $done = CALL { for my $r (@res) { print $r->[0] } };\npush @res, [1];\n$done->();\n";
    for (declared, call) in [
        ("sub cv(&) { $_[0] }", "cv"),
        ("sub cv(;&) { $_[0] }", "cv"),
        ("sub cv { $_[0] }", "cv sub"),
        ("use AnyEvent;", "AE::cv"),
    ] {
        let src = format!("{declared}\n{}", run.replace("CALL", call));
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{declared} {call}");
    }
}

/// `grep` may find nothing, and an index or a key may not be there: a false
/// test of the value leaves undef. Read as a value always there, it left
/// nothing, and the branch never ran. From Webmin.
#[test]
fn a_false_test_of_a_value_that_may_be_missing_leaves_undef() {
    let src = r#"use strict;
my @jobs = map { { command => $_ } } @ARGV;
my ($job) = grep { $_->{command} eq 'x' } @jobs;
if (!$job) {
    $job->{user} = 'root';
}
my $first = $jobs[0];
unless ($first) {
    print $first->{command};
}
my $fixed = { command => 1 };
if (!$fixed) {
    print $fixed->{command};
}
"#;
    assert_eq!(never_runs_lines(src), vec![12], "only the hash written out is always there");
    let analysis = parse_analysis(src);
    let held = |name: &str, line| analysis.variable_type_whole(name, crate::model::witnesses::ReadPoint::position(Point::new(line, 4)), None);
    assert_eq!(held("$job", 4), Some(InferredType::Undef));
    assert_eq!(held("$first", 8), Some(InferredType::Undef));
}

/// A test kept in a variable speaks of an argument, an element or a key as
/// it does of a variable. The value there was read as none at all, so both
/// branches never ran. From Webmin.
#[test]
fn a_kept_test_of_an_element_leaves_both_branches() {
    for part in ["$_[0]", "$_[0]{a}", "$_[0]->{a}[1]", "$l[1]", "$h{a}", "$h{a}{b}", "$r->{a}", "$r->{$k}"] {
        let src = format!(
            "my (@l, %h, $r, $k) = @ARGV;\nsub f {{\nmy $new = !{part};\nif ($new) {{\nprint {part}->{{x}} }} else {{\nprint {part}->{{x}} }} }}\nf({{ a => {{ b => {{}} }} }}); f();\n"
        );
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{part}");
    }
    let always = "my @l = ({ x => 1 });\nmy $new = !$l[0];\nif ($new) {\nprint $l[0]->{x} } else {\nprint $l[0]->{x} }\n";
    assert_eq!(never_runs_lines(always), vec![3], "the element is always there");
}

/// A branch a slot's own test rules out never runs, however the slot is used
/// there and whether or not another branch follows. A key that may be any of
/// several rules nothing out.
#[test]
fn a_branch_a_filled_slot_rules_out_never_runs() {
    let given = "my @l = ({ x => 1 });\nmy $h = { k => sub { 1 } };\nmy %c = (a => \\&f, b => \\&g);\nsub f { 1 }\nsub g { 2 }\nmy $k = shift;\n";
    for (slot, used) in [("$l[0]", "$l[0]->{x}"), ("$l[0]", "$l[0]->m"), ("$h->{k}", "$h->{k}->(1)")] {
        assert_eq!(never_runs_lines(&format!("{given}if (!{slot}) {{\nprint {used};\n}}\n")), vec![7], "{used}");
    }
    let any = format!("{given}if ($c{{$k}} and ref $c{{$k}} eq 'CODE') {{\n$c{{$k}}->(1);\n}}\n");
    assert_eq!(never_runs_lines(&any), Vec::<u32>::new());
}

/// A value stored through a variable that tests the variable, or makes a
/// value of its own of it, does not hold it: the test reads it as it stands
/// before the store, and what the test guards runs.
#[test]
fn a_test_in_a_stored_value_leaves_what_it_guards() {
    for value in [
        "ref($r) ? $r->{q} : 0",
        "ref $r && $r->{q}",
        "(ref($r) && $r->{q}) ? 1 : 0",
        "($r) ? $r->{q} : 0",
        "do { if (ref $r) { $r->{q} } else { 0 } }",
        "!ref($r) ? 0 : $r->{q}",
        "defined($r) && ref($r) eq 'HASH' ? $r->{q} : 0",
    ] {
        for slot in ["$r->{e}", "$$r{e}", "$r->{e}{f}"] {
            let src = format!("sub f {{ my ($c, $r) = @_;\n{slot} = {value};\nreturn $r }}\n");
            assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{slot} = {value}");
        }
    }
}

/// An `else` arm runs where the other did not: what the first arm's use made
/// of a slot is not there, wherever the slot is written later.
#[test]
fn an_else_arm_reads_a_slot_the_first_arm_did_not_use() {
    let choice = "(ref $h->{e} eq 'ARRAY') ? $h->{e}->[0] :\n$h->{e}->state";
    let branch = "0;\nif (ref $h->{e} eq 'ARRAY') { $h->{e}->[0] } else { $h->{e}->state }";
    for picked in [choice, branch] {
        let src = format!("sub f {{ my $h = shift; g(\\$h->{{t}});\nmy $s = {picked};\ng(\\$h->{{u}}{{t}}, $h) }}\n");
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{src}");
    }
}

/// Using an undef as a hash or an array makes one, so where the kept test
/// is read the variable holds a value the test never saw.
#[test]
fn a_kept_test_says_nothing_of_a_value_made_since() {
    for (test, made) in [
        ("!$v", "$v->{k} = 1"),
        ("!$v", "print $v->{k}"),
        ("!$v->{a}", "$v->{a}{k} = 1"),
        ("!$v->{a}", "push @{$v->{a}{l}}, 2"),
        ("!ref $v", "$v->{k} = 1"),
        ("!defined $v", "$v->{k} = 1"),
    ] {
        let used = if test.contains("{a}") { "$v->{a}" } else { "$v" };
        let src = format!("my $v = @ARGV ? {{ a => {{ k => 1 }} }} : undef;\nmy $new = {test};\n{made};\nif ($new) {{\nprint {used}->{{k}} }}\n");
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{test}; {made}");
    }
}

/// The `continue` block fills `$prev` for the next pass.
#[test]
fn a_variable_filled_in_a_continue_block_is_filled_on_the_next_pass() {
    let src = "sub f { my $prev;\nfor my $x (@_) { if ($prev) {\nprint $prev->{n} } } continue { $prev = { n => $x } } }\n1;\n";
    assert_eq!(never_runs_lines(src), Vec::<u32>::new());
}

/// `d(@_)` may pass nothing, and then answers the object. Read as passing
/// something, only the call itself was left, and its use never ran.
#[test]
fn a_call_of_unknown_count_leaves_its_use_reachable() {
    let src = "package C;\nsub new { return bless {}, shift }\nsub ok { return 1 }\nsub d { return C->new unless @_; return d(@_) }\nsub f { my $v = d(@_);\n$v->ok if $v;\nreturn 5 }\n1;\n";
    assert_eq!(never_runs_lines(src), Vec::<u32>::new());
}

/// `bless $o, $o->class` reads what `$o` was before it is an object of that
/// class. Read as the new object, its class hung on itself and nothing was
/// left. From Bugzilla::BugUrl.
#[test]
fn a_bless_reads_its_arguments_before_it_blesses() {
    for class in ["$o->class", "$o->{class}", "ref($o)", "'A', $o->class"] {
        let src = format!("package A;\nsub f {{ my ($l) = @_; my $o = $l->[0];\nbless $o, {class};\nreturn $o }}\n1;\n");
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{class}");
    }
}

/// `STMT if TEST` tests before it runs: the test reads nothing the statement
/// writes. Read there, a write the statement makes fed the value it grows
/// from, and nothing was left. From IO::Socket::SSL.
#[test]
fn a_test_spelled_after_its_statement_reads_none_of_its_writes() {
    for body in [
        "h($l->[0]) if $l->[0];",
        "my $z = $l->{a} if $l->{a};",
        "my $z = $l->[0] if $l->[1] || r();",
        "h($l->[0]) unless !$l->[0];",
        "h($l->[0]) while $l->[0];",
    ] {
        let src = format!("sub f {{ my $l = g(); d($l); {body} }}\nsub d {{ }}\n1;\n");
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{body}");
    }
}

/// A C-style `for` spells its step ahead of the body but runs it after: the
/// body reads what the test left. Read from the step, the body read only
/// itself, and nothing was left. From Font::TTF::Cmap.
#[test]
fn a_body_reads_nothing_from_the_step_spelled_before_it() {
    let src = "sub f { my $h = shift;\n{ $h->[0]; if ($h->[1]) { $h->[3]; $h->[2] } }\nfor (; $h->[1]; $l) { $h->[3]; $h->[2] if $h->[0] }\n}\n1;\n";
    assert_eq!(never_runs_lines(src), Vec::<u32>::new());
}

/// `ok my $x = X->new;`: the store is done where the call is. Read there,
/// what the call left in `$x` hung on itself, and nothing was left.
#[test]
fn a_store_that_ends_the_call_it_is_handed_to_leaves_its_value() {
    for call in [
        "ok my $x = X->new;",
        "my $x; ok $x = X->new;",
        "my $x; ok $x ||= X->new;",
        "my $x; ok $x //= X->new;",
        "ok 1, my $x = X->new;",
        "ok \\(my $x = X->new);",
        "ok \\my $x;",
    ] {
        let src = format!("package X; sub new {{ return bless {{}}, shift }} sub m {{ 1 }}\npackage main;\nsub ok {{ 1 }}\n{call} $x->m;\n");
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{call}");
    }
}

/// A hash or array handed on by reference is filled by whoever holds it, and
/// a sub runs after that wherever it is written. From Astro::Coord::ECI.
#[test]
fn a_hash_handed_on_below_the_sub_that_reads_it_is_filled_there() {
    for (hash, read, after) in [
        ("my %s;", "$s{sun} and $s{sun}->clone;", "fill(\\%s);"),
        ("my %s = (a => 1);", "ref $s{sun} and $s{sun}->clone;", "sub get { my ($r) = @_; fill(\\%s); }"),
        ("my %s = (a => 1);", "if (ref $s{sun}) { $s{sun}->clone; }", "sub get { my $r = \\%s; $r->{sun} = shift; }"),
        ("my @s;", "$s[0] and $s[0]->clone;", "push @q, \\@s;"),
        ("my $s = {};", "$s->{sun} and $s->{sun}->clone;", "fill($s);"),
    ] {
        let src = format!("{hash}\nsub n {{ {read} }}\n{after}\n1;\n");
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{src}");
    }
}

/// The first argument is guessed to be an object of the class. A test of its
/// kind that leaves or goes on tests what was passed, as an `if` does: read
/// against the guess, nothing passed it. From Mason::Request.
#[test]
fn a_kind_test_that_leaves_tests_what_was_passed() {
    for body in [
        "ref($c) eq 'CODE' or die; $c->();",
        "die unless ref($c) eq 'HASH'; $c->{a};",
        "die if ref($c) ne 'ARRAY'; $c->[0];",
        "return unless defined $c && ref $c eq 'CODE'; $c->();",
    ] {
        let src = format!("package A;\nsub new {{ return bless {{}}, shift }}\nsub f {{ my ($c) = @_; {body} }}\n1;\n");
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{body}");
    }
}

/// The same guess through a join: where one arm hands the argument on, the
/// other starts from a join, and what it holds is still the guess. From
/// AI::MXNet::NDArray::Sparse.
#[test]
fn a_kind_test_holds_in_the_arm_beside_one_that_hands_the_value_on() {
    for body in [
        "if (ref $c eq 'ARRAY') { if ($n) { foo($c); } else { $c->[0] } }",
        "if (ref $c eq 'ARRAY') { if ($n) { return K->empty($c); } else { if (not ref $c->[0]) { return 1 } } }",
        "if (ref $c eq 'ARRAY') { my $x = $n ? foo($c) : $c->[0]; }",
    ] {
        let src = format!("package K;\nsub new {{ return bless {{}}, shift }}\nsub f {{ my ($c) = @_; {body} }}\n1;\n");
        assert_eq!(never_runs_lines(&src), Vec::<u32>::new(), "{body}");
    }
}

#[test]
fn a_guard_on_a_guessed_invocant_tests_what_was_passed() {
    // CPAN::Meta::Converter: a sub of a class package, used only as a code
    // ref, so the package's guess calls `$element` the invocant. The guard
    // tests what a caller passed, which the guess does not say.
    let src = r#"
package T;
sub new { my ($c) = @_; return bless {}, $c }
sub downgrade {
    my ($element) = @_;
    if (ref $element eq 'ARRAY') {
        if (@$element > 1) { return 'many' }
        elsif (@$element == 1) { return $element->[0] }
    }
    return 'none';
}
sub by_name { my ($self) = @_; if (ref $self eq 'HASH') { return $self->{a} } 0 }
sub shifted { my $self = shift; if (ref $self eq 'ARRAY') { return $self->[0] } 0 }
sub direct { if (ref $_[0] eq 'ARRAY') { return $_[0][0] } 0 }
my %table = (license => \&downgrade);
1;
"#;
    assert_eq!(never_runs_lines(src), Vec::<u32>::new());
}

#[test]
fn a_guard_under_a_methods_own_receiver_still_meets_it() {
    // `method` supplies its receiver: an object of the class, so a test for
    // an unblessed array can never pass.
    let src = r#"
use v5.38;
use experimental 'class';
class T {
    method f { if (ref $self eq 'ARRAY') { return $self->[0] } 0 }
}
"#;
    assert_eq!(never_runs_lines(src), vec![4]);
}

#[test]
fn d3_isa_redundant_same_and_subclass() {
    let src = r#"
package Base;
sub new { bless {}, shift }
package Foo;
our @ISA = ('Base');
package Main;
sub g {
    my $x = Foo->new;
    if ($x->isa('Foo')) { return 1; }
    if ($x->isa('Base')) { return 2; }
    return;
}
1;
"#;
    let diags = guard_diags(src);
    assert_eq!(diags.len(), 2, "both same-class and ancestor isa are redundant: {:?}", diags);
    assert!(diags.iter().all(|(c, _)| c == "redundant-guard"), "{:?}", diags);
}

#[test]
fn d4_isa_unrelated_class_is_contradictory() {
    let src = r#"
package Foo;
sub new { bless {}, shift }
package Bar;
package Main;
sub g {
    my $x = Foo->new;
    if ($x->isa('Bar')) { return 1; }
    return;
}
1;
"#;
    let diags = guard_diags(src);
    assert_eq!(diags.len(), 1, "{:?}", diags);
    assert_eq!(diags[0].0, "contradictory-guard");
}

#[test]
fn d4_isa_downcast_is_inconclusive() {
    // $x is the BASE; testing isa(child) is a legitimate downcast — not flagged.
    let src = r#"
package Base;
sub new { bless {}, shift }
package Sub;
our @ISA = ('Base');
package Main;
sub g {
    my $x = Base->new;
    if ($x->isa('Sub')) { return 1; }
    return;
}
1;
"#;
    assert!(guard_diags(src).is_empty(), "a downcast guard must not be flagged: {:?}", guard_diags(src));
}

#[test]
fn an_isa_past_what_is_declared_is_not_decided() {
    let guard = |decls: &str, class: &str, tested: &str| {
        guard_diags(&format!(
            "{decls}\npackage Main;\nsub g {{\n    my $x = {class}->new;\n    if ($x->isa('{tested}')) {{ return 1; }}\n    return;\n}}\n1;\n"
        ))
    };
    let new = "sub new { bless {}, shift }";
    // Foo's own parent is nowhere to be read, so Bar may be above it.
    assert_eq!(guard(&format!("package Foo;\nour @ISA = ('Not::Installed');\n{new}\npackage Bar;"), "Foo", "Bar"), vec![]);
    // Nor is the tested class: it may be a child of Foo.
    assert_eq!(guard(&format!("package Foo;\n{new}"), "Foo", "Not::Installed"), vec![]);
    // Both are declared, and so is a class below both.
    assert_eq!(
        guard(&format!("package Foo;\n{new}\npackage Bar;\npackage Both;\nour @ISA = ('Foo', 'Bar');"), "Foo", "Bar"),
        vec![]
    );
    // An edge that is declared decides, whatever else is missing.
    let above = guard(&format!("package Foo;\nour @ISA = ('Bar', 'Not::Installed');\n{new}\npackage Bar;"), "Foo", "Bar");
    assert_eq!(above.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(), ["redundant-guard"]);
    // Parents worked out at run time, here or for a parent, may be anything.
    for parents in ["our @ISA = (make_parent());", "our @ISA; sub add { push @ISA, $_[0] }", "use Moo; extends $main::Parent;"] {
        assert_eq!(guard(&format!("package Foo;\n{parents}\n{new}\npackage Bar;"), "Foo", "Bar"), vec![], "{parents}");
        assert_eq!(guard(&format!("package Up;\n{parents}\npackage Foo;\nour @ISA = ('Up');\n{new}\npackage Bar;"), "Foo", "Bar"), vec![], "{parents}");
    }
    // A class with an `isa` of its own answers as it likes.
    assert_eq!(guard(&format!("package Foo;\n{new}\nsub isa {{ 1 }}\npackage Bar;"), "Foo", "Bar"), vec![]);
    // Every class inherits from UNIVERSAL.
    assert_eq!(guard(&format!("package Foo;\n{new}\npackage UNIVERSAL;"), "Foo", "UNIVERSAL"), vec![]);
}

#[test]
fn an_isa_is_decided_when_every_class_the_value_may_be_agrees() {
    let guard = |tested: &str| {
        let codes: Vec<String> = guard_diags(&format!(
            "package Base;\nsub new {{ bless {{}}, shift }}\npackage A;\nour @ISA = ('Base');\npackage B;\nour @ISA = ('Base');\npackage Other;\npackage Main;\nsub g {{\n    my ($c) = @_;\n    my $x = $c ? A->new : B->new;\n    if ($x->isa('{tested}')) {{ return 1; }}\n    return;\n}}\n1;\n"
        ))
        .into_iter()
        .map(|(c, _)| c)
        .collect();
        codes
    };
    assert_eq!(guard("Base"), ["redundant-guard"]);
    assert_eq!(guard("Other"), ["contradictory-guard"]);
    assert_eq!(guard("A"), Vec::<String>::new());
}

/// `ref($x) eq 'Base'` holds only on an object blessed into Base itself, so
/// every arm being below Base makes it never true, where `isa` always is. An
/// arm of Base may be of a class below it, so nothing is always exactly Base.
#[test]
fn a_ref_test_asks_for_the_very_class() {
    let guard = |value: &str, test: &str| -> Vec<String> {
        guard_diags(&format!(
            "use Scalar::Util qw(blessed);\npackage Base;\nsub new {{ bless {{}}, shift }}\npackage A;\nour @ISA = ('Base');\npackage B;\nour @ISA = ('Base');\npackage main;\nsub g {{\n    my ($c) = @_;\n    my $x = {value};\n    if ({test}) {{ return 1; }}\n    return;\n}}\n1;\n"
        ))
        .into_iter()
        .map(|(c, _)| c)
        .collect()
    };
    let none = Vec::<String>::new();
    for test in ["ref($x) eq 'Base'", "blessed($x) eq 'Base'", "'Base' eq ref $x"] {
        assert_eq!(guard("$c ? A->new : B->new", test), ["contradictory-guard"], "{test}");
        assert_eq!(guard("$c ? A->new : Base->new", test), none, "{test}");
        assert_eq!(guard("Base->new", test), none, "{test}");
    }
    assert_eq!(guard("$c ? A->new : B->new", "ref($x) eq 'A'"), none);
    assert_eq!(guard("Base->new", "ref($x) eq 'A'"), none, "a Base may be an A");
    assert_eq!(guard("A->new", "ref($x) eq 'Not::Declared'"), none, "it may be below A");
}

/// A guard is judged on the value it reads, which a part of the condition
/// that runs before it may have written or tested.
#[test]
fn a_guard_is_judged_where_it_reads_its_subject() {
    let guard = |test: &str| -> Vec<String> {
        guard_diags(&format!(
            "package Block;\nsub new {{ bless {{}}, shift }}\npackage Leaf;\nsub new {{ bless {{}}, shift }}\npackage main;\nsub g {{\n    my ($e) = @_;\n    my $p = Leaf->new;\n    {test}\n    return $p;\n}}\n1;\n"
        ))
        .into_iter()
        .map(|(c, _)| c)
        .collect()
    };
    let none = Vec::<String>::new();
    for test in [
        "$p = $e->parent and $p->isa('Block') or return;",
        "($p = $e->parent) && $p->isa('Block') or return;",
        "return unless ($p = $e->parent) && $p->isa('Block');",
        "if ($p = $e->parent and $p->isa('Block')) { return 1 }",
        "if ($e) { 1 } elsif (($p = $e->parent) && $p->isa('Block')) { return 1 }",
        "return if ($p = $e->parent) && ref($p) eq 'Block';",
    ] {
        assert_eq!(guard(test), none, "{test}");
    }
    assert_eq!(guard("$p = undef; return unless defined($p = $e->next);"), none, "judged on what it stored");
    assert_eq!(guard("return unless defined($p = Leaf->new);"), ["redundant-guard"]);
    assert_eq!(guard("if ($p = Leaf->new and $p->isa('Block')) { return 1 }"), ["contradictory-guard"]);
    assert_eq!(guard("if ($p->isa('Block') and $p = $e->parent) { return 1 }"), ["contradictory-guard"]);
    assert_eq!(guard("$p = $e ? Leaf->new : undef; if (defined $p && defined $p) { return 1 }"), ["redundant-guard"], "the second");
}

#[test]
fn d3_d4_off_by_default() {
    let src = r#"
package Foo;
sub new { bless {}, shift }
package Main;
sub g {
    my $x = Foo->new;
    if (defined $x) { return 1; }
    return;
}
1;
"#;
    let analysis = parse_analysis(src);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &idx, DiagnosticOptions::default());
    assert!(
        !diags.iter().any(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "redundant-guard" || c == "contradictory-guard")),
        "guard redundancy is opt-in",
    );
}

// D6 — a deref whose receiver holds nothing the deref takes dies there. The
// value the deref reads is the receiver's before the use, so a guard's proof
// and a literal both say what it holds.
fn deref_shape_diags(source: &str) -> Vec<String> {
    let analysis = parse_analysis(source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let on = DiagnosticOptions { deref_shape: true, ..Default::default() };
    collect_diagnostics(&analysis, &idx, on)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "deref-shape-mismatch"))
        .map(|d| d.message)
        .collect()
}

/// The rule `argument-breaks-sub` holds a method call to, on the call itself.
/// perl dies on lines 1 to 4 and comes back from the rest.
#[test]
fn a_method_on_a_plain_reference_or_number_dies() {
    let src = "use strict;\n\
        my $l = [1, 2]; $l->title;\n\
        my $h = { a => 1 }; $h->title;\n\
        my $c = sub { 1 }; $c->title;\n\
        my $n = 5; $n->title;\n\
        $n->can('title');\n\
        my $s = 'Kid'; $s->title;\n\
        my $o = bless [1], 'Kid'; $o->title;\n\
        sub Kid::title { 1 }\n\
        { use autobox; my $b = [1, 2]; $b->sum; }\n";
    assert_eq!(
        deref_shape_diags(src),
        [
            "'$l' is ArrayRef here; a method call dies at runtime",
            "'$h' is HashRef here; a method call dies at runtime",
            "'$c' is CodeRef here; a method call dies at runtime",
            "'$n' is Numeric here; a method call dies at runtime",
        ]
    );
}

#[test]
fn d6_hash_deref_on_arrayref_guard_fires() {
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if (ref($x) eq 'ARRAY') {
        return $x->{key};
    }
    return;
}
1;
"#;
    let diags = deref_shape_diags(src);
    assert_eq!(diags.len(), 1, "hash deref on a ref-eq-ARRAY-narrowed receiver fires: {:?}", diags);
    assert!(diags[0].contains("ArrayRef") && diags[0].contains("hash deref"), "{}", diags[0]);
}

#[test]
fn d6_hash_deref_on_coderef_guard_fires() {
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if (ref($x) eq 'CODE') {
        return $x->{key};
    }
    return;
}
1;
"#;
    let diags = deref_shape_diags(src);
    assert_eq!(diags.len(), 1, "{:?}", diags);
    assert!(diags[0].contains("CodeRef") && diags[0].contains("hash deref"), "{}", diags[0]);
}

#[test]
fn d6_a_hash_deref_of_an_array_literal_fires() {
    let src = r#"
package Main;
sub g {
    my $x = [1, 2, 3];
    return $x->{key};
}
1;
"#;
    let diags = deref_shape_diags(src);
    assert_eq!(diags.len(), 1, "{:?}", diags);
    assert!(diags[0].contains("hash deref"), "{}", diags[0]);
}

#[test]
fn d6_hash_guard_does_not_fire() {
    // `ref eq 'HASH'` then a hash deref is correct — no mismatch.
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if (ref($x) eq 'HASH') {
        return $x->{key};
    }
    return;
}
1;
"#;
    assert!(deref_shape_diags(src).is_empty(), "hash deref on a HASH-narrowed receiver is correct");
}

#[test]
fn d6_off_by_default() {
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if (ref($x) eq 'ARRAY') {
        return $x->{key};
    }
    return;
}
1;
"#;
    let analysis = parse_analysis(src);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &idx, DiagnosticOptions::default());
    assert!(
        !diags.iter().any(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "deref-shape-mismatch")),
        "deref-shape is opt-in",
    );
}

// Residual closed: array (`$x->[i]`) and code (`$x->()`) deref receivers now
// flow through the same deref stream as method/hash.

#[test]
fn d1_undef_array_and_code_deref() {
    let src = r#"
package P;
sub f {
    my ($self, $x) = @_;
    return if defined $x;
    $x->[0];
    $x->();
}
1;
"#;
    // The element read vivifies `$x` into an array, so the call dies on an
    // array, not on undef.
    let diags = undef_deref_diags(src);
    assert!(diags.is_empty(), "the array deref autovivifies: {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>());
    let shape = deref_shape_diags(src);
    assert_eq!(shape.len(), 1, "{shape:?}");
    assert!(shape[0].contains("call"), "{}", shape[0]);
}

#[test]
fn d1_undef_deref_through_a_place() {
    // The receiver is a part of a variable: the narrowing on that place
    // reaches its derefs, and only the call dies (the element derefs
    // autovivify).
    let src = r#"
package P;
sub f {
    my ($self) = @_;
    return if defined $self->{cb};
    $self->{cb}->();
    $self->{cb}->[0];
    $self->{cb}{k};
    $self->{other}{k};
}
1;
"#;
    let diags = undef_deref_diags(src);
    let messages: Vec<_> = diags.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(messages, ["'$self->{cb}' is undef here; a `->(...)` call on it dies at runtime"]);
}

#[test]
fn d2_optional_array_deref_autovivifies() {
    let src = r#"
package Foo;
sub new { bless [], shift }
package P;
sub maybe_get {
    my ($self) = @_;
    return unless $self->{ok};
    return [1, 2];
}
sub use_it {
    my ($self) = @_;
    my $r = $self->maybe_get;
    return $r->[0];
}
1;
"#;
    let analysis = parse_analysis(src);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let on = DiagnosticOptions { optional_deref: true, ..Default::default() };
    let n = collect_diagnostics(&analysis, &idx, on)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "optional-deref"))
        .count();
    assert_eq!(n, 0, "an array deref of a maybe-undef variable autovivifies; nothing dies");
}

#[test]
fn d6_array_deref_on_hash_guard_fires() {
    // `ref eq 'HASH'` then an array deref is the mismatch.
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if (ref($x) eq 'HASH') {
        return $x->[0];
    }
    return;
}
1;
"#;
    let diags = deref_shape_diags(src);
    assert_eq!(diags.len(), 1, "array deref on a HASH-narrowed receiver fires: {:?}", diags);
    assert!(diags[0].contains("HashRef") && diags[0].contains("array deref"), "{}", diags[0]);
}

#[test]
fn d6_code_call_on_hash_guard_fires() {
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if (ref($x) eq 'HASH') {
        return $x->();
    }
    return;
}
1;
"#;
    let diags = deref_shape_diags(src);
    assert_eq!(diags.len(), 1, "{:?}", diags);
    assert!(diags[0].contains("call"), "{}", diags[0]);
}

#[test]
fn d6_array_deref_on_array_guard_does_not_fire() {
    let src = r#"
package Main;
sub g {
    my ($self, $x) = @_;
    if (ref($x) eq 'ARRAY') {
        return $x->[0];
    }
    return;
}
1;
"#;
    assert!(deref_shape_diags(src).is_empty(), "array deref on an ARRAY-narrowed receiver is correct");
}

// --- DiagnosticOptions: the struct is the schema ---

fn camel_to_kebab(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Every `DiagnosticOptions` field must be settable via its canonical
/// `--kebab` CLI flag, derived from the serde camelCase key. serde itself
/// enumerates the fields (via serialization), so adding a field with no CLI
/// flag — or a mistyped flag — fails this test. Guards the one surface serde
/// can't derive (`from_cli_args`) against drift.
#[test]
fn cli_flags_match_diagnostic_option_fields() {
    let keys: Vec<String> = serde_json::to_value(DiagnosticOptions::default())
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert!(!keys.is_empty(), "expected at least one option field");

    for key in &keys {
        let flag = format!("--{}", camel_to_kebab(key));
        let parsed = serde_json::to_value(DiagnosticOptions::from_cli_args(&[flag.clone()])).unwrap();
        let set: Vec<&String> = parsed
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, v)| v.as_bool() == Some(true))
            .map(|(k, _)| k)
            .collect();
        assert_eq!(
            set,
            vec![key],
            "CLI flag `{}` should set exactly the `{}` field (drift between from_cli_args and the struct)",
            flag,
            key,
        );
    }
}

/// The LSP side is pure serde: a camelCase key under `diagnostics` sets its
/// field; absent keys default to false; unknown keys are ignored.
#[test]
fn diagnostic_options_deserialize_from_lsp_shape() {
    let v = serde_json::json!({ "optionalDeref": true, "somethingUnknown": true });
    let opts: DiagnosticOptions = serde_json::from_value(v).unwrap();
    assert!(opts.optional_deref, "camelCase key sets the field");
    assert!(!opts.redundant_guard, "absent key defaults to false");
    assert!(!opts.unresolved_dispatch, "absent key defaults to false");
}

// A union receiver: each arm is checked on its own.
const UNION_PETS: &str = r#"
package Cat;
sub new { my $class = shift; return bless {}, $class }
sub sound { 'meow' }
sub purr { 'purr' }
package Bird;
sub new { my $class = shift; return bless {}, $class }
sub sound { 'tweet' }
package main;
"#;

fn union_pet_diags(call: &str) -> Vec<String> {
    let src = format!("{UNION_PETS}sub g {{ my $pet = rand() ? Cat->new : Bird->new; $pet->{call}; }}\n1;\n");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    unresolved_method_diags(&src, &idx, DiagnosticOptions::default())
}

#[test]
fn a_union_arm_without_the_method_warns_for_that_arm() {
    let diags = union_pet_diags("purr");
    assert_eq!(diags, ["'purr' is not defined in Bird, which $pet may be"]);
}

/// `$to` is the method's own object or another: read on the other, its slot
/// holds the object the method ran on, never the one it is read on.
#[test]
fn a_slot_that_holds_the_writer_is_no_object_it_is_read_on() {
    let src = r#"package Other;
sub new { my $class = shift; return bless {}, $class }
sub writer { my $self = shift; return $self->{writer} }
package Node;
sub new { my $class = shift; return bless {}, $class }
sub node { 1 }
sub mark { my ($self, $own) = @_; my $other = Other->new; my $to = $own ? $self : $other; $to->{writer} = $self; return $other }
package main;
my $writer = Node->new->mark(0)->writer;
$writer->node;
$writer->nope;
"#;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    assert_eq!(unresolved_method_diags(src, &idx, DiagnosticOptions::default()), ["'nope' is not defined in Node, which $writer may be"]);
}

#[test]
fn a_method_every_arm_answers_is_silent() {
    assert!(union_pet_diags("sound").is_empty());
}

#[test]
fn a_method_no_arm_answers_names_every_arm() {
    assert_eq!(union_pet_diags("bark"), ["'bark' is not defined in Bird or Cat, which $pet may be"]);
}

/// The warnings on `$pet->{call}` where `$pet` passed a test for each class.
fn both_pets_diags(call: &str) -> Vec<String> {
    let src = format!("{UNION_PETS}sub g {{ my ($pet) = @_; if ($pet->isa('Cat') && $pet->isa('Bird')) {{ $pet->{call}; }} }}\n1;\n");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    unresolved_method_diags(&src, &idx, DiagnosticOptions::default())
}

#[test]
fn an_object_of_two_classes_has_a_method_either_has() {
    assert!(both_pets_diags("purr").is_empty());
}

#[test]
fn a_method_neither_class_of_an_object_has_names_both() {
    assert_eq!(both_pets_diags("bark"), ["'bark' is not defined in Bird or Cat"]);
}

/// What warns on `$pet`, a `Cat`, over the statement `code`.
fn cat_diags(code: &str) -> Vec<String> {
    let src = format!("{UNION_PETS}use Scalar::Util qw(blessed reftype); sub g {{ my $pet = Cat->new; {code} }}\n1;\n");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    unresolved_method_diags(&src, &idx, DiagnosticOptions::default())
}

#[test]
fn a_pattern_that_picked_the_class_may_have_picked_a_child() {
    for code in [
        "$pet->bark if ref($pet) =~ /Loud$/;",
        "$pet->bark if blessed $pet && blessed($pet) =~ $re;",
        "return unless ref($pet) =~ /Loud$/; $pet->bark;",
        "return if ref($pet) !~ /Loud$/; $pet->bark;",
    ] {
        assert!(cat_diags(code).is_empty(), "{code}");
    }
}

#[test]
fn a_pattern_speaks_only_for_the_value_it_was_asked_of_where_it_matched() {
    let warned = ["'bark' is not defined in Cat"];
    for code in [
        "$pet->bark if ref($other) =~ /Loud$/;",
        "$pet->bark if ref($pet) !~ /Loud$/;",
        "if (ref($pet) =~ /Loud$/) { 1 } $pet->bark;",
        "$pet->bark if reftype($pet) =~ /HASH/;",
    ] {
        assert_eq!(cat_diags(code), warned, "{code}");
    }
}

/// `use strict;` and `use Moo;` are bare imports: until their producers are
/// cached the valve keeps the file silent, so the lint's tests seed them the
/// way @INC resolution does in the server.
fn pragma_index() -> crate::index::module_index::ModuleIndex {
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    for name in ["strict", "Moo"] {
        module_index.insert_cache(
            name,
            Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
                crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(format!("/fake/{name}.pm"))),
                std::sync::Arc::new(parse_analysis(&format!("package {name};\nsub import {{}}\n1;\n"))),
            ))),
        );
    }
    module_index
}

fn missing_declarations(diags: &[Diagnostic]) -> Vec<(u32, String)> {
    diags
        .iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == Check::MissingDeclaration.name()))
        .map(|d| (d.range.start.line, d.message.clone()))
        .collect()
}

/// #116: an undeclared variable is what `use strict 'vars'` rejects — every
/// use is flagged (WARNING); `$a`/`$b`, special variables, qualified
/// spellings and the `scalar` keyword are not.
#[test]
fn missing_declaration_flags_each_undeclared_use() {
    let source = "use strict; $a = 1;\n$abel = 3;\nprint \"$a $abel $_ $0 $ENV{X} @ARGV $main::abel\";\nmy @s = sort { $a <=> $b } @ARGV;\nmy $ok = scalar @s; print $ok;\n";
    let analysis = parse_analysis(source);
    let module_index = pragma_index();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let found = missing_declarations(&diags);
    let lines: Vec<u32> = found.iter().map(|(l, _)| *l).collect();
    assert_eq!(lines, vec![1, 2], "only the two bare `$abel` uses: {found:?}");
    assert!(found[0].1.contains("'$abel'"), "{found:?}");
    let d = diags
        .iter()
        .find(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == Check::MissingDeclaration.name()))
        .unwrap();
    assert_eq!(d.severity, Some(DiagnosticSeverity::WARNING));
}

/// An element, slice or `$#` access through a deref names the referent,
/// not a variable: `${Bugzilla->languages}[0]` declares nothing and needs
/// nothing declared.
#[test]
fn missing_declaration_ignores_deref_element_access() {
    let source = "use strict; my $x = [];\nmy @r = (${Foo->bar}[0], ${ Foo->bar }{k}, @{Foo->bar}[1, 2], @{$x}{qw(a)}, %$x{a}, $$x[0], ${$x}[0], $#{Foo->bar}, $#$x, ${ f() }[0]);\nsub f { [] }\n";
    let analysis = parse_analysis(source);
    let module_index = pragma_index();
    let found = missing_declarations(&collect_diagnostics(&analysis, &module_index, Default::default()));
    assert!(found.is_empty(), "{found:?}");
}

/// `catch ($e)` declares `$e` in its block, and `for my ($k, $v)` declares
/// each name it takes a pass; neither is declared past its block.
#[test]
fn missing_declaration_knows_catch_and_multi_name_for() {
    let source = "use strict; use feature 'try';\ntry { die 1 } catch ($error) { warn $error }\nmy %h = (a => 1);\nfor my ($k, $v) (%h) { print \"$k $v\" }\nprint $error, $k;\n";
    let analysis = parse_analysis(source);
    let module_index = pragma_index();
    let found = missing_declarations(&collect_diagnostics(&analysis, &module_index, Default::default()));
    let lines: Vec<u32> = found.iter().map(|(l, _)| *l).collect();
    assert_eq!(lines, vec![4, 4], "only the uses past the blocks: {found:?}");
}

/// A global used inside a sub before a file-level `my` of the same name is
/// still the global: the lexical isn't in scope yet.
#[test]
fn missing_declaration_sees_lexical_declared_later() {
    let source = "use strict; sub f { return $later }\nmy $later = 1;\nprint $later;\n";
    let analysis = parse_analysis(source);
    let module_index = pragma_index();
    let found = missing_declarations(&collect_diagnostics(&analysis, &module_index, Default::default()));
    assert_eq!(found.iter().map(|(l, _)| *l).collect::<Vec<_>>(), vec![0], "{found:?}");
}

/// `our` and `use vars` declare; an Exporter `qw($x)` import or an exported
/// glob declares too.
#[test]
fn missing_declaration_respects_declarations_and_imports() {
    let source = "use strict; package P;\nour $o = 1;\nuse vars qw($v @w);\nuse vars ('%h');\nuse FakeVars qw($imported);\nuse FakeGlobs;\n$o++; $v++; push @w, 1; $h{k} = 1; print $imported, $globbed;\n";
    let analysis = parse_analysis(source);
    let module_index = pragma_index();
    for (name, src) in [
        ("FakeVars", "package FakeVars;\nour @EXPORT_OK = qw($imported);\nour $imported;\n1;\n"),
        ("FakeGlobs", "package FakeGlobs;\nour @EXPORT = qw(*globbed);\nour $globbed;\n1;\n"),
    ] {
        module_index.insert_cache(
            name,
            Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
                crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(format!("/fake/{name}.pm"))),
                std::sync::Arc::new(parse_analysis(src)),
            ))),
        );
    }
    let found = missing_declarations(&collect_diagnostics(&analysis, &module_index, Default::default()));
    assert!(found.is_empty(), "{found:?}");
}

/// A bare `use` whose producer isn't cached may export any variable: stay
/// silent until it resolves rather than flag what it might declare.
#[test]
fn missing_declaration_silent_while_a_bare_import_is_unresolved() {
    let source = "use strict; use NotCachedYet;\n$x = 1;\n";
    let analysis = parse_analysis(source);
    let module_index = pragma_index();
    let found = missing_declarations(&collect_diagnostics(&analysis, &module_index, Default::default()));
    assert!(found.is_empty(), "{found:?}");
}

/// `use CGI;` with CGI nowhere: `header()` may be CGI's, so it is quiet, and
/// the `use` line says what is missing, once. A line that lists its names, or
/// takes none, explains nothing and still reports the call. While the ask is
/// open, no hint.
#[test]
fn a_module_nobody_installed_is_said_at_its_use_line() {
    use crate::build::dependency_map::Ask;
    use crate::model::checks::Check;
    let read = |source: &str, idx: &ModuleIndex| {
        let found = collect_diagnostics(&parse_analysis(source), idx, Default::default());
        let of = |check: Check| {
            let is = |d: &&Diagnostic| matches!(&d.code, Some(NumberOrString::String(c)) if c == check.name());
            found.iter().filter(is).map(|d| (d.range.start.line, d.range.start.character)).collect::<Vec<_>>()
        };
        (of(Check::ModuleNotInstalled), of(Check::UnresolvedFunction))
    };
    let bare = "use NotHere;\nuse NotHere qw(:all);\nprint header();\n";

    let idx = ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[std::env::temp_dir()]);
    idx.set_workspace_root(None);
    assert_eq!(read(bare, &idx), (vec![], vec![]), "nobody looked yet");
    idx.request(Ask::Name("NotHere".into()));
    idx.wait_idle();
    assert_eq!(read(bare, &idx), (vec![(0, 4)], vec![]));
    assert_eq!(read("use strict;\nuse NotHere;\n$header = 1;\n", &idx).0, [(1, 4)], "a variable too");
    assert_eq!(read("use NotHere;\nNotHere->new;\n", &idx), (vec![], vec![]), "it explains nothing here");
    assert_eq!(read("use NotHere qw(param);\nprint header();\n", &idx), (vec![], vec![(1, 6)]));
    assert_eq!(read("use NotHere ();\nprint header();\n", &idx), (vec![], vec![(1, 6)]));
    assert_eq!(read("package A;\nuse NotHere;\npackage B;\nprint header();\n", &idx).1, [(3, 6)], "another package's line");
}

/// `disableMissingDeclaration` turns the default-on lint off.
#[test]
fn missing_declaration_opt_out() {
    let analysis = parse_analysis("use strict; $abel = 1;\n");
    let module_index = pragma_index();
    assert_eq!(missing_declarations(&collect_diagnostics(&analysis, &module_index, Default::default())).len(), 1);
    let opts: DiagnosticOptions =
        serde_json::from_value(serde_json::json!({ "disableMissingDeclaration": true })).unwrap();
    assert!(missing_declarations(&collect_diagnostics(&analysis, &module_index, opts)).is_empty());
}

/// `use English` picks `@EXPORT` at runtime; the bundled `english` plugin
/// states the glob list, so its variables count as declared — minus the
/// match variables under `-no_match_vars`.
#[test]
fn missing_declaration_knows_use_english() {
    let module_index = pragma_index();
    module_index.insert_cache(
        "English",
        Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/fake/English.pm")),
            std::sync::Arc::new(parse_analysis("package English;\nsub import {}\n1;\n")),
        ))),
    );
    let bare = parse_analysis("use strict; use English;\nprint $ERRNO, $EVAL_ERROR, @ARG, $MATCH, @LAST_MATCH_START;\n");
    let found = missing_declarations(&collect_diagnostics(&bare, &module_index, Default::default()));
    assert!(found.is_empty(), "{found:?}");

    let no_match = parse_analysis("use strict; use English qw(-no_match_vars);\nprint $ERRNO, $MATCH;\n");
    let found = missing_declarations(&collect_diagnostics(&no_match, &module_index, Default::default()));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].1.contains("'$MATCH'"), "{found:?}");
}

/// `use Env qw(...)` ties package variables to `%ENV` through Env's own
/// `import`; the bundled `env` plugin declares each listed word, a bare
/// word as a scalar.
#[test]
fn missing_declaration_knows_use_env() {
    let module_index = pragma_index();
    module_index.insert_cache(
        "Env",
        Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/fake/Env.pm")),
            std::sync::Arc::new(parse_analysis("package Env;\nsub import {}\n1;\n")),
        ))),
    );
    let analysis = parse_analysis("use strict; use Env qw(WEBWORK_ROOT @PATH $HOME);\nprint $WEBWORK_ROOT, @PATH, $HOME, $OTHER, @WEBWORK_ROOT;\n");
    let names: Vec<String> = missing_declarations(&collect_diagnostics(&analysis, &module_index, Default::default()))
        .into_iter()
        .map(|(_, m)| m)
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].contains("'$OTHER'"), "{names:?}");
    assert!(names[1].contains("'@WEBWORK_ROOT'"), "{names:?}");
}

/// The names `src`'s undeclared variables are reported under, with `modules`
/// (name, source) to use.
fn undeclared_with(modules: &[(&str, &str)], src: &str) -> Vec<String> {
    let module_index = pragma_index();
    for (name, source) in modules {
        let path = crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(format!("/fake/{name}.pm")));
        module_index.insert_cache(
            name,
            Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(path, std::sync::Arc::new(parse_analysis(source))))),
        );
    }
    missing_declarations(&collect_diagnostics(&parse_analysis(src), &module_index, Default::default()))
        .into_iter()
        .map(|(_, m)| m.split('\'').nth(1).unwrap_or_default().to_string())
        .collect()
}

#[test]
fn a_variable_a_modules_import_installs_is_declared() {
    let common = "package Common;\nour %RE;\nsub import { *{caller() . '::RE'} = \\%RE; }\n1;\n";
    let used = |line: &str| undeclared_with(&[("Common", common)], &format!("use strict; {line}\nprint $RE{{net}}, $OTHER{{x}}, $RE;\n"));
    // `%RE` alone: the scalar `$RE` is another variable.
    assert_eq!(used("use Common;"), ["%OTHER", "$RE"]);
    // `net` is an argument, and what `import` installs comes with it.
    assert_eq!(used("use Common 'net';"), ["%OTHER", "$RE"]);
    assert_eq!(used("use Common ();"), ["%RE", "%OTHER", "$RE"]);
}

#[test]
fn a_tag_of_the_module_an_import_exports_brings_its_variables() {
    let sock = "package Sock;\nour @EXPORT_OK = qw($CRLF $LF);\nour %EXPORT_TAGS = (crlf => [qw($CRLF)]);\n1;\n";
    let io = "package IO;\nrequire Exporter;\nour @EXPORT_OK = qw(at);\nsub import { my $to = caller; Exporter::export 'Sock', $to, @_; }\n1;\n";
    assert_eq!(undeclared_with(&[("Sock", sock), ("IO", io)], "use strict; use IO qw(:crlf);\nprint $CRLF, $LF;\n"), ["$LF"]);
}

#[test]
fn a_test2_target_declares_the_variable_that_holds_it() {
    let test2 = [
        ("Test2::Tools::Target", "package Test2::Tools::Target;\nsub import {}\n1;\n"),
        ("Test2::V0", "package Test2::V0;\nsub import {}\n1;\n"),
    ];
    let used = |line: &str| undeclared_with(&test2, &format!("use strict; {line}\nprint $CLASS, $pkg;\n"));
    assert_eq!(used("use Test2::Tools::Target 'My::Class';"), ["$pkg"]);
    assert_eq!(used("use Test2::Tools::Target pkg => 'My::Class';"), ["$CLASS"]);
    assert_eq!(used("use Test2::V0 -target => 'My::Class';"), ["$pkg"]);
    assert_eq!(used("use Test2::V0;"), ["$CLASS", "$pkg"]);
}

#[test]
fn a_variable_rex_shares_is_declared() {
    let rex = [("Rex::Shared::Var", "package Rex::Shared::Var;\nour @EXPORT = qw(share);\nsub share { }\n1;\n")];
    let src = "use strict;\nBEGIN { use Rex::Shared::Var; share qw($count @hosts); }\nprint $count, @hosts, %left;\n";
    assert_eq!(undeclared_with(&rex, src), ["%left"]);
}

/// Log::Log4perl installs its exports from tags at runtime; the bundled
/// `log4perl` plugin states them: `:levels` the level scalars, `:easy`
/// those plus the stealth loggers, and a bare `use Log::Log4perl::Level`
/// the scalars plus their `*_INT` functions.
#[test]
fn log4perl_tags_declare_their_exports() {
    let module_index = pragma_index();
    for name in ["Log::Log4perl", "Log::Log4perl::Level"] {
        module_index.insert_cache(
            name,
            Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
                crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(format!("/fake/{name}.pm"))),
                std::sync::Arc::new(parse_analysis(&format!("package {name};\nsub import {{}}\n1;\n"))),
            ))),
        );
    }
    let messages = |src: &str| -> Vec<String> {
        collect_diagnostics(&parse_analysis(src), &module_index, Default::default())
            .into_iter()
            .map(|d| d.message)
            .collect()
    };
    let levels = messages("use strict; use Log::Log4perl qw(:levels);\nmy $l = $WARN + $DEBUG;\n");
    assert!(levels.is_empty(), "{levels:?}");

    let easy = messages("use strict; use Log::Log4perl qw(:easy);\nmy $l = $WARN; DEBUG('x'); LOGDIE('y'); get_logger();\n");
    assert!(easy.is_empty(), "{easy:?}");

    let level_mod = messages("use strict; use Log::Log4perl::Level;\nmy $l = $INFO + WARN_INT();\n");
    assert!(level_mod.is_empty(), "{level_mod:?}");

    let untagged = messages("use strict; use Log::Log4perl;\nmy $l = $WARN;\n");
    assert!(untagged.iter().any(|m| m.contains("'$WARN'")), "{untagged:?}");
}

/// The lint is `use strict 'vars'`: silent where strict isn't in force.
/// Strict is lexical — on from its statement to the end of the enclosing
/// scope, off in a `no strict 'vars'` block — and `use v5.12`+ or a module
/// that imports strict (Moo) turns it on; `no strict 'refs'` leaves it.
#[test]
fn missing_declaration_only_under_strict_vars() {
    let source = "$before = 1;\nuse strict;\n$on = 1;\n{ no strict 'vars'; $off = 1; }\n{ no strict 'refs'; $still = 1; }\n$after = 1;\n";
    let analysis = parse_analysis(source);
    let module_index = pragma_index();
    let names: Vec<String> = missing_declarations(&collect_diagnostics(&analysis, &module_index, Default::default()))
        .into_iter()
        .map(|(_, m)| m)
        .collect();
    assert_eq!(names.len(), 3, "{names:?}");
    for (msg, name) in names.iter().zip(["$on", "$still", "$after"]) {
        assert!(msg.contains(&format!("'{name}'")), "{names:?}");
    }

    let count = |src: &str| {
        missing_declarations(&collect_diagnostics(&parse_analysis(src), &module_index, Default::default())).len()
    };
    assert_eq!(count("$x = 1;\n"), 0, "no strict at all");
    assert_eq!(count("use v5.36;\n$x = 1;\n"), 1);
    assert_eq!(count("use 5.012;\n$x = 1;\n"), 1);
    assert_eq!(count("use 5.010_001;\n$x = 1;\n"), 0);
    assert_eq!(count("package P;\nuse Moo;\n$x = 1;\n"), 1);
    assert_eq!(count("sub f { use strict; $x = 1 }\n$y = 1;\n"), 1, "strict ends with its block");
}

/// An `s{}{}e` replacement is code: it reads the enclosing sub's lexicals
/// (`$Param{k}` is `%Param`) and its own `my` is a declaration, not a use.
#[test]
fn missing_declaration_reads_eval_replacement_as_code() {
    let source = "use strict;\nsub f {\n    my (%Param) = @_;\n    my $s = '';\n    $s =~ s{(a)}{\n        my $Start = $1;\n        $Start .= $Param{x};\n        $Start . $typo;\n    }e;\n}\n";
    let module_index = pragma_index();
    let found = missing_declarations(&collect_diagnostics(&parse_analysis(source), &module_index, Default::default()));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].1.contains("'$typo'"), "{found:?}");
}

#[test]
fn d3_d4_judge_each_guard_literal_not_the_condition() {
    // A verdict on one conjunct is not a verdict on the condition: it lands
    // on the literal, with that literal's own polarity, and the message
    // states the subject's fact apart from the guard's outcome.
    let src = r#"
package Foo;
sub new { bless {}, shift }
package Main;
sub g {
    my $x = Foo->new;
    if (!(defined($x) && $_[0])) { return 1; }
    if (!defined $x) { return 2; }
    return;
}
1;
"#;
    let diags = guard_diags(src);
    assert_eq!(
        diags,
        vec![
            ("redundant-guard".into(), "'$x' is always defined here; this guard is redundant".into()),
            ("contradictory-guard".into(), "'$x' is always defined here; this guard can never pass".into()),
        ],
    );
}

#[test]
fn d6_hash_deref_on_type_check_guard_fires() {
    // The deref-shape lint reads the guard's rep, so a Type::Tiny check
    // reaches the lattice, not just the hover type.
    let src = r#"
package Main;
use Types::Standard qw(is_ArrayRef);
sub g {
    my ($self, $x) = @_;
    if (is_ArrayRef($x)) {
        return $x->{key};
    }
    return;
}
1;
"#;
    let diags = deref_shape_diags(src);
    assert_eq!(diags.len(), 1, "hash deref on an is_ArrayRef-narrowed receiver fires: {:?}", diags);
}

/// A name that fails to resolve inside text the parser could not read says
/// the text is broken, not that the name is wrong: nothing there is
/// reported, and the same call in readable text still is.
#[test]
fn nothing_is_reported_inside_unreadable_text() {
    let broken = "\t*{ $comparison . 'i' } = sub {\n\t\thandler\n\t\t\txs_install => sub {\n\tif ( $mutationf eq 'fc' ) {\n\t\t$mutationf = $fol'd;\n\t}\n\t*$mutation = sub {\n\t};\n}\n";
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let analysis = parse_analysis(broken);
    assert!(analysis.refs().iter().any(|r| r.target_name == "handler"));
    assert!(collect_diagnostics(&analysis, &module_index, Default::default()).is_empty());

    let readable = parse_analysis("handler(xs_install => 1);\n");
    let diags = collect_diagnostics(&readable, &module_index, Default::default());
    assert!(diags.iter().any(|d| d.message.contains("handler")));
}

// `unchecked-index` / `unchecked-key` (opt-in): an unguarded deref of a
// value read where the list or hash may not hold one (`Hopefully<T>`).
fn unchecked_diags(source: &str, on: DiagnosticOptions) -> Vec<Diagnostic> {
    let analysis = parse_analysis(source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    collect_diagnostics(&analysis, &idx, on)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c.starts_with("unchecked-")))
        .collect()
}

const UNCHECKED_SRC: &str = r#"
package Foo;
sub new { bless {}, shift }
sub name { "foo" }
package P;
sub foos {
    my ($self) = @_;
    return [Foo->new] if $self->{a};
    return [Foo->new, Foo->new] if $self->{b};
    return [Foo->new, Foo->new, Foo->new] if $self->{c};
    return [Foo->new, Foo->new, Foo->new, Foo->new] if $self->{d};
    return [Foo->new, Foo->new, Foo->new, Foo->new, Foo->new];
}
sub by_name {
    my ($self) = @_;
    return { a => Foo->new } if $self->{a};
    return { a => Foo->new, b => Foo->new };
}
sub use_it {
    my ($self) = @_;
    my $first = $self->foos->[0];
    my $third = $self->foos->[2];
    my $b = $self->by_name->{b};
    $first->name;
    $third->name;
    $b->name;
    return unless defined $third;
    return $third->name;
}
1;
"#;

#[test]
fn unchecked_reads_fire_only_when_enabled_and_unguarded() {
    assert!(unchecked_diags(UNCHECKED_SRC, DiagnosticOptions::default()).is_empty());
    let index = unchecked_diags(UNCHECKED_SRC, DiagnosticOptions { unchecked_index: true, ..Default::default() });
    let codes: Vec<_> = index.iter().map(|d| (d.code.clone(), d.range.start.line)).collect();
    assert_eq!(index.len(), 1, "only the rest index, before its guard: {codes:?}");
    assert_eq!(index[0].range.start.line, 24);
    let key = unchecked_diags(UNCHECKED_SRC, DiagnosticOptions { unchecked_key: true, ..Default::default() });
    assert_eq!(key.len(), 1, "{:?}", key.iter().map(|d| &d.message).collect::<Vec<_>>());
    assert_eq!(key[0].range.start.line, 25);
}

#[test]
fn an_unchecked_read_is_found_through_a_copy() {
    // `my $y = $x` hands on the value read at the index, so the deref of
    // the copy is the same unguarded read.
    let src = r#"
package Foo;
sub new { bless {}, shift }
sub name { "foo" }
package P;
sub use_it {
    my @u = map { Foo->new } @_;
    my $x = $u[3];
    my $y = $x;
    my $z = $y;
    $z->name;
}
1;
"#;
    let index = unchecked_diags(src, DiagnosticOptions { unchecked_index: true, ..Default::default() });
    assert_eq!(index.iter().map(|d| d.range.start.line).collect::<Vec<_>>(), vec![10]);
}

/// A list or hash read out of a stored place is open to writes no file in
/// hand makes: its length is a lower bound, its keys a subset.
const STORED_READS_SRC: &str = r#"package Basket;
use Mojo::Base -base;
has items => sub { [] };
sub new_conf { my $class = shift; return bless { conf => { a => 1 } }, $class }
sub first_name {
    my ($self) = @_;
    $self->items->[0]->name;
    my $items = $self->items;
    $items->[0]->name;
    my $h = $self->{conf};
    my $missing = $h->{nokey};
    my @l = (1);
    my $past = $l[3];
    return $past->w;
}
1;
"#;

#[test]
fn a_read_past_a_stored_list_or_hash_is_not_a_proven_miss() {
    let analysis = parse_analysis(STORED_READS_SRC);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let found: Vec<(String, u32)> = diags
        .iter()
        .filter_map(|d| match &d.code {
            Some(NumberOrString::String(c)) if c == "undef-deref" || c == "unknown-hash-key" => Some((c.clone(), d.range.start.line)),
            _ => None,
        })
        .collect();
    // Only the list written where it is read is known to end.
    assert_eq!(found, [("undef-deref".to_string(), 13)]);
}

/// A slice write through a variable declared bare (`my $h; @$h{qw(a b)} =
/// …`) vivifies a hash that may hold any key, so a later key write does not
/// make the keys the slice wrote misses.
#[test]
fn a_slice_write_through_an_undef_variable_vivifies_an_open_hash() {
    let src = "package P;\nsub f {\n    my ($b, $h);\n    @$h{qw(a b)} = (1, 2);\n    $h->{c} = 3;\n    return $h->{a};\n}\n1;\n";
    let analysis = parse_analysis(src);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let found: Vec<&Diagnostic> = diags.iter().filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unknown-hash-key")).collect();
    assert!(found.is_empty(), "{found:?}");
}

/// `my $x->{k} = …` writes through what it declares: no bare undef, and the
/// key it writes is no miss. `state $s;` holds what the last call left.
#[test]
fn a_declaration_written_through_or_kept_across_calls_is_not_undef() {
    let src = "package P;\nsub a { my $x->{k} = 1; $x->{j} = 2; return $x->{k}; }\nsub b { state $s; if ($s) { $s->go } $s = P->new; }\n1;\n";
    let analysis = parse_analysis(src);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let found: Vec<&Diagnostic> = diags.iter().filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unknown-hash-key" || c == "undef-deref")).collect();
    assert!(found.is_empty(), "{found:?}");
}

/// A list assignment's target off a list that may lack its position is
/// open beside the arms that have it, never just the typed arm.
#[test]
fn an_untyped_arm_keeps_a_join_open() {
    let src = "package P;\nsub m1 { my ($p) = @_; my $fh = ext(); if ($p) { return ($fh, $p); } return (); }\nsub u { my ($fh, $t) = m1('x'); $fh->close; }\n1;\n";
    let analysis = parse_analysis(src);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let found: Vec<&Diagnostic> = diags.iter().filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unknown-hash-key" || c == "undef-deref")).collect();
    assert!(found.is_empty(), "{found:?}");
}

/// An untyped entry whose syntax can give a list — of a list written out or
/// of a call's arguments — leaves the positions after it unknown, so no
/// index past it reads a proven `undef`, nor does an `undef` placed by the
/// guess that a call before it gives one value; one whose syntax gives one
/// value keeps the list's length.
#[test]
fn d1_no_undef_deref_past_an_untyped_list_entry() {
    let src = r#"
package User; sub new { bless {}, shift } sub name { 'n' }
package main;
sub t4 { my ($n) = @_; my ($a, $b, $c) = (@$n, User->new); $c->name }
sub t5 { my ($o) = @_; my @d = ($o->list, User->new); my $x = $d[2]; $x->name }
sub t6 { my ($f) = @_; my @d = ($f->(), User->new); my $x = $d[2]; $x->name }
sub t7 { my @d = (ext_fn(), User->new); my $x = $d[2]; $x->name }
sub t8 { my ($h) = @_; my @d = (@$h{qw(a b)}, User->new); my $x = $d[2]; $x->name }
sub t9 { my ($h) = @_; my @d = ($h->@*, User->new); my $x = $d[2]; $x->name }
sub t10 { my ($s) = @_; my @d = (split(/,/, $s), User->new); my $x = $d[2]; $x->name }
sub t11 { my @d = (localtime(), User->new); my $x = $d[2]; $x->name }
our @G; sub t12 { my @f = (@G, User->new); my $x = $f[2]; $x->name }
sub t13 { my ($n) = @_; my $r = [ @$n ]; $r->[3]->name }
sub t14 { my ($s) = @_; my @d = ($s, User->new); my $y = $d[2]; $y->name }
sub third { my ($a, $b, $c) = @_; return $c }
sub t15 { my ($o) = @_; my $r = third($o->list, User->new); $r->name }
sub t16 { my $r = third(ext_fn(), User->new); $r->name }
sub t17 { my ($s) = @_; my $r = third($s, User->new); $r->name }
sub t18 { my @d = (ext_fn(), undef); my $x = $d[1]; $x->name }
sub t19 { my ($a, $b) = (ext_fn(), undef); $b->name }
sub t20 { my $r = third(ext_fn(), 1, undef); $r->name }
"#;
    let lines: Vec<u32> = undef_deref_diags(src).iter().map(|d| d.range.start.line).collect();
    assert_eq!(lines, [13, 17], "only the reads past `($s, User->new)` are undef");
}

/// A call that may write a scalar it is handed writes it as an assignment
/// does: the write stays in its arm, so the arm's narrowing does not leak
/// past an early return or into a sibling arm.
#[test]
fn a_call_write_in_an_arm_stays_in_its_arm() {
    let src = "package E;\nsub f { my ($a) = @_; return 1 }\nsub r1 { my ($self, $arg) = @_; if (!defined($arg)) { f($arg); return; } $arg->Identity; }\nsub r2 { my ($self, $t, $arg) = @_; if (!defined($arg)) { f($arg); } elsif ($t) { $arg->Identity; } }\n1;\n";
    let analysis = parse_analysis(src);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let found: Vec<&Diagnostic> = diags.iter().filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "undef-deref")).collect();
    assert!(found.is_empty(), "{found:?}");
}

/// A callable written inside an arm runs where it is called: a `die` in
/// its body neither ends the arm nor unwinds the `try` around it.
#[test]
fn a_death_in_a_callable_written_in_a_try_is_its_own() {
    let src = "package E;\nsub r1 { my ($ses) = @_; my $bib; try { local $SIG{ALRM} = sub { die \"T\\n\" }; $bib = $ses->r; } catch { 1 }; return unless $bib; $bib->m; }\n\
               sub r2 { my ($ses) = @_; my $bib; eval { my $f = sub { die 'x' }; $bib = $ses->r; }; return unless $bib; $bib->m; }\n\
               sub r3 { my ($ses, $x) = @_; my $bib; if ($x) { my $f = sub { if ($ses) { return 1 } else { return 2 } }; $bib = $ses->r; } return unless $bib; $bib->m; }\n1;\n";
    let analysis = parse_analysis(src);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let found: Vec<&Diagnostic> = diags.iter().filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "undef-deref")).collect();
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn d6_a_string_or_number_use_says_nothing_about_refs() {
    // A reference stringifies and numifies without dying (an object may
    // overload both), so neither use makes the value a non-reference.
    let src = r#"
package Main;
sub s {
    my ($c, $x) = @_;
    return if $c eq $x;
    return $x->{k};
}
sub n {
    my ($x) = @_;
    my $addr = $x + 0;
    return $x->[0];
}
1;
"#;
    assert!(deref_shape_diags(src).is_empty(), "{:?}", deref_shape_diags(src));
}

#[test]
fn d6_a_topic_holds_nothing_of_another_binding() {
    // Each `map`/`grep`/`for` binds `$_` afresh and restores it at its
    // end: a use of one binding says nothing of the next, nested or not.
    let src = r#"
package Main;
sub f {
    my ($rows, $frames) = @_;
    my @pre = map $_->[1], @$rows;
    my @keys = map { join(',', $_->@{qw(a b)}) } @$frames;
    my @ids = map { my $r = $_; grep { $_->{id} } @{ $r->[0] } } @$rows;
    for (@$frames) { $_->{seen} = 1 }
    my @found = map { my $id = $_; grep { $_->{id} eq $id } @{ $rows->[0]{items} } } qw(a b);
    return (@pre, @keys, @ids, @found);
}
1;
"#;
    assert!(deref_shape_diags(src).is_empty(), "{:?}", deref_shape_diags(src));
}

#[test]
fn d6_a_topic_loop_binds_each_pass_afresh() {
    // `for (@xs)` binds `$_` on every pass: what a use before the loop said
    // of `$_` holds nothing inside it.
    let src = r#"
package Main;
sub f {
    my ($rows, $frames) = @_;
    my $x = $_->[1];
    for (@$frames) { $_->{seen} = 1 }
    return $x;
}
1;
"#;
    assert!(deref_shape_diags(src).is_empty(), "{:?}", deref_shape_diags(src));
}

#[test]
fn d6_a_use_its_own_statement_rebinds_holds_nothing_past_it() {
    // The use reads `$item` as an array, and the statement then rebinds it
    // to a hash: past the statement `$item` is what the rebind wrote. Under
    // a modifier (`m`, `k`) the path that skips the write reads the value
    // entering the statement, so the guard's narrowing stays on its arm,
    // and the literal's key `label` is the new hash's, no deref of the
    // array.
    let src = r#"
package Main;
sub g {
    my ($item) = @_;
    $item = { label => $item->[0] };
    return $item->{label};
}
sub m {
    my ($item) = @_;
    $item = { label => $item->[0] } if ref($item) eq 'ARRAY';
    return $item->{label};
}
sub h {
    my ($n) = @_;
    $n = $n->[0];
    return $n->{k};
}
sub k {
    my ($n) = @_;
    $n = $n->[0] if ref($n) eq 'ARRAY';
    return $n->{k};
}
1;
"#;
    assert!(deref_shape_diags(src).is_empty(), "{:?}", deref_shape_diags(src));
}

/// `new Form::Thing(1)` inside a class with its own `new`, under a bare
/// `use`: Perl reads a method call where `Form::Thing` is a package, which
/// only the index knows, and the call `new(Form::Thing(1))` where a `use`
/// exported a sub named like the class. `Page::new` blesses into its own
/// package, so the call reading shows as a `Page`: `bless {}, shift` would
/// bless into what `Gizmo(3)` returns.
#[test]
fn an_indirect_site_only_the_index_reads_takes_the_reading_it_decides() {
    let src = r#"
package Page;
use Lib;
sub new {
    my $form = new Form::Thing(1);
    $form->set_input(2);
    my $gadget = new Gizmo(3);
    $gadget->set_input(4);
    return bless {}, __PACKAGE__;
}
1;
"#;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_cache("Form::Thing", Some(cached_class("Form::Thing", &["new", "set_input"])));
    idx.insert_cache(
        "Lib",
        Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/fake/Lib.pm")),
            std::sync::Arc::new(parse_analysis(
                "package Lib;\nuse Exporter 'import';\nour @EXPORT = qw(Gizmo);\nsub Gizmo { 1 }\n1;\n",
            )),
        ))),
    );
    let opts = DiagnosticOptions { unresolved_method_cross_file: true, ..Default::default() };
    let lines: Vec<u32> = collect_diagnostics(&parse_analysis(src), &idx, opts)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-method"))
        .map(|d| d.range.start.line)
        .collect();
    assert_eq!(lines, [7], "only `$gadget`, which `new(Gizmo(3))` makes a Page: {lines:?}");
}

// ---- override-breaks-parent: what a parent's own code does with
// `$self->m`, held against each class below that answers it.

/// `line: message` of each finding, over a file that opens with `use strict`
/// and a `Base` whose constructor every class shares.
fn override_diags(classes: &str) -> Vec<String> {
    let src = format!("use strict;\npackage Base; sub new {{ my $c = shift; return bless {{}}, $c }}\n{classes}");
    let analysis = parse_analysis(&src);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let on = DiagnosticOptions { override_breaks_parent: true, ..Default::default() };
    let mut found: Vec<String> = collect_diagnostics(&analysis, &idx, on)
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "override-breaks-parent"))
        .map(|d| {
            let line = src.lines().nth(d.range.start.line as usize).unwrap();
            let at: String = line.chars().skip(d.range.start.character as usize).take((d.range.end.character - d.range.start.character) as usize).collect();
            format!("{at}: {}", d.message)
        })
        .collect();
    found.sort();
    found
}

#[test]
fn a_child_whose_return_the_parents_code_cannot_use_is_flagged_at_the_return() {
    let family = |show: &str| {
        format!(
            "sub render {{ die 'override me' }}\n{show}\n\
             package Page; our @ISA = ('Base'); sub render {{ return {{ html => 'p' }} }}\n\
             package Unread; our @ISA = ('Base'); sub render {{ return Settings->load }}\n\
             package Raw; our @ISA = ('Base'); sub render {{ my ($s, $n) = @_; return {{ html => 1 }} if $n; return 42 }}\n\
             package Rawer; our @ISA = ('Raw');\n"
        )
    };
    assert_eq!(
        override_diags(&family("sub show { my $self = shift; my $out = $self->render; return $out->{html} }")),
        ["42: Base::show uses what render returns as a hash (`$out`), but this is Numeric"],
    );
    assert_eq!(
        override_diags(&family("sub show { my $self = shift; return $self->render->{html} }")),
        ["42: Base::show uses what render returns as a hash (`$self->render`), but this is Numeric"],
    );
    assert_eq!(
        override_diags(&family("sub show { my $self = shift; my $out = $self->render; return keys %$out }")),
        ["42: Base::show uses what render returns as a hash (`$out`), but this is Numeric"],
    );
}

#[test]
fn a_parents_guard_is_read_before_its_child_is_blamed() {
    let kids = "package Many; our @ISA = ('Base'); sub find { return [7] }\npackage None; our @ISA = ('Base'); sub find { return undef }\n";
    let with = |ids: &str| override_diags(&format!("sub find {{ return {{ id => 1 }} }}\nsub ids {{ my $self = shift; {ids} }}\n{kids}"));
    let none: [&str; 0] = [];
    assert_eq!(with("my $f = $self->find; return ref $f eq 'ARRAY' ? $f->[0] : $f->{id}"), none);
    assert_eq!(with("my $f = $self->find; return 0 unless ref $f eq 'HASH'; return $f->{id}"), none);
    assert_eq!(with("my $f = $self->find; $f = {} if ref $f ne 'HASH'; return $f->{id}"), none);
    assert_eq!(
        with("my $f = $self->find or return 0; return $f->{id}"),
        ["[7]: Base::ids uses what find returns as a hash (`$f`), but this is Sequence<Numeric>"],
    );
}

#[test]
fn a_child_that_may_return_undef_where_the_parent_calls_a_method_is_flagged() {
    let src = "sub login { 'joe' }\nsub find { return Base->new }\nsub greet { my $self = shift; return $self->find->login }\n\
               package Cached; our @ISA = ('Base'); sub find { my ($s, $id) = @_; return undef unless $id; return Base->new }\n";
    assert_eq!(override_diags(src), ["undef: Base::greet calls a method on what find returns (`$self->find`), but this may be undef"]);
}

#[test]
fn a_child_that_returns_a_plain_reference_where_the_parent_calls_a_method_is_flagged() {
    let src = "sub text { 'hi' }\nsub part { return Base->new }\nsub show { my $self = shift; return $self->part(@_)->text }\n\
               package List; our @ISA = ('Base'); sub part { my ($s, $l) = @_; return [$l] }\n\
               package Either; our @ISA = ('Base'); sub part { my ($s, $n) = @_; return { n => $n } if $n; return Base->new }\n\
               package Fine; our @ISA = ('Base'); sub part { my ($s, @l) = @_; return bless [@l], 'Base' }\n\
               package Unread; our @ISA = ('Base'); sub part { my ($s, $l) = @_; $l->[0]; return $l }\n";
    assert_eq!(
        override_diags(src),
        [
            "[$l]: Base::show calls a method on what part returns (`$self->part`), but this is ArrayRef",
            "{ n => $n }: Base::show calls a method on what part returns (`$self->part`), but this is HashRef",
        ]
    );
}

#[test]
fn only_the_parents_own_calls_on_its_object_bind_a_child() {
    let kid = "package Raw; our @ISA = ('Base'); sub render { return 42 }\n";
    let none: [&str; 0] = [];
    let other = "sub render { return {} }\nsub show { my ($self, $o) = @_; $o = Base->new; my $out = $o->render; return $out->{html} }\n";
    assert_eq!(override_diags(&format!("{other}{kid}")), none, "a call on another object");
    let show = "sub render { return {} }\nsub show { my $self = shift; my $out = $self->render; return $out->{html} }\n";
    assert_eq!(
        override_diags(&format!("{show}package Own; our @ISA = ('Base'); sub render {{ return 42 }} sub show {{ return 1 }}\n")),
        none,
        "a class that replaced the code that uses it",
    );
}

/// A role's code binds the class that takes it as a parent's does, and a
/// class that only inherits both sides is told which class provides one.
#[test]
fn roles_and_diamonds_bind_through_the_class_that_puts_them_together() {
    let role = "package Renders; use Role::Tiny; requires 'render';\nsub show { my $self = shift; my $out = $self->render; return $out->{html} }\n\
                package Raw; use Role::Tiny::With; with 'Renders'; sub render { return 42 }\n";
    assert_eq!(override_diags(role), ["42: Renders::show uses what render returns as a hash (`$out`), but this is Numeric"]);
    let diamond = "sub kind { return { a => 1 } }\n\
                   package Left; our @ISA = ('Base'); sub go { my $self = shift; my $k = $self->kind; return $k->{a} }\n\
                   package Right; our @ISA = ('Base'); sub kind { return 'right' }\n\
                   package Dfs; our @ISA = ('Left', 'Right');\n\
                   package Both; our @ISA = ('Right', 'Left');\npackage Below; our @ISA = ('Both');\n";
    assert_eq!(
        override_diags(diamond),
        ["Both: Left::go uses what kind returns as a hash (`$k`), but in Both it comes from Right, where it is 'right'"],
    );
}

/// Each sub that never runs is named at its own definition, with the line
/// that takes its name over next.
#[test]
fn a_sub_defined_again_warns_at_the_one_that_never_runs() {
    let analysis = parse_analysis("sub x { 1 }\nsub x { 2 }\nsub y { 1 }\nsub x { 3 }\n");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let found = |options| -> Vec<(u32, String)> {
        collect_diagnostics(&analysis, &idx, options)
            .into_iter()
            .filter(|d| d.severity == Some(DiagnosticSeverity::WARNING))
            .map(|d| (d.range.start.line, d.message))
            .collect()
    };
    assert_eq!(
        found(DiagnosticOptions::default()),
        [(0, "this 'x' never runs: line 2 defines it again".to_string()), (1, "this 'x' never runs: line 4 defines it again".to_string())]
    );
    assert!(found(DiagnosticOptions { disable_sub_defined_again: true, ..Default::default() }).is_empty());
}

/// A builder a class names and does not write may be a child's, or that of a
/// class a role goes into.
#[test]
fn a_builder_nobody_wrote_yet_is_no_missing_method() {
    let src = "package Shape;\nuse Moo;\nhas area => (is => 'ro', builder => '_measure');\nsub ask { my ($self) = @_; return $self->gone }\n1;\n";
    let index = ModuleIndex::new_for_test();
    index.insert_cache("Moo::Object", Some(super::chain_tests::cached_under("Moo::Object", "package Moo::Object;\nsub new { my $class = shift; return bless {}, $class }\n1;\n")));
    let found: Vec<u32> = collect_diagnostics(&parse_analysis(src), &index, DiagnosticOptions::default())
        .into_iter()
        .filter(|d| d.code == Some(NumberOrString::String("unresolved-method".into())))
        .map(|d| d.range.start.line)
        .collect();
    assert_eq!(found, [3], "a method the code calls is still missing");
}

/// A sub with no name is its file's own. `lib.pl` and `mock.pl` run together
/// and each has one in `main`: what `lib.pl`'s gives, nothing, is not what
/// `mock.pl`'s does, and its items have the keys its list was given.
#[test]
fn an_unnamed_sub_is_not_another_scripts() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let read = |name: &str, src: &str| {
        let path = crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(format!("/p/{name}")));
        let mut analysis = parse_analysis(src);
        analysis.set_origin(Some(path.as_path()));
        idx.register_workspace_resident(path.to_path_buf(), std::sync::Arc::new(analysis));
        idx.cached_by_path(&path).unwrap()
    };
    read("lib.pl", "my $f = sub { return undef };\n1;\n");
    read("mock.pl", "require './lib.pl';\nmy @jobs = ({ command => 1 });\n*cron::jobs = sub { map { { %$_ } } @jobs };\n1;\n");
    let user = read("use.pl", "foreach my $j (cron::jobs()) {\n    print $j->{user} eq 1 && $j->{command};\n}\n");
    let diags = collect_diagnostics(&user.analysis, &idx, DiagnosticOptions::default());
    let on_command: Vec<&Diagnostic> = diags.iter().filter(|d| d.message.contains("'command'")).collect();
    assert!(on_command.is_empty(), "{on_command:?}");
}
