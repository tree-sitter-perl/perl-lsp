//! Import/export surfaces: Types::Standard vocabulary, unresolved-method ancestry,
//! %EXPORT_TAGS, import bindings, transitive re-exports, workspace-symbol gating.

use crate::model::file_analysis::Acquire;
use super::*;

// ---- Types::Standard / Types::Common import-scoped vocabulary ----

/// `use Types::Standard qw/Str Int/; Str();` — Str is explicitly imported, so
/// calling it as a function (with parens, producing a FunctionCall ref) must not
/// raise an unresolved-function diagnostic. The plugin's on_use hook provides the
/// import-scoped vocabulary; the builder's process_use already creates an Import
/// entry for the qw-list, but this also exercises the plugin path.
#[test]
fn types_standard_explicit_import_suppresses_diagnostic() {
    let source = "use Types::Standard qw/Str Int/;\nStr();\nInt();\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let names: Vec<&str> = diags.iter()
        .filter_map(|d| {
            if matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-function") {
                Some(d.message.as_str())
            } else {
                None
            }
        })
        .collect();
    assert!(
        names.is_empty(),
        "Str()/Int() explicitly imported from Types::Standard must not produce unresolved-function; got: {:?}",
        names,
    );
}

/// `-all` import flag: the plugin expands to the full vocabulary, so any type
/// constant used as a function call is known even when the module isn't in the
/// module_index. Without the plugin's on_use hook, `-all` would appear literally
/// in imported_symbols and InstanceOf wouldn't match, producing a spurious diagnostic.
#[test]
fn types_standard_all_flag_suppresses_diagnostic() {
    let source = "use Types::Standard '-all';\nInstanceOf(['Foo']);\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let unresolved: Vec<&str> = diags.iter()
        .filter_map(|d| {
            if matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-function") {
                Some(d.message.as_str())
            } else {
                None
            }
        })
        .collect();
    assert!(
        unresolved.is_empty(),
        "InstanceOf() with '-all' must not produce unresolved-function; got: {:?}",
        unresolved,
    );
}

/// A `-tag` and a `:tag` bring the same part of a type library, and `+X` the
/// constraint with its companions; what they leave out is still reported.
#[test]
fn a_type_library_tag_brings_its_part() {
    for (list, missing) in [
        ("-types", vec!["is_Int"]),
        ("qw(-types)", vec!["is_Int"]),
        ("qw(:types)", vec!["is_Int"]),
        ("qw(-types is_Int)", vec![]),
        ("qw(+Int)", vec!["ArrayRef"]),
        ("qw(-is)", vec!["ArrayRef", "Int"]),
        ("qw(-lexical Int)", vec!["ArrayRef", "is_Int"]),
    ] {
        let source = format!("use Types::Standard {list};\nmy $x = ArrayRef [Int()];\nis_Int(1);\n");
        let analysis = parse_analysis(&source);
        let module_index = crate::index::module_index::ModuleIndex::new_for_test();
        // Installed, so a name it doesn't bring is known to be missing.
        module_index.insert_cache("Types::Standard", Some(super::chain_tests::cached_under("Types::Standard", "package Types::Standard;\n1;\n")));
        let reported: Vec<String> = collect_diagnostics(&analysis, &module_index, Default::default())
            .into_iter()
            .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-function"))
            .map(|d| d.message.split('\'').nth(1).unwrap_or_default().to_string())
            .collect();
        assert_eq!(reported, missing, "{list}");
    }
}

/// Types::Common::String and Types::Common::Numeric vocabularies are similarly
/// suppressed when explicitly imported.
#[test]
fn types_common_string_numeric_explicit_import_suppresses_diagnostic() {
    let source = concat!(
        "use Types::Common::String qw/NonEmptyStr/;\n",
        "use Types::Common::Numeric qw/PositiveInt/;\n",
        "NonEmptyStr();\nPositiveInt();\n",
    );
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let unresolved: Vec<&str> = diags.iter()
        .filter_map(|d| {
            if matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-function") {
                Some(d.message.as_str())
            } else {
                None
            }
        })
        .collect();
    assert!(
        unresolved.is_empty(),
        "Types::Common String/Numeric names must not produce unresolved-function; got: {:?}",
        unresolved,
    );
}

/// Regression: the existing InstanceOf['Foo'] constraint typing must still work
/// after adding the on_use hook. The import suppression is additive; it must not
/// disturb the type_constraint_names / type_constraint_inner machinery.
#[test]
fn types_standard_instanceof_constraint_typing_still_works() {
    use crate::model::file_analysis::InferredType;
    let source = concat!(
        "package T;\nuse Moo;\n",
        "use Types::Standard qw/Str Int InstanceOf/;\n",
        "has x => (is => 'ro', isa => InstanceOf['Foo']);\n",
        "my $t = Str;\n1;\n",
    );
    let analysis = parse_analysis(source);
    // Accessor `x` must return Foo (constraint-projection)
    assert_eq!(
        analysis.sub_return_type_at_arity("x", Some(0)),
        Some(InferredType::ClassName("Foo".into())),
        "InstanceOf['Foo'] isa must give the accessor a Foo return type",
    );
    // No unresolved-function diagnostics for Str, Int, InstanceOf
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let unresolved: Vec<&str> = diags.iter()
        .filter_map(|d| {
            if matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-function") {
                Some(d.message.as_str())
            } else {
                None
            }
        })
        .collect();
    assert!(
        unresolved.is_empty(),
        "No unresolved-function expected for Types::Standard imports; got: {:?}",
        unresolved,
    );
}

// ── P1.2: bare-use export_ok suppression ────────────────────────────────────

/// A bare `use Foo;` must suppress unresolved-function for names in export_ok.
/// Runtime exporters (Moose::Exporter->setup_import_methods) write to export_ok,
/// not export, so the suppression must cover both lists.
#[test]
fn bare_use_suppresses_export_ok_names() {
    // Consumer: bare use, no qw list — should auto-suppress subtype/as/where/coerce.
    let source = "use FakeTypeConstraints;\nsubtype('Foo', as => 'Str', where => sub { 1 });\nas('Str');\ncoerce('Foo', from => 'Int', via => sub { \"$_[0]\" });\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    // Seed with a module whose names are ONLY in export_ok (runtime-exporter style).
    let cached = fake_cached("/fake/FakeTypeConstraints.pm", &[], &["subtype", "as", "where", "coerce"]);
    module_index.insert_cache("FakeTypeConstraints", Some(cached));
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let unresolved: Vec<&str> = diags.iter()
        .filter_map(|d| {
            if matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-function") {
                Some(d.message.as_str())
            } else {
                None
            }
        })
        .collect();
    assert!(
        unresolved.is_empty(),
        "bare use of a runtime-exporter module must not produce unresolved-function for export_ok names; got: {:?}",
        unresolved,
    );
}

/// Genuinely-undefined functions must still produce a diagnostic even when a
/// module seeded with export_ok is in scope via a bare use.
#[test]
fn genuinely_undefined_still_flags_with_export_ok_module_in_scope() {
    let source = "use FakeTypeConstraints;\ntruly_undefined_fn();\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let cached = fake_cached("/fake/FakeTypeConstraints.pm", &[], &["subtype", "as"]);
    module_index.insert_cache("FakeTypeConstraints", Some(cached));
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let unresolved: Vec<&str> = diags.iter()
        .filter_map(|d| {
            if matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-function") {
                Some(d.message.as_str())
            } else {
                None
            }
        })
        .collect();
    assert!(
        unresolved.iter().any(|m| m.contains("truly_undefined_fn")),
        "truly_undefined_fn must still produce an unresolved-function diagnostic; got: {:?}",
        unresolved,
    );
}

// ── P3: lowercase `does` universal method ───────────────────────────────────

/// `$obj->does(...)` must not be flagged as an unresolved method.
/// Moose adds lowercase `does` to every class alongside UNIVERSAL's uppercase DOES.
#[test]
fn does_method_not_flagged_unresolved() {
    let source = "package M;\nuse Moose;\nsub check {\n    my ($self, $role) = @_;\n    return $self->does($role);\n}\n1;\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let unresolved_method: Vec<&str> = diags.iter()
        .filter_map(|d| {
            if matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-method") {
                Some(d.message.as_str())
            } else {
                None
            }
        })
        .collect();
    assert!(
        !unresolved_method.iter().any(|m| m.contains("does")),
        "`does` must be in the universal-methods skip list and not flagged; got: {:?}",
        unresolved_method,
    );
}

// ── Incomplete ISA chain → honest-silent unresolved-method ───────────────────
// A class whose `@ISA` names a parent we can't resolve (not in the workspace,
// not in @INC) has an INCOMPLETE chain: the called method might be inherited
// from the unresolvable parent. Every invocant-typing path must consult the
// SAME `class_has_unresolved_ancestor` predicate so they can't drift (rule #10).

fn unresolved_method_messages(diags: &[Diagnostic]) -> Vec<String> {
    diags.iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-method"))
        .map(|d| d.message.clone())
        .collect()
}

/// THE FIX: `$self = shift; $self->inherited()` where the class `use base`s an
/// unresolvable parent must NOT emit unresolved-method. The `$self`/FirstParam
/// path was the one that leaked before the shared guard.
#[test]
fn self_invocant_unresolvable_parent_no_unresolved_method_use_base() {
    let source = "package Child;\nuse base qw(MyDep);\nsub new { bless {}, shift }\nsub local_thing {\n    my $self = shift;\n    return $self->dep_method();\n}\n1;\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let um = unresolved_method_messages(&diags);
    assert!(
        um.is_empty(),
        "$self->dep_method with unresolvable `use base` parent must stay silent; got: {:?}",
        um,
    );
}

/// Same gate via `use parent`.
#[test]
fn self_invocant_unresolvable_parent_no_unresolved_method_use_parent() {
    let source = "package Child;\nuse parent -norequire, 'MyDep';\nsub new { bless {}, shift }\nsub local_thing {\n    my $self = shift;\n    return $self->dep_method();\n}\n1;\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let um = unresolved_method_messages(&diags);
    assert!(um.is_empty(), "unresolvable `use parent` parent must stay silent; got: {:?}", um);
}

/// Same gate via `our @ISA =`.
#[test]
fn self_invocant_unresolvable_parent_no_unresolved_method_at_isa() {
    let source = "package Child;\nour @ISA = ('MyDep');\nsub new { bless {}, shift }\nsub local_thing {\n    my $self = shift;\n    return $self->dep_method();\n}\n1;\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let um = unresolved_method_messages(&diags);
    assert!(um.is_empty(), "unresolvable `our @ISA` parent must stay silent; got: {:?}", um);
}

/// Regression: the direct-invocant paths (`Pkg->new->m`, `Pkg->m`) on a class
/// with an unresolvable parent must also stay silent — same predicate.
#[test]
fn direct_invocant_unresolvable_parent_no_unresolved_method() {
    let source = "package Child;\nuse base qw(MyDep);\nsub new { bless {}, shift }\nsub callers {\n    Child->dep_method();\n    my $c = Child->new;\n    $c->dep_method();\n}\n1;\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let um = unresolved_method_messages(&diags);
    assert!(
        um.is_empty(),
        "direct-invocant calls on a class with an unresolvable parent must stay silent; got: {:?}",
        um,
    );
}

/// No over-suppression: a class with NO parents calling a genuinely missing
/// method STILL flags. The chain is complete, so the FP is a real TP.
#[test]
fn no_parents_missing_method_still_flags() {
    let source = "package Foo;\nsub new { bless {}, shift }\nsub real { 1 }\npackage main;\nmy $f = Foo->new;\n$f->totally_bogus_xyz();\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let um = unresolved_method_messages(&diags);
    assert!(
        um.iter().any(|m| m.contains("totally_bogus_xyz")),
        "a parentless class calling a missing method must still flag; got: {:?}",
        um,
    );
}

/// No over-suppression on a fully-resolved 2-hop chain: an inherited method
/// resolves (silent) AND a genuinely missing one still flags. All packages are
/// local here, so the whole chain is known.
#[test]
fn fully_resolved_two_hop_chain_resolves_inherited_and_flags_missing() {
    let source = "package GrandPa;\nsub new { bless {}, shift }\nsub gp_method { 1 }\npackage Pa;\nuse parent -norequire, 'GrandPa';\npackage Kid;\nuse parent -norequire, 'Pa';\nsub use_things {\n    my $self = shift;\n    $self->gp_method();\n    $self->missing_method();\n}\n1;\n";
    let analysis = parse_analysis(source);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let um = unresolved_method_messages(&diags);
    assert!(
        !um.iter().any(|m| m.contains("gp_method")),
        "gp_method is inherited 2 hops on a fully-resolved chain — must NOT flag; got: {:?}",
        um,
    );
    assert!(
        um.iter().any(|m| m.contains("missing_method")),
        "missing_method on a fully-resolved chain must still flag; got: {:?}",
        um,
    );
}


#[test]
fn classic_perl_filehandle_fps_suppressed() {
    // `print FH LIST` / `say FH` / `printf FH` must not flag the bareword
    // filehandle as an unresolved function.
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    for src in [
        "print STDERR \"hi\";\n",
        "my $x; printf STDERR \"%s\", $x;\n",
        "say STDOUT \"hi\";\n",
        "print DATA;\n",
        "STDOUT->autoflush(1);\n",
        "my $t = -t STDIN;\n",
    ] {
        let analysis = parse_analysis(src);
        let diags = collect_diagnostics(&analysis, &module_index, Default::default());
        assert!(
            diags.is_empty(),
            "filehandle FP for `{}`: {:?}",
            src.trim(),
            diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>(),
        );
    }
}

#[test]
fn print_with_real_call_in_list_still_flags() {
    // The filehandle suppression must not swallow real calls in the list.
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    let analysis = parse_analysis("print STDERR \"a\", frobnicate();\n");
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    assert!(
        diags.iter().any(|d| d.message.contains("frobnicate")),
        "real call `frobnicate` in print list must still flag; got: {:?}",
        diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>(),
    );
}

#[test]
fn use_constant_callsites_not_flagged() {
    // Both scalar and block forms register the constant as a local sub, so
    // same-file callsites no longer flag as unresolved functions.
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    for src in [
        "use constant DEBUG => 1;\nmy $y = DEBUG && 2;\n",
        "use constant { A => 1, B => 2 };\nmy $z = A() + B();\n",
    ] {
        let analysis = parse_analysis(src);
        let diags = collect_diagnostics(&analysis, &module_index, Default::default());
        assert!(
            diags.is_empty(),
            "use-constant callsite FP for `{}`: {:?}",
            src.trim(),
            diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>(),
        );
    }
}

#[test]
fn require_bareword_not_flagged() {
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    for src in ["require Carp;\n", "require Foo::Bar;\n"] {
        let analysis = parse_analysis(src);
        let diags = collect_diagnostics(&analysis, &module_index, Default::default());
        assert!(
            diags.is_empty(),
            "require-bareword FP for `{}`: {:?}",
            src.trim(),
            diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>(),
        );
    }
}

// ---- NAV-B: %EXPORT_TAGS single export surface, goto-def + diagnostic agree ----

/// Build a cached module from raw Perl source (lets tests seed `%EXPORT_TAGS`
/// producers that `fake_cached` can't express).
fn cached_from_source(path: &str, source: &str) -> std::sync::Arc<crate::index::module_index::CachedModule> {
    std::sync::Arc::new(crate::index::module_index::CachedModule::new(
        crate::util::canonical_path::CanonicalPath::resolve(std::path::PathBuf::from(path)),
        std::sync::Arc::new(parse_analysis(source)),
    ))
}

/// The Perl::Critic::Utils shape: `hashify` exported only via a
/// `Readonly::Hash our %EXPORT_TAGS` member. A consumer importing the
/// `:data_conversion` tag and calling `hashify` must NOT be flagged as
/// unresolved (the diagnostic agrees with goto-def's resolution).
#[test]
fn export_tags_tag_import_diagnostic_agrees() {
    let producer = r#"
package Perl::Critic::Utils;
Readonly::Array our @EXPORT_OK => qw( interpolate );
Readonly::Hash our %EXPORT_TAGS => (
    all             => [ @EXPORT_OK ],
    data_conversion => [ qw{ hashify words_from_string interpolate } ],
);
sub hashify { 1 }
sub words_from_string { 2 }
sub interpolate { 3 }
1;
"#;
    let consumer = "use Perl::Critic::Utils qw(:data_conversion);\nmy %h = hashify(@list);\n";
    let analysis = parse_analysis(consumer);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    module_index.insert_cache(
        "Perl::Critic::Utils",
        Some(cached_from_source("/usr/lib/perl5/Perl/Critic/Utils.pm", producer)),
    );

    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let hashify_diags: Vec<_> = diags.iter().filter(|d| d.message.contains("hashify")).collect();
    assert!(
        hashify_diags.is_empty(),
        "tag-imported `hashify` must not be flagged unresolved; got {:?}",
        hashify_diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );

    // Goto-def reaches the producer file via the same export surface.
    let (_import, path, remote) =
        resolve_imported_function(&analysis, "hashify", tree_sitter::Point::new(0, 0), &module_index)
            .expect("hashify resolves through the folded export surface");
    assert_eq!(remote, "hashify");
    assert!(path.ends_with("Perl/Critic/Utils.pm"));
}

/// A name in neither `@EXPORT*` nor any tag is still unresolved — the fold
/// widens the surface only for genuine tag members.
#[test]
fn export_tags_non_member_still_unresolved() {
    let producer = r#"
package Util::Tagged;
Readonly::Hash our %EXPORT_TAGS => (
    data_conversion => [ qw{ hashify } ],
);
sub hashify { 1 }
sub private_helper { 2 }
1;
"#;
    let consumer = "use Util::Tagged qw(:data_conversion);\nprivate_helper();\n";
    let analysis = parse_analysis(consumer);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    module_index.insert_cache(
        "Util::Tagged",
        Some(cached_from_source("/usr/lib/perl5/Util/Tagged.pm", producer)),
    );

    assert!(
        resolve_imported_function(&analysis, "private_helper", tree_sitter::Point::new(0, 0), &module_index).is_none(),
        "non-exported sub must not resolve through the export surface",
    );
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    assert!(
        diags.iter().any(|d| d.message.contains("private_helper")),
        "non-exported sub must still be flagged; got {:?}",
        diags.iter().map(|d| &d.message).collect::<Vec<_>>(),
    );
}

/// TASK B.1 — goto-def on an imported-function CALL SITE one-hops to the
/// DEFINING sub in the provider module, not the consumer's local `use` line.
/// The producer module is cached, so `sub_info(remote).def_line()` resolves;
/// the response must be a Scalar landing on that line in the .pm.
#[test]
fn imported_function_call_goto_def_reaches_module_sub() {
    let provider_src = "package My::Util;\n\
our @EXPORT_OK = qw(helper_fn);\n\
sub helper_fn {\n\
  my ($x) = @_;\n\
  return $x * 2;\n\
}\n\
1;\n";
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/perl_lsp_pin_My_Util.pm"),
        std::sync::Arc::new(parse_analysis(provider_src)),
    );

    let consumer_src = "use My::Util qw(helper_fn);\n\
my $v = helper_fn(21);\n";
    let consumer = parse_analysis(consumer_src);
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let _tree = parser.parse(consumer_src, None).unwrap();

    // Cursor on the `helper_fn` token at the call site (line 1, not the use line).
    let byte = consumer_src.find("helper_fn(21)").expect("call site present");
    let prefix = &consumer_src[..byte];
    let pos = Position {
        line: prefix.matches('\n').count() as u32,
        character: (byte - prefix.rfind('\n').map(|i| i + 1).unwrap_or(0)) as u32,
    };

    let uri = Url::parse("file:///consumer.pl").unwrap();
    let resp = find_definition(&crate::index::open_docs::OpenDocs::new(), &consumer, pos, &uri, &idx);
    let loc = match resp {
        Some(GotoDefinitionResponse::Scalar(loc)) => loc,
        other => panic!("expected a single-hop Scalar to the module sub, got {other:?}"),
    };
    assert!(
        loc.uri.path().ends_with("My_Util.pm"),
        "goto-def should land in the provider file, got {}",
        loc.uri,
    );
    // `sub helper_fn` is the 3rd line (0-based row 2) of the provider source.
    assert_eq!(
        loc.range.start.line, 2,
        "should land on the defining `sub helper_fn` line, not the consumer's use stmt",
    );
}

/// TASK B.2 — goto-def on the INVOCANT class-name token in `Foo->bar()`
/// resolves to the `package Foo` decl (a PackageRef), exactly like `use Foo`.
/// The narrower PackageRef at the bareword span must win over the wider
/// MethodCall ref describing `bar`.
#[test]
fn class_invocant_goto_def_reaches_package_decl() {
    let source = "package Foo;\n\
sub bar { 42 }\n\
sub new { bless {}, shift }\n\
package main;\n\
Foo->bar();\n";
    let analysis = parse_analysis(source);
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let _tree = parser.parse(source, None).unwrap();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();

    // Cursor on the `Foo` invocant in `Foo->bar()`.
    let byte = source.find("Foo->bar").expect("invocant present");
    let prefix = &source[..byte];
    let pos = Position {
        line: prefix.matches('\n').count() as u32,
        character: (byte - prefix.rfind('\n').map(|i| i + 1).unwrap_or(0)) as u32 + 1,
    };
    let uri = Url::parse("file:///test.pl").unwrap();
    let resp = find_definition(&crate::index::open_docs::OpenDocs::new(), &analysis, pos, &uri, &idx);
    let loc = match resp {
        Some(GotoDefinitionResponse::Scalar(loc)) => loc,
        other => panic!("expected goto-def on class invocant, got {other:?}"),
    };
    assert_eq!(
        loc.range.start.line, 0,
        "`Foo` invocant should resolve to `package Foo;` (line 0), not the constructor or method",
    );
}

/// TASK B.2 regression guard — the METHOD token (`bar`) in `Foo->bar()` must
/// still resolve to the `sub bar` decl (NAV-A's precise method ref), NOT the
/// package. Emitting the invocant PackageRef must not shadow the method token.
#[test]
fn method_token_goto_def_unaffected_by_invocant_package_ref() {
    let source = "package Foo;\n\
sub bar { 42 }\n\
package main;\n\
Foo->bar();\n";
    let analysis = parse_analysis(source);
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let _tree = parser.parse(source, None).unwrap();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();

    // Cursor on the `bar` method token.
    let byte = source.rfind("bar()").expect("method token present");
    let prefix = &source[..byte];
    let pos = Position {
        line: prefix.matches('\n').count() as u32,
        character: (byte - prefix.rfind('\n').map(|i| i + 1).unwrap_or(0)) as u32,
    };
    let uri = Url::parse("file:///test.pl").unwrap();
    let resp = find_definition(&crate::index::open_docs::OpenDocs::new(), &analysis, pos, &uri, &idx);
    let loc = match resp {
        Some(GotoDefinitionResponse::Scalar(loc)) => loc,
        other => panic!("expected goto-def on method token, got {other:?}"),
    };
    assert_eq!(
        loc.range.start.line, 1,
        "`bar` method token should resolve to `sub bar` (line 1), not the package decl",
    );
}

/// Goto-def line from the cursor `at` bytes into the first `needle` of `source`.
fn goto_def_line(source: &str, needle: &str, at: usize) -> Option<u32> {
    let analysis = parse_analysis(source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let byte = source.find(needle).expect("needle present") + at;
    let prefix = &source[..byte];
    let pos = Position {
        line: prefix.matches('\n').count() as u32,
        character: (byte - prefix.rfind('\n').map(|i| i + 1).unwrap_or(0)) as u32,
    };
    let uri = Url::parse("file:///test.pl").unwrap();
    match find_definition(&crate::index::open_docs::OpenDocs::new(), &analysis, pos, &uri, &idx) {
        Some(GotoDefinitionResponse::Scalar(loc)) => Some(loc.range.start.line),
        Some(GotoDefinitionResponse::Array(locs)) => locs.first().map(|l| l.range.start.line),
        _ => None,
    }
}

/// A package is named by more than a class invocant: the qualifier of a
/// qualified sub, variable or code ref, `Foo::Bar::->`, and `__PACKAGE__`
/// all reach the `package` statement; the name after the qualifier still
/// reaches its own declaration.
#[test]
fn package_spellings_goto_def_reach_package_decl() {
    let source = "package Foo::Bar;\n\
our $V = 1;\n\
sub baz { 1 }\n\
sub me { __PACKAGE__->baz }\n\
package main;\n\
Foo::Bar::baz();\n\
print $Foo::Bar::V;\n\
my $f = \\&Foo::Bar::baz;\n\
Foo::Bar::->baz;\n";
    assert_eq!(goto_def_line(source, "__PACKAGE__", 3), Some(0), "__PACKAGE__");
    assert_eq!(goto_def_line(source, "Foo::Bar::baz()", 5), Some(0), "qualifier of a call");
    assert_eq!(goto_def_line(source, "Foo::Bar::baz()", 11), Some(2), "the called sub");
    assert_eq!(goto_def_line(source, "$Foo::Bar::V", 2), Some(0), "qualifier of a variable");
    assert_eq!(goto_def_line(source, "$Foo::Bar::V", 11), Some(1), "the variable");
    assert_eq!(goto_def_line(source, "\\&Foo::Bar::baz", 3), Some(0), "qualifier of a code ref");
    assert_eq!(goto_def_line(source, "Foo::Bar::->", 1), Some(0), "class with a trailing ::");
}

/// Perl's pseudo-packages name no `package` statement: no reference.
/// `SUPER` is the keyword only as the WHOLE qualifier, as `MethodToken`
/// reads it: `Foo::SUPER::m` names the package `Foo::SUPER`.
#[test]
fn pseudo_package_qualifiers_mint_no_package_ref() {
    let analysis = parse_analysis(
        "package Foo;\nsub new { my $s = shift; $s->SUPER::new; CORE::say 1; CORE::GLOBAL::die(1); Foo::SUPER::m() }\n",
    );
    let names: Vec<_> = analysis
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::PackageRef))
        .map(|r| r.target_name.as_str())
        .collect();
    assert!(names.iter().all(|n| !n.starts_with("CORE") && *n != "SUPER"), "{names:?}");
    assert!(names.contains(&"Foo::SUPER"), "Foo::SUPER is an ordinary package: {names:?}");
}

// ---- Consumer import-binding evaluator (ExportSurface / imported_names) ----
//
// One bound set, every consumer reads it: the unresolved-function diagnostic
// and goto-def both route through `imported_names`, so "found by goto-def,
// flagged by diagnostic" is impossible. ModX has @EXPORT=always_here,
// @EXPORT_OK=opt_here, %EXPORT_TAGS=(all=>[both]).

fn modx_index() -> crate::index::module_index::ModuleIndex {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let src = "package ModX;\n\
our @EXPORT = qw(always_here);\n\
our @EXPORT_OK = qw(opt_here);\n\
our %EXPORT_TAGS = (all => [qw(always_here opt_here)]);\n\
sub always_here { 1 }\n\
sub opt_here { 2 }\n\
1;\n";
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/perl_lsp_pin_ModX.pm"),
        std::sync::Arc::new(parse_analysis(src)),
    );
    idx
}

/// Does the unresolved-function diagnostic flag `name` in `source`?
fn flags_fn(source: &str, name: &str, idx: &crate::index::module_index::ModuleIndex) -> bool {
    let analysis = parse_analysis(source);
    collect_diagnostics(&analysis, idx, Default::default())
        .iter()
        .any(|d| {
            matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-function")
                && d.message.contains(&format!("'{}'", name))
        })
}

/// Does goto-def resolve the LAST call to `name` in `source` to ModX.pm?
fn gd_resolves(source: &str, name: &str, idx: &crate::index::module_index::ModuleIndex) -> bool {
    let analysis = parse_analysis(source);
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let _tree = parser.parse(source, None).unwrap();
    let byte = source.rfind(&format!("{}(", name)).expect("call site present");
    let prefix = &source[..byte];
    let pos = Position {
        line: prefix.matches('\n').count() as u32,
        character: (byte - prefix.rfind('\n').map(|i| i + 1).unwrap_or(0)) as u32,
    };
    let uri = Url::parse("file:///consumer.pl").unwrap();
    let loc = match find_definition(&crate::index::open_docs::OpenDocs::new(), &analysis, pos, &uri, idx) {
        Some(GotoDefinitionResponse::Scalar(loc)) => Some(loc),
        Some(GotoDefinitionResponse::Array(mut v)) if !v.is_empty() => Some(v.remove(0)),
        _ => None,
    };
    loc.map_or(false, |l| l.uri.path().ends_with("ModX.pm"))
}

#[test]
fn bare_use_binds_export_default_no_fp_and_gd_resolves() {
    let idx = modx_index();
    let src = "use ModX;\nalways_here();\n";
    assert!(!flags_fn(src, "always_here", &idx), "bare use binds @EXPORT — no FP");
    assert!(gd_resolves(src, "always_here", &idx), "goto-def resolves @EXPORT name");
}

/// A bare word is a call only where its name resolves: one a bare `use`
/// exports colors as a function and binds; one nothing declares (a
/// filehandle, a stray word) is neither an unresolved call nor a function.
#[test]
fn bare_word_is_never_an_unresolved_call() {
    let idx = modx_index();
    let src = "use ModX;\nmy $x = always_here;\nopen(FH, '<', 'f');\nmy $y = STRAY;\n";
    for name in ["always_here", "FH", "STRAY"] {
        assert!(!flags_fn(src, name, &idx), "{name} is not an unresolved call");
    }
    let analysis = parse_analysis(src);
    let tokens = analysis.semantic_tokens(Some(&idx));
    let colored = |name: &str| {
        let r = analysis.refs().iter().find(|r| r.target_name == name).expect(name);
        tokens.iter().any(|t| t.span == r.span)
    };
    assert!(colored("always_here"), "an exported sub's bare word is a function");
    assert!(!colored("STRAY") && !colored("FH"), "a word that calls nothing gets no token");
}

/// JSON::PP's exact export header: `use Exporter ()` + BEGIN-block @ISA +
/// top-level `our @EXPORT = qw(...)`. A dual-life core module resolved from
/// @INC rides the DEPENDENCY cache, so the bare-use default surface must
/// bind from a dep-cached analysis too — `use JSON::PP;` +
/// `encode_json(...)` is not an unresolved function.
#[test]
fn bare_use_of_dep_cached_exporter_binds_default_exports() {
    let jsonpp = "package JSON::PP;\n\
use strict;\n\
use Exporter ();\n\
BEGIN { our @ISA = ('Exporter') }\n\
our @EXPORT = qw(encode_json decode_json from_json to_json);\n\
sub encode_json { }\n\
sub decode_json { }\n\
sub from_json { }\n\
sub to_json { }\n\
1;\n";
    let fa = parse_analysis(jsonpp);
    assert_eq!(
        fa.export,
        vec!["encode_json", "decode_json", "from_json", "to_json"],
        "the BEGIN-ISA Exporter spelling must not hide @EXPORT extraction"
    );
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    idx.insert_cache(
        "JSON::PP",
        Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/usr/lib/perl5/JSON/PP.pm")),
            std::sync::Arc::new(fa),
        ))),
    );
    let src = "use strict;\nuse JSON::PP;\nmy $s = encode_json({ a => 1 });\nmy $d = decode_json($s);\n";
    assert!(!flags_fn(src, "encode_json", &idx), "bare use JSON::PP binds encode_json");
    assert!(!flags_fn(src, "decode_json", &idx), "bare use JSON::PP binds decode_json");
}

#[test]
fn named_import_still_works_regression() {
    let idx = modx_index();
    let src = "use ModX qw(opt_here);\nopt_here();\n";
    assert!(!flags_fn(src, "opt_here", &idx), "named import binds the name");
    assert!(gd_resolves(src, "opt_here", &idx), "goto-def resolves named import");
}

#[test]
fn tag_selector_binds_members_no_fp_and_gd_resolves() {
    let idx = modx_index();
    let src = "use ModX qw(:all);\nopt_here();\n";
    assert!(!flags_fn(src, "opt_here", &idx), ":all tag binds member opt_here");
    assert!(gd_resolves(src, "opt_here", &idx), "goto-def resolves :tag member");
}

#[test]
fn default_tag_equals_export() {
    let idx = modx_index();
    // :DEFAULT is the Exporter alias for @EXPORT — binds always_here, not opt_here.
    let src = "use ModX qw(:DEFAULT);\nalways_here();\n";
    assert!(!flags_fn(src, "always_here", &idx), ":DEFAULT binds @EXPORT member");
    assert!(gd_resolves(src, "always_here", &idx), "goto-def resolves :DEFAULT member");
}

#[test]
fn as_rename_binds_local_to_origin() {
    let idx = modx_index();
    // local `here` aliases origin `always_here`; goto-def on `here` reaches the origin.
    let src = "use ModX always_here => { -as => 'here' };\nhere();\n";
    let analysis = parse_analysis(src);
    let renamed = analysis
        .imports
        .iter()
        .flat_map(|i| i.imported_symbols().iter())
        .find(|s| s.local_name == "here");
    assert!(
        renamed.map_or(false, |s| s.remote() == "always_here"),
        "the -as rename must bind local `here` to origin `always_here`; imports: {:?}",
        analysis.imports.iter().map(|i| i.imported_symbols()).collect::<Vec<_>>(),
    );
    assert!(!flags_fn(src, "here", &idx), "renamed local `here` is bound — no FP");
    assert!(gd_resolves(src, "here", &idx), "goto-def on `here` reaches origin sub");
}

#[test]
fn as_rename_plain_comma_binds_local_to_origin() {
    let idx = modx_index();
    // `=>` is an autoquoting comma — `'always_here', { '-as', 'here' }` is
    // identical to `always_here => { -as => 'here' }`. The rename parse must
    // pair positionally so the plain-comma spelling binds the alias too.
    let src = "use ModX 'always_here', { '-as', 'here' };\nhere();\n";
    let analysis = parse_analysis(src);
    let renamed = analysis
        .imports
        .iter()
        .flat_map(|i| i.imported_symbols().iter())
        .find(|s| s.local_name == "here");
    assert!(
        renamed.map_or(false, |s| s.remote() == "always_here"),
        "plain-comma -as rename must bind local `here` to origin `always_here`; imports: {:?}",
        analysis.imports.iter().map(|i| i.imported_symbols()).collect::<Vec<_>>(),
    );
    assert!(!flags_fn(src, "here", &idx), "renamed local `here` is bound — no FP");
    assert!(gd_resolves(src, "here", &idx), "goto-def on `here` reaches origin sub");
}

#[test]
fn empty_import_binds_nothing_flags_export_name() {
    let idx = modx_index();
    // An explicit empty list suppresses even @EXPORT, however it is spelled.
    for list in ["()", "qw()", "qw( )", "(qw())", "(())", "1.2 ()"] {
        let src = format!("use ModX {list};\nalways_here();\n");
        assert!(flags_fn(&src, "always_here", &idx), "`use ModX {list}` binds nothing");
    }
    for list in ["", "1.2", "@names", "{ -as => 'x' }", "names()"] {
        let src = format!("use ModX {list};\nalways_here();\n");
        assert!(!flags_fn(&src, "always_here", &idx), "`use ModX {list}` may bring it");
    }
}

#[test]
fn export_ok_on_bare_use_is_suppressed_gate5() {
    let idx = modx_index();
    // GATE-5 (load-bearing): a bare `use M;` suppresses unresolved-function for
    // @EXPORT_OK names. The builder cannot distinguish a runtime exporter's
    // defaults (recorded in export_ok) from traditional opt-in, so flagging them
    // would reintroduce the ~684-FP cluster. The honest "binds nothing" path is
    // `use M ();` (empty parens), tested separately.
    let src = "use ModX;\nopt_here();\n";
    assert!(
        !flags_fn(src, "opt_here", &idx),
        "bare use must suppress unresolved-function for @EXPORT_OK names (684-FP guard)",
    );
}

#[test]
fn diagnostic_and_gotodef_agree_on_bound_set() {
    let idx = modx_index();
    // For every case, "flagged by diagnostic" must equal "NOT brought" — and a
    // name the diagnostic stays silent on (brought) must goto-def resolve.
    let cases: &[(&str, &str, bool)] = &[
        // (source, name, should_flag_as_unresolved-function)
        ("use ModX;\nalways_here();\n", "always_here", false),
        ("use ModX qw(opt_here);\nopt_here();\n", "opt_here", false),
        ("use ModX qw(:all);\nopt_here();\n", "opt_here", false),
        ("use ModX ();\nalways_here();\n", "always_here", true),
    ];
    for (src, name, should_flag) in cases {
        let flagged = flags_fn(src, name, &idx);
        assert_eq!(
            flagged, *should_flag,
            "diagnostic verdict mismatch for `{}` in {:?}",
            name, src,
        );
        // Brought names (not flagged) must be navigable.
        if !should_flag {
            assert!(
                gd_resolves(src, name, &idx),
                "a non-flagged (brought) name must goto-def resolve: `{}` in {:?}",
                name, src,
            );
        }
    }
}

// ---- Transitive export surface: re-export edges (forms 1/2/3) ----
//
// A re-exporting module M folds another module's surface into its own. The
// consumer `imported_names` evaluator is UNCHANGED — it binds M's @EXPORT,
// which `ExportSurface` now reports transitively. Each test registers the
// producer(s) and M, then asserts the consumer's `use M;` binds the re-exported
// names (no FP) and goto-def reaches the defining producer file.

/// Register a module under a path derived from its name (`Pkg::Sub` →
/// `/tmp/perl_lsp_re_Pkg_Sub.pm`) so goto-def assertions can pin the file.
fn register_module(idx: &crate::index::module_index::ModuleIndex, pkg: &str, src: &str) {
    let file = format!("/tmp/perl_lsp_re_{}.pm", pkg.replace("::", "_"));
    idx.register_workspace_module(
        std::path::PathBuf::from(file),
        std::sync::Arc::new(parse_analysis(src)),
    );
}

/// Like `gd_resolves`, but pins the resolved file to `target_file`.
fn gd_resolves_to(
    source: &str,
    name: &str,
    idx: &crate::index::module_index::ModuleIndex,
    target_file: &str,
) -> bool {
    let analysis = parse_analysis(source);
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let _tree = parser.parse(source, None).unwrap();
    let byte = source.rfind(&format!("{}(", name)).expect("call site present");
    let prefix = &source[..byte];
    let pos = Position {
        line: prefix.matches('\n').count() as u32,
        character: (byte - prefix.rfind('\n').map(|i| i + 1).unwrap_or(0)) as u32,
    };
    let uri = Url::parse("file:///consumer.pl").unwrap();
    let loc = match find_definition(&crate::index::open_docs::OpenDocs::new(), &analysis, pos, &uri, idx) {
        Some(GotoDefinitionResponse::Scalar(loc)) => Some(loc),
        Some(GotoDefinitionResponse::Array(mut v)) if !v.is_empty() => Some(v.remove(0)),
        _ => None,
    };
    loc.map_or(false, |l| l.uri.path().ends_with(target_file))
}

#[test]
fn reexport_static_splice_binds_transitively() {
    // Form 1: `our @EXPORT = ('own_fn', @Base::EXPORT)` re-exports Base's surface.
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "Base", "package Base;\nour @EXPORT = qw(base_fn);\nsub base_fn { 1 }\n1;\n");
    register_module(
        &idx,
        "M",
        "package M;\nour @EXPORT = ('own_fn', @Base::EXPORT);\nsub own_fn { 2 }\n1;\n",
    );

    let src = "use M;\nbase_fn();\nown_fn();\n";
    assert!(!flags_fn(src, "base_fn", &idx), "re-exported base_fn binds, no FP");
    assert!(!flags_fn(src, "own_fn", &idx), "own_fn binds, no FP");
    assert!(
        gd_resolves_to(src, "base_fn", &idx, "re_Base.pm"),
        "goto-def base_fn reaches Base",
    );
    assert!(
        gd_resolves_to(src, "own_fn", &idx, "re_M.pm"),
        "goto-def own_fn reaches M",
    );
}

#[test]
fn reexport_loop_push_literal_qw_binds() {
    // Form 2: loop-push over a literal qw module list.
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "A", "package A;\nour @EXPORT = qw(a_fn);\nsub a_fn { 1 }\n1;\n");
    register_module(&idx, "B", "package B;\nour @EXPORT = qw(b_fn);\nsub b_fn { 1 }\n1;\n");
    register_module(
        &idx,
        "M",
        "package M;\nour @EXPORT = ();\nfor my $m (qw(A B)) {\n    push @EXPORT, @{\"${m}::EXPORT\"};\n}\n1;\n",
    );

    let src = "use M;\na_fn();\nb_fn();\n";
    assert!(!flags_fn(src, "a_fn", &idx), "loop-push re-exports A::a_fn");
    assert!(!flags_fn(src, "b_fn", &idx), "loop-push re-exports B::b_fn");
    assert!(gd_resolves_to(src, "a_fn", &idx, "re_A.pm"), "gd a_fn → A");
    assert!(gd_resolves_to(src, "b_fn", &idx, "re_B.pm"), "gd b_fn → B");
}

#[test]
fn reexport_loop_push_samefile_array_binds() {
    // Form 2 variant: the loop list is a same-file `my @mods = (...)` we chase.
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "A", "package A;\nour @EXPORT = qw(a_fn);\nsub a_fn { 1 }\n1;\n");
    register_module(&idx, "B", "package B;\nour @EXPORT = qw(b_fn);\nsub b_fn { 1 }\n1;\n");
    register_module(
        &idx,
        "M",
        "package M;\nour @EXPORT = ();\nmy @mods = ('A', 'B');\nfor my $m (@mods) {\n    push @EXPORT, @{\"${m}::EXPORT\"};\n}\n1;\n",
    );

    let src = "use M;\na_fn();\nb_fn();\n";
    assert!(!flags_fn(src, "a_fn", &idx), "same-file @mods list re-exports A");
    assert!(!flags_fn(src, "b_fn", &idx), "same-file @mods list re-exports B");
}

#[test]
fn reexport_loop_push_dynamic_list_mints_no_edge() {
    // A module list that can't be read mints no edge, and leaves the default
    // list open: any name may be on it.
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "A", "package A;\nour @EXPORT = qw(a_fn);\nsub a_fn { 1 }\n1;\n");
    register_module(
        &idx,
        "M",
        "package M;\nour @EXPORT = ();\nfor my $m (@dynamic_runtime_list) {\n    push @EXPORT, @{\"${m}::EXPORT\"};\n}\n1;\n",
    );
    // Confirm no edge was minted on M.
    let m = idx.get_cached("M", Acquire::Land).expect("M cached");
    assert!(
        m.analysis.reexport_modules.is_empty(),
        "dynamic list must mint no re-export edge, got: {:?}",
        m.analysis.reexport_modules,
    );

    assert!(m.analysis.unread_exports.default);
    assert!(!flags_fn("use M;\na_fn();\n", "a_fn", &idx), "`use M` may bring a_fn");
    assert!(flags_fn("use M ();\na_fn();\n", "a_fn", &idx), "an empty list brings nothing");
}

#[test]
fn reexport_declarative_also_binds() {
    // Form 3: `setup_import_methods(also => ['Base'])` includes Base's surface.
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "Base", "package Base;\nour @EXPORT = qw(base_fn);\nsub base_fn { 1 }\n1;\n");
    register_module(
        &idx,
        "M",
        "package M;\nuse Moose::Exporter;\nMoose::Exporter->setup_import_methods( also => [ 'Base' ] );\n1;\n",
    );
    let m = idx.get_cached("M", Acquire::Land).expect("M cached");
    assert!(
        m.analysis.reexport_modules.contains(&"Base".to_string()),
        "also => ['Base'] mints a re-export edge, got: {:?}",
        m.analysis.reexport_modules,
    );

    let src = "use M;\nbase_fn();\n";
    assert!(!flags_fn(src, "base_fn", &idx), "also-re-exported base_fn binds");
    assert!(gd_resolves_to(src, "base_fn", &idx, "re_Base.pm"), "gd base_fn → Base");
}

#[test]
fn reexport_cycle_resolves_finitely() {
    // A re-exports B, B re-exports A — the seen-set bounds the walk; the
    // consumer's surface query must terminate and bind both names.
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(
        &idx,
        "A",
        "package A;\nour @EXPORT = ('a_fn', @B::EXPORT);\nsub a_fn { 1 }\n1;\n",
    );
    register_module(
        &idx,
        "B",
        "package B;\nour @EXPORT = ('b_fn', @A::EXPORT);\nsub b_fn { 1 }\n1;\n",
    );

    let src = "use A;\na_fn();\nb_fn();\n";
    assert!(!flags_fn(src, "a_fn", &idx), "cycle: a_fn binds");
    assert!(!flags_fn(src, "b_fn", &idx), "cycle: b_fn binds via A→B edge");
}

#[test]
fn a_module_exporting_nothing_answers_with_its_parents_surface_at_query_time() {
    // DDP → Data::Printer: the child declares no exports and inherits the
    // parent's own `import`. The child is stored as written; the inherited
    // surface is the query's answer.
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "Printer", "package Printer;\nsub import { }\nour @EXPORT = qw(p);\nsub p { 1 }\n1;\n");
    register_module(&idx, "Shortcut", "package Shortcut;\nour @ISA = ('Printer');\n1;\n");
    register_module(&idx, "Shortcut::Kid", "package Shortcut::Kid;\nour @ISA = ('Shortcut');\n1;\n");
    let kid = idx.get_cached("Shortcut", Acquire::Land).expect("Shortcut cached");
    assert!(kid.analysis.export.is_empty(), "the child's own analysis exports nothing");

    let surface = kid.analysis.export_surface_with_index("Shortcut", &idx);
    assert_eq!(surface.default_set(), ["p".to_string()]);
    let src = "use Shortcut;\np();\n";
    assert!(!flags_fn(src, "p", &idx), "the inherited export binds");
    assert_eq!(
        idx.find_exporters("p"),
        ["Printer", "Shortcut", "Shortcut::Kid"],
        "the child, and its own child, export `p` for auto-import too",
    );
}

#[test]
fn a_class_inheriting_exporters_import_exports_only_its_own_lists() {
    // `use My::Child qw(helper)` calls Exporter's `import` on My::Child,
    // which reads `@My::Child::EXPORT_OK` — empty — and dies: nothing of
    // My::Base's lists is lent to the class that inherits them.
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(
        &idx,
        "My::Base",
        "package My::Base;\nuse Exporter 'import';\nour @EXPORT_OK = qw(helper);\nsub helper { 1 }\n1;\n",
    );
    register_module(&idx, "My::Child", "package My::Child;\nuse parent -norequire, 'My::Base';\n1;\n");
    let kid = idx.get_cached("My::Child", Acquire::Land).expect("My::Child cached");
    let surface = kid.analysis.export_surface_with_index("My::Child", &idx);
    assert!(surface.optional_set().is_empty(), "lent: {:?}", surface.optional_set());
    assert_eq!(idx.find_exporters("helper"), ["My::Base"]);
}

/// A bare `use` binds what the module re-exports as well as its own names:
/// both are on the surface the reader is handed.
#[test]
fn a_bare_use_binds_reexported_names() {
    use crate::model::file_analysis::{CrossFileLookup, ModuleExports};
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "Base", "package Base;\nour @EXPORT = qw(base_fn);\nsub base_fn { 1 }\n1;\n");
    register_module(&idx, "M", "package M;\nour @EXPORT = ('own_fn', @Base::EXPORT);\nsub own_fn { 2 }\n1;\n");
    let consumer = parse_analysis("use M;\n");
    let import = consumer.imports.in_scope(consumer.import_scope_at(tree_sitter::Point::new(0, 0))).next().unwrap();

    let mut own = ModuleExports::default();
    own.add(&idx.get_cached("M", Acquire::Land).unwrap().analysis.export_surface());
    assert_eq!((import.binds("own_fn", Some(&own)), import.binds("base_fn", Some(&own))), (Some("own_fn"), None));

    let walked = idx.exports_of("M").unwrap();
    assert_eq!((import.binds("own_fn", Some(&walked)), import.binds("base_fn", Some(&walked))), (Some("own_fn"), Some("base_fn")));
}

/// Consumer-side ctor key navigation through the deferred owner: in a
/// file that only `use`s Point, goto-def on `x` in `Point->new(x => 1)`
/// jumps to the `field $x :param` decl in Point.pm via the index (the
/// build-time gate deferred because the class isn't local; query time
/// re-derives the owner with the index in hand).
#[test]
fn test_goto_def_deferred_ctor_key_cross_file() {
    let point_src = "\
use v5.38;
class Point {
    field $x :param :reader;
}
1;
";
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    module_index.insert_cache(
        "Point",
        Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/fake/sym_defer_point.pm")),
            std::sync::Arc::new(parse_analysis(point_src)),
        ))),
    );

    let consumer_src = "use Point;\nmy $p = Point->new(x => 1);\n";
    let analysis = parse_analysis(consumer_src);
    let uri = Url::parse("file:///tmp/sym_defer_consumer.pl").unwrap();
    // Cursor on `x` (row 1, col 19).
    let resp = find_definition(
        &crate::index::open_docs::OpenDocs::new(),
        &analysis,
        Position { line: 1, character: 19 },
        &uri,
        &module_index,
    );
    let Some(GotoDefinitionResponse::Scalar(loc)) = resp else {
        panic!("expected scalar goto-def, got {:?}", resp);
    };
    assert!(
        loc.uri.path().ends_with("sym_defer_point.pm"),
        "lands in the class file: {:?}",
        loc.uri,
    );
    assert_eq!(loc.range.start.line, 2, "lands on the field decl line");
}

/// Closed-shape hash-key typo diagnostic: a READ of a key the closed
/// literal doesn't define is hinted. An unconditional write EXTENDS
/// the shape (the written key reads silently; other unknowns still
/// hint); past a conditional write the key is one some path holds and
/// other unknowns still hint; an escape (call arg / alias /
/// invocant / sigil deref) opens it AT the escape span — reads before
/// it still hint. Reassignment suppresses (the one remaining gate
/// clause); open shapes and known keys stay silent.
#[test]
fn test_closed_shape_unknown_key_diagnostic() {
    let src = "\
my $config = { host => 'x', port => 1 };
my $bad = $config->{typo};
my $ok = $config->{host};
my $mutv = { host => 'x' };
$mutv->{added} = 1;
my $r0 = $mutv->{added};
my $r1 = $mutv->{other};
my $cond = { host => 'x' };
$cond->{maybe} = 1 if $ENV{X};
my $rc = $cond->{anything};
my $esc = { host => 'x' };
my $pre = $esc->{typo_pre};
process($esc);
my $r2 = $esc->{anything};
my $re = { host => 'x' };
$re = fetch_config() if $ENV{X};
my $r3 = $re->{whatever};
my $base = { a => 1 };
my $open = { %$base, extra => 1 };
my $maybe = $open->{whatever};
";
    let analysis = parse_analysis(src);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(
        &analysis,
        &idx,
        DiagnosticOptions::default(),
    );
    let keys: Vec<&str> = diags
        .iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unknown-hash-key"))
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(
        keys.len(),
        5,
        "the typo, the post-extension unknown, the unknown past a conditional write, the pre-escape typo, and the key a merge lacks: {:?}",
        keys,
    );
    assert!(keys[0].contains("'typo'"), "{:?}", keys);
    assert!(keys[0].contains("host"), "message names the known keys: {:?}", keys);
    assert!(keys[1].contains("'other'"), "{:?}", keys);
    assert!(
        keys[1].contains("added"),
        "extended shape names the written key: {:?}",
        keys,
    );
    assert!(keys[2].contains("'anything'") && keys[2].contains("maybe"), "{:?}", keys);
    assert!(
        keys[3].contains("'typo_pre'"),
        "read BEFORE the escape still hints: {:?}",
        keys,
    );
    // A spread merges what it spreads: `{ %$base, extra => 1 }` holds `a`
    // and `extra` and no other key.
    assert!(keys[4].contains("'whatever'") && keys[4].contains("a, extra"), "{:?}", keys);
}

/// The literal-hash spelling gets the same diagnostic: container-form
/// reads (`$h{k}`) check against `%h`'s shape. A bare `func(%h)` pass
/// flattens to copies — the callee can't add keys — so it does NOT
/// suppress; `\%h` ref-taking does.
#[test]
fn test_literal_hash_unknown_key_diagnostic() {
    let src = "\
my %config = (host => 'x');
my $bad = $config{typo};
func(%config);
my %taken = (host => 'x');
my $r = \\%taken;
my $silent = $taken{anything};
";
    let analysis = parse_analysis(src);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(
        &analysis,
        &idx,
        DiagnosticOptions::default(),
    );
    let keys: Vec<&str> = diags
        .iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unknown-hash-key"))
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(keys.len(), 1, "only the %config typo: {:?}", keys);
    assert!(keys[0].contains("'typo'"), "{:?}", keys);
    assert!(keys[0].contains("%config"), "names the hash variable: {:?}", keys);
}

/// A slot's shape can live only in a PARENT's file, written through the
/// grandparent's spelling (`my $self = Grand->new; $self->{_area} = {..}`):
/// the parent file states `Member{Grand, _area, Holds}`, never `Member{Base, _area, Holds}`.
/// The child's `Member{Base, _area, Holds}` reaches it through `Base.pm`'s own bag
/// re-keyed to the grandparent — a hop the candidate fan-out's on-path skip
/// must not take with it.
#[test]
fn a_slot_shape_reads_open_through_parent_file_ancestry() {
    let module = |name: &str, src: &str| {
        Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(format!("/fake/{name}.pm"))),
            std::sync::Arc::new(parse_analysis(src)),
        )))
    };
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    idx.insert_cache(
        "Grand",
        module("Grand", "package Grand;\nsub new { my $class = shift; return bless {}, $class }\n1;\n"),
    );
    idx.insert_cache(
        "Base",
        module(
            "Base",
            "\
package Base;
our @ISA = qw(Grand);
sub new { my $class = shift; my $self = Grand->new(); $self->{_area} = { _layout => 1 }; bless $self, $class; return $self }
1;
",
        ),
    );
    let analysis = parse_analysis(
        "\
package Kid;
our @ISA = qw(Base);
sub draw { my $self = shift; my $area = $self->{_area}; return $area->{_typo} }
1;
",
    );
    let area = analysis.inferred_type_via_bag_ctx("$area", crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: 2, column: 60 }), Some(&idx));
    assert_eq!(area.as_ref().map(crate::model::file_analysis::format_type_shape).as_deref(), Some("{ _layout?: Numeric|…, … }|…"));
    // A slot is open to writes no file in hand makes, so a key Base
    // never wrote is not a typo.
    let diags = collect_diagnostics(&analysis, &idx, DiagnosticOptions::default());
    assert!(
        !diags.iter().any(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unknown-hash-key")),
        "{:?}",
        diags
    );
}

/// Expression-base spelling: `cfg()->{kye}` hints off the producer's
/// closed return shape — no variable in hand, the drill's Projected
/// witness carries the (base, key) pair. Known keys stay silent, and
/// bare-variable bases stay the gated ref loop's territory.
#[test]
fn test_expression_base_unknown_key_diagnostic() {
    let src = "\
sub cfg { return { host => 'x', port => 1 } }
my $ok = cfg()->{host};
my $bad = cfg()->{hsot};
cfg()->{hsot2};
";
    let analysis = parse_analysis(src);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(
        &analysis,
        &idx,
        DiagnosticOptions::default(),
    );
    let keys: Vec<&str> = diags
        .iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unknown-hash-key"))
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(
        keys.len(),
        2,
        "assignment-position and bare-statement call-base typos: {:?}",
        keys,
    );
    assert!(keys[0].contains("'hsot'"), "{:?}", keys);
    assert!(
        keys[0].contains("this expression's"),
        "expression-base message form: {:?}",
        keys,
    );
    assert!(
        keys[1].contains("'hsot2'"),
        "bare-statement drill is witnessed too: {:?}",
        keys,
    );
}

/// Role `requires NAMES` declares method contracts: `$self->name`
/// inside the role resolves to the synthesized marker (no
/// unresolved-method hint, goto-def lands on the contract atom); a
/// genuinely unknown method still hints. Both the qw and
/// single-string spellings.
#[test]
fn test_role_requires_suppresses_unresolved_method() {
    let src = "\
package My::Role;
use Moo::Role;
requires qw/fetch source/;
requires 'extra';
sub run {
  my ($self) = @_;
  $self->fetch;
  $self->source;
  $self->extra;
  $self->typo_method;
}
1;
";
    let analysis = parse_analysis(src);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let diags = collect_diagnostics(
        &analysis,
        &idx,
        DiagnosticOptions::default(),
    );
    let unresolved: Vec<&str> = diags
        .iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-method"))
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(unresolved.len(), 1, "only the typo: {:?}", unresolved);
    assert!(unresolved[0].contains("typo_method"), "{:?}", unresolved);
    assert_eq!(
        Some(analysis.role_requires("My::Role").len()),
        Some(3),
        "the contract record carries all three names",
    );
}

/// The names the editor's symbol search offers for a project of one file.
fn workspace_symbol_names(src: &str) -> Vec<String> {
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module("/w/t.pm".into(), std::sync::Arc::new(parse_analysis(src)));
    let found = crate::index::symbol_search::search("", &crate::index::open_docs::OpenDocs::new(), &idx, workspace_search_visible);
    workspace_symbols(found).into_iter().map(|i| i.name).collect()
}

/// Anonymous subs are resolvable, not browsable: the synthesized
/// `(anon)` symbol carries hide_in_outline, and the workspace
/// symbol search honors it (an empty/broad query must not surface them).
#[test]
fn test_anon_subs_hidden_from_workspace_symbols() {
    let src = "\
my $cb = sub { return 42 };
sub real_sub { 1 }
";
    let names = workspace_symbol_names(src);
    assert!(
        names.iter().any(|n| n == "real_sub"),
        "real subs surface: {:?}",
        names,
    );
    assert!(
        !names.iter().any(|n| n.contains("anon")),
        "anon subs stay out: {:?}",
        names,
    );
}

/// H7-10(a): an anonymous sub is never a method-completion candidate. With
/// an unresolvable receiver, `complete_methods` falls back to enumerating
/// file subs — but `$obj->(anon)` isn't callable, so the synthetic `(anon)`
/// symbol must be filtered at the source (gated on "has a callable name",
/// not the literal spelling).
#[test]
fn test_anon_sub_not_a_method_completion_candidate() {
    let src = "\
my $cb = sub { return 42 };
sub real_method { 1 }
";
    let analysis = parse_analysis(src);
    // `$unknown` doesn't resolve to a class → the file-subs fallback path.
    let cands = analysis.complete_methods(None, None);
    let labels: Vec<&str> = cands.iter().map(|c| c.label.as_str()).collect();
    assert!(
        !labels.iter().any(|l| l.contains("anon")),
        "anon sub must not be a method candidate: {:?}",
        labels
    );
    assert!(
        labels.contains(&"real_method"),
        "named subs are still candidates: {:?}",
        labels
    );
}

/// `my sub helper { … }` — document symbols keep it (real in-file
/// structure); workspace-symbol search drops it (not addressable
/// outside its block). Plain subs surface in both.
#[test]
fn test_lexical_subs_outline_only() {
    let src = "\
my sub helper_fn { 42 }
sub public_fn { helper_fn() }
";
    let analysis = parse_analysis(src);
    let ws = workspace_symbol_names(src);
    assert!(ws.iter().any(|n| n == "public_fn"), "{:?}", ws);
    assert!(!ws.iter().any(|n| n == "helper_fn"), "lexical stays out of workspace: {:?}", ws);
    let outline = analysis.document_symbols();
    let names: Vec<&str> = outline.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&"helper_fn"), "outline keeps the lexical sub: {:?}", names);
    assert!(names.contains(&"public_fn"), "{:?}", names);
}

// ---- imports bind in the package they import into ----

#[test]
fn a_use_binds_only_in_the_package_it_imports_into() {
    let producer = "package Util;\nour @EXPORT_OK = qw(helper);\nsub helper { 1 }\n1;\n";
    let consumer = "package A;\nuse Util qw(helper);\nhelper();\npackage B;\nhelper();\n";
    let analysis = parse_analysis(consumer);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    module_index.insert_cache("Util", Some(cached_from_source("/usr/lib/perl5/Util.pm", producer)));

    let in_a = tree_sitter::Point::new(2, 0);
    let in_b = tree_sitter::Point::new(4, 0);
    assert!(resolve_imported_function(&analysis, "helper", in_a, &module_index).is_some());
    assert!(
        resolve_imported_function(&analysis, "helper", in_b, &module_index).is_none(),
        "A's `use` binds nothing in B: `B::helper` is undefined",
    );

    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    let rows: Vec<u32> = diags
        .iter()
        .filter(|d| d.message.contains("helper"))
        .map(|d| d.range.start.line)
        .collect();
    assert_eq!(rows, vec![4], "only B's call is unresolved; got {:?}", diags);
}

#[test]
fn a_use_before_a_package_statement_stays_in_main() {
    let consumer = "use Util qw(helper);\npackage Foo;\nhelper();\n";
    let analysis = parse_analysis(consumer);
    assert!(analysis.imports.binding(analysis.import_scope_at(tree_sitter::Point::new(0, 0)), "helper").is_some());
    assert!(analysis.imports.binding(analysis.import_scope_at(tree_sitter::Point::new(2, 0)), "helper").is_none());
}

#[test]
fn framework_keywords_bind_in_the_package_that_used_the_framework() {
    let source = "package A;\nuse Moo;\nhas x => (is => 'ro');\npackage B;\nhas(1);\n";
    let analysis = parse_analysis(source);
    let at = |row| analysis.import_scope_at(tree_sitter::Point::new(row, 0));
    assert!(analysis.imports.keyword(at(2), "has").is_some());
    assert!(analysis.imports.keyword(at(4), "has").is_none(), "B never used Moo");
}

#[test]
fn a_glob_alias_of_an_import_binds_the_same_producer_in_the_aliasing_package() {
    let producer = "package Util;\nour @EXPORT_OK = qw(helper);\nsub helper { 1 }\n1;\n";
    // IO::Socket::SSL's shape: the inner package aliases a name its parent imported.
    let consumer = "package A;\nuse Util qw(helper);\npackage A::Inner;\n*helper = *A::helper;\nhelper();\n";
    let analysis = parse_analysis(consumer);
    let module_index = crate::index::module_index::ModuleIndex::new_for_test();
    module_index.insert_cache("Util", Some(cached_from_source("/usr/lib/perl5/Util.pm", producer)));

    assert!(resolve_imported_function(&analysis, "helper", tree_sitter::Point::new(4, 0), &module_index).is_some());
    let diags = collect_diagnostics(&analysis, &module_index, Default::default());
    assert!(!diags.iter().any(|d| d.message.contains("helper")), "got {:?}", diags);
}

#[test]
fn a_glob_alias_binds_a_declared_sub_but_not_a_non_code_name() {
    let source = "package A;\nsub real { 1 }\n*alias = *real;\n*VERSION = *Other::VERSION;\n";
    let analysis = parse_analysis(source);
    let subs: Vec<&str> = analysis
        .symbols()
        .iter()
        .filter(|s| s.kind == crate::model::file_analysis::SymKind::Sub)
        .map(|s| s.name.as_str())
        .collect();
    assert!(subs.contains(&"alias"), "got {:?}", subs);
    assert!(!subs.contains(&"VERSION"), "an alias to an unknown name is not a sub; got {:?}", subs);
}

/// The functions `use M LIST` leaves unknown, of those called.
fn unknown_after(list: &str, calls: &[&str]) -> Vec<String> {
    unknown_calls(&format!("use M {list};"), calls)
}

/// The functions unknown after `code`, of those called.
fn unknown_calls(code: &str, calls: &[&str]) -> Vec<String> {
    let producer = "package M;\nour @EXPORT = qw(plan ok);\nour @EXPORT_OK = qw(extra);\nour %EXPORT_TAGS = (t => ['extra']);\nsub plan {}\nsub ok {}\nsub extra {}\n1;\n";
    let body: String = calls.iter().map(|c| format!("{c}();\n")).collect();
    let analysis = parse_analysis(&format!("{code}\n{body}"));
    let index = crate::index::module_index::ModuleIndex::new_for_test();
    index.insert_cache("M", Some(cached_from_source("/usr/lib/perl5/M.pm", producer)));
    let diags = collect_diagnostics(&analysis, &index, Default::default());
    calls.iter().filter(|c| diags.iter().any(|d| d.message.contains(&format!("'{c}'")))).map(|c| c.to_string()).collect()
}

#[test]
fn a_use_list_brings_what_exporter_would() {
    for (list, unknown) in [
        ("'&extra'", vec!["ok"]),
        ("qw(:DEFAULT extra)", vec![]),
        ("qw(!ok)", vec!["ok", "extra"]),
        ("qw(:DEFAULT :t !ok)", vec!["ok"]),
        ("qw(/^e/)", vec![]),
        ("qw(t)", vec!["ok"]),
        // Arguments of its `import`, not names. With no string among them the
        // line reads as a bare `use`, which may bring any exported name.
        ("tests => 3", vec![]),
        ("'no_plan'", vec!["extra"]),
        ("'1.02'", vec!["extra"]),
    ] {
        assert_eq!(unknown_after(list, &["ok", "extra"]), unknown, "use M {list};");
    }
}

/// `'1.02'` and `'.'` name no sub, so nothing says one is missing.
#[test]
fn an_import_argument_is_no_call() {
    let analysis = parse_analysis("use M '1.02', '.', '&ok';\n");
    let calls: Vec<_> = analysis.refs().iter().filter(|r| matches!(r.kind, crate::model::file_analysis::RefKind::FunctionCall)).map(|r| (r.target_name.as_str(), r.span.start.column)).collect();
    assert_eq!(calls, [("ok", 21)]);
}

/// An import run by something other than a `use` line binds like one.
#[test]
fn an_import_outside_a_use_line_is_read() {
    for (code, unknown) in [
        ("require M; M->import('extra');", vec!["ok"]),
        ("require M; M->import;", vec![]),
        ("require M; M->import(@wanted);", vec![]),
        ("require M; import M qw(extra);", vec!["ok"]),
        ("use if $] > 5, M => qw(extra);", vec!["ok"]),
        ("eval \"use M qw(extra); 1\" or die;", vec!["ok"]),
        ("eval 'require M; M->import(\"extra\"); 1';", vec!["ok"]),
        ("eval \"use M qw($which)\";", vec![]),
        ("eval \"package Other; use M;\";", vec!["ok", "extra"]),
        ("eval \"no M;\";", vec!["ok", "extra"]),
        ("use Test::More; BEGIN { use_ok('M', qw(extra)) }", vec!["ok"]),
        ("use Test::More; BEGIN { use_ok($_) for qw(M) }", vec![]),
        ("use ok 'M';", vec![]),
        ("my $m = 'M'; $m->import('extra');", vec!["ok", "extra"]),
    ] {
        assert_eq!(unknown_calls(code, &["ok", "extra"]), unknown, "{code}");
    }
}

/// `use base Foo;` spells its parent without quotes.
#[test]
fn a_bareword_parent_is_a_parent() {
    for line in ["use base Base;", "use parent -norequire, My::Base;", "use base qw(Base);"] {
        let fa = parse_analysis(&format!("package Kid;\n{line}\n1;\n"));
        let parent = if line.contains("My::") { "My::Base" } else { "Base" };
        assert_eq!(fa.declared_parents("Kid"), [parent.to_string()], "{line}");
    }
}

// ---- An imported sub called as a method: an import lands in the package
// beside its own subs, so `$self->escape` runs it. ----

const IMPORTED_METHODS_PRODUCER: &str = "package My::Util;\nuse My::Deep;\nour @EXPORT = qw(dflt);\n\
our @EXPORT_OK = qw(escape shout);\nour %EXPORT_TAGS = (all => [qw(escape)]);\n\
sub escape { 1 }\nsub dflt { 1 }\nsub hidden { 1 }\n1;\n";

fn imported_methods_index() -> crate::index::module_index::ModuleIndex {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "My::Deep", "package My::Deep;\nour @EXPORT = qw(shout);\nsub shout { 1 }\n1;\n");
    register_module(&idx, "My::Util", IMPORTED_METHODS_PRODUCER);
    register_module(&idx, "Importing", "package Importing;\nuse My::Util qw(escape);\nsub mine { 1 }\n1;\n");
    register_module(&idx, "Declaring", "package Declaring;\nsub escape { 1 }\n1;\n");
    idx
}

#[test]
fn a_method_call_runs_a_sub_its_class_imported() {
    let idx = imported_methods_index();
    let flagged = |header: &str| {
        let calls = "sub go { my $self = shift; $self->escape; $self->dflt; $self->shout; $self->hidden; $self->esc; return }\n";
        let src = format!("package K;\n{header}\nsub new {{ bless {{}}, shift }}\n{calls}1;\n");
        collect_diagnostics(&parse_analysis(&src), &idx, Default::default())
            .into_iter()
            .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "unresolved-method"))
            .filter_map(|d| d.message.split('\'').nth(1).map(str::to_string))
            .collect::<Vec<_>>()
    };
    assert_eq!(flagged("use My::Util qw(escape dflt);"), ["shout", "hidden", "esc"], "by name");
    assert_eq!(flagged("use My::Util qw(:all);"), ["dflt", "shout", "hidden", "esc"], "by tag");
    assert_eq!(flagged("use My::Util qw(shout);"), ["escape", "dflt", "hidden", "esc"], "taken from a third module");
    assert_eq!(flagged("use My::Util escape => { -as => 'esc' };"), ["escape", "dflt", "shout", "hidden"], "renamed");
    assert_eq!(flagged("use parent 'Importing';"), ["dflt", "shout", "hidden", "esc"], "by a parent class");
    // No file shows what the module makes; the `use` alone says the name exists.
    assert_eq!(flagged("use Not::Installed qw(escape);"), ["dflt", "shout", "hidden", "esc"], "unseen module");
}

#[test]
fn goto_def_on_an_imported_method_lands_on_the_sub_that_runs() {
    let idx = imported_methods_index();
    let lands = |header: &str, method: &str| {
        let src = format!("package K;\n{header}\nsub new {{ bless {{}}, shift }}\nsub go {{ my $self = shift; $self->{method}; return }}\n1;\n");
        let column = src.lines().nth(3).unwrap().find(&format!("->{method}")).unwrap() + 3;
        let uri = Url::parse("file:///consumer.pl").unwrap();
        let docs = crate::index::open_docs::OpenDocs::new();
        match find_definition(&docs, &parse_analysis(&src), Position { line: 3, character: column as u32 }, &uri, &idx) {
            Some(GotoDefinitionResponse::Scalar(l)) => {
                (l.uri.path().rsplit('/').next().unwrap().to_string(), l.range.start.line)
            }
            other => panic!("{header} {method}: {other:?}"),
        }
    };
    let util = ("perl_lsp_re_My_Util.pm".to_string(), 5);
    assert_eq!(lands("use My::Util qw(escape);", "escape"), util);
    assert_eq!(lands("use My::Util escape => { -as => 'esc' };", "esc"), util);
    assert_eq!(lands("use parent 'Importing';", "escape"), util);
    assert_eq!(lands("use My::Util qw(shout);", "shout"), ("perl_lsp_re_My_Deep.pm".to_string(), 2));
    // The class's import runs before the method it inherits, and is gone
    // from the class once something cleans it.
    let base = ("perl_lsp_re_Declaring.pm".to_string(), 1);
    for (header, answer) in [
        ("use parent 'Declaring'; use My::Util qw(escape);", &util),
        ("use parent 'Declaring'; use My::Util qw(:all);", &util),
        ("use parent 'Declaring'; use My::Util;", &base),
        ("use parent 'Importing', 'Declaring';", &util),
        ("use parent 'Declaring'; use namespace::autoclean; use My::Util qw(escape);", &base),
        ("use parent 'Declaring'; use namespace::autoclean (); use My::Util qw(escape);", &util),
        ("use parent 'Declaring'; use namespace::autoclean -except => 'escape'; use My::Util qw(escape);", &util),
        ("use parent 'Declaring'; use namespace::autoclean -except => [qw(other escape)]; use My::Util qw(escape);", &util),
        ("use parent 'Declaring'; use namespace::clean; use My::Util qw(escape);", &util),
        ("use parent 'Declaring'; use My::Util qw(escape); use namespace::clean;", &base),
        ("use parent 'Declaring'; use My::Util qw(escape dflt); use namespace::clean qw(dflt);", &util),
        ("use parent 'Declaring'; use My::Util qw(escape); no My::Util;", &util),
        // A word the module's lists don't hold may be an option of its `import`.
        ("use parent 'Declaring'; use My::Deep qw(escape);", &base),
    ] {
        assert_eq!(&lands(header, "escape"), answer, "{header}");
    }
}

#[test]
fn an_import_that_hides_an_inherited_method_is_flagged_at_its_word() {
    let idx = imported_methods_index();
    let flagged = |header: &str| {
        let src = format!("package K;\n{header}\nsub new {{ bless {{}}, shift }}\n1;\n");
        collect_diagnostics(&parse_analysis(&src), &idx, Default::default())
            .into_iter()
            .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "import-hides-method"))
            .map(|d| (src.lines().nth(1).unwrap()[d.range.start.character as usize..d.range.end.character as usize].to_string(), d.message))
            .collect::<Vec<_>>()
    };
    let says = "'escape' imported from My::Util hides the method Declaring::escape: calling it on K runs the import".to_string();
    assert_eq!(flagged("use parent 'Declaring'; use My::Util qw(dflt escape);"), [("escape".to_string(), says.clone())]);
    assert_eq!(flagged("use parent 'Declaring'; use My::Util qw(:all);"), [("use My::Util qw(:all);".to_string(), says)]);
    register_module(&idx, "My::Asked", "package My::Asked;\nsub escape { 1 }\nsub import {\n  my $to = caller;\n  if ($_[1]) { *{\"$to\\::escape\"} = \\&escape }\n}\n1;\n");
    for quiet in [
        "use My::Util qw(escape);",
        // Installed only when the `use` asks for it.
        "use parent 'Declaring'; use My::Asked;",
        "use parent 'Declaring'; use My::Util qw(dflt);",
        "use parent 'Declaring'; use namespace::autoclean; use My::Util qw(escape);",
        "use parent 'Declaring'; use My::Util qw(escape); sub escape { 2 }",
        // The parent's is an import too: a function in both, no method.
        "use parent 'Importing'; use My::Util qw(escape);",
    ] {
        assert_eq!(flagged(quiet), [], "{quiet}");
    }
}

/// Rex::Exporter leaves out what `-no` lists and brings the rest.
#[test]
fn a_name_rex_is_told_to_leave_out_hides_no_method() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "Rex::Commands", "package Rex::Commands;\nour @ISA = ('Rex::Exporter');\nour @EXPORT = qw(auth task);\nsub auth { 1 }\nsub task { 1 }\n1;\n");
    register_module(&idx, "Rex::Exporter", "package Rex::Exporter;\nsub import { }\n1;\n");
    register_module(&idx, "Box", "package Box;\nsub new { bless {}, shift }\nsub auth { 2 }\nsub task { 2 }\n1;\n");
    let said = |line: &str| {
        let src = format!("package VBox;\nuse parent 'Box';\n{line}\ntask(1);\nother(1);\n1;\n");
        collect_diagnostics(&parse_analysis(&src), &idx, Default::default())
            .into_iter()
            .map(|d| (match &d.code { Some(NumberOrString::String(c)) => c.clone(), _ => String::new() }, d.message.split('\'').nth(1).unwrap_or_default().to_string()))
            .collect::<Vec<_>>()
    };
    let other = ("unresolved-function".to_string(), "other".to_string());
    let hides = |name: &str| ("import-hides-method".to_string(), name.to_string());
    assert_eq!(said("use Rex::Commands;"), [other.clone(), hides("auth"), hides("task")]);
    assert_eq!(said("use Rex::Commands -no => [qw/auth/];"), [other]);
}

#[test]
fn a_call_of_an_imported_method_has_the_type_of_the_sub_that_runs() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "Txt", "package Txt;\nour @EXPORT_OK = qw(size);\nsub size { return { of => 'txt' } }\n1;\n");
    register_module(&idx, "Base", "package Base;\nsub size { return [1] }\n1;\n");
    register_module(&idx, "Kid", "package Kid;\nuse parent 'Base';\nuse Txt qw(size);\nsub new { bless {}, shift }\n1;\n");
    register_module(&idx, "Tidy", "package Tidy;\nuse parent 'Base';\nuse Txt qw(size);\nuse namespace::autoclean;\nsub new { bless {}, shift }\n1;\n");
    let ty = |class: &str| {
        let src = format!("package main;\nmy $x = {class}->new->size;\n$x;\n");
        let fa = parse_analysis(&src);
        crate::model::file_analysis::format_inferred_type(&fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: 2, column: 0 }), Some(&idx)).unwrap())
    };
    assert_eq!([ty("Kid"), ty("Tidy"), ty("Base")], ["{ of?: 'txt'|…, … }", "Sequence<Numeric|…, unknown…>", "Sequence<Numeric|…, unknown…>"]);
}

/// An operator on an object of a class another file declares runs the
/// overload that class has, inherited ones too.
#[test]
fn an_operator_on_an_object_from_another_file_runs_its_overload() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    // Each in the file its name loads: one that only opens a package proves
    // nothing of a call elsewhere (`stand_in_tests`).
    let module = |name: &str, src: &str| idx.register_workspace_module(format!("/w/lib/{name}.pm").into(), std::sync::Arc::new(parse_analysis(src)));
    module("Num", "package Num;\nuse overload '-' => sub { $_[0]->minus };\nsub new { bless {}, shift }\nsub minus { Diff->new }\nsub less { my ($self, $n) = @_; return $n - 1 }\n1;\n");
    module("Diff", "package Diff;\nsub new { bless {}, shift }\n1;\n");
    module("Kid", "package Kid;\nuse parent 'Num';\n1;\n");
    module("Orphan", "package Orphan;\nuse parent 'Not::Here';\nsub new { bless {}, shift }\n1;\n");
    let shown = |value: &str| {
        let fa = parse_analysis(&format!("package main;\nmy $x = {value};\n$x;\n"));
        let at = crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: 2, column: 0 });
        fa.inferred_type_via_bag_ctx("$x", at, Some(&idx)).map(|t| crate::model::file_analysis::format_inferred_type(&t))
    };
    for (value, answer) in [
        ("Num->new - 1", "Diff"),
        ("1 - Kid->new", "Diff"),
        ("Num->new->less(Kid->new)", "Diff"),
        ("Num->new->less(3)", "Numeric"),
        ("Diff->new - 1", "Numeric"),
        // A guess, shown as what the operator makes.
        ("Orphan->new - 1", "Numeric"),
    ] {
        assert_eq!(shown(value).as_deref(), Some(answer), "{value}");
    }
}

/// What an unknown operand gives may be an object, so a test for one is no
/// dead branch; on a plain number it is.
#[test]
fn a_test_for_an_object_an_operator_may_give_can_hold() {
    for (body, dead) in [
        ("my ($n) = @_; my $d = $n - 1; if (ref $d) { $d->go }", false),
        ("my $n = 3; my $d = $n - 1; if (ref $d) { $d->go }", true),
    ] {
        let fa = parse_analysis(&format!("package main;\nsub f {{ {body} }}\n1;\n"));
        let idx = crate::index::module_index::ModuleIndex::new_for_test();
        let warned = collect_diagnostics(&fa, &idx, Default::default())
            .into_iter()
            .any(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "never-runs"));
        assert_eq!(warned, dead, "{body}");
    }
}

/// `use overload 'int' => …` lists an operator, so `int($p)` is still Perl's.
/// `use Over 'length'` brings a sub, which runs instead.
#[test]
fn a_listed_word_replaces_perls_function_only_where_the_module_has_the_sub() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "overload", "package overload;\nsub import { OVERLOAD(caller) }\nsub OVERLOAD { }\n1;\n");
    register_module(&idx, "Over", "package Over;\nuse Exporter 'import';\nour @EXPORT_OK = qw(length keys);\nsub length { return 'long' }\nsub keys { return 'text' }\n1;\n");
    let gives = |line: &str, call: &str| {
        let fa = parse_analysis(&format!("{line}\nsub f {{ my ($p, %h) = @_; my $n = {call}; return $n }}\n"));
        fa.sub_return_type_at_arity_ctx("f", crate::model::witnesses::ArgCount::NoCall, Some(&idx))
    };
    let text = |t: &str| Some(InferredType::Text(t.into()));
    assert_eq!(gives("use overload 'int' => sub { 1 }, 'abs' => sub { 1 };", "int($p)"), Some(InferredType::Numeric));
    assert_eq!(gives("use overload 'int' => sub { 1 }, 'abs' => sub { 1 };", "abs $p"), Some(InferredType::Numeric));
    assert_eq!(gives("use overload 'keys' => sub { 1 };", "keys %h"), Some(InferredType::Numeric));
    assert_eq!(gives("use Over 'hex';", "hex($p)"), Some(InferredType::Numeric));
    assert_eq!(gives("use Over 'length';", "length($p)"), text("long"));
    assert_eq!(gives("use Over 'keys';", "keys %h"), text("text"));
    assert_eq!(gives("use NotInstalled 'length';", "length($p)"), None);
}

/// A field named `shift` leaves `shift` alone.
#[test]
fn a_field_named_shift_leaves_the_receiver_its_class() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "fields", "package fields;\nsub import { }\n1;\n");
    let fa = parse_analysis("package Day;\nuse fields qw(shift);\nsub me { my $self = shift; return $self }\nsub f { return Day->me }\n");
    let given = fa.sub_return_type_at_arity_ctx("f", crate::model::witnesses::ArgCount::NoCall, Some(&idx));
    assert_eq!(given.as_ref().and_then(|t| t.class_name()), Some("Day"));
}

/// Perl owns `int` there, so nothing renames it.
#[test]
fn an_operator_overload_names_makes_no_call_renameable() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    register_module(&idx, "overload", "package overload;\nsub import { }\n1;\n");
    let fa = parse_analysis("use overload 'int' => sub { 1 };\nmy $n = int(1.5);\n");
    assert!(fa.rename_kind_at(Point::new(1, 9), Some(&idx)).is_none());
}
