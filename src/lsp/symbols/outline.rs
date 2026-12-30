//! Document symbols, workspace/symbol search, selection + folding ranges.

use super::*;

// ---- Public LSP adapter functions ----

#[allow(deprecated)]
pub fn extract_symbols(analysis: &FileAnalysis) -> Vec<DocumentSymbol> {
    analysis.document_symbols()
        .iter()
        .map(outline_to_document_symbol)
        .collect()
}

/// Whether the editor's symbol search offers `hit`: a callable or a class a
/// name from elsewhere can reach.
pub fn workspace_search_visible(hit: &crate::index::symbol_search::SymbolHit) -> bool {
    use crate::model::file_analysis::SymKind as FaSymKind;
    matches!(hit.kind, FaSymKind::Sub | FaSymKind::Method | FaSymKind::Package | FaSymKind::Class) && !hit.lexical
}

/// What the editor's symbol search answers: the symbols, then the plugin
/// namespaces ("where my Minion tasks live"), which are no Perl symbols but
/// are looked for in the same place.
// `SymbolInformation::deprecated` is a deprecated-but-required field.
#[allow(deprecated)]
pub fn workspace_symbols(found: crate::index::symbol_search::SymbolSearch) -> Vec<SymbolInformation> {
    let info = |name, kind, file: &crate::index::open_docs::FileKey, span, container_name| {
        let uri = match file {
            crate::index::open_docs::FileKey::Url(url, _) => url.clone(),
            crate::index::open_docs::FileKey::Path(path) => Url::from_file_path(path.as_path()).ok()?,
        };
        let location = Location { uri, range: span_to_range(span) };
        Some(SymbolInformation { name, kind, tags: None, deprecated: None, location, container_name })
    };
    let symbols = found.symbols.into_iter().filter_map(|h| info(h.name, fa_sym_kind_to_lsp(&h.kind), &h.file, h.span, h.package));
    let namespaces = found.namespaces.into_iter().filter_map(|(file, ns)| {
        info(format!("[{}] {}", ns.kind, ns.id), SymbolKind::NAMESPACE, &file, ns.decl_span, Some(ns.plugin_id))
    });
    symbols.chain(namespaces).collect()
}

pub fn selection_ranges(tree: &Tree, pos: Position) -> SelectionRange {
    let spans = cursor_context::selection_ranges(tree, position_to_point(pos));
    // Build linked list from innermost to outermost
    let mut result: Option<SelectionRange> = None;
    for span in spans.into_iter().rev() {
        result = Some(SelectionRange {
            range: span_to_range(span),
            parent: result.map(Box::new),
        });
    }
    result.unwrap_or(SelectionRange {
        range: Range::default(),
        parent: None,
    })
}

pub fn folding_ranges(analysis: &FileAnalysis) -> Vec<FoldingRange> {
    analysis.fold_ranges
        .iter()
        .map(|f| FoldingRange {
            start_line: f.start_line as u32,
            start_character: None,
            end_line: f.end_line as u32,
            end_character: None,
            kind: Some(match f.kind {
                FoldKind::Region => FoldingRangeKind::Region,
                FoldKind::Comment => FoldingRangeKind::Comment,
            }),
            collapsed_text: None,
        })
        .collect()
}
