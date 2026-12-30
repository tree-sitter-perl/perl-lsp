//! The project-wide search by symbol name, behind the editor's
//! workspace/symbol and the CLI's `--workspace-symbol`.
//!
//! Open documents answer first, being the fresher text, then each project
//! file's resident copy, then the stored rows for a copy whose symbols were
//! evicted. Rows hold no gated content, so a copy's gates are asked either way.

use std::collections::HashSet;

use crate::index::module_index::ModuleIndex;
use crate::index::open_docs::{FileKey, OpenDocs};
use crate::model::file_analysis::{
    sym_kind_from_code, FileAnalysis, PluginNamespace, Span, SymKind, SymRowSeed, Symbol, SymbolDetail, SymbolFlags,
};
use crate::util::canonical_path::CanonicalPath;

/// A symbol whose name matches.
#[derive(Debug, Clone)]
pub struct SymbolHit {
    pub file: FileKey,
    pub name: String,
    pub kind: SymKind,
    /// Its name's place.
    pub span: Span,
    pub package: Option<String>,
    /// A sub only its block can call (`my sub`).
    pub lexical: bool,
    bodiless: bool,
}

impl SymbolHit {
    fn of(file: &FileKey, sym: &Symbol) -> Self {
        SymbolHit {
            file: file.clone(),
            name: sym.name.clone(),
            kind: sym.kind,
            span: sym.selection_span,
            package: sym.package.clone(),
            lexical: matches!(sym.detail, SymbolDetail::Sub { lexical: true, .. }),
            bodiless: sym.flags.contains(SymbolFlags::BODILESS),
        }
    }

    fn callable(&self) -> Option<(Option<&str>, &str)> {
        matches!(self.kind, SymKind::Sub | SymKind::Method).then_some((self.package.as_deref(), &self.name))
    }
}

/// What a search finds.
#[derive(Default)]
pub struct SymbolSearch {
    pub symbols: Vec<SymbolHit>,
    /// The plugin namespaces whose id or kind matches ("minion", "tasks").
    pub namespaces: Vec<(FileKey, PluginNamespace)>,
}

/// Every symbol a listing shows whose name contains `query`, whatever the
/// case, of those `wanted`. One the project declares and also defines is
/// found where it is defined.
pub fn search(query: &str, open: &OpenDocs, index: &ModuleIndex, wanted: impl Fn(&SymbolHit) -> bool) -> SymbolSearch {
    let query = query.to_lowercase();
    let matches = |name: &str| name.to_lowercase().contains(&query);
    let mut found = SymbolSearch::default();
    // The files whose symbols a copy in memory answered.
    let mut answered: HashSet<CanonicalPath> = HashSet::new();
    let mut read = |file: FileKey, analysis: &FileAnalysis, gated: &[Symbol]| {
        if !analysis.symbols_are_evicted() {
            answered.extend(file.canonical_path().cloned());
        }
        let shown = analysis.listed_symbols().chain(gated).filter(|s| matches(&s.name) && !s.hidden_in_outline());
        found.symbols.extend(shown.map(|s| SymbolHit::of(&file, s)).filter(|h| wanted(h)));
        let named = analysis.plugin.namespaces.iter().filter(|ns| matches(&format!("{} {}", ns.id, ns.kind)));
        found.namespaces.extend(named.map(|ns| (file.clone(), ns.clone())));
    };
    let mut open_paths: HashSet<CanonicalPath> = HashSet::new();
    open.for_each_open(|url, doc| {
        open_paths.insert(doc.canonical_path.clone());
        read(FileKey::Url(url.clone(), doc.canonical_path.clone()), &doc.analysis, &[]);
    });
    index.for_each_registered_file(&mut |cached| {
        if !open_paths.contains(&cached.path) {
            read(FileKey::Path(cached.path.clone()), &cached.analysis, &index.shown_gated_symbols(cached, &query));
        }
    });
    for row in index.sym_search(&query) {
        let path = CanonicalPath::from_stored(row.path.into());
        let Some(kind) = sym_kind_from_code(row.kind) else { continue };
        if answered.contains(&path) || row.flags & SymRowSeed::FLAG_HIDDEN_IN_OUTLINE != 0 {
            continue;
        }
        let at = tree_sitter::Point::new;
        let hit = SymbolHit {
            file: FileKey::Path(path),
            name: row.name,
            kind,
            span: Span { start: at(row.start_row, row.start_col), end: at(row.end_row, row.end_col) },
            package: row.container,
            lexical: row.flags & SymRowSeed::FLAG_LEXICAL_SUB != 0,
            bodiless: row.flags & SymRowSeed::FLAG_BODILESS != 0,
        };
        found.symbols.extend(Some(hit).filter(|h| wanted(h)));
    }
    drop_defined_declarations(&mut found.symbols);
    drop_twins(&mut found.symbols);
    found
}

/// The declaration rule across files (`FileAnalysis::listed_symbols` is the
/// half within one): a bodiless `sub NAME;` is found only where no hit
/// defines the same callable.
fn drop_defined_declarations(hits: &mut Vec<SymbolHit>) {
    if !hits.iter().any(|h| h.bodiless) {
        return;
    }
    let owned = |h: &SymbolHit| h.callable().map(|(p, n)| (p.map(str::to_string), n.to_string()));
    let defined: HashSet<_> = hits.iter().filter(|h| !h.bodiless).filter_map(owned).collect();
    hits.retain(|h| !h.bodiless || owned(h).is_none_or(|c| !defined.contains(&c)));
}

/// An accessor's getter and its fluent writer are two symbols at one place,
/// and one hit.
fn drop_twins(hits: &mut Vec<SymbolHit>) {
    let mut seen = HashSet::new();
    hits.retain(|h| {
        let file = match &h.file {
            FileKey::Path(path) => path.display().to_string(),
            FileKey::Url(url, _) => url.to_string(),
        };
        seen.insert((h.name.clone(), std::mem::discriminant(&h.kind), file, h.span.start.row, h.span.start.column))
    });
}

#[cfg(test)]
#[path = "symbol_search_tests.rs"]
mod tests;
