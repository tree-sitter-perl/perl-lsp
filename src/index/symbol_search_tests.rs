use super::*;
use crate::model::file_analysis::Residency;
use std::sync::Arc;

fn build(src: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(src, None).unwrap();
    crate::build::builder::build(&tree, src.as_bytes())
}

/// Each callable hit as `name file-stem:row`.
fn found(query: &str, open: &OpenDocs, idx: &ModuleIndex) -> Vec<String> {
    let mut out: Vec<String> = search(query, open, idx, |h| matches!(h.kind, SymKind::Sub | SymKind::Method))
        .symbols
        .iter()
        .map(|h| {
            let stem = h.file.canonical_path().and_then(|p| p.file_stem()).unwrap().to_string_lossy().into_owned();
            format!("{} {stem}:{}", h.name, h.span.start.row)
        })
        .collect();
    out.sort();
    out
}

/// An accessor's getter and fluent writer share a place and are one hit; the
/// same name declared at another place is a hit of its own.
#[test]
fn two_symbols_at_one_place_are_one_hit() {
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module("/w/A.pm".into(), Arc::new(build("package A;\nuse Mojo::Base -base;\nhas 'connect_timeout';\n1;\n")));
    idx.register_workspace_module("/w/B.pm".into(), Arc::new(build("package B;\n\nsub Connect_Timeout { 1 }\n1;\n")));
    assert_eq!(found("t_TIMEOUT", &OpenDocs::new(), &idx), ["Connect_Timeout B:2", "connect_timeout A:2"]);
}

/// A bodiless declaration is found only where the project defines the sub
/// nowhere, whether the definition is in memory or in a stored row, and an
/// open document answers for its file.
#[test]
fn a_declaration_gives_way_to_a_definition_in_memory_or_stored() {
    let db = std::env::temp_dir().join(format!("symbol-search-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db);
    let conn = rusqlite::Connection::open(&db).unwrap();
    crate::index::module_cache::init_schema(&conn).unwrap();

    let idx = ModuleIndex::new_for_test();
    let decls = "package P;\nsub hot;\nsub cold;\nsub only;\n1;\n";
    idx.register_workspace_module("/w/Decls.pm".into(), Arc::new(build(decls)));
    idx.register_workspace_module("/w/Hot.pm".into(), Arc::new(build("package P;\n\nsub hot { 1 }\n1;\n")));
    let stored = build("package P;\n\n\nsub cold { 1 }\nsub kept;\n1;\n");
    crate::index::module_cache::shred_derived_rows(&conn, "/w/Cold.pm", "workspace", &stored.row_seeds().unwrap()).unwrap();
    let surface = crate::model::surface::Surface::project(&stored);
    idx.register_workspace_stripping("/w/Cold.pm".into(), stored, Residency::Skeleton, surface);
    let rows = db.clone();
    idx.set_ref_rows_opener(Arc::new(move || rusqlite::Connection::open(&rows).ok()));

    let open = OpenDocs::new();
    let subs = |open: &OpenDocs| [found("hot", open, &idx), found("cold", open, &idx), found("only", open, &idx), found("kept", open, &idx)].concat();
    assert_eq!(subs(&open), ["hot Hot:2", "cold Cold:3", "only Decls:3", "kept Cold:4"]);

    let edited = "package P;\nsub cold { 2 }\n1;\n";
    open.open(tower_lsp::lsp_types::Url::parse("file:///w/Cold.pm").unwrap(), edited.to_string());
    assert_eq!(subs(&open), ["hot Hot:2", "cold Cold:1", "only Decls:3"], "the open text, not the stored row");
    let _ = std::fs::remove_file(&db);
}
