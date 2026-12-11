//! Import-binding classification (`ImportResolution`, `classify_import`)
//! and the import/export candidate gatherers the completion projection and
//! goto-def share, so they can never disagree on importability.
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

    // Framework keywords (`has`/`extends` under `use Moose`, `requires`
    // under a role maker): the `use` installed them into the package, so
    // they are imported names with no producer sub behind them. Origin-file
    // facts, so the OPEN tier owns them; a same-named local sub wins.
    if mask.contains(RoleMask::OPEN) {
        for k in origin.imports.keywords_in(origin.import_scope_at(at)) {
            if !seen.insert(k.keyword.clone()) || !origin.symbols_named(&k.keyword).is_empty() {
                continue;
            }
            out.push(CompletionCandidate {
                label: k.keyword.clone(),
                is_static: false,
                kind: FaSymKind::Sub,
                detail: Some(match &k.module {
                    Some(m) => format!("keyword from {}", m),
                    None => "framework keyword".to_string(),
                }),
                insert_text: None,
                sort_priority: PRIORITY_EXPLICIT_IMPORT,
                additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
            });
        }
    }

    for import in origin.imports.in_scope(origin.import_scope_at(at)) {
        // Every candidate file of the producer — a split exporter's surface
        // and subs span the set.
        let cands = idx.visible_def_candidates(&import.module_name);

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
            // Detail from whichever candidate defines the remote sub.
            let def = idx.candidate_defining_sub(&import.module_name, is.remote());
            let whole = def.as_ref().map(|c| idx.bag_present(c));
            let detail =
                completion_detail_for_import(is.remote(), whole.as_deref(), &import.module_name);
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

/// How a function name relates to an importing `use` statement. Both
/// goto-def and the unresolved-function diagnostic read this one verdict so
/// they can never disagree on whether a name is resolvable as imported
/// (NAV § (c): the divergent-export-surface root cause).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportResolution {
    /// The name is brought into the caller's namespace: named in `qw(...)`,
    /// pulled in by a `:tag` selector against the producer surface, or
    /// auto-imported by a bare `use Foo;`. Goto-def jumps; the diagnostic
    /// stays silent (the name is genuinely available here).
    Brought,
    /// The name is exported by the imported module but this `use` didn't
    /// bring it in (e.g. a named `qw(other)` that omits it). Goto-def can
    /// still jump to the def; the diagnostic offers the "exported but not
    /// imported" hint.
    ExportedNotBrought,
}

/// Classify a name against a single import. Routes through the consumer
/// evaluator (`imported_names`) so the verdict is exactly "is this name in the
/// bound set this `use` produces" — the single notion of import binding that
/// diagnostics, goto-def, and references all read (NAV § (c)). Returns the
/// resolved verdict plus the REMOTE (origin) name for the matched local name.
///
/// `cached` is the producer's `FileAnalysis` when known; its `export_surface`
/// expands `:tag` selectors and supplies the `@EXPORT` defaults for a bare
/// `use`. When absent (module not yet cached), the evaluator still binds
/// explicitly-named `qw()` imports — those don't need the surface — so an
/// explicit named import is never spuriously flagged while the resolver warms.
fn classify_import(
    import: crate::model::file_analysis::ScopedImport<'_>,
    func_name: &str,
    cached: Option<&crate::model::file_analysis::CachedModule>,
    module_index: &dyn CrossFileLookup,
) -> Option<(ImportResolution, String)> {
    if let Some(cached) = cached {
        let surface = cached.analysis.export_surface_with_index(&import.module_name, module_index);
        let bound = crate::model::file_analysis::imported_names(import, &surface);
        if let Some((_local, remote)) = bound.iter().find(|(local, _)| local == func_name) {
            return Some((ImportResolution::Brought, remote.clone()));
        }
        // Not bound by this `use`, but on the producer surface → the actionable
        // "exported but not imported" hint (a named `qw(other)` omitting it, or
        // an `@EXPORT_OK` name reached only by a bare `use` — GATE-5).
        if surface.exports(func_name) {
            return Some((ImportResolution::ExportedNotBrought, func_name.to_string()));
        }
        return None;
    }
    // Module not cached yet: only an explicitly-named import can be judged
    // `Brought` without the producer surface (tags / bare-use defaults need it).
    // This keeps a `qw(foo)` import from being flagged while the resolver warms,
    // and never resolves a bare/tagged name it can't actually verify.
    if let Some(sym) = import.explicit(func_name) {
        return Some((ImportResolution::Brought, sym.remote().to_string()));
    }
    None
}

/// Best resolution of `func_name` across the imports in force at `at`: the
/// matched import, its
/// remote name, the resolvability verdict, and — when known — the module path
/// for navigation. `Brought` wins over `ExportedNotBrought` when several
/// imports relate. The single resolvability query goto-def, the diagnostic, and
/// references all read, so they can never disagree on the bound set.
pub(crate) fn resolve_imported_function_classified<'b>(
    analysis: &'b FileAnalysis,
    func_name: &str,
    at: tree_sitter::Point,
    module_index: &dyn CrossFileLookup,
) -> Option<(crate::model::file_analysis::ScopedImport<'b>, Option<CanonicalPath>, String, ImportResolution)> {
    let mut best: Option<(
        crate::model::file_analysis::ScopedImport<'b>,
        Option<CanonicalPath>,
        String,
        ImportResolution,
    )> = None;
    for import in analysis.imports.in_scope(analysis.import_scope_at(at)) {
        // Classify against EVERY candidate file of the imported module —
        // a split exporter's surface (and the sub itself) may live in a
        // losing candidate. `Brought` is the strongest verdict per import.
        let cands = module_index.visible_def_candidates(&import.module_name);
        let mut hit: Option<(Option<CanonicalPath>, String, ImportResolution)> = None;
        if cands.is_empty() {
            if let Some((res, remote)) = classify_import(import, func_name, None, module_index) {
                hit = Some((None, remote, res));
            }
        } else {
            for c in &cands {
                if let Some((res, remote)) =
                    classify_import(import, func_name, Some(c.as_ref()), module_index)
                {
                    let brought = matches!(res, ImportResolution::Brought);
                    if hit.is_none() || brought {
                        hit = Some((Some(c.path.clone()), remote, res));
                    }
                    if brought {
                        break;
                    }
                }
            }
        }
        let Some((path, remote, res)) = hit else { continue };
        // `Brought` is the strongest verdict; once found, keep it.
        if matches!(best, Some((_, _, _, ImportResolution::Brought))) {
            continue;
        }
        best = Some((import, path, remote, res));
    }
    best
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
    // Goto-def needs a concrete module path to jump to.
    resolve_imported_function_classified(analysis, func_name, at, module_index)
        .and_then(|(import, path, remote, _)| path.map(|p| (import, p, remote)))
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
    /// Fully-qualified call with no import: the qualifier names the defining
    /// package directly.
    Qualified { package: &'a str },
}

impl<'a> CandidateSet<'a> {
    /// The cross-file binding of the FunctionCall under the cursor — the
    /// SAME lanes `definitions()` jumps through, in the same order (import
    /// classification first, then the FQ package), so a presenter (hover)
    /// shows exactly what goto-def would reach. `None` = not a function
    /// call, or nothing binds it cross-file.
    pub fn function_binding(&self) -> Option<FunctionBinding<'a>> {
        let r = self.origin_analysis().ref_at(self.cursor())?;
        if !matches!(r.kind, RefKind::FunctionCall | RefKind::ImportedName) {
            return None;
        }
        let idx = self.idx()?;
        if let Some((import, path, remote)) =
            resolve_imported_function(self.origin_analysis(), &r.target_name, r.span.start, idx)
        {
            return Some(FunctionBinding::Imported { import, path, remote });
        }
        r.resolved_package()
            .map(|package| FunctionBinding::Qualified { package })
    }
}
