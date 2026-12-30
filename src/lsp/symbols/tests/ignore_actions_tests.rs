//! The quick fixes on an ignore, as the text they leave.

use super::*;
use crate::index::document::Document;

/// `source` after the fix offered for the one finding named `check` is
/// applied; `None` where none is offered.
fn fixed(source: &str, check: &str) -> Option<String> {
    let doc = Document::new(source.to_string(), None).unwrap();
    let index = ModuleIndex::new_for_test();
    let found = collect_diagnostics(&doc.analysis, &index, DiagnosticOptions::default());
    let named: Vec<Diagnostic> = found.into_iter().filter(|d| d.code == Some(NumberOrString::String(check.into()))).collect();
    assert_eq!(named.len(), 1, "one {check} in {source}");
    fix(&doc, &named)
}

fn fix(doc: &Document, diagnostics: &[Diagnostic]) -> Option<String> {
    let uri = Url::parse("file:///f").unwrap();
    let open = OpenText { uri: &uri, text: &doc.text, tree: &doc.tree, language: doc.language, analysis: &doc.analysis };
    let actions = ignore_actions(diagnostics, &open);
    let CodeActionOrCommand::CodeAction(action) = actions.first()? else { panic!("an edit: {actions:?}") };
    let edits = &action.edit.as_ref().unwrap().changes.as_ref().unwrap()[&uri];
    let [edit] = &edits[..] else { panic!("one edit: {edits:?}") };
    let byte = |p: Position| doc.text.split_inclusive('\n').take(p.line as usize).map(str::len).sum::<usize>() + p.character as usize;
    let mut text = doc.text.clone();
    text.replace_range(byte(edit.range.start)..byte(edit.range.end), &edit.new_text);
    Some(text)
}

#[test]
fn ignoring_a_finding_writes_a_line_above_its_statement() {
    assert_eq!(
        fixed("sub f {\n    print 1,\n        nowhere();\n}\n", "unresolved-function").unwrap(),
        "sub f {\n    # perl-lsp: ignore(unresolved-function)\n    print 1,\n        nowhere();\n}\n"
    );
}

#[test]
fn the_new_line_goes_above_another_tools_comment() {
    assert_eq!(
        fixed("my $x = 1;\n\n## no critic (Foo)\nnowhere();\n", "unresolved-function").unwrap(),
        "my $x = 1;\n\n# perl-lsp: ignore(unresolved-function)\n## no critic (Foo)\nnowhere();\n"
    );
}

#[test]
fn the_new_line_goes_below_a_shebang() {
    assert_eq!(
        fixed("#!/usr/bin/perl\nnowhere();\n", "unresolved-function").unwrap(),
        "#!/usr/bin/perl\n# perl-lsp: ignore(unresolved-function)\nnowhere();\n"
    );
}

#[test]
fn a_statement_on_its_blocks_line_takes_the_comment_only_where_it_would_cover_it() {
    assert_eq!(
        fixed("if (1) { nowhere(); }\n", "unresolved-function").unwrap(),
        "# perl-lsp: ignore(unresolved-function)\nif (1) { nowhere(); }\n"
    );
    assert_eq!(fixed("if (1) { nowhere();\n    print 1;\n}\n", "unresolved-function"), None);
}

#[test]
fn removing_a_spent_ignore_takes_its_line_with_it() {
    assert_eq!(fixed("my $x = 1;\n# perl-lsp: ignore(unresolved-function) old reason\nprint $x;\n", "unused-ignore").unwrap(), "my $x = 1;\nprint $x;\n");
}

#[test]
fn removing_a_spent_ignore_leaves_the_code_before_it() {
    assert_eq!(fixed("my $x = 1;   # perl-lsp: ignore(unresolved-function) why\n", "unused-ignore").unwrap(), "my $x = 1;\n");
}

#[test]
fn removing_a_spent_ignore_leaves_what_else_its_comment_says() {
    assert_eq!(
        fixed("my $x = 1; ## no critic (Foo) perl-lsp: ignore(unresolved-function)\n", "unused-ignore").unwrap(),
        "my $x = 1; ## no critic (Foo)\n"
    );
}

#[test]
fn removing_one_name_leaves_the_others() {
    assert_eq!(
        fixed("nowhere(); # perl-lsp: ignore(unresolved-method, unresolved-function) why\n", "unused-ignore").unwrap(),
        "nowhere(); # perl-lsp: ignore(unresolved-function) why\n"
    );
    assert_eq!(
        fixed("nowhere(); # perl-lsp: ignore(unresolved-function, unresolved-method) why\n", "unused-ignore").unwrap(),
        "nowhere(); # perl-lsp: ignore(unresolved-function) why\n"
    );
}

#[test]
fn another_servers_diagnostic_gets_no_fix() {
    let doc = Document::new("nowhere();\n".to_string(), None).unwrap();
    let theirs = Diagnostic { source: Some("perlcritic".into()), code: Some(NumberOrString::String("ProhibitFoo".into())), ..Default::default() };
    assert_eq!(fix(&doc, &[theirs]), None);
}

/// `unused-ignore` from a plugin is a finding like any other, not core's word
/// that an ignore is spent.
#[test]
fn a_plugins_finding_gets_the_ignore_fix_whatever_its_name() {
    let doc = Document::new("nowhere();\n".to_string(), None).unwrap();
    let plugins = Diagnostic {
        source: Some("perl-lsp/house".into()),
        code: Some(NumberOrString::String("unused-ignore".into())),
        ..Default::default()
    };
    assert_eq!(fix(&doc, &[plugins]).unwrap(), "# perl-lsp: ignore(unused-ignore)\nnowhere();\n");
}

#[cfg(feature = "php")]
#[test]
fn a_php_ignore_is_a_php_comment() {
    let registry = crate::build::language_driver::LanguageRegistry::compiled();
    let doc = Document::new_routed("<?php\nfunction f() {\n    g();\n}\n".to_string(), registry.for_id("php").unwrap(), None).unwrap();
    let ours = Diagnostic {
        range: Range { start: Position { line: 2, character: 4 }, end: Position { line: 2, character: 5 } },
        source: Some("perl-lsp".into()),
        code: Some(NumberOrString::String("resolved-by-widening".into())),
        ..Default::default()
    };
    assert_eq!(fix(&doc, &[ours]).unwrap(), "<?php\nfunction f() {\n    // perl-lsp: ignore(resolved-by-widening)\n    g();\n}\n");
}
