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
    let sig = signature_help(&fa, &tree, SRC, pos_of(SRC, "fwd(1, 2)", 7), &idx).expect("sig help");
    assert_eq!(sig.signatures[0].label, "fwd($, $)", "the prototype's slots");
    assert_eq!(sig.active_parameter, Some(1));
}

#[test]
fn a_declaration_is_not_an_overload_of_its_definition() {
    let (_, fa) = parsed(SRC);
    let info = fa.sub_info_view("foo").expect("foo is a sub");
    assert_eq!(info.param_counts(), vec![1], "the definition alone, not the declaration beside it");
    let fwd = fa.sub_info_view("fwd").expect("a declaration alone still answers");
    assert_eq!(fwd.param_counts(), vec![0]);
}
