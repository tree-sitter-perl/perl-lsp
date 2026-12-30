//! Bodiless declarations (`sub NAME;`): a bodied definition of the name is
//! what every verb answers with; the declaration answers when none exists.

use super::*;

const SRC: &str = "\
package P;
sub foo;
sub foo { my ($x) = @_; $x }
sub fwd($$);
sub AUTOLOAD { 1 }
sub run { foo(1); fwd(1, 2); }
";

fn parsed(src: &str) -> (tree_sitter::Tree, FileAnalysis) {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    (tree, fa)
}

fn pos_of(src: &str, needle: &str, offset: usize) -> Position {
    let byte = src.find(needle).expect("needle present") + offset;
    let prefix = &src[..byte];
    Position {
        line: prefix.matches('\n').count() as u32,
        character: (byte - prefix.rfind('\n').map(|i| i + 1).unwrap_or(0)) as u32,
    }
}

fn uri() -> Url {
    Url::parse("file:///test/origin.pl").unwrap()
}

fn hover_at(docs: &crate::index::open_docs::OpenDocs, fa: &FileAnalysis, src: &str, pos: Position, idx: &ModuleIndex) -> String {
    let cs = crate::index::resolve::resolve(
        docs,
        fa,
        crate::index::open_docs::FileKey::Url(uri(), Default::default()),
        position_to_point(pos),
        Some(idx),
        crate::index::resolve::OverrideScope::default(),
    )
    .with_source(src);
    crate::lsp::symbols::perl_hover_markdown(&cs, idx, None).expect("hover")
}

#[test]
fn outline_lists_a_declared_and_defined_sub_once() {
    let (_, fa) = parsed(SRC);
    let rows = |name: &str| -> Vec<u32> {
        fn walk(syms: &[DocumentSymbol], name: &str, out: &mut Vec<u32>) {
            for s in syms {
                if s.name == name {
                    out.push(s.selection_range.start.line);
                }
                walk(s.children.as_deref().unwrap_or(&[]), name, out);
            }
        }
        let mut out = Vec::new();
        walk(&extract_symbols(&fa), name, &mut out);
        out
    };
    assert_eq!(rows("foo"), vec![2], "the definition, not the declaration");
    assert_eq!(rows("fwd"), vec![3], "a declaration with no definition is listed");
}

#[test]
fn goto_def_prefers_the_bodied_definition() {
    let (_, fa) = parsed(SRC);
    let idx = ModuleIndex::new_for_test();
    let land = |needle: &str| match find_definition(&crate::index::open_docs::OpenDocs::new(), &fa, pos_of(SRC, needle, 0), &uri(), &idx) {
        Some(GotoDefinitionResponse::Scalar(loc)) => loc.range.start.line,
        other => panic!("expected one landing for {needle}, got {other:?}"),
    };
    assert_eq!(land("foo(1)"), 2);
    assert_eq!(land("fwd(1"), 3, "the declaration is all there is");
}

#[test]
fn goto_def_from_a_declaration_lands_on_its_definition() {
    let (_, fa) = parsed(SRC);
    let idx = ModuleIndex::new_for_test();
    let lands = |needle: &str| -> Vec<u32> {
        match find_definition(&crate::index::open_docs::OpenDocs::new(), &fa, pos_of(SRC, needle, 4), &uri(), &idx) {
            Some(GotoDefinitionResponse::Scalar(loc)) => vec![loc.range.start.line],
            Some(GotoDefinitionResponse::Array(locs)) => locs.iter().map(|l| l.range.start.line).collect(),
            other => panic!("expected a landing for {needle}, got {other:?}"),
        }
    };
    assert_eq!(lands("sub foo;")[0], 2, "the definition first");
    assert_eq!(lands("sub fwd("), vec![3], "a declaration nothing defines answers alone");
}

#[test]
fn hover_presents_the_definition() {
    let (_, fa) = parsed(SRC);
    let idx = ModuleIndex::new_for_test();
    let md = fa.hover_info(position_to_point(pos_of(SRC, "foo(1)", 0)), SRC, Some(&idx)).expect("hover");
    assert!(md.contains("$x"), "the bodied definition's params: {md}");
}

#[test]
fn completion_offers_a_declared_and_defined_sub_once() {
    let src = format!("{SRC}fo");
    let (tree, fa) = parsed(&src);
    let idx = ModuleIndex::new_for_test();
    let pos = pos_of(&src, "\nfo", 3);
    let items = crate::lsp::symbols::completion::completion_items_for_test(&fa, &tree, &src, pos, &idx, None);
    let foos = items.iter().filter(|i| i.label == "foo").count();
    assert_eq!(foos, 1, "{:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>());
}

#[test]
fn signature_help_shows_a_declarations_prototype() {
    let (tree, fa) = parsed(SRC);
    let idx = ModuleIndex::new_for_test();
    let sig = signature_help(&fa, &tree, SRC, pos_of(SRC, "fwd(1, 2)", 7), &idx, None, None).expect("sig help");
    assert_eq!(sig.signatures[0].label, "fwd($, $)", "the prototype's slots");
    assert_eq!(sig.active_parameter, Some(1));
}

/// A definition in any file is what a name lands on, whichever file sorts
/// first; a declaration answers for a name nothing defines.
#[test]
fn a_definition_in_another_file_answers_before_a_declaration() {
    let idx = ModuleIndex::new_for_test();
    for (path, src) in [
        ("/w/A.pm", "package Q;\nsub foo;\nsub stop;\nsub bar { 1 }\n1;\n"),
        ("/w/B.pm", "package R;\nsub baz { 1 }\n1;\n"),
        ("/w/Y.pm", "package R;\nsub baz;\nsub only;\n1;\n"),
        ("/w/Z.pm", "package Q;\nsub foo { 'z' }\nsub stop { die }\n1;\n"),
    ] {
        idx.register_workspace_module(path.into(), std::sync::Arc::new(parsed(src).1));
    }
    let (_, asker) = parsed("1;\n");
    let home = |at: &crate::model::file_analysis::Declared| at.module.path.to_str().unwrap().to_string();
    for (package, name, file) in [("Q", "foo", "/w/Z.pm"), ("R", "baz", "/w/B.pm"), ("R", "only", "/w/Y.pm")] {
        let called = crate::model::file_analysis::declaration_of(&idx, package, name).expect("declared");
        assert_eq!(home(&called), file, "{package}::{name}()");
        match asker.resolve_method_in_ancestors(package, name, Some(&idx)) {
            Some(crate::model::file_analysis::MethodResolution::CrossFile { at: Some(at), .. }) => assert_eq!(home(&at), file, "{package}->{name}"),
            other => panic!("{package}->{name}: {other:?}"),
        }
    }
    let returns = asker.find_method_return_type("Q", "foo", Some(&idx), None);
    assert_eq!(returns, Some(InferredType::text("z")), "a declaration leaves another file's return as it is");
    let (_, beside) = parsed("package Q;\nsub foo;\nmy $v = foo();\n1;\n");
    let v = beside.variable_type_whole("$v", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(3, 0)), Some(&idx));
    assert_eq!(v, Some(InferredType::text("z")), "a call beside the declaration runs the other file's body");
    let ends = idx.member_ends("Q", "stop");
    assert_eq!(ends, crate::model::file_analysis::MemberEnds::Declared(crate::model::witnesses::Ends::UNWINDS), "nor does it say that a call comes back");
}

/// A sub this file only declares, defined by a module it imports from or by
/// another file of its package: every verb answers with the definition.
#[test]
fn a_call_beside_a_declaration_answers_with_another_files_definition() {
    let idx = ModuleIndex::new_for_test();
    for (path, src) in [
        ("/w/Q.pm", "package Q;\nuse Exporter 'import';\nour @EXPORT_OK = ('imp');\nsub imp { my ($alpha) = @_; 'q' }\n1;\n"),
        ("/w/P2.pm", "package P;\nsub far { my ($beta) = @_; 'p' }\n1;\n"),
    ] {
        idx.register_workspace_module(path.into(), std::sync::Arc::new(parsed(src).1));
    }
    let src = "package P;\nsub imp;\nsub far;\nuse Q qw(imp);\nimp(1);\nfar(2);\n1;\n";
    let (tree, fa) = parsed(src);
    for (call, declared, param, file, line) in [("imp(1", "sub imp", "$alpha", "file:///w/Q.pm", 3), ("far(2", "sub far", "$beta", "file:///w/P2.pm", 1)] {
        for (needle, offset) in [(call, 0), (declared, 4)] {
            let landing = match find_definition(&crate::index::open_docs::OpenDocs::new(), &fa, pos_of(src, needle, offset), &uri(), &idx) {
                Some(GotoDefinitionResponse::Scalar(loc)) => loc,
                Some(GotoDefinitionResponse::Array(locs)) => locs[0].clone(),
                other => panic!("no landing for {needle}: {other:?}"),
            };
            assert_eq!((landing.uri.as_str(), landing.range.start.line), (file, line), "definition from {needle}");
        }
        let sig = signature_help(&fa, &tree, src, pos_of(src, call, 4), &idx, None, None).expect("signature help");
        assert_eq!(sig.signatures[0].label, format!("{}({param})", &call[..3]));
        let md = hover_at(&crate::index::open_docs::OpenDocs::new(), &fa, src, pos_of(src, call, 0), &idx);
        assert!(md.contains(param), "hover on {call}: {md}");
    }
}

/// Hover on a call of another file's sub writes the prototype it states:
/// alone where the sub names no parameters, beside them where it does.
#[test]
fn hover_shows_another_files_prototype() {
    let idx = ModuleIndex::new_for_test();
    let lib = "package L;\nsub first(&@);\nsub top(\\@) { my ($list) = @_; 1 }\nsub none :prototype() { 1 }\nsub plain { my ($x) = @_; 1 }\n1;\n";
    idx.register_workspace_module("/w/L.pm".into(), std::sync::Arc::new(parsed(lib).1));
    let src = "use L;\nL::first(1);\nL::top(1);\nL::none();\nL::plain(1);\nL->first;\n";
    let (_, fa) = parsed(src);
    let docs = crate::index::open_docs::OpenDocs::new();
    for (needle, offset, shown) in [
        ("L::first", 4, "sub first(&@)"),
        ("L::top", 4, "sub top :prototype(\\@) ($list)"),
        ("L::none", 4, "sub none()"),
        ("L::plain", 4, "sub plain($x)"),
        ("L->first", 4, "sub first(&@)"),
    ] {
        let md = hover_at(&docs, &fa, src, pos_of(src, needle, offset), &idx);
        assert!(md.contains(shown), "{needle}: {md}");
    }
}
