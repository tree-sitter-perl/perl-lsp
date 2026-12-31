//! Code actions (auto-import), unimported/qualified completion, doc-symbol + hover basics.

use crate::model::file_analysis::ObjectOf;
use super::*;

#[test]
fn test_code_action_from_diagnostic() {
    let source = "use Carp qw(croak);\ncarp('oops');\n";
    let analysis = parse_analysis(source);
    let uri = Url::parse("file:///test.pl").unwrap();

    // Simulate a HINT diagnostic with data (as collect_diagnostics would produce
    // if module_index had resolved Carp)
    let diag = Diagnostic {
        range: Range {
            start: Position {
                line: 1,
                character: 0,
            },
            end: Position {
                line: 1,
                character: 4,
            },
        },
        severity: Some(DiagnosticSeverity::HINT),
        code: Some(NumberOrString::String("unresolved-function".into())),
        source: Some("perl-lsp".into()),
        message: "'carp' is exported by Carp but not imported".into(),
        data: Some(serde_json::json!({"module": "Carp", "function": "carp"})),
        ..Default::default()
    };

    let actions = code_actions(&[diag], &analysis, &uri);
    assert_eq!(actions.len(), 1);
    if let CodeActionOrCommand::CodeAction(action) = &actions[0] {
        assert_eq!(action.title, "Import 'carp' from Carp");
        assert_eq!(action.kind, Some(CodeActionKind::QUICKFIX));
        assert_eq!(action.is_preferred, Some(true));

        // Verify the edit inserts " carp" at the qw close paren
        let edit = action.edit.as_ref().unwrap();
        let changes = edit.changes.as_ref().unwrap();
        let text_edits = changes.get(&uri).unwrap();
        assert_eq!(text_edits.len(), 1);
        assert_eq!(text_edits[0].new_text, " carp");
    } else {
        panic!("Expected CodeAction, got Command");
    }
}

#[test]
fn test_code_action_new_use_statement() {
    let source = "use strict;\nuse warnings;\nfrobnicate();\n";
    let analysis = parse_analysis(source);
    let uri = Url::parse("file:///test.pl").unwrap();

    let diag = Diagnostic {
        range: Range {
            start: Position {
                line: 2,
                character: 0,
            },
            end: Position {
                line: 2,
                character: 11,
            },
        },
        severity: Some(DiagnosticSeverity::HINT),
        code: Some(NumberOrString::String("unresolved-function".into())),
        source: Some("perl-lsp".into()),
        message: "'frobnicate' is exported by Some::Module (not yet imported)".into(),
        data: Some(serde_json::json!({
            "modules": ["Some::Module"],
            "function": "frobnicate",
        })),
        ..Default::default()
    };

    let actions = code_actions(&[diag], &analysis, &uri);
    assert_eq!(actions.len(), 1);
    if let CodeActionOrCommand::CodeAction(action) = &actions[0] {
        assert_eq!(action.title, "Add 'use Some::Module qw(frobnicate)'");
        assert_eq!(action.is_preferred, Some(true));
        let edit = action.edit.as_ref().unwrap();
        let changes = edit.changes.as_ref().unwrap();
        let text_edits = changes.get(&uri).unwrap();
        assert_eq!(text_edits[0].new_text, "use Some::Module qw(frobnicate);\n");
        // Inserted after last use statement (line 2)
        assert_eq!(text_edits[0].range.start.line, 2);
    } else {
        panic!("Expected CodeAction");
    }
}

#[test]
fn test_unimported_completion_with_auto_import() {
    let source = "use strict;\nuse warnings;\n\nfir\n";
    let analysis = parse_analysis(source);

    // Simulate a cached module that exports "first"
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    // Insert directly into cache for testing
    idx.insert_cache(
        "List::Util",
        Some(fake_cached(
            "/usr/lib/perl5/List/Util.pm",
            &[],
            &["first", "max", "min"],
        )),
    );

    let tree = crate::index::document::Document::new(source.to_string(), None)
        .unwrap()
        .tree;
    let items = completion_items_for_test(
        &analysis,
        &tree,
        source,
        Position {
            line: 3,
            character: 3,
        },
        &idx,
        None,
    );

    // Should find "first" from List::Util
    let first_item = items.iter().find(|i| i.label == "first");
    assert!(
        first_item.is_some(),
        "Should offer 'first' from unimported List::Util"
    );

    let first_item = first_item.unwrap();
    assert!(
        first_item.detail.as_ref().unwrap().contains("List::Util"),
        "Detail should mention the module"
    );
    assert!(
        first_item.detail.as_ref().unwrap().contains("auto-import"),
        "Detail should indicate auto-import"
    );

    // Should have additional text edit inserting `use List::Util qw(first);`
    let edits = first_item.additional_text_edits.as_ref().unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].new_text, "use List::Util qw(first);\n");
    // Should insert after the last use statement (line 2)
    assert_eq!(edits[0].range.start.line, 2);
}

#[test]
fn test_unimported_completion_skips_imported_modules() {
    // List::Util is already imported — its exports should NOT appear as unimported completions
    let source = "use List::Util qw(max);\nfir\n";
    let analysis = parse_analysis(source);

    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    idx.insert_cache(
        "List::Util",
        Some(fake_cached(
            "/usr/lib/perl5/List/Util.pm",
            &[],
            &["first", "max", "min"],
        )),
    );
    idx.insert_cache(
        "Scalar::Util",
        Some(fake_cached(
            "/usr/lib/perl5/Scalar/Util.pm",
            &[],
            &["blessed", "reftype"],
        )),
    );

    let tree = crate::index::document::Document::new(source.to_string(), None)
        .unwrap()
        .tree;
    let items = completion_items_for_test(
        &analysis,
        &tree,
        source,
        Position {
            line: 1,
            character: 3,
        },
        &idx,
        None,
    );

    // "first" should appear via imported_function_completions (auto-add to qw),
    // NOT via unimported_function_completions
    let first_items: Vec<_> = items.iter().filter(|i| i.label == "first").collect();
    assert!(!first_items.is_empty(), "Should offer 'first'");
    // It should come from the imported path (adds to qw) not unimported
    for item in &first_items {
        if let Some(ref detail) = item.detail {
            assert!(
                !detail.contains("auto-import") || detail.contains("List::Util"),
                "first should come from List::Util context"
            );
        }
    }

    // "blessed" should appear as unimported (Scalar::Util not imported)
    let blessed_item = items.iter().find(|i| i.label == "blessed");
    assert!(
        blessed_item.is_some(),
        "Should offer 'blessed' from unimported Scalar::Util"
    );
    let blessed_item = blessed_item.unwrap();
    assert!(blessed_item
        .detail
        .as_ref()
        .unwrap()
        .contains("Scalar::Util"));
    let edits = blessed_item.additional_text_edits.as_ref().unwrap();
    assert!(edits[0].new_text.contains("use Scalar::Util qw(blessed)"));
}

/// Regression: typing `Package::` should NOT trigger the global
/// workspace-symbol firehose. Mirrors the EM gold corpus fixture
/// `completion_package_colon` (the pre-fix flood was 263 items); the
/// fix narrows to the package's own subs.
///
/// Multi-segment package name (`Math::Util`) on purpose — earlier
/// drafts narrowed only single-segment names, so this case is the
/// load-bearing assertion. Fixture also threads a `use constant` +
/// const-folded call site so the case is realistic Perl and the
/// constant doesn't get mistaken for a package qualifier.
#[test]
fn test_qualified_path_completion_narrows_to_package() {
    let source = "\
package Math::Util;
use constant PI => 3.14159;
sub square    { my ($n) = @_; $n * $n }
sub cube      { my ($n) = @_; $n * $n * $n }
sub circle_area {
    my ($r) = @_;
    return PI * $r * $r;           # const-folded arg flows through
}
package main;
use constant TAU => Math::Util::PI() * 2;
my $sq   = Math::Util::s
";
    let analysis = parse_analysis(source);
    let module_index = ModuleIndex::new_for_test();
    module_index.set_workspace_root(None);
    // Seed an unrelated cross-file module so the workspace flood
    // would include it if the firehose were still firing.
    module_index.insert_cache(
        "Scalar::Util",
        Some(fake_cached(
            "/usr/lib/perl5/Scalar/Util.pm",
            &[],
            &["blessed", "reftype"],
        )),
    );

    let tree = crate::index::document::Document::new(source.to_string(), None)
        .unwrap()
        .tree;
    // Cursor at end of `Math::Util::s` on line 10 (0-indexed).
    // Line: `my $sq   = Math::Util::s` — cursor sits past the `s`.
    let line_text = source.lines().nth(10).unwrap();
    let cursor_col = line_text.len() as u32;
    let items = completion_items_for_test(
        &analysis,
        &tree,
        source,
        Position { line: 10, character: cursor_col },
        &module_index,
        None,
    );

    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"square"),
        "completion after `Math::Util::` should include `square`, got {:?}",
        labels,
    );
    assert!(
        labels.contains(&"cube"),
        "completion after `Math::Util::` should include `cube`, got {:?}",
        labels,
    );
    assert!(
        labels.contains(&"circle_area"),
        "completion after `Math::Util::` should include `circle_area` \
         (the const-folded sub), got {:?}",
        labels,
    );
    assert!(
        !labels.contains(&"blessed"),
        "completion after `Math::Util::` must NOT flood unrelated workspace \
         symbols (`blessed` is from Scalar::Util), got {:?}",
        labels,
    );
    // Tight bound — the 263-item flood is the bug we're regressing.
    // Allow some headroom for inherited / framework-synthesized
    // members but flag anything that grows past ~10× the package
    // size as a regression of the narrowing.
    assert!(
        items.len() <= 20,
        "completion after `Math::Util::` should narrow tightly to the package; \
         got {} items: {:?}",
        items.len(),
        labels,
    );
}

/// `Foo::<cursor>` should also offer the *sub-packages* nested
/// underneath, not just the methods on `Foo` itself. Typing `Mojo::`
/// expects to see `Util`, `Base`, `IOLoop` etc. alongside any methods
/// `Mojo` directly carries. Covers two sources of sub-packages —
/// in-file `package Foo::Bar` declarations AND cross-file modules
/// known to the resolver index — since either can be the right
/// answer in a real project.
#[test]
fn test_qualified_path_completion_offers_sub_packages() {
    let source = "\
package Math::Util;
sub square { my ($n) = @_; $n * $n }
package Math::Helpers;     # in-file sub-package, no module index entry
sub clamp { my ($x, $lo, $hi) = @_; $x }
package main;
my $x = Math::
";
    let analysis = parse_analysis(source);
    let module_index = ModuleIndex::new_for_test();
    module_index.set_workspace_root(None);
    // Cross-file sub-package: known via the workspace index, mirrors
    // the real "every package in its own .pm" project layout.
    module_index.insert_cache(
        "Math::Stats",
        Some(fake_cached("/usr/lib/perl5/Math/Stats.pm", &[], &["mean", "stddev"])),
    );
    // Unrelated module — must not bleed into Math:: results.
    module_index.insert_cache(
        "Scalar::Util",
        Some(fake_cached(
            "/usr/lib/perl5/Scalar/Util.pm",
            &[],
            &["blessed", "reftype"],
        )),
    );

    let tree = crate::index::document::Document::new(source.to_string(), None)
        .unwrap()
        .tree;
    // Cursor at end of `Math::` on the last source line.
    let last_line_idx = source.lines().count() as u32 - 1;
    let line_text = source.lines().last().unwrap();
    let items = completion_items_for_test(
        &analysis,
        &tree,
        source,
        Position { line: last_line_idx, character: line_text.len() as u32 },
        &module_index,
        None,
    );

    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"Util"),
        "`Math::` should offer in-file sub-package `Util`, got {:?}",
        labels,
    );
    assert!(
        labels.contains(&"Helpers"),
        "`Math::` should offer in-file sub-package `Helpers`, got {:?}",
        labels,
    );
    assert!(
        labels.contains(&"Stats"),
        "`Math::` should offer cross-file sub-package `Stats`, got {:?}",
        labels,
    );
    assert!(
        !labels.contains(&"Scalar::Util") && !labels.contains(&"blessed"),
        "`Math::` must NOT bleed unrelated workspace symbols, got {:?}",
        labels,
    );
    // Sub-packages carry SymbolKind::MODULE, subs carry FUNCTION —
    // sanity-check the kind so clients pick the right icon.
    for item in &items {
        if matches!(item.label.as_str(), "Util" | "Helpers" | "Stats") {
            assert_eq!(
                item.kind,
                Some(tower_lsp::lsp_types::CompletionItemKind::MODULE),
                "sub-package `{}` should be SymbolKind::MODULE",
                item.label,
            );
        }
    }
}

/// What accepting `label` at the `|` in `source` writes besides the name: the
/// row and text of each edit, or `None` when the list has no such row.
/// Installed: `Data::Printer` and `DBI`. In the project: `lib/Shop.pm`, which
/// also declares `Shop::Line`, and the script `bin/run.pl`, which declares
/// `Shop::Script`.
fn edits_on_accepting(source: &str, label: &str) -> Option<Vec<(u32, String)>> {
    let at = source.find('|').expect("a cursor");
    let source = source.replacen('|', "", 1);
    let (before, _) = source.split_at(at);
    let pos = Position {
        line: before.matches('\n').count() as u32,
        character: (at - before.rfind('\n').map_or(0, |i| i + 1)) as u32,
    };
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    idx.insert_cache("Data::Printer", Some(fake_cached("/usr/lib/perl5/Data/Printer.pm", &["p"], &[])));
    idx.insert_cache("DBI", Some(fake_cached("/usr/lib/perl5/DBI.pm", &[], &[])));
    for (path, text) in [
        ("/work/lib/Shop.pm", "package Shop;\nsub new { bless {}, shift }\npackage Shop::Line;\nsub new { bless {}, shift }\n1;\n"),
        ("/work/bin/run.pl", "package Shop::Script;\nsub go { 1 }\n"),
    ] {
        idx.insert_workspace_for_test(path.into(), parse_analysis(text));
    }
    let tree = crate::index::document::Document::new(source.clone(), None).unwrap().tree;
    let items = completion_items_for_test(&parse_analysis(&source), &tree, &source, pos, &idx, None);
    let item = items.into_iter().find(|i| i.label == label)?;
    Some(item.additional_text_edits.into_iter().flatten().map(|e| (e.range.start.line, e.new_text)).collect())
}

/// Accepting a class the file has not loaded writes its `use` under the last
/// one, whether it is typed from its first letter or after a `::`.
#[test]
fn accepting_a_class_writes_its_use_line() {
    let use_line = |line, module: &str| Some(vec![(line, format!("use {module};\n"))]);
    assert_eq!(edits_on_accepting("use strict;\n\nmy $p = Data::Pri|\n", "Printer"), use_line(1, "Data::Printer"));
    assert_eq!(edits_on_accepting("use strict;\n\nmy $d = DB|\n", "DBI"), use_line(1, "DBI"));
    assert_eq!(edits_on_accepting("use strict;\n\nmy $s = Sh|\n", "Shop"), use_line(1, "Shop"));
    assert_eq!(edits_on_accepting("use strict;\n\nsub f { return Data::Pri| }\n", "Printer"), use_line(1, "Data::Printer"));
    assert_eq!(edits_on_accepting("use strict;\n\nprint \"@{[ Data::Pri| ]}\";\n", "Printer"), use_line(1, "Data::Printer"));
}

/// `Shop::Line` lives in `Shop.pm`, so `use Shop;` is what loads it. No `use`
/// loads what a script declares: the drill names it, and writes nothing.
#[test]
fn a_class_is_loaded_by_the_module_whose_file_declares_it() {
    assert_eq!(edits_on_accepting("use strict;\nmy $l = Shop::Li|\n", "Line"), Some(vec![(1, "use Shop;\n".into())]));
    assert_eq!(edits_on_accepting("use Shop;\nmy $l = Shop::Li|\n", "Line"), Some(vec![]));
    assert_eq!(edits_on_accepting("use strict;\nmy $s = Shop::Scr|\n", "Script"), Some(vec![]));
    assert_eq!(edits_on_accepting("use strict;\nmy $s = Shop|\n", "Shop::Script"), None);
}

/// A namespace of more names than one list holds narrows by the word typed
/// after the `::`: the 200 names before `Zed` don't crowd it out.
#[test]
fn a_drill_into_a_large_namespace_narrows_as_it_is_typed() {
    let packages: String = (100..300).map(|i| format!("package Big::M{i};\n")).collect();
    let on_accepting_zed = |typed: &str| edits_on_accepting(&format!("{packages}package Big::Zed;\npackage main;\nBig::{typed}|\n"), "Zed");
    assert_eq!(on_accepting_zed(""), None);
    assert_eq!(on_accepting_zed("Z"), Some(vec![]));
}

/// A class the file already has is offered with nothing to add.
#[test]
fn accepting_a_loaded_class_writes_nothing() {
    for source in [
        "use Data::Printer;\nmy $p = Data::Pri|\n",
        "sub f { require Data::Printer; }\nmy $p = Data::Pri|\n",
        "package Kid;\nuse parent 'Data::Printer';\nmy $p = Data::Pri|\n",
        "package Data::Printer;\npackage main;\nmy $p = Data::Pri|\n",
    ] {
        assert_eq!(edits_on_accepting(source, "Printer"), Some(vec![]), "{source}");
    }
    assert_eq!(edits_on_accepting("use DBI;\nmy $d = DB|\n", "DBI"), Some(vec![]));
}

/// Where the name is text, or is being declared, there is nothing to load.
#[test]
fn a_class_name_outside_code_writes_nothing() {
    for source in [
        "use strict;\nmy $p = 'Data::Pri|';\n",
        "use strict;\n# see Data::Pri|\n",
        "use strict;\npackage Data::Pri|;\n",
    ] {
        assert_eq!(edits_on_accepting(source, "Printer"), Some(vec![]), "{source}");
    }
    assert_eq!(edits_on_accepting("use strict;\npackage DB|;\n", "DBI"), None);
}

/// The line goes above the cursor even on a file's first line, and never
/// into the body of a sub that has a `require` of its own.
#[test]
fn a_use_line_lands_above_the_cursor_at_file_level() {
    let at = |source: &str| edits_on_accepting(source, "Printer").unwrap().first().map(|(line, _)| *line);
    assert_eq!(at("my $p = Data::Pri|"), Some(0));
    assert_eq!(at("#!/usr/bin/perl\nmy $p = Data::Pri|\n"), Some(1));
    assert_eq!(at("package A;\nuse strict;\nsub f {\n    require Carp;\n    return Data::Pri|\n}\n"), Some(2));
    assert_eq!(at("package A;\nuse strict;\npackage B;\n\nmy $p = Data::Pri|\n"), Some(3));
}

/// Sibling case: the *package name itself* arrives via const-fold.
/// `my $pkg = 'Math::Util';` should let `$pkg->squ<cursor>` narrow
/// to `Math::Util`'s methods — but reaching that end-state needs the
/// witness bag to upgrade `$pkg` from `String` to `ClassName` when
/// it's used as a method invocant. That's a separate inference gap
/// (the QualifiedPath narrowing this PR ships handles the literal
/// `Foo::Bar::sub` syntactic form only). Marking ignored so the gap
/// is tracked rather than absorbed into this PR.
#[test]
#[ignore = "needs ClassName-from-string-invocant inference; tracked separately"]
fn test_const_folded_package_resolves_for_method_completion() {
    let source = "\
package Math::Util;
sub square    { my ($n) = @_; $n * $n }
sub cube      { my ($n) = @_; $n * $n * $n }
package main;
my $pkg = 'Math::Util';
$pkg->squ
";
    let analysis = parse_analysis(source);
    let module_index = ModuleIndex::new_for_test();
    module_index.set_workspace_root(None);

    let tree = crate::index::document::Document::new(source.to_string(), None)
        .unwrap()
        .tree;
    // Cursor sits past the `q` in `$pkg->squ`.
    let line_text = source.lines().nth(5).unwrap();
    let cursor_col = line_text.len() as u32;
    let items = completion_items_for_test(
        &analysis,
        &tree,
        source,
        Position { line: 5, character: cursor_col },
        &module_index,
        None,
    );

    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"square"),
        "method completion on const-folded `$pkg` (= 'Math::Util') \
         should offer `square`, got {:?}",
        labels,
    );
    assert!(
        labels.contains(&"cube"),
        "method completion on const-folded `$pkg` (= 'Math::Util') \
         should offer `cube`, got {:?}",
        labels,
    );
}

/// Native subs emit `DocumentSymbol.name` as the bare identifier —
/// the LSP `kind` enum carries the Function/Method distinction.
/// Pre-fix we stuffed `<sub> ` into the name, which collided with
/// the EM gold corpus' protocol-correct assertions.
#[test]
fn test_document_symbol_name_is_bare_identifier() {
    let source = "\
package Demo::Symbols;
sub alpha { return 1 }
sub beta  { my ($x) = @_; $x * 2 }
1;
";
    let analysis = parse_analysis(source);
    let names: Vec<String> = analysis
        .document_symbols()
        .iter()
        .flat_map(|sym| {
            let mut acc = vec![sym.name.clone()];
            for c in &sym.children {
                acc.push(c.name.clone());
            }
            acc
        })
        .collect();
    assert!(
        names.iter().any(|n| n == "alpha"),
        "expected bare 'alpha' in document symbols, got {:?}",
        names,
    );
    assert!(
        names.iter().any(|n| n == "beta"),
        "expected bare 'beta' in document symbols, got {:?}",
        names,
    );
    for n in &names {
        assert!(
            !n.starts_with("<sub>") && !n.starts_with("<method>"),
            "DocumentSymbol.name should not carry `<sub>`/`<method>` prefix (got {:?})",
            n,
        );
    }
}

/// Hover on a Perl builtin returns the seeded perlfunc.pod entry.
/// The full POD parse pipeline is exercised separately in the
/// builtins_pod unit tests; here we just confirm the wiring from
/// perl_hover → module_index.builtin_doc fires for builtin names.
#[test]
fn test_hover_on_builtin_uses_module_index() {
    let source = "push @items, 4;\n";
    let analysis = parse_analysis(source);
    let module_index = ModuleIndex::new_for_test();
    module_index.set_workspace_root(None);
    module_index.seed_builtin_for_test(
        "push",
        "```perl\npush ARRAY,LIST\n```\n\nAppends LIST to ARRAY.",
    );

    let _tree = crate::index::document::Document::new(source.to_string(), None)
        .unwrap()
        .tree;
    let files = crate::index::open_docs::OpenDocs::new();
    let idx: &dyn crate::model::file_analysis::CrossFileLookup = &module_index;
    let cs = crate::index::resolve::resolve(
        &files,
        &analysis,
        crate::index::open_docs::FileKey::Url(Url::parse("file:///test.pl").unwrap(), Default::default()),
        Point::new(0, 0),
        Some(idx),
        crate::index::resolve::OverrideScope::default(),
    )
    .with_source(source);
    let hover = perl_hover(&cs, &module_index, None).expect("expected hover on `push`");
    let text = match hover.contents {
        HoverContents::Markup(m) => m.value,
        _ => panic!("expected markdown hover"),
    };
    assert!(text.contains("push ARRAY,LIST"), "hover body missing: {text}");
    assert!(text.contains("Appends LIST"), "hover body missing: {text}");
}

/// Perl hover through the presenter, the way the server and `--batch` run it.
fn presenter_hover(source: &str, point: Point) -> Option<String> {
    let analysis = parse_analysis(source);
    let module_index = ModuleIndex::new_for_test();
    module_index.set_workspace_root(None);
    let files = crate::index::open_docs::OpenDocs::new();
    let idx: &dyn crate::model::file_analysis::CrossFileLookup = &module_index;
    let cs = crate::index::resolve::resolve(
        &files,
        &analysis,
        crate::index::open_docs::FileKey::Url(Url::parse("file:///test.pl").unwrap(), Default::default()),
        point,
        Some(idx),
        crate::index::resolve::OverrideScope::default(),
    )
    .with_source(source);
    let has_defs = !cs.definitions().is_empty();
    let hover = crate::lsp::symbols::perl_hover_markdown(&cs, &module_index, None);
    // Hover and goto-def answer one resolution: a hover without a
    // definition is a hover goto-def would refuse.
    if hover.is_some() {
        assert!(has_defs, "hover with no definition: {hover:?}");
    }
    hover
}

/// An untyped receiver has no class, so neither goto-def nor hover may
/// answer with whichever same-named sub the file happens to declare.
#[test]
fn test_hover_untyped_receiver_is_an_honest_miss() {
    let source = "package Foo;\nsub m { 1 }\npackage main;\nmy $x = external();\n$x->m();\n";
    let hover = presenter_hover(source, Point::new(4, 4));
    assert_eq!(hover, None);
}

/// A receiver whose class is known and lacks the method: the file's other
/// `m` is not a method `$b` can call.
#[test]
fn test_hover_known_receiver_without_the_method_is_an_honest_miss() {
    let source = "package Foo;\nsub m { 1 }\npackage Bar;\nsub new { bless {}, shift }\n\
package main;\nmy $b = Bar->new;\n$b->m();\n";
    let hover = presenter_hover(source, Point::new(6, 4));
    assert_eq!(hover, None);
}

/// A local package name still hovers, now through the set's candidate.
#[test]
fn test_hover_on_local_package_name() {
    let source = "package Foo;\nsub new { bless {}, shift }\npackage main;\nmy $f = Foo->new;\n";
    let hover = presenter_hover(source, Point::new(3, 8)).expect("hovers `Foo`");
    assert!(hover.contains("Foo"), "{hover}");
}

#[test]
fn test_code_action_multiple_exporters_not_preferred() {
    let source = "use strict;\nfirst();\n";
    let analysis = parse_analysis(source);
    let uri = Url::parse("file:///test.pl").unwrap();

    let diag = Diagnostic {
        range: Range {
            start: Position {
                line: 1,
                character: 0,
            },
            end: Position {
                line: 1,
                character: 5,
            },
        },
        severity: Some(DiagnosticSeverity::HINT),
        code: Some(NumberOrString::String("unresolved-function".into())),
        source: Some("perl-lsp".into()),
        message: "...".into(),
        data: Some(serde_json::json!({
            "modules": ["List::Util", "List::MoreUtils"],
            "function": "first",
        })),
        ..Default::default()
    };

    let actions = code_actions(&[diag], &analysis, &uri);
    assert_eq!(actions.len(), 2);
    // Neither should be preferred (ambiguous)
    for action in &actions {
        if let CodeActionOrCommand::CodeAction(a) = action {
            assert_eq!(a.is_preferred, Some(false));
        }
    }
}

#[test]
fn lexical_subs_complete_only_inside_their_block() {
    // `my sub helper` is callable only inside its declaring block, from
    // its declaration down — the grammar's `lexical` field marks it, the
    // builder stamps `SymbolDetail::Sub{lexical}`, and `complete_general`
    // gates on the declaring scope. File-wide subs stay file-wide.
    let source = "\
sub outer {
    my sub helper { return 42; }
    return helper();
}
sub plain { return 1; }
";
    let analysis = parse_analysis(source);
    let names_at = |row: usize, col: usize| -> Vec<String> {
        analysis
            .complete_general(tree_sitter::Point { row, column: col })
            .into_iter()
            .map(|c| c.label)
            .collect()
    };
    // Inside outer's block, after the decl: helper offered.
    let inside = names_at(2, 4);
    assert!(inside.iter().any(|n| n == "helper"), "in-scope: {inside:?}");
    // At file level (inside `plain`'s body): helper is NOT offered.
    let outside = names_at(4, 12);
    assert!(!outside.iter().any(|n| n == "helper"), "out-of-scope leak: {outside:?}");
    assert!(outside.iter().any(|n| n == "outer"), "file-wide subs stay: {outside:?}");
}

#[test]
fn lexical_methods_complete_with_amp_prefix_in_scope_only() {
    // `my method hidden` dispatches ONLY as `$invocant->&hidden` — the
    // member lane must offer it with the `&` prefix, never bare, and only
    // inside the declaring block from the decl down. The class-keyed MRO
    // walk excludes it (no by-name dispatch, invisible cross-file), and
    // the bare-identifier lane never offers a lexical method at all.
    let source = "\
use v5.40;
use experimental 'class';
class Widget {
    my method hidden { return 42 }
    method go { return $self->&hidden() }
}
";
    let analysis = parse_analysis(source);
    let at = tree_sitter::Point { row: 4, column: 31 };

    let amp: Vec<String> = analysis
        .complete_lexical_methods_at(at)
        .into_iter()
        .map(|c| {
            assert_eq!(c.insert_text.as_deref(), Some(c.label.as_str()));
            c.label
        })
        .collect();
    assert!(amp.iter().any(|n| n == "&hidden"), "in-scope &-lane: {amp:?}");
    // Outside the class block: nothing.
    let outside = analysis.complete_lexical_methods_at(tree_sitter::Point { row: 6, column: 0 });
    assert!(outside.is_empty(), "lexical method leaked out of scope: {outside:?}");

    // The class-keyed walk never offers it (bare `hidden` would not dispatch).
    let class_walk: Vec<String> = analysis
        .complete_methods_for_class("Widget", None)
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(!class_walk.iter().any(|n| n == "hidden"), "bare leak: {class_walk:?}");
    assert!(class_walk.iter().any(|n| n == "go"), "real methods stay: {class_walk:?}");

    // Bare-identifier lane: lexical METHODS have no bare-call spelling.
    let general: Vec<String> = analysis
        .complete_general(at)
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(!general.iter().any(|n| n == "hidden"), "bare-lane leak: {general:?}");
}

#[test]
fn perl_list_return_destructures_positionally() {
    // `return (A->new, B->new)` is a positional tuple (`list_expression` in
    // value position types as `Sequence`), so `my ($q, $a) = mk()` binds
    // each slot to its element (docs/adr/destructuring.md), and a slurpy
    // target takes the tail from its position on.
    let source = "\
package Queue; sub new { bless {}, shift }
package Agent; sub new { bless {}, shift }
package main;
sub mk { return (Queue->new, Agent->new); }
my ($q, $a) = mk();
my ($first, @rest) = mk();
";
    use crate::model::file_analysis::InferredType;
    let analysis = parse_analysis(source);
    let at = tree_sitter::Point { row: 5, column: 0 };
    assert_eq!(analysis.inferred_type_via_bag("$q", at), Some(InferredType::ClassName(ObjectOf::exactly("Queue"))));
    assert_eq!(analysis.inferred_type_via_bag("$a", at), Some(InferredType::ClassName(ObjectOf::exactly("Agent"))));
    let at2 = tree_sitter::Point { row: 6, column: 0 };
    assert_eq!(analysis.inferred_type_via_bag("$first", at2), Some(InferredType::ClassName(ObjectOf::exactly("Queue"))));
    let rest = analysis.inferred_type_via_bag("@rest", at2).expect("the tail");
    assert_eq!(crate::model::file_analysis::format_type_shape(&rest), "Sequence<Agent>");
}

/// A receiver's members rank by what they are, not by spelling: the
/// project's own before a dependency's (all local here), then a public name
/// before one the runtime calls before an internal one, then the nearer
/// class before the farther. Label order alone would lead with `DESTROY`,
/// then `_helper`.
#[test]
fn members_rank_by_role_then_depth_before_label() {
    let source = "\
package Base;
sub DESTROY { }
sub _helper { }
sub zeta { }
package Kid;
our @ISA = ('Base');
sub _own { }
sub alpha { }
";
    let analysis = parse_analysis(source);
    let mut items: Vec<CompletionItem> = analysis
        .complete_methods_for_class("Kid", None)
        .into_iter()
        .map(candidate_to_completion_item)
        .collect();
    items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    // What every class has comes last.
    assert_eq!(labels, ["alpha", "zeta", "DESTROY", "_own", "_helper", "DOES", "VERSION", "can", "import", "isa", "unimport"]);
}

/// A dependency's internal member waits for the typed word to name it; a
/// project's never does. Holding one back makes the list incomplete.
#[test]
fn a_dependencys_internal_member_waits_for_its_prefix() {
    use crate::model::file_analysis::{FileRole, MemberPlace, SymbolFlags as F};
    let member = |label: &str, declared: FileRole, flags: F| CompletionCandidate {
        label: label.into(),
        kind: FaSymKind::Method,
        is_static: false,
        detail: None,
        insert_text: None,
        sort_priority: 0,
        additional_edits: vec![],
        import_fact: None,
        display_override: None,
        member_rank: MemberPlace { declared, depth: 1 }.rank(flags),
    };
    let all = || {
        vec![
            member("_mine", FileRole::Workspace, F::INTERNAL),
            member("_theirs", FileRole::Dependency, F::INTERNAL),
            member("update", FileRole::Dependency, F::empty()),
            member("DESTROY", FileRole::Dependency, F::HOOK),
        ]
    };
    let labels = |c: &[CompletionCandidate]| c.iter().map(|c| c.label.clone()).collect::<Vec<_>>();
    for typed in ["", "u", "the"] {
        let mut c = all();
        assert!(hold_back_members(&mut c, typed), "{typed:?}");
        assert_eq!(labels(&c), ["_mine", "update", "DESTROY"], "{typed:?}");
    }
    for typed in ["_", "_th"] {
        let mut c = all();
        assert!(!hold_back_members(&mut c, typed), "{typed:?}");
        assert_eq!(c.len(), 4, "{typed:?}");
    }
}

/// A bare sigil offers Perl's own variables after the file's, but not where
/// it starts the name of a new lexical (`my $|`, `state ($a, $|`), which
/// none of them can be; `local $|` localizes one, so it keeps them.
#[test]
fn bare_sigil_offers_runtime_variables_except_in_a_new_lexical() {
    let labels_at = completion_labels_at;
    let use_site = labels_at("my $name = 1;\nprint $", 1, 7);
    for want in ["$name", "$_", "$0", "$ENV{}", "$ARGV[]"] {
        assert!(use_site.iter().any(|l| l == want), "{want} after $; got {use_site:?}");
    }
    let local = labels_at("local $", 0, 7);
    assert!(local.iter().any(|l| l == "$/"), "local $ keeps Perl's variables; got {local:?}");
    for (source, character) in [("my $", 4), ("state ($a, $", 12), ("my (  $", 7)] {
        let got = labels_at(source, 0, character);
        assert!(!got.iter().any(|l| l == "$_" || l == "$0"), "{source:?} names a new lexical; got {got:?}");
    }
}

/// A name typed after the sigil keeps the variable arm, runtime variables
/// included: `$E|` offers `$ENV{}`, `$AR|` offers `$ARGV` and `$ARGV[]`
/// and no function (`abs` cannot follow a `$`). `my $fo|` names a new
/// lexical, so it offers none of Perl's.
#[test]
fn typed_variable_name_offers_runtime_variables_and_no_functions() {
    let labels_at = completion_labels_at;
    let env = labels_at("print $E", 0, 8);
    assert!(env.iter().any(|l| l == "$ENV{}"), "$E: {env:?}");
    let argv = labels_at("my $y = $AR", 0, 11);
    for want in ["$ARGV", "$ARGV[]"] {
        assert!(argv.iter().any(|l| l == want), "{want} after $AR: {argv:?}");
    }
    assert!(!argv.iter().any(|l| l == "abs" || l == "accept"), "no functions after $: {argv:?}");
    let declaring = labels_at("my $fo", 0, 6);
    assert!(!declaring.iter().any(|l| l == "$_" || l == "$ENV{}"), "my $fo names a new lexical: {declaring:?}");
}

/// What accepting each item offered at the `|` in `source` leaves behind, as
/// (label, buffer): a replace range that misses what is typed (`v5.v5.36`)
/// shows in the buffer and nowhere in the label.
fn accepted_at_bar(source: &str) -> Vec<(String, String)> {
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    accepted_at_bar_with(&idx, source)
}

/// [`accepted_at_bar`] with the modules `idx` holds.
fn accepted_at_bar_with(idx: &ModuleIndex, source: &str) -> Vec<(String, String)> {
    let at = source.find('|').expect("a cursor mark");
    let source = source.replacen('|', "", 1);
    let before = &source[..at];
    let line = before.matches('\n').count() as u32;
    let character = (at - before.rfind('\n').map_or(0, |n| n + 1)) as u32;
    let analysis = parse_analysis(&source);
    let tree = crate::index::document::Document::new(source.clone(), None).unwrap().tree;
    let line_start = at - character as usize;
    completion_items_for_test(&analysis, &tree, &source, Position { line, character }, idx, None)
        .into_iter()
        .map(|item| {
            let (from, to, text) = match item.text_edit {
                Some(tower_lsp::lsp_types::CompletionTextEdit::Edit(e)) => {
                    assert_eq!((e.range.start.line, e.range.end.line), (line, line), "an edit on the cursor's line");
                    (line_start + e.range.start.character as usize, line_start + e.range.end.character as usize, e.new_text)
                }
                // With no range of its own, an item replaces the word typed.
                _ => {
                    let word = before.len() - before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').len();
                    (at - word, at, item.insert_text.unwrap_or_else(|| item.label.clone()))
                }
            };
            (item.label, format!("{}{}{}", &source[..from], text, &source[to..]))
        })
        .collect()
}

/// The buffer accepting `label` leaves, or what was offered instead.
#[track_caller]
fn accepting(source: &str, label: &str) -> String {
    let offered = accepted_at_bar(source);
    match offered.iter().find(|(l, _)| l == label) {
        Some((_, buffer)) => buffer.clone(),
        None => panic!("{label:?} not offered in {source:?}: {:?}", offered.iter().map(|(l, _)| l).collect::<Vec<_>>()),
    }
}

/// A pragma the interpreter implements exports no sub, so its import list
/// offers the words it takes, and no function: the whole word typed is
/// replaced, `:` and `::` included, and one written outside quotes gets them.
#[test]
fn a_pragmas_import_list_offers_the_words_it_takes() {
    for (source, label, want) in [
        ("use feature '|';", "signatures", "use feature 'signatures';"),
        ("use feature qw(say sta|);", "state", "use feature qw(say state);"),
        ("use feature ':5.|';", ":5.36", "use feature ':5.36';"),
        ("no warnings 'experimental::|';", "experimental::try", "no warnings 'experimental::try';"),
        ("use warnings FATAL => '|';", "uninitialized", "use warnings FATAL => 'uninitialized';"),
        ("no strict \"re|\";", "refs", "no strict \"refs\";"),
        ("no strict |;", "refs", "no strict 'refs';"),
        ("use builtin qw(tr|);", "trim", "use builtin qw(trim);"),
        ("use feature('sa|');", "say", "use feature('say');"),
        ("use experimental 'sig|", "signatures", "use experimental 'signatures"),
        ("use feature qw(\n    say\n    sig|\n);", "signatures", "use feature qw(\n    say\n    signatures\n);"),
    ] {
        assert_eq!(accepting(source, label), want, "{source:?}");
        assert!(!accepted_at_bar(source).iter().any(|(l, _)| l == "abs"), "{source:?} takes no function");
    }
    // Past the statement's end is not its list.
    assert!(!accepted_at_bar("use strict;|").iter().any(|(l, _)| l == "refs"));
}

/// The list of a loaded module that exports nothing takes what the module
/// makes of it, so it completes as any other code, on the line of the `use`
/// or below. One that exports names, its own or another module's, offers
/// those only.
#[test]
fn the_list_of_a_module_exporting_nothing_completes_as_code() {
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    idx.insert_cache("overload", Some(fake_cached("/usr/lib/perl5/overload.pm", &[], &[])));
    idx.insert_cache("constant", Some(fake_cached("/usr/lib/perl5/constant.pm", &[], &[])));
    idx.insert_cache("vars", Some(fake_cached("/usr/lib/perl5/vars.pm", &[], &[])));
    idx.insert_cache("Math::Stats", Some(fake_cached("/usr/lib/perl5/Math/Stats.pm", &[], &["mean", "stddev"])));
    let passing_on = "package Math::All;\nuse Math::Stats;\nour @EXPORT = (@Math::Stats::EXPORT, @Math::Stats::EXPORT_OK);\n1;\n";
    idx.insert_workspace_for_test("/work/lib/Math/All.pm".into(), parse_analysis(passing_on));
    let offered = |source: &str| accepted_at_bar_with(&idx, source).into_iter().map(|(l, _)| l).collect::<Vec<_>>();
    for source in [
        "use overload\n  '+' => 'add_|';\nsub add_all { }\n",
        "use overload '+' => 'add_|';\nsub add_all { }\n",
        "use overload qw(add_|);\nsub add_all { }\n",
        "use constant TOTAL => add_|;\nsub add_all { }\n",
    ] {
        assert!(offered(source).iter().any(|l| l == "add_all"), "{source:?}: {:?}", offered(source));
    }
    for source in ["our $FOOD;\nuse vars qw(\n  $FOO|\n);", "our $FOOD;\nuse vars qw($FOO|);"] {
        let labels = offered(source);
        assert!(labels.iter().any(|l| l == "$FOOD"), "{source:?}: {labels:?}");
        assert!(labels.iter().all(|l| l.starts_with('$')), "{source:?} takes a variable: {labels:?}");
    }
    for source in ["use Math::Stats 'me|';", "use Math::Stats qw(\n  me|\n);", "use Math::All 'me|';"] {
        assert_eq!(offered(source), ["mean", "stddev"], "{source:?}");
    }
}

/// A list says its module is loading only while it is looked for; the list of
/// one found nowhere completes as code.
#[test]
fn the_list_of_a_module_found_nowhere_completes_as_code() {
    let idx = ModuleIndex::new_for_test();
    let source = "use Not::Installed TOTAL => add_|;\nsub add_all { }\n";
    let offered = || accepted_at_bar_with(&idx, source).into_iter().map(|(l, _)| l).collect::<Vec<_>>();
    // The resolver answers nothing before it knows the workspace.
    assert_eq!(offered(), ["loading Not::Installed..."]);
    idx.set_workspace_root(None);
    idx.request(crate::build::dependency_map::Ask::Name("Not::Installed".into()));
    idx.wait_idle();
    assert!(offered().iter().any(|l| l == "add_all"), "{:?}", offered());
}

/// `use v5.|` offers the perls whose feature bundle it loads, the whole
/// number replaced; nothing typed offers them beside the modules.
#[test]
fn a_version_completes_after_use_no_and_require() {
    for (source, label, want) in [
        ("use v5.|;", "v5.36", "use v5.36;"),
        ("use v5.3|\nmy $x;", "v5.36", "use v5.36\nmy $x;"),
        ("no v5|;", "v5.10", "no v5.10;"),
        ("require v5.|1;", "v5.10", "require v5.10;"),
    ] {
        assert_eq!(accepting(source, label), want, "{source:?}");
        assert!(accepted_at_bar(source).iter().all(|(l, _)| l.starts_with("v5.")), "{source:?} takes a version only");
    }
    for source in ["use |", "use v|;"] {
        assert!(accepted_at_bar(source).iter().any(|(l, _)| l == "v5.36"), "{source:?}");
    }
    assert!(!accepted_at_bar("use Fo|;").iter().any(|(l, _)| l.starts_with("v5.")), "a module's name is no version");
}

/// A `=` that starts a line starts a POD command, in code and in POD.
#[test]
fn a_pod_command_completes_at_the_start_of_a_line() {
    for (source, label, want) in [
        ("my $x;\n\n=|\n", "=head1", "my $x;\n\n=head1\n"),
        ("=head1 A\n\n=it|\n\ntext\n", "=item", "=head1 A\n\n=item\n\ntext\n"),
        ("=he|ad1 A\n", "=head2", "=head2 A\n"),
    ] {
        assert_eq!(accepting(source, label), want, "{source:?}");
    }
    for source in ["my $x =|", "=head1 |", "=head1 A\n\n a =|\n"] {
        assert!(!accepted_at_bar(source).iter().any(|(l, _)| l == "=item"), "{source:?} is no command");
    }
}

/// `$^|` and `${^MA|}` name Perl's own caret variables and nothing else; the
/// accepted one replaces the sigil, the braces and what is typed.
#[test]
fn a_caret_completes_perls_own_caret_variables() {
    for (source, label, want) in [
        ("print $^|;", "$^W", "print $^W;"),
        ("print ${^|", "${^MATCH}", "print ${^MATCH}"),
        ("print ${^MA|};", "${^MATCH}", "print ${^MATCH};"),
        ("print ${^CAP|};", "${^CAPTURE}[]", "print ${^CAPTURE}[;"),
        ("my @c = @{^|};", "@{^CAPTURE}", "my @c = @{^CAPTURE};"),
        ("print \"${^PRE|}\";", "${^PREMATCH}", "print \"${^PREMATCH}\";"),
    ] {
        assert_eq!(accepting(source, label), want, "{source:?}");
        assert!(accepted_at_bar(source).iter().all(|(l, _)| l.contains('^')), "{source:?} takes a caret name only");
    }
    assert!(!accepted_at_bar("my $y = $x ^|").iter().any(|(l, _)| l == "$^W"), "xor is no sigil");
}

/// `next`, `last` and `redo` name a labelled statement around them, the
/// innermost first, and none outside their sub; `goto` also one beside them.
#[test]
fn a_jump_completes_the_labels_it_reaches() {
    let labels = |source: &str| accepted_at_bar(source).into_iter().map(|(l, _)| l).collect::<Vec<_>>();
    let nested = "OUTER: for my $x (1) {\n  INNER: while (1) { next |; }\n  AFTER: for (1) { }\n}\n";
    assert_eq!(labels(nested), ["INNER", "OUTER"]);
    assert_eq!(labels("BLOCK: {\n  last BL| if $x;\n}\n"), ["BLOCK"]);
    assert_eq!(labels("OUTER: for (1) {\n  redo |\n}\n"), ["OUTER"]);
    assert_eq!(labels("FOO: print 1;\nBAR: print 2;\ngoto |;\n"), ["FOO", "BAR"]);
    assert_eq!(accepting("OUTER: for (1) { last OU|; }", "OUTER"), "OUTER: for (1) { last OUTER; }");
    // No label to name: the jump's operand is any expression.
    for source in ["OUTER: for (1) { my $f = sub { for (1) { next | } } }", "for (1) { last | }"] {
        let offered = labels(source);
        assert!(!offered.iter().any(|l| l == "OUTER"), "{source:?}: {offered:?}");
        assert!(offered.iter().any(|l| l == "abs"), "{source:?}: {offered:?}");
    }
    assert!(!labels("OUTER: for (1) { $h->next |; }").iter().any(|l| l == "OUTER"), "a method, not the jump");
}

/// A call completes to classes where what it runs takes one, in quotes. The
/// package it is written in is offered where it does not inherit from the
/// class. Elsewhere a string is a string.
#[test]
fn an_argument_that_takes_a_class_offers_classes() {
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    idx.insert_cache("Shop::Base", Some(module_at("/w/lib/Shop/Base.pm", "Shop::Base")));
    let anywhere = &["Shop::Base", "Shop::Child", "Shop::Local"][..];
    let parent = &["Shop::Base", "Shop::Local"][..];
    for (line, offered) in [
        ("$x->isa('Shop::|');", anywhere),
        ("$x->isa('Shop::|", anywhere),
        ("$x->DOES(\"Shop::|\");", anywhere),
        ("UNIVERSAL::isa($x, 'Shop::|');", anywhere),
        ("UNIVERSAL::isa('Shop::|', 'Shop::Base');", &[]),
        ("$x->isa($y, 'Shop::|');", &[]),
        ("$x->can('Shop::|');", &[]),
        ("use Moo; extends 'Shop::|';", parent),
        ("use Moo; extends('Shop::|');", parent),
        ("use Moo; with 'Shop::Base', 'Shop::|';", parent),
        ("use Moo; with qw(Shop::Base Shop::|);", parent),
        ("use Moo::Role; with 'Shop::|';", parent),
        ("use Moo; with 'Shop::Base' => { -excludes => 'Shop::|' };", &[]),
        ("use Moo; has 'Shop::|';", &[]),
        ("with 'Shop::|';", &[]),
        // Mojo::Base loads no file for a class that has a `new` already.
        ("use Mojo::Base 'Shop::|';", parent),
    ] {
        let file = format!("package Shop::Local;\nsub new {{}}\npackage Shop::Child;\n{line}\n");
        let mut labels: Vec<String> = accepted_at_bar_with(&idx, &file).into_iter().map(|(label, _)| label).collect();
        labels.retain(|l| anywhere.contains(&l.as_str()));
        labels.sort();
        assert_eq!(labels, offered, "{line:?}");
    }
    let accepted = accepted_at_bar_with(&idx, "my $x;\n$x->isa('Shop::B|');\n");
    let base = accepted.iter().find(|(label, _)| label == "Shop::Base").expect("offered");
    assert_eq!(base.1, "my $x;\n$x->isa('Shop::Base');\n");
}

/// `use parent '|'` and `use base '|'` offer classes: the modules in reach,
/// and a package of this file where the pragma finds one it did not load,
/// which `parent` does only after `-norequire`. The package written in is no
/// parent of its own.
#[test]
fn a_parent_list_offers_classes() {
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    for (name, path) in [("Shop::Base", "/w/lib/Shop/Base.pm"), ("Store", "/w/lib/Store.pm")] {
        idx.insert_cache(name, Some(module_at(path, name)));
    }
    let file = |line: &str| format!("package Shop::Local;\nsub new {}\npackage Shop::Child;\n{line}\n", "{}");
    let at = |line: &str| accepted_at_bar_with(&idx, &file(line));
    for (line, offered) in [
        ("use parent 'Shop::|';", &["Shop::Base"][..]),
        ("use parent qw(Store Sh|);", &["Shop::Base"]),
        ("use base 'Shop::|';", &["Shop::Base", "Shop::Local"]),
        ("use parent -norequire, 'Shop::|';", &["Shop::Base", "Shop::Local"]),
        ("use parent qw(-norequire Shop::|);", &["Shop::Base", "Shop::Local"]),
        ("use parent -nor|", &["-norequire"]),
        ("use parent '|';", &["-norequire", "Shop::Base", "Store"]),
        ("use parent 'Store', '|';", &["Shop::Base", "Store"]),
        // A list on several lines, closed or not.
        ("use parent -norequire,\n  'Shop::|';", &["Shop::Base", "Shop::Local"]),
        ("use parent -norequire,\n  'Shop::|", &["Shop::Base", "Shop::Local"]),
        ("use parent qw(\n  Store\n  Shop::|\n);", &["Shop::Base"]),
        // `parent` reads its flag first in the list only.
        ("use parent 'Store', -norequire, 'Shop::|';", &["Shop::Base"]),
        ("use parent 'Store', -nor|;", &[]),
        ("use parent -|;", &["-norequire"]),
        ("use base '|';", &["Shop::Base", "Shop::Local", "Store"]),
        // One colon of a `::` typed.
        ("use parent 'Shop:|';", &["Shop::Base"]),
        ("use base qw(\n  Store\n  Shop:|\n);", &["Shop::Base", "Shop::Local"]),
        ("use base Shop:|;", &["Shop::Base", "Shop::Local"]),
        ("use parent -norequire, Shop:|", &["Shop::Base", "Shop::Local"]),
        // Past the list, any code: Perl's functions, every package of the file.
        ("use parent 'Store'; |", &["Shop::Child", "Shop::Local", "abs"]),
    ] {
        let mut labels: Vec<String> = at(line).into_iter().map(|(label, _)| label).collect();
        // The index also lists what the running perl has installed.
        labels.retain(|l| ["-norequire", "Shop::Base", "Shop::Child", "Shop::Local", "Store", "abs"].contains(&l.as_str()));
        labels.sort();
        assert_eq!(labels, offered, "{line:?}");
    }
    for (line, label, want) in [
        ("use parent 'Shop::B|';", "Shop::Base", "use parent 'Shop::Base';"),
        ("use parent 'Shop:|';", "Shop::Base", "use parent 'Shop::Base';"),
        ("use parent 'Shop:|", "Shop::Base", "use parent 'Shop::Base"),
        ("use parent 'Shop:|\nmy $x = 1;", "Shop::Base", "use parent 'Shop::Base\nmy $x = 1;"),
        ("use parent qw(Store Shop:|", "Shop::Base", "use parent qw(Store Shop::Base"),
        ("use parent Shop:|;", "Shop::Base", "use parent 'Shop::Base';"),
        ("use parent Shop:|\nif (1) { }", "Shop::Base", "use parent 'Shop::Base'\nif (1) { }"),
        ("use parent |;", "Store", "use parent 'Store';"),
        ("use parent -no|;", "-norequire", "use parent -norequire;"),
        ("use base qw(Store Shop::|);", "Shop::Base", "use base qw(Store Shop::Base);"),
        ("use parent('Shop::|');", "Shop::Base", "use parent('Shop::Base');"),
        ("use parent -|;", "-norequire", "use parent -norequire;"),
        ("use parent -no|\nmy $x = 1;", "-norequire", "use parent -norequire\nmy $x = 1;"),
        ("use parent -norequire,\n  Shop::B|;", "Shop::Base", "use parent -norequire,\n  'Shop::Base';"),
    ] {
        let accepted = at(line).into_iter().find(|(l, _)| l == label).map(|(_, buffer)| buffer);
        assert_eq!(accepted, Some(file(want)), "{line:?}");
    }
}

/// A module file declaring `package`.
fn module_at(path: &str, package: &str) -> std::sync::Arc<crate::index::module_index::CachedModule> {
    std::sync::Arc::new(crate::index::module_index::CachedModule::new(
        crate::util::canonical_path::CanonicalPath::resolve(std::path::PathBuf::from(path)),
        std::sync::Arc::new(parse_analysis(&format!("package {package};\nsub new {{}}\n1;\n"))),
    ))
}

/// Labels offered at `line:character` of `source`, against an empty index.
fn completion_labels_at(source: &str, line: u32, character: u32) -> Vec<String> {
    let analysis = parse_analysis(source);
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    let tree = crate::index::document::Document::new(source.to_string(), None)
        .unwrap()
        .tree;
    completion_items_for_test(&analysis, &tree, source, Position { line, character }, &idx, None)
        .into_iter()
        .map(|i| i.label)
        .collect()
}

/// Which of `ripple` (the class `f` is in) and `gust` (another one's)
/// completion offers at the end of `sub f { <written>`: both, where no
/// class is known for the receiver.
fn offered_in_pond(written: &str) -> Vec<String> {
    let line = format!("sub f {{ {written}");
    let src = format!("package Wind; sub gust {{ 1 }}\npackage Pond; sub ripple {{ 1 }}\n{line} }}\n1;\n");
    let mut labels = completion_labels_at(&src, 2, line.len() as u32);
    labels.retain(|l| l == "ripple" || l == "gust");
    labels.sort();
    labels
}

/// The receiver is read where it is written, before the `shift` itself has
/// taken the object.
#[test]
fn completion_after_a_first_shift_offers_the_objects_methods() {
    assert_eq!(offered_in_pond("shift->"), ["ripple"]);
}

#[test]
fn completion_on_the_front_slot_after_a_shift_knows_no_class() {
    assert_eq!(offered_in_pond("my $self = shift; $_[0]->"), ["gust", "ripple"]);
}

/// `pet->` offers what the sub's value answers: with two classes, the
/// methods both have.
#[test]
fn a_bareword_calls_methods_complete_from_the_value_it_returns() {
    let head = "package Cat;\nsub new { bless {}, shift }\nsub feed { 1 }\nsub purr { 1 }\n\
                package Dog;\nsub new { bless {}, shift }\nsub feed { 1 }\n\
                package main;\nsub pet { return $ENV{CAT} ? Cat->new : Dog->new }\n\
                sub maybe { return unless $ENV{CAT}; return Cat->new }\n";
    let offered = |call: &str| completion_labels_at(&format!("{head}{call}->\n"), 10, call.len() as u32 + 2);
    let pet = offered("pet");
    assert!(pet.iter().any(|l| l == "feed"), "{pet:?}");
    assert!(!pet.iter().any(|l| l == "purr"), "only one of the two has it: {pet:?}");
    let maybe = offered("maybe");
    assert!(maybe.iter().any(|l| l == "purr"), "{maybe:?}");
}

#[test]
fn test_framework_keywords_complete_in_granting_package() {
    // `use Moose` installs `has`/`extends`/... into the package: they
    // complete there like any imported name. Each is typed up to its
    // second letter: an empty index already offers more than the cap, so
    // the list is narrowed by the typed prefix.
    for keyword in ["has", "extends", "with", "around", "augment", "override"] {
        let labels = completion_labels_at(&format!("package Foo;\nuse Moose;\n{}\n", &keyword[..2]), 2, 2);
        assert!(labels.iter().any(|l| l == keyword), "{keyword} missing: {labels:?}");
    }

    // A role maker adds `requires`; Moo has no `augment`.
    let labels = completion_labels_at("package Foo;\nuse Moo::Role;\nre\n", 2, 2);
    assert!(labels.iter().any(|l| l == "requires"), "requires missing: {labels:?}");
    let labels = completion_labels_at("package Foo;\nuse Moo::Role;\nau\n", 2, 2);
    assert!(!labels.iter().any(|l| l == "augment"), "Moo has no augment: {labels:?}");
}

#[test]
fn test_framework_keywords_stay_in_their_package() {
    let labels = completion_labels_at("package Foo;\nuse Moose;\npackage Bar;\nha\n", 3, 2);
    assert!(!labels.iter().any(|l| l == "has"), "Bar never used Moose: {labels:?}");
}

#[test]
fn test_local_sub_shadows_framework_keyword() {
    let source = "package Foo;\nuse Moose;\nsub has { }\nha\n";
    let analysis = parse_analysis(source);
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    let tree = crate::index::document::Document::new(source.to_string(), None)
        .unwrap()
        .tree;
    let items = completion_items_for_test(&analysis, &tree, source, Position { line: 3, character: 2 }, &idx, None);
    let has: Vec<_> = items.iter().filter(|i| i.label == "has").collect();
    assert_eq!(has.len(), 1, "one `has`, the local sub: {has:?}");
    assert!(
        !has[0].detail.as_deref().unwrap_or_default().contains("keyword"),
        "the local sub wins: {has:?}"
    );
}

/// Hover on a keyword shows the section the cursor tier names; a name under
/// the cursor still answers first, so the file's own `DESTROY` shows itself.
#[test]
fn keyword_hover_shows_its_section_after_the_name_ladder() {
    let source = "package Foo;\nsub DESTROY { 1 }\nif ($x) { }\n";
    let hover_at = |point: Point| {
        let analysis = parse_analysis(source);
        let module_index = ModuleIndex::new_for_test();
        module_index.set_workspace_root(None);
        let files = crate::index::open_docs::OpenDocs::new();
        let idx: &dyn crate::model::file_analysis::CrossFileLookup = &module_index;
        let cs = crate::index::resolve::resolve(
            &files,
            &analysis,
            crate::index::open_docs::FileKey::Url(Url::parse("file:///test.pl").unwrap(), Default::default()),
            point,
            Some(idx),
            crate::index::resolve::OverrideScope::default(),
        )
        .with_source(source);
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(source, None).unwrap();
        let syntax = crate::lsp::cursor_slot::syntax_doc_at(&tree, source, point, "perl");
        crate::lsp::symbols::perl_hover_markdown(&cs, &module_index, syntax)
    };
    let keyword = hover_at(Point::new(2, 0)).expect("hover on `if`");
    assert!(keyword.starts_with("### Compound Statements") && keyword.contains("*from perlsyn.pod (perl "), "{keyword}");
    let own = hover_at(Point::new(1, 6)).expect("hover on the file's DESTROY");
    assert!(!own.contains("### Destructors"), "{own}");
}

/// A keyword binds through its import row like any imported name: hover
/// names the module whose `use` installed it, and goto-def lands on that
/// `use` when the module declares no sub of the name.
#[test]
fn test_framework_keyword_hover_and_goto_def_reach_its_use() {
    let source = "package Foo;\nuse Moo;\nhas name => (is => 'ro');\n";
    let analysis = parse_analysis(source);
    let module_index = ModuleIndex::new_for_test();
    module_index.set_workspace_root(None);
    module_index.register_workspace_module(
        std::path::PathBuf::from("/tmp/perl_lsp_keyword_Moo.pm"),
        std::sync::Arc::new(parse_analysis("package Moo;\nsub import { }\n1;\n")),
    );
    let files = crate::index::open_docs::OpenDocs::new();
    let idx: &dyn crate::model::file_analysis::CrossFileLookup = &module_index;
    let uri = Url::parse("file:///keyword.pm").unwrap();
    let cs = crate::index::resolve::resolve(
        &files,
        &analysis,
        crate::index::open_docs::FileKey::Url(uri, Default::default()),
        Point::new(2, 1),
        Some(idx),
        crate::index::resolve::OverrideScope::default(),
    )
    .with_source(source);
    let hover = perl_hover(&cs, &module_index, None).expect("hover on `has`");
    let text = match hover.contents {
        HoverContents::Markup(m) => m.value,
        _ => panic!("expected markdown hover"),
    };
    assert!(text.contains("`Moo`"), "hover names the installing module: {text}");
    let rows: Vec<u32> = cs.definitions().iter().map(|d| d.span.start.row as u32).collect();
    assert_eq!(rows, vec![1], "goto-def lands on `use Moo;`");
}

/// The labels a completion at the end of `source`'s last line leads with:
/// the variables, in the order a client sorts them.
fn variables_ranked_at_end(source: &str, idx: &ModuleIndex) -> Vec<String> {
    let analysis = parse_analysis(source);
    let tree = crate::index::document::Document::new(source.to_string(), None).unwrap().tree;
    let line = source.lines().count() as u32 - 1;
    let character = source.lines().last().unwrap().len() as u32 - 2; // before `);`
    let mut items = completion_items_for_test(&analysis, &tree, source, Position { line, character }, idx, None);
    items.retain(|i| ["$v", "@v", "%v"].iter().any(|v| i.label.starts_with(v)));
    items.sort_by_key(|i| i.sort_text.clone());
    items.into_iter().map(|i| i.label).collect()
}

#[test]
fn an_argument_ranks_what_suits_the_parameter() {
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    let takes = |param: &str, vars: &str| {
        let src = format!(
            "package Pet;\nsub new {{ bless {{}}, shift }}\npackage Dog;\nour @ISA = ('Pet');\npackage Rock;\nsub new {{ bless {{}}, shift }}\npackage main;\nsub take {{ my ($p) = @_; $p = {param}; return $p }}\n{vars}\ntake();"
        );
        variables_ranked_at_end(&src, &idx)
    };
    // A class under the one expected is one of it; the other way is not.
    assert_eq!(takes("Pet->new", "my $v1 = Rock->new; my $v2 = Dog->new; my $v3 = Pet->new;"), ["$v2", "$v3", "$v1"]);
    assert_eq!(takes("Dog->new", "my $v1 = Pet->new; my $v2 = Dog->new;"), ["$v2", "$v1"]);
    // What is known of a reference's inside leaves it that kind of
    // reference; a hash or an array itself is none, it spreads into the call.
    let kinds = "my $v1 = 'x'; my $v2 = { a => 1 }; my $v3 = {}; my $v4 = [1, 2]; my $v5 = []; my $v6 = sub { 1 }; my %v7 = (a => 1); my @v8 = (1, 2);";
    let first = |use_of_p: &str, n: usize| {
        let src = format!("sub take {{ my ($p) = @_; {use_of_p}; return 1 }}\n{kinds}\ntake();");
        let mut ranked = variables_ranked_at_end(&src, &idx);
        ranked.truncate(n);
        ranked
    };
    assert_eq!(first("$p->{a}", 3), ["$v2", "$v3", "$v1"]);
    assert_eq!(first("$p->[0]", 3), ["$v4", "$v5", "$v1"]);
    assert_eq!(first("$p->(1)", 2), ["$v6", "$v1"]);
    // A value that may be undef is still what the slot is for.
    assert_eq!(takes("Pet->new", "my $v1 = Rock->new; my $v2 = $ENV{X} ? Pet->new : undef;"), ["$v2", "$v1"]);
}

#[test]
fn an_argument_to_another_files_sub_ranks_what_suits_it() {
    let idx = ModuleIndex::new_for_test();
    idx.set_workspace_root(None);
    let src = "package Shop;\nuse Exporter 'import';\nour @EXPORT_OK = ('charge');\nsub charge { my ($total) = @_; $total = 5; return $total }\n1;\n";
    idx.insert_cache(
        "Shop",
        Some(std::sync::Arc::new(crate::index::module_index::CachedModule::new(
            crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/fake/Shop.pm")),
            std::sync::Arc::new(parse_analysis(src)),
        ))),
    );
    let ranked = variables_ranked_at_end("use Shop qw(charge);\nmy $v1 = 'x';\nmy $v2 = 3;\ncharge();", &idx);
    assert_eq!(ranked, ["$v2", "$v1"]);
}

#[test]
fn an_arrow_offers_the_dereferences_its_value_takes() {
    let snippets = |value: &str| {
        let src = format!("my $r = {value};\n$r->\n");
        let mut labels = completion_labels_at(&src, 1, 4);
        labels.retain(|l| ["[index]", "{key}", "(args)"].contains(&l.as_str()));
        labels
    };
    assert_eq!(snippets("[1, 2]"), ["[index]"]);
    assert_eq!(snippets("{ a => 1 }"), ["{key}"]);
    assert_eq!(snippets("sub { 1 }"), ["(args)"]);
    assert_eq!(snippets("$ENV{X} ? [1] : undef"), ["[index]"]);
    assert_eq!(snippets("$ENV{X} ? [1] : { a => 1 }").len(), 2);
    assert!(snippets("Foo->new").is_empty());
}
