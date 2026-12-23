//! The import and export candidate gatherers of the completion projection,
//! and the module file goto-def jumps to for an imported name. What a `use`
//! binds is `FileAnalysis::import_of`'s answer, not decided here.
use crate::model::file_analysis::Acquire;
use super::*;

/// Candidates for names a `use` statement makes (or could make) available:
/// explicitly imported symbols, then the imported modules' remaining
/// `@EXPORT`/`@EXPORT_OK` surfaces as auto-add-to-qw candidates. The `seen`
/// set is marked unconditionally so a tier-masked explicit import can never
/// be re-offered by the export walk under the wrong affordance.
pub(super) fn import_candidates(
    origin: &FileAnalysis,
    at: tree_sitter::Point,
    idx: &dyn CrossFileLookup,
    mask: RoleMask,
    out: &mut Vec<CompletionCandidate>,
) {
    use crate::model::file_analysis::{
        SymKind as FaSymKind, PRIORITY_AUTO_ADD_QW, PRIORITY_BARE_IMPORT,
        PRIORITY_EXPLICIT_IMPORT,
    };
    let mut seen = std::collections::HashSet::new();

    for import in origin.imports.in_scope(origin.import_scope_at(at)) {
        // Every candidate file of the producer — a split exporter's surface
        // and subs span the set.
        let cands = idx.visible_def_candidates(&import.module_name, Acquire::Land);

        // Explicitly imported symbols (from the qw list): origin-file names.
        // Dedup/dispatch by LOCAL name (what the user types); resolve detail
        // against REMOTE name (what exists in the source module) so renaming
        // imports like `del` → `delete` show the real doc.
        for is in import.explicit_symbols() {
            let local = &is.local_name;
            if !seen.insert(local.clone()) {
                continue;
            }
            if !origin.symbols_named(local).is_empty() {
                continue;
            }
            // An imported variable is no sub to call.
            if crate::model::conventions::is_variable_or_glob_spelling(local) {
                continue;
            }
            if !mask.contains(RoleMask::OPEN) {
                continue;
            }
            // Detail from whichever candidate defines the remote sub; a
            // keyword (`has` under `use Moose`) has none behind it.
            let detail = if is.keyword {
                format!("keyword from {}", import.module_name)
            } else {
                let def = idx.candidate_defining_sub(&import.module_name, is.remote());
                let whole = def.as_ref().map(|c| idx.bag_present(c));
                completion_detail_for_import(is.remote(), whole.as_deref(), &import.module_name)
            };
            out.push(CompletionCandidate {
                label: local.clone(),
                is_static: false,
                kind: FaSymKind::Sub,
                detail: Some(detail),
                insert_text: None,
                sort_priority: PRIORITY_EXPLICIT_IMPORT,
                additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
            });
        }

        // The module's remaining export surface: dependency-file names.
        if !mask.contains(RoleMask::DEPENDENCY) {
            continue;
        }
        for cached in &cands {
            let surface = cached.analysis.export_surface_with_index(&import.module_name, idx);
            let all_exported: Vec<&String> = if import.explicit_symbols().is_empty() {
                // Bare `use Foo;` — offer @EXPORT
                surface.default_set().iter().collect()
            } else {
                // `use Foo qw(bar)` — offer remaining @EXPORT + @EXPORT_OK
                let mut all = Vec::new();
                all.extend(surface.default_set().iter());
                all.extend(surface.optional_set().iter());
                all
            };

            for name in all_exported {
                // Skip already-offered (explicitly imported) and locally defined
                if !seen.insert(name.clone()) {
                    continue;
                }
                if !origin.symbols_named(name).is_empty()
                    || crate::model::conventions::is_variable_or_glob_spelling(name)
                {
                    continue;
                }

                let rt_prefix = idx
                    .whole_present(cached)
                    .sub_info_view(name)
                    .and_then(|s| s.return_type(None))
                    .filter(crate::model::file_analysis::InferredType::is_known)
                    .map(|rt| format!("→ {} ", origin.render_type(&rt)))
                    .unwrap_or_default();

                // The FACT: this name can join the existing qw() list at
                // its close paren. The adapter composes the edit; a bare
                // `use Foo;` has no list to join (no fact, no edit).
                let (detail, priority, import_fact) =
                    if let Some(close_pos) = import.qw_close_paren {
                        (
                            format!("{}{} (auto-import)", rt_prefix, import.module_name),
                            PRIORITY_AUTO_ADD_QW,
                            Some(crate::model::file_analysis::ImportFact::AddToQw {
                                name: name.clone(),
                                qw_close: close_pos,
                            }),
                        )
                    } else {
                        (
                            format!("{}imported from {}", rt_prefix, import.module_name),
                            PRIORITY_BARE_IMPORT,
                            None,
                        )
                    };

                out.push(CompletionCandidate {
                    label: name.clone(),
                    is_static: false,
                    kind: FaSymKind::Sub,
                    detail: Some(detail),
                    insert_text: None,
                    sort_priority: priority,
                    additional_edits: vec![],
                    import_fact,
                    display_override: None,
                    member_rank: None,
                });
            }
        }
    }
}

/// Auto-import candidates: every cached exporter's `@EXPORT`/`@EXPORT_OK`
/// surface, each carrying the importable-from FACT (`ImportFact::NewUse`);
/// the adapter composes the `use Module qw(func);` edit at the slot's
/// affordance.
pub(super) fn unimported_export_candidates(
    origin: &FileAnalysis,
    at: tree_sitter::Point,
    idx: &dyn CrossFileLookup,
    out: &mut Vec<CompletionCandidate>,
) {
    use crate::model::file_analysis::{SymKind as FaSymKind, PRIORITY_UNIMPORTED};
    let mut candidates = Vec::new();

    // Modules already imported into this package are the import walk's
    // job, not this one's.
    let imported_modules: std::collections::HashSet<&str> =
        origin.imports.modules(origin.import_scope_at(at)).collect();

    // Collected first: a surface reads the cache, and a lookup made under
    // the iteration's shard guard can deadlock against a queued writer.
    let mut cached_modules: Vec<(String, std::sync::Arc<crate::model::file_analysis::CachedModule>)> = Vec::new();
    idx.for_each_cached(&mut |module_name, cached| {
        if !imported_modules.contains(module_name) {
            cached_modules.push((module_name.to_string(), cached.clone()));
        }
    });
    for (module_name, cached) in &cached_modules {
        let module_name = module_name.as_str();
        let surface = cached.analysis.export_surface_with_index(module_name, idx);
        let all_exported = surface.default_set().iter().chain(surface.optional_set().iter());
        for name in all_exported {
            // Skip functions already defined locally
            if !origin.symbols_named(name).is_empty() {
                continue;
            }
            candidates.push(CompletionCandidate {
                label: name.clone(),
                is_static: false,
                kind: FaSymKind::Sub,
                detail: Some(format!("{} (auto-import)", module_name)),
                insert_text: None,
                sort_priority: PRIORITY_UNIMPORTED,
                additional_edits: vec![],
                import_fact: Some(crate::model::file_analysis::ImportFact::NewUse {
                    module: module_name.to_string(),
                    name: name.clone(),
                }),
                display_override: None,
                member_rank: None,
            });
        }
    }

    // Sort for deterministic order
    candidates.sort_by(|a, b| a.label.cmp(&b.label).then(a.detail.cmp(&b.detail)));
    out.extend(candidates);
}

pub(super) fn completion_detail_for_import(
    name: &str,
    // The bag-present analysis (`idx.bag_present`) — return types read the
    // bag, and the resident index copy may be evicted.
    whole: Option<&crate::model::file_analysis::FileAnalysis>,
    module_name: &str,
) -> String {
    if let Some(whole) = whole {
        if let Some(sub_info) = whole.sub_info_view(name) {
            if let Some(rt) = sub_info.return_type(None).filter(crate::model::file_analysis::InferredType::is_known) {
                return format!("→ {} ({})", whole.render_type(&rt), module_name);
            }
        }
    }
    format!("imported from {}", module_name)
}

/// All `Handler` definitions matching `(owner, name)` across cached modules.
/// A dispatch (`$emitter->emit('ready')`) can target stacked registrations
/// in different files; every hit surfaces so the editor can show a picker.
/// Shared by the materialized-ref path and the query-time `dispatch_at` path
/// so both resolve handlers identically.
pub(super) fn dispatch_handler_locations(
    key: crate::model::file_analysis::HandlerKey<'_>,
    module_index: &dyn CrossFileLookup,
) -> Vec<RefLocation> {
    crate::model::file_analysis::handler_registrations(module_index, key)
        .into_iter()
        .map(|(cached, sym)| RefLocation::at(FileKey::Path(cached.path.clone()), sym.selection_span, AccessKind::Declaration))
        .collect()
}

/// Find which import provides a given function name, with a concrete module
/// path to jump to. Returns the matched Import, the module's path, and the
/// REMOTE name (the sub's actual name in the source module — differs from the
/// caller's `func_name` only for renaming imports like `del` → `delete`).
/// Callers use the remote name for whole-view `sub_info_view(...)` lookups so
/// hover/gd/sig-help reach the real sub.
pub(crate) fn resolve_imported_function<'b>(
    analysis: &'b FileAnalysis,
    func_name: &str,
    at: tree_sitter::Point,
    module_index: &dyn CrossFileLookup,
) -> Option<(crate::model::file_analysis::ScopedImport<'b>, CanonicalPath, String)> {
    let (import, remote, _) = analysis.import_of(func_name, at, module_index)?;
    // Goto-def needs a concrete module path to jump to.
    let path = module_index.visible_def_candidates(&import.module_name, Acquire::Land).first()?.path.clone();
    Some((import, path, remote))
}

/// How the FunctionCall at the cursor binds across files: through a `use`
/// import (classified via the consumer evaluator), or through its
/// fully-qualified `Function` package binding. Minted by
/// `CandidateSet::function_binding` — the one spelling of the lane order.
pub enum FunctionBinding<'a> {
    /// Bound through a `use` import: the matched import, the module's path,
    /// and the REMOTE name (differs from the typed name only for renaming
    /// imports like `del` → `delete`).
    Imported {
        import: crate::model::file_analysis::ScopedImport<'a>,
        path: CanonicalPath,
        remote: String,
    },
    /// No import the index can follow: the package the call's own file says
    /// it is in, by its qualifier, its declaration or its `use` line.
    Qualified { package: std::borrow::Cow<'a, str> },
}

impl<'a> CandidateSet<'a> {
    /// The cross-file binding of the FunctionCall under the cursor — the
    /// SAME lanes `definitions()` jumps through, in the same order (import
    /// classification first, then the FQ package), so a presenter (hover)
    /// shows exactly what goto-def would reach. `None` = not a function
    /// call, or nothing binds it cross-file.
    pub fn function_binding(&self) -> Option<FunctionBinding<'a>> {
        let r = self.origin_analysis().ref_at(self.cursor())?;
        if !matches!(self.origin_analysis().resolved_kind(r, self.idx()), RefKind::FunctionCall | RefKind::ImportedName) {
            return None;
        }
        let idx = self.idx()?;
        if let Some((import, path, remote)) =
            resolve_imported_function(self.origin_analysis(), &r.target_name, r.span.start, idx)
        {
            return Some(FunctionBinding::Imported { import, path, remote });
        }
        self.origin
            .call_package(r, None)
            .map(|package| FunctionBinding::Qualified { package })
    }
}
