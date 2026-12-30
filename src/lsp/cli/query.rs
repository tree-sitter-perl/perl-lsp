//! The cursor/query CLI commands and their single source of truth,
//! `run_one` — shared verbatim by the single-mode wrappers and `--batch`.

use crate::model::file_analysis::Acquire;
use crate::model::witnesses::ArgCount;
use super::*;
use crate::util::canonical_path::CanonicalPath;

// ---- CLI Commands ----

/// --check [<root>] [--format json|human] [--severity error|warning|info|hint] — Batch diagnostics
pub(crate) fn cli_check(args: &[String]) {
    let root = args.iter()
        .find(|a| !a.starts_with("--") && !["json", "human", "error", "warning", "info", "hint"].contains(&a.as_str()))
        .map(|s| s.as_str())
        .unwrap_or(".");
    let json_mode = is_json_format(args);
    let min_severity = get_arg_value(args, "--severity").unwrap_or("warning");
    let min_rank = severity_rank(min_severity);
    // Opt-in QA channel, mirrors the LSP `initializationOptions` toggle.
    let options = symbols::DiagnosticOptions::from_cli_args(args);

    if args.iter().any(|a| a == "--timings") {
        timings::enable();
    }
    timings::enable_from_env();


    let (_ws, module_index) = cli_full_startup(root);

    // Dump the per-module breakdown before diagnostics output so the table
    // isn't buried under (and the early `exit(1)` below doesn't swallow it).
    timings::report();
    timings::report_pattern_stats();

    // STREAMED, never buffered: a corpus-scale run emits as each file's
    // diagnostics land, flushed per element, so a tail shows live progress
    // and a timeout still leaves every finding computed so far — hours of
    // work must never ride on one final print. JSON stays one valid array
    // (elements streamed one per line inside `[`/`]`).
    let mut total = 0usize;
    let mut first = true;
    if json_mode {
        println!("[");
    }
    for_each_enriched_diagnostic(&module_index, options, &mut |file, d| {
        let sev = match d.severity {
            Some(s) if s == tower_lsp::lsp_types::DiagnosticSeverity::ERROR => "error",
            Some(s) if s == tower_lsp::lsp_types::DiagnosticSeverity::WARNING => "warning",
            Some(s) if s == tower_lsp::lsp_types::DiagnosticSeverity::INFORMATION => "info",
            Some(s) if s == tower_lsp::lsp_types::DiagnosticSeverity::HINT => "hint",
            _ => "warning",
        };
        if severity_rank(sev) > min_rank {
            return;
        }
        total += 1;
        if json_mode {
            let obj = serde_json::json!({
                "file": file,
                "line": d.range.start.line,
                "col": d.range.start.character,
                "severity": sev,
                "code": d.code.map(|c| match c {
                    tower_lsp::lsp_types::NumberOrString::String(s) => s,
                    tower_lsp::lsp_types::NumberOrString::Number(n) => n.to_string(),
                }).unwrap_or_default(),
                "message": d.message,
            });
            if first {
                first = false;
            } else {
                println!(",");
            }
            print!("{obj}");
            use std::io::Write as _;
            let _ = std::io::stdout().flush();
        } else {
            let line = d.range.start.line as u64 + 1;
            let col = d.range.start.character as u64 + 1;
            let code = match d.code {
                Some(tower_lsp::lsp_types::NumberOrString::String(s)) => s,
                Some(tower_lsp::lsp_types::NumberOrString::Number(n)) => n.to_string(),
                None => String::new(),
            };
            eprintln!("{}:{}:{}: {}[{}] {}", file, line, col, sev, code, d.message);
        }
    });
    if json_mode {
        if !first {
            println!();
        }
        println!("]");
    } else {
        eprintln!("{} diagnostics in {} files", total, module_index.registered_file_count());
    }
    symbols::report_check_timings();

    if total > 0 {
        // `exit` skips `EmitOnDrop`, and this verb is the one that walks and
        // ENRICHES a whole workspace — the run whose counters are worth the
        // most. Emitting here is the same explicit-before-hard-exit rule the
        // server path already follows.
        super::exit_with(1, "check");
    }
}

/// --outline <root> <file> — Document symbol outline
pub(crate) fn cli_outline(root: &str, file: &str) {
    super::lock_for_file(std::path::Path::new(file));
    let (ws, idx) = cli_full_startup(root);
    let req = BatchReq {
        id: String::new(),
        q: "outline".into(),
        file: file.to_string(),
        line: 0,
        col: 0,
        query: None,
        newname: None, text: None, override_scope: resolve::OverrideScope::default(),
    };
    print_run_one(&ws, &idx, &req, CoordFmt::ZeroBasedByte);
}

/// Run `run_one` and reproduce the single-mode contract: `Ok` to stdout,
/// `Err` to stderr with exit-1 (preserves the "miss → exit 1" behavior every
/// single-mode command had). `fmt` selects the output coordinate dialect.
fn print_run_one(
    ws: &open_docs::OpenDocs,
    idx: &module_index::ModuleIndex,
    req: &BatchReq,
    fmt: CoordFmt,
) {
    match run_one(ws, idx, req, fmt) {
        Ok(s) => println!("{}", s),
        Err(e) => {
            eprintln!("{}", e);
            super::exit_with(1, "exit");
        }
    }
}

/// Every uniform cursor query (`--definition` / `--references` /
/// `--implementations` / `--completion` / `--signature-help` /
/// `--document-highlight` / `--linked-editing` / cross-file `--hover`). `q` is
/// the `run_one` query string; `rest` is the cursor args after `<root>` (either
/// positional `<file> <line> <col>` or `--at <file>:<line>:<col>`). The input
/// dialect selects the output `CoordFmt`, and a `[pos]` annotation goes to
/// stderr so the 0-vs-1-based interpretation is never silent.
pub(crate) fn cli_cursor(q: &str, root: &str, rest: &[String]) {
    let target = parse_cursor_target(rest, root).unwrap_or_else(|| {
        eprintln!(
            "perl-lsp --{q}: expected `<root> <file> <line> <col>` or `<root> --at <file>:<line>:<col>`"
        );
        super::exit_with(2, "exit");
    });
    emit_pos_annotation(&target);
    super::lock_for_file(std::path::Path::new(&target.file));
    let (ws, idx) = cli_full_startup(root);
    let req = BatchReq {
        id: String::new(),
        q: q.to_string(),
        file: target.file.clone(),
        line: target.point.row,
        col: target.point.column,
        query: None,
        newname: None, text: None, override_scope: resolve::OverrideScope::default(),
    };
    print_run_one(&ws, &idx, &req, target.fmt);
}

/// --document-link <root> <file> — the non-symbol clickable ranges (POD
/// L<> links, comment URLs, string-path loads).
pub(crate) fn cli_document_link(root: &str, file: &str) {
    super::lock_for_file(std::path::Path::new(file));
    let (ws, idx) = cli_full_startup(root);
    let req = BatchReq {
        id: String::new(),
        q: "document-link".into(),
        file: file.to_string(),
        line: 0,
        col: 0,
        query: None,
        newname: None, text: None, override_scope: resolve::OverrideScope::default(),
    };
    print_run_one(&ws, &idx, &req, CoordFmt::EditorOneBasedChar);
}

/// --semantic-tokens <root> <file> — token classification for the file.
pub(crate) fn cli_semantic_tokens(root: &str, file: &str) {
    super::lock_for_file(std::path::Path::new(file));
    let (ws, idx) = cli_full_startup(root);
    let req = BatchReq {
        id: String::new(),
        q: "semantic-tokens".into(),
        file: file.to_string(),
        line: 0,
        col: 0,
        query: None,
        newname: None, text: None, override_scope: resolve::OverrideScope::default(),
    };
    // semantic-tokens output is independent of the coordinate seam; the batch
    // dialect keeps it unchanged.
    print_run_one(&ws, &idx, &req, CoordFmt::EditorOneBasedChar);
}

/// Build an open `Document` (tree + analysis + stable_outline) and enrich it
/// against the index exactly like the server's open-file path. Shared by the
/// interactive CLI modes.
fn cli_open_document(file: &str, idx: &module_index::ModuleIndex) -> Result<document::Document, String> {
    let text = crate::util::text::read_source(file).map_err(|e| format!("Cannot read {}: {}", file, e))?;
    // The served driver, as the LSP server opens it. A hub-enriched
    // language keeps the native constructor + enrichment (`Document::new` is the reference
    // pipeline the hub's freshness/enrichment lanes are built around);
    // everything else goes through the generic driver constructor.
    let driver = language_driver::LanguageRegistry::served();
    if !driver.caps().hub_enrichment {
        return tphase!("Document::new_routed", document::Document::new_routed(text, driver, Some(std::path::PathBuf::from(file))))
            .ok_or_else(|| format!("Parse failed: {}", file));
    }
    let path = Some(std::path::PathBuf::from(file));
    let parse_failed = || format!("Parse failed: {}", file);
    let mut doc = tphase!("Document::new (parse+build)", document::Document::new(text, path.clone())).ok_or_else(parse_failed)?;
    if let Some(owed) = doc.analysis.owed_prototypes(idx, &|_| true) {
        doc = document::Document::read_with(doc.text, path, &owed).ok_or_else(parse_failed)?;
    }
    tphase!("enrich_imported_types", std::sync::Arc::make_mut(&mut doc.analysis).enrich_imported_types_with_keys(Some(idx)));
    Ok(doc)
}

#[derive(serde::Deserialize)]
struct BatchReq {
    id: String,
    q: String,
    #[serde(default)] file: String,
    #[serde(default)] line: usize,
    #[serde(default)] col: usize,
    #[serde(default)] query: Option<String>,
    #[serde(default)] newname: Option<String>,
    /// The file's buffer as an editor holds it, in place of what is on
    /// disk (a half-typed call the disk never saw).
    #[serde(default)] text: Option<String>,
    /// How the queries that follow an override family scope it (rename,
    /// references, highlight, linked editing), spelled as the editor's
    /// `rename.overrideScope`.
    #[serde(default, rename = "overrideScope")] override_scope: resolve::OverrideScope,
}

/// Single source of truth for every cursor/query CLI capability. Both the
/// single-mode `cli_*` wrappers and `--batch` call this, so their stdout can
/// never drift. The expensive startup state (`ws` + `idx`) is built once by the
/// caller and shared; this re-parses only the one target file per call. Returns
/// Stage the query file as an OPEN doc for one cross-file query: the CLI
/// answers what the server answers with the file open in the editor, where
/// the open doc shadows the file's index copy. Closed on drop, so `--batch`
/// requests never see each other's staging (a references/rename request
/// would otherwise leave its enrichment-synthesized symbols behind for a
/// later workspace-symbol or diagnostics request).
struct ScopedOpenDoc<'a> {
    ws: &'a open_docs::OpenDocs,
    url: tower_lsp::lsp_types::Url,
}

impl<'a> ScopedOpenDoc<'a> {
    /// Returns the guard, the staged analysis, and its origin key.
    fn stage(
        ws: &'a open_docs::OpenDocs,
        path: &std::path::Path,
        analysis: std::sync::Arc<file_analysis::FileAnalysis>,
    ) -> (Self, std::sync::Arc<file_analysis::FileAnalysis>, open_docs::FileKey) {
        let url = tower_lsp::lsp_types::Url::from_file_path(path)
            .unwrap_or_else(|_| tower_lsp::lsp_types::Url::parse("file:///unknown").unwrap());
        let text = crate::util::text::read_source(path).unwrap_or_default();
        let driver = language_driver::LanguageRegistry::served();
        let tree = driver.make_parser().parse(&text, None).unwrap_or_else(|| {
            eprintln!("Parse failed: {}", path.display());
            super::exit_with(1, "exit");
        });
        let doc = document::Document {
            stable_outline: document::StableOutline::from_analysis(&analysis),
            text,
            tree,
            analysis: std::sync::Arc::clone(&analysis),
            language: driver.id(),
            baseline_surface: None,
            path: Some(path.to_path_buf()),
            canonical_path: Default::default(),
            cursor: Default::default(),
        };
        ws.insert_open(url.clone(), doc);
        let key = ws.key_of(&url);
        (Self { ws, url }, analysis, key)
    }
}

impl Drop for ScopedOpenDoc<'_> {
    fn drop(&mut self) {
        self.ws.close(&self.url);
    }
}

/// Ask for what the query file names before answering, as the backend does
/// on didOpen, and wait for the resolver to go idle: a one-shot query has no
/// later refresh. Without it, modules nothing in the workspace literally
/// `use`s — framework-implied SyntheticUses like Mojolicious::Plugin::
/// DefaultHelpers — resolve in the editor but stay invisible to CLI probes
/// and the gold harness. The file is then read with what those modules
/// say of its calls.
fn resolve_imports_blocking(
    idx: &module_index::ModuleIndex,
    source: &str,
    tree: &tree_sitter::Tree,
    analysis: &mut file_analysis::FileAnalysis,
) {
    idx.request_demand_of(analysis);
    idx.wait_idle();
    read_as_imported(idx, source, tree, analysis);
}

/// Read the query file again where the prototypes other files give the subs
/// it calls change how its calls read, as the server does before it
/// publishes (`OpenDocs::enrich_open`).
fn read_as_imported(
    idx: &module_index::ModuleIndex,
    source: &str,
    tree: &tree_sitter::Tree,
    analysis: &mut file_analysis::FileAnalysis,
) {
    if let Some(owed) = analysis.owed_prototypes(idx, &|_| true) {
        let path = analysis.origin().map(std::path::Path::to_path_buf);
        let file = timings::current_file_scope(crate::util::slow_files::Work::Reading, path.as_deref());
        *analysis = crate::build::builder::build_file(&file, tree, source.as_bytes(), &owed);
    }
}

fn run_one(
    ws: &open_docs::OpenDocs,
    idx: &module_index::ModuleIndex,
    req: &BatchReq,
    fmt: CoordFmt,
) -> Result<String, String> {
    use tower_lsp::lsp_types::Position;
    let file = req.file.as_str();
    let point = tree_sitter::Point { row: req.line, column: req.col };
    let pos = Position { line: req.line as u32, character: req.col as u32 };

    // Graceful miss instead of process exit — a bad path must not kill --batch.
    // The request's answer memo, as `Backend::run_query` opens one.
    let _answers = crate::model::witnesses::FoldMemoScope::for_request(idx);
    let about = (!file.is_empty()).then(|| std::path::Path::new(file));
    let _file = timings::current_file_scope(crate::util::slow_files::Work::Answering(req.q.clone().into()), about);
    let needs_file = !matches!(req.q.as_str(), "workspace-symbol" | "diagnostics");
    if needs_file && (file.is_empty() || !std::path::Path::new(file).exists()) {
        return Err(format!("file not found: {}", file));
    }
    if needs_file {
        language_driver::LanguageRegistry::admits(
            language_driver::LanguageRegistry::served(),
            std::path::Path::new(file),
        )?;
    }

    match req.q.as_str() {
        "definition" => {
            let (source, tree, mut analysis) = parse_file(file)?;
            resolve_imports_blocking(idx, &source, &tree, &mut analysis);
            analysis.enrich_imported_types_with_keys(Some(idx));
            let abs = std::fs::canonicalize(file).unwrap_or_else(|_| std::path::PathBuf::from(file));
            let uri = tower_lsp::lsp_types::Url::from_file_path(&abs)
                .unwrap_or_else(|_| tower_lsp::lsp_types::Url::parse("file:///unknown").unwrap());
            let base_idx: &dyn file_analysis::CrossFileLookup = idx;
            let _ = &uri;
            // Forward projection of the set (mirrors the LSP handler): the
            // source text unlocks the macro variant lane for pack routing.
            // Print EVERY offered location (one per line), ranked as
            // returned — macro variants config-active first (labels shown),
            // a domain-typed field decl FIRST then its domain enum def.
            let (_staged, origin, origin_key) = ScopedOpenDoc::stage(ws, &abs, std::sync::Arc::new(analysis));
            let cs = resolve::resolve(
                ws, &origin, origin_key, point,
                Some(base_idx), resolve::OverrideScope::default(),
            )
            .with_source(&source);
            let locs = cs.definitions();
            if !locs.is_empty() {
                let mut sources = SourceCache::new(fmt);
                let mut lines = Vec::new();
                for loc in locs {
                    let path = match &loc.key {
                        open_docs::FileKey::Path(p) => p.display().to_string(),
                        open_docs::FileKey::Url(u, _) => u.to_file_path()
                            .map(|p| p.display().to_string()).unwrap_or_else(|_| u.to_string()),
                    };
                    let (line, col) = sources.display(
                        &path, loc.span.start.row, loc.span.start.column);
                    let label = loc.label.map(|l| format!("  ({l})")).unwrap_or_default();
                    lines.push(format!("{}:{}:{}{}", path, line, col, label));
                }
                return Ok(lines.join("\n"));
            }
            Err(format!("No definition found at {}:{}", req.line, req.col))
        }
        "references" => {
            let (source, tree, mut analysis) = parse_file(file)?;
            resolve_imports_blocking(idx, &source, &tree, &mut analysis);
            analysis.enrich_imported_types_with_keys(Some(idx));
            let file_path = std::path::Path::new(file).canonicalize()
                .unwrap_or_else(|_| std::path::PathBuf::from(file));
            let mut sources = SourceCache::new(fmt);
            let mut results = Vec::new();
            let base_idx: &dyn file_analysis::CrossFileLookup = idx;
            // Stage the enriched origin, then construct the set from the
            // staged snapshot — the same one-construction/one-projection
            // shape as the LSP handler, so CLI and editor answers can't
            // diverge. Pack routing + the origin's closure scope are
            // construction facts on the set.
            let (_staged, origin, origin_key) = ScopedOpenDoc::stage(ws, &file_path, std::sync::Arc::new(analysis));
            let cs = resolve::resolve(
                ws, &origin, origin_key, point,
                Some(base_idx), req.override_scope,
            );
            for loc in cs.references() {
                let path = match &loc.key {
                    open_docs::FileKey::Path(p) => p.display().to_string(),
                    open_docs::FileKey::Url(u, _) => u.to_file_path()
                        .map(|p| p.display().to_string()).unwrap_or_else(|_| u.to_string()),
                };
                let (line, col) = sources.display(&path, loc.span.start.row, loc.span.start.column);
                results.push(serde_json::json!({"file": path, "line": line, "col": col}));
            }
            Ok(serde_json::to_string_pretty(&results).unwrap())
        }
        "implementations" => {
            let (source, tree, mut analysis) = parse_file(file)?;
            resolve_imports_blocking(idx, &source, &tree, &mut analysis);
            analysis.enrich_imported_types_with_keys(Some(idx));
            let file_path = std::path::Path::new(file).canonicalize()
                .unwrap_or_else(|_| std::path::PathBuf::from(file));
            let mut sources = SourceCache::new(fmt);
            let mut results = Vec::new();
            // Same store routing as the LSP handler, so the CLI mirror can't
            // diverge: the domain bridge (enum def → field-slot sites) and
            // the family/spec walks are one projection.
            let (_staged, origin, origin_key) = ScopedOpenDoc::stage(ws, &file_path, std::sync::Arc::new(analysis));
            let cs = resolve::resolve(
                ws, &origin, origin_key, point,
                Some(idx), resolve::OverrideScope::default(),
            );
            for loc in cs.implementations() {
                let path = match &loc.key {
                    open_docs::FileKey::Path(p) => p.display().to_string(),
                    open_docs::FileKey::Url(u, _) => u.to_file_path()
                        .map(|p| p.display().to_string()).unwrap_or_else(|_| u.to_string()),
                };
                let (line, col) = sources.display(&path, loc.span.start.row, loc.span.start.column);
                results.push(serde_json::json!({"file": path, "line": line, "col": col}));
            }
            Ok(serde_json::to_string_pretty(&results).unwrap())
        }
        "type-definition" => {
            let (source, tree, mut analysis) = parse_file(file)?;
            resolve_imports_blocking(idx, &source, &tree, &mut analysis);
            analysis.enrich_imported_types_with_keys(Some(idx));
            let abs = std::fs::canonicalize(file).unwrap_or_else(|_| std::path::PathBuf::from(file));
            // Same store routing + staging as goto-def; the projection is the
            // type axis of the same set (value type → dispatch class → def).
            let (_staged, origin, origin_key) = ScopedOpenDoc::stage(ws, &abs, std::sync::Arc::new(analysis));
            let cs = resolve::resolve(
                ws, &origin, origin_key, point,
                Some(idx), resolve::OverrideScope::default(),
            )
            .with_source(&source);
            let locs = cs.type_definitions();
            if locs.is_empty() {
                return Err(format!("No type definition at {}:{}", req.line, req.col));
            }
            let mut sources = SourceCache::new(fmt);
            let mut lines = Vec::new();
            for loc in locs {
                let path = key_display(&loc.key);
                let (line, col) = sources.display(&path, loc.span.start.row, loc.span.start.column);
                lines.push(format!("{}:{}:{}", path, line, col));
            }
            Ok(lines.join("\n"))
        }
        "type-hierarchy" | "call-hierarchy" => {
            let (source, tree, mut analysis) = parse_file(file)?;
            resolve_imports_blocking(idx, &source, &tree, &mut analysis);
            analysis.enrich_imported_types_with_keys(Some(idx));
            let abs = std::fs::canonicalize(file).unwrap_or_else(|_| std::path::PathBuf::from(file));
            let (_staged, origin, origin_key) = ScopedOpenDoc::stage(ws, &abs, std::sync::Arc::new(analysis));
            let cs = resolve::resolve(
                ws, &origin, origin_key, point,
                Some(idx), resolve::OverrideScope::default(),
            );
            let is_type = req.q == "type-hierarchy";
            let item = if is_type { cs.hierarchy_type_item() } else { cs.hierarchy_call_item() };
            let Some(item) = item else {
                return Err(format!(
                    "No {} item at {}:{}",
                    if is_type { "type hierarchy" } else { "call hierarchy" },
                    req.line, req.col
                ));
            };
            drop(cs);
            // Re-anchor at the item's own declaration — exactly what the LSP
            // does when the client hands the prepare item back to the
            // supertypes/subtypes/incoming/outgoing requests. The declaring
            // file's OWN analysis carries its local edges (parents, body
            // refs); the cursor file only had the call/use site.
            let anchor = item.location.clone();
            let anchor_analysis =
                resolve::analysis_for_key(ws, Some(idx), &anchor.key)
                    .unwrap_or_else(|| std::sync::Arc::clone(&origin));
            let acs = resolve::resolve(
                ws, &anchor_analysis, anchor.key.clone(), anchor.span.start,
                Some(idx), resolve::OverrideScope::default(),
            );
            let mut sources = SourceCache::new(fmt);
            let item_json = |sources: &mut SourceCache, it: &resolve::HierarchyItem| {
                let path = key_display(&it.location.key);
                let (line, col) =
                    sources.display(&path, it.location.span.start.row, it.location.span.start.column);
                serde_json::json!({
                    "name": it.name, "kind": format!("{:?}", it.kind),
                    "file": path, "line": line, "col": col,
                })
            };
            let out = if is_type {
                let supertypes: Vec<_> =
                    acs.supertypes().iter().map(|i| item_json(&mut sources, i)).collect();
                let subtypes: Vec<_> =
                    acs.subtypes().iter().map(|i| item_json(&mut sources, i)).collect();
                serde_json::json!({
                    "item": item_json(&mut sources, &item),
                    "supertypes": supertypes,
                    "subtypes": subtypes,
                })
            } else {
                let edge_json = |sources: &mut SourceCache,
                                     e: &resolve::CallEdge,
                                     sites_path: &str| {
                    let mut j = item_json(sources, &e.item);
                    j["sites"] = e.sites.iter().map(|sp| {
                        let (line, col) = sources.display(sites_path, sp.start.row, sp.start.column);
                        serde_json::json!({"line": line, "col": col})
                    }).collect();
                    j
                };
                let anchor_path = key_display(&anchor.key);
                let incoming: Vec<_> = acs.incoming_calls().iter().map(|e| {
                    // Incoming sites live in the CALLER's file.
                    let p = key_display(&e.item.location.key);
                    edge_json(&mut sources, e, &p)
                }).collect();
                let outgoing: Vec<_> = acs.outgoing_calls().iter()
                    .map(|e| edge_json(&mut sources, e, &anchor_path))
                    .collect();
                serde_json::json!({
                    "item": item_json(&mut sources, &item),
                    "incoming": incoming,
                    "outgoing": outgoing,
                })
            };
            Ok(serde_json::to_string_pretty(&out).unwrap())
        }
        "hover" => {
            let (source, tree, mut analysis) = parse_file(file)?;
            // A language without the analysis-native `hover_info` renderer
            // presents the CandidateSet's hover projection (matches the LSP
            // server — the same construction goto-def uses).
            let driver = language_driver::LanguageRegistry::served();
            let syntax = crate::lsp::cursor_slot::syntax_doc_at(&tree, &source, point, driver.id());
            if !driver.caps().hover_info {
                let lang = driver.id();
                let abs = std::fs::canonicalize(file)
                    .unwrap_or_else(|_| std::path::PathBuf::from(file));
                let (_staged, origin, origin_key) = ScopedOpenDoc::stage(ws, &abs, std::sync::Arc::new(analysis));
                let cs = resolve::resolve(
                    ws, &origin, origin_key, point,
                    Some(idx), resolve::OverrideScope::default(),
                )
                .with_source(&source);
                return symbols::pack_hover_markdown(&cs, lang)
                    .or_else(|| syntax?.markdown())
                    .ok_or_else(|| format!("No hover info at {}:{}", req.line, req.col));
            }
            resolve_imports_blocking(idx, &source, &tree, &mut analysis);
            analysis.enrich_imported_types_with_keys(Some(idx));
            // Perl routes through the SAME renderer the LSP handler calls, so
            // the CLI cannot answer a different verb than the server: the
            // ladder's import/qualified signature lookups and the projection
            // fallback are both reachable here or in neither.
            let abs = std::fs::canonicalize(file)
                .unwrap_or_else(|_| std::path::PathBuf::from(file));
            let (_staged, origin, origin_key) = ScopedOpenDoc::stage(ws, &abs, std::sync::Arc::new(analysis));
            let cs = resolve::resolve(
                ws, &origin, origin_key, point,
                Some(idx), resolve::OverrideScope::default(),
            )
            .with_source(&source);
            symbols::perl_hover_markdown(&cs, idx, syntax)
                .ok_or_else(|| format!("No hover info at {}:{}", req.line, req.col))
        }
        "type-at" => {
            let (source, tree, mut analysis) = parse_file(file)?;
            resolve_imports_blocking(idx, &source, &tree, &mut analysis);
            let scope = crate::index::resolve::origin_scope(idx, &analysis, Some(&CanonicalPath::resolve(file)));
            if let Some(r) = analysis.ref_at(point) {
                if let Some(ty) = analysis.variable_type_whole(&r.target_name, analysis.denoted_at(r.read_point()), Some(&scope)) {
                    return Ok(file_analysis::format_inferred_type(&ty));
                }
            }
            if let Some(sym) = analysis.symbol_at(point) {
                if let Some(ty) = analysis.variable_type_whole(&sym.name, analysis.denoted_at(crate::model::witnesses::ReadPoint::position(point)), Some(&scope)) {
                    return Ok(file_analysis::format_inferred_type(&ty));
                }
            }
            Err(format!("No type info at {}:{}", req.line, req.col))
        }
        "completion" => {
            let doc = cli_open_document(file, idx)?;
            // A language whose completion context comes from the sentinel
            // reparse (no native cursor-context) takes the pack path — the
            // same one the LSP server uses.
            let (items, is_incomplete) = if !language_driver::LanguageRegistry::caps(doc.language).cursor_context {
                let canon = doc.path.as_ref().map(CanonicalPath::resolve);
                tphase!("completion_items", backend::pack_completion(
                    ws, &doc.analysis, &doc.text, &doc.tree, point, doc.language,
                    canon.as_ref(), idx, Some(&doc.cursor),
                    symbols::MethodTypes::InList))
            } else {
                tphase!("completion_items", symbols::completion_items(
                    ws, &open_docs::FileKey::Path(CanonicalPath::resolve(file)),
                    &doc.analysis, &doc.tree, &doc.text, pos, idx,
                    Some(doc.stable_outline.package_lines()),
                    symbols::MethodTypes::InList))
            };
            let mut out = String::new();
            for it in &items {
                match &it.detail {
                    Some(d) if !d.is_empty() => out.push_str(&format!("{}\t{}\n", it.label, d)),
                    _ => out.push_str(&format!("{}\n", it.label)),
                }
            }
            if is_incomplete {
                // The server-mode response would carry `isIncomplete: true`;
                // surface it as a trailing marker so CLI/gold can pin the
                // payload cap AND the honesty flag in one assertion.
                out.push_str(&format!(
                    "# isIncomplete: capped at {} items\n",
                    symbols::MAX_COMPLETION_ITEMS
                ));
            }
            Ok(out.trim_end_matches('\n').to_string())
        }
        "signature-help" => {
            let doc = cli_open_document(file, idx)?;
            let scope = crate::index::resolve::origin_scope(idx, &doc.analysis, Some(&doc.canonical_path));
            match symbols::signature_help(&doc.analysis, &doc.tree, &doc.text, pos, &scope, Some(&doc.canonical_path), Some(&doc.cursor)) {
                Some(sh) => {
                    let active = sh.active_signature.unwrap_or(0) as usize;
                    let mut out = String::new();
                    for (i, sig) in sh.signatures.iter().enumerate() {
                        let marker = if i == active { "* " } else { "  " };
                        out.push_str(&format!("{}{}\n", marker, sig.label));
                        if i == active {
                            if let Some(p) = sh.active_parameter {
                                let plabel = sig.parameters.as_ref()
                                    .and_then(|ps| ps.get(p as usize))
                                    .map(|pi| match &pi.label {
                                        tower_lsp::lsp_types::ParameterLabel::Simple(s) => s.clone(),
                                        tower_lsp::lsp_types::ParameterLabel::LabelOffsets([a, b]) =>
                                            sig.label.get(*a as usize..*b as usize).unwrap_or("").to_string(),
                                    })
                                    .unwrap_or_default();
                                out.push_str(&format!("    active param: {} ({})\n", p, plabel));
                            }
                            if let Some(tower_lsp::lsp_types::Documentation::String(said)) = &sig.documentation {
                                for line in said.lines().filter(|l| !l.is_empty()) {
                                    out.push_str(&format!("    {line}\n"));
                                }
                            }
                        }
                    }
                    Ok(out.trim_end_matches('\n').to_string())
                }
                None => Err(format!("No signature help at {}:{}", req.line, req.col)),
            }
        }
        "document-highlight" => {
            let doc = cli_open_document(file, idx)?;
            // Same construction as the LSP handler (process index, origin
            // key): highlights is the set's origin-narrowed projection.
            let abs = std::fs::canonicalize(file)
                .unwrap_or_else(|_| std::path::PathBuf::from(file));
            let (_staged, origin, origin_key) =
                ScopedOpenDoc::stage(ws, &abs, std::sync::Arc::clone(&doc.analysis));
            let cs = resolve::resolve(
                ws, &origin, origin_key, point,
                Some(idx), req.override_scope,
            );
            let highlights = symbols::document_highlights(&cs);
            let mut sources = SourceCache::new(fmt);
            let path = std::fs::canonicalize(file).map(|p| p.display().to_string())
                .unwrap_or_else(|_| file.to_string());
            let mut out = String::new();
            for h in &highlights {
                let (line, col) = sources.display(&path, h.range.start.line as usize, h.range.start.character as usize);
                let kind = match h.kind {
                    Some(tower_lsp::lsp_types::DocumentHighlightKind::WRITE) => "WRITE",
                    _ => "READ",
                };
                out.push_str(&format!("{}:{}:{}\t{}\n", path, line, col, kind));
            }
            Ok(out.trim_end_matches('\n').to_string())
        }
        "linked-editing" => {
            let doc = cli_open_document(file, idx)?;
            let path = std::fs::canonicalize(file).map(|p| p.display().to_string())
                .unwrap_or_else(|_| file.to_string());
            let abs = std::fs::canonicalize(file)
                .unwrap_or_else(|_| std::path::PathBuf::from(file));
            let (_staged, origin, origin_key) =
                ScopedOpenDoc::stage(ws, &abs, std::sync::Arc::clone(&doc.analysis));
            let cs = resolve::resolve(
                ws, &origin, origin_key, point,
                Some(idx), req.override_scope,
            );
            match symbols::linked_editing_ranges(&cs) {
                Some(ranges) => {
                    let mut sources = SourceCache::new(fmt);
                    let mut out = String::new();
                    for r in &ranges {
                        let (line, col) = sources.display(&path, r.start.line as usize, r.start.character as usize);
                        out.push_str(&format!("{}:{}:{}\n", path, line, col));
                    }
                    Ok(out.trim_end_matches('\n').to_string())
                }
                None => Err(format!("No linked-editing ranges at {}:{} (need >= 2 occurrences)", req.line, req.col)),
            }
        }
        "document-link" => {
            let text = crate::util::text::read_source(file)
                .map_err(|e| format!("Cannot read {}: {}", file, e))?;
            let abs = std::fs::canonicalize(file).unwrap_or_else(|_| std::path::PathBuf::from(file));
            let root = idx.workspace_root().map(|r| r.dir().to_path_buf());
            let links = symbols::document_links(
                &text,
                abs.parent(),
                root.as_deref(),
                Some(idx),
            );
            let mut sources = SourceCache::new(fmt);
            let path = abs.display().to_string();
            let mut out = String::new();
            for l in &links {
                let (line, col) = sources.display(&path, l.span.start.row, l.span.start.column);
                out.push_str(&format!("{}:{}\t{}\n", line, col, l.target.display()));
            }
            Ok(out.trim_end_matches('\n').to_string())
        }
        "semantic-tokens" => {
            let doc = cli_open_document(file, idx)?;
            let tokens = symbols::semantic_tokens(&doc.analysis, Some(idx));
            let legend = symbols::semantic_token_types();
            let (mut line, mut col): (u32, u32) = (0, 0);
            let mut out = String::new();
            for t in &tokens {
                line += t.delta_line;
                if t.delta_line == 0 { col += t.delta_start; } else { col = t.delta_start; }
                let name = legend.get(t.token_type as usize).map(|tt| tt.as_str()).unwrap_or("?");
                out.push_str(&format!("{}:{} len={} {}\n", line + 1, col, t.length, name));
            }
            Ok(out.trim_end_matches('\n').to_string())
        }
        "outline" => {
            let (source, tree, mut analysis) = parse_file(file)?;
            resolve_imports_blocking(idx, &source, &tree, &mut analysis);
            Ok(outline_json(&analysis, idx))
        }
        "workspace-symbol" => {
            let q = req.query.clone().unwrap_or_default().to_lowercase();
            let mut results = Vec::new();
            // Same identity-tuple dedup as the LSP handler's
            // `dedup_workspace_symbols`: twin accessor synthesis (getter +
            // fluent-writer) mints two symbols at one span, and a path can be
            // seen by both the resident sweep and the rows pass.
            let mut seen: std::collections::HashSet<(String, String, String, usize, usize)> =
                std::collections::HashSet::new();
            // Each hit carries its callable identity `(package, name)` and
            // whether it is bodiless, for `prefer_definitions`.
            let mut push = |name: &str,
                            kind: &file_analysis::SymKind,
                            file: String,
                            span: file_analysis::Span,
                            package: Option<&str>,
                            bodiless: bool| {
                if name.to_lowercase().contains(&q) {
                    let key = (
                        name.to_string(), format!("{:?}", kind), file.clone(),
                        span.start.row, span.start.column,
                    );
                    if !seen.insert(key) {
                        return;
                    }
                    let callable = matches!(kind, file_analysis::SymKind::Sub | file_analysis::SymKind::Method)
                        .then(|| (package.map(str::to_string), name.to_string()));
                    let hit = serde_json::json!({
                        "name": name, "kind": format!("{:?}", kind),
                        "file": file,
                        "line": span.start.row, "col": span.start.column,
                    });
                    results.push(((hit, callable), bodiless));
                }
            };
            // Same resident + rows composition as the LSP handler: a
            // symbols-present copy answers residently; evicted copies are
            // rows-guaranteed and answer from the store.
            let mut covered: std::collections::HashSet<std::path::PathBuf> =
                std::collections::HashSet::new();
            idx.for_each_registered_file(&mut |cached| {
                let (path, analysis) = (cached.path.as_path(), &cached.analysis);
                let file = path.display().to_string();
                if !analysis.symbols_are_evicted() {
                    covered.insert(path.to_path_buf());
                }
                for sym in analysis.listed_symbols().chain(&idx.shown_gated_symbols(cached, &q)) {
                    if sym.hidden_in_outline() {
                        continue;
                    }
                    let bodiless = sym.flags.contains(file_analysis::SymbolFlags::BODILESS);
                    push(&sym.name, &sym.kind, file.clone(), sym.selection_span, sym.package.as_deref(), bodiless);
                }
            });
            for hit in idx.sym_search(&q) {
                let path = std::path::PathBuf::from(&hit.path);
                if covered.contains(&path) {
                    continue;
                }
                if hit.flags & file_analysis::SymRowSeed::FLAG_HIDDEN_IN_OUTLINE != 0 {
                    continue;
                }
                let Some(kind) = file_analysis::sym_kind_from_code(hit.kind) else { continue };
                let span = file_analysis::Span {
                    start: tree_sitter::Point::new(hit.start_row, hit.start_col),
                    end: tree_sitter::Point::new(hit.end_row, hit.end_col),
                };
                let bodiless = hit.flags & file_analysis::SymRowSeed::FLAG_BODILESS != 0;
                push(&hit.name, &kind, hit.path.clone(), span, hit.container.as_deref(), bodiless);
            }
            file_analysis::prefer_definitions(&mut results, |(_, callable): &(serde_json::Value, Option<(Option<String>, String)>)| {
                callable.as_ref().map(|(p, n)| (p.as_deref(), n.as_str()))
            });
            let results: Vec<serde_json::Value> = results.into_iter().map(|((hit, _), _)| hit).collect();
            Ok(serde_json::to_string_pretty(&results).unwrap())
        }
        "rename" => {
            let new_name = req.newname.clone().unwrap_or_else(|| "RENAMED".to_string());
            // Rename edits are a machine-applied blob keyed on spans, not a
            // location round-tripped into `--at`, so the batch path emits them
            // in engine coordinates (0-based / byte) — the historical shape the
            // gold fixtures encode. The single-mode `--rename` wrapper calls
            // `run_rename` directly and passes the input dialect instead.
            run_rename(ws, idx, file, point, &new_name, req.override_scope, CoordFmt::ZeroBasedByte)
        }
        "diagnostics" => Ok(batch_diagnostics(idx)),
        other => Err(format!("unknown query: {}", other)),
    }
}

/// Render a `FileKey` as a display path (the repeated match every
/// location-emitting arm needs).
fn key_display(key: &open_docs::FileKey) -> String {
    match key {
        open_docs::FileKey::Path(p) => p.display().to_string(),
        open_docs::FileKey::Url(u, _) => u
            .to_file_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| u.to_string()),
    }
}

/// Document-symbol outline as the pretty-JSON array string.
fn outline_json(analysis: &file_analysis::FileAnalysis, idx: &module_index::ModuleIndex) -> String {
    let mut results = Vec::new();
    let mut seen: std::collections::HashSet<(String, String, usize, usize)> =
        std::collections::HashSet::new();
    for sym in analysis.symbols().every() {
        match sym.kind {
            file_analysis::SymKind::Sub | file_analysis::SymKind::Method
            | file_analysis::SymKind::Package | file_analysis::SymKind::Class
            | file_analysis::SymKind::Variable | file_analysis::SymKind::Field
            | file_analysis::SymKind::Enumerator | file_analysis::SymKind::Handler => {}
            _ => continue,
        }
        if sym.hidden_in_outline() { continue; }
        if matches!(sym.kind, file_analysis::SymKind::Variable | file_analysis::SymKind::Enumerator)
            && analysis.scope_within_sub_body(sym.scope)
        {
            continue;
        }
        let mut entry = serde_json::json!({
            "name": sym.name,
            "kind": format!("{:?}", sym.kind),
            "line": sym.selection_span.start.row,
            "col": sym.selection_span.start.column,
        });
        // Richer per-symbol detail (package, params, inferred return type,
        // method flag, display flavor, handler dispatchers) — the QA/debug
        // signal the outline carries beyond name/kind/line/col.
        if let Some(ref pkg) = sym.package {
            entry["package"] = serde_json::json!(pkg);
        }
        // Union members nest under their container in the LSP outline tree;
        // this flat view carries the container explicitly (`package` stays
        // the class — that's the completion/refs identity).
        if let Some(container) = analysis.union_container_of(sym) {
            entry["container"] = serde_json::json!(container.name);
        }
        if let file_analysis::SymbolDetail::Sub { is_method, .. } = sym.detail {
            let params = analysis.params_of(sym);
            if params.iter().any(|p| !p.is_invocant()) {
                let param_names: Vec<&str> = params.iter()
                    .filter(|p| !p.is_invocant())
                    .map(|p| p.name.as_str())
                    .collect();
                entry["params"] = serde_json::json!(param_names);
            }
            if let Some(rt) = analysis.symbol_return_type_via_bag_ctx(sym.id, None, Some(idx)) {
                entry["return_type"] = serde_json::json!(file_analysis::format_inferred_type(&rt));
            }
            if is_method {
                entry["is_method"] = serde_json::json!(true);
            }
            if let Some(d) = sym.presentation.display {
                entry["display"] = serde_json::json!(format!("{:?}", d));
            }
        }
        if let file_analysis::SymbolDetail::Handler { ref params, ref dispatchers, .. } = sym.detail {
            let param_names: Vec<&str> = params.iter()
                .filter(|p| !p.is_invocant())
                .map(|p| p.name.as_str())
                .collect();
            entry["params"] = serde_json::json!(param_names);
            entry["dispatchers"] = serde_json::json!(dispatchers);
            entry["display"] = serde_json::json!(format!("{:?}", sym.presentation.display.unwrap_or_default()));
        }
        use file_analysis::Namespace;
        let is_framework = matches!(sym.namespace, Namespace::Framework { .. });
        let is_dupeable = is_framework && matches!(sym.kind,
            file_analysis::SymKind::Sub | file_analysis::SymKind::Method);
        if is_dupeable {
            let key = (format!("{:?}", sym.kind), sym.name.clone(),
                sym.span.start.row, sym.span.start.column);
            if !seen.insert(key) { continue; }
        }
        results.push(entry);
    }
    serde_json::to_string_pretty(&results).unwrap()
}

/// Cross-file rename edit-set as the pretty-JSON object string (shared by
/// `cli_rename` and `run_one`). `file` is the originating file; `point` the cursor.
fn run_rename(
    ws: &open_docs::OpenDocs,
    idx: &module_index::ModuleIndex,
    file: &str,
    point: tree_sitter::Point,
    new_name: &str,
    scope: resolve::OverrideScope,
    fmt: CoordFmt,
) -> Result<String, String> {
    use std::collections::HashMap;
    let file_path = std::path::Path::new(file).canonicalize()
        .unwrap_or_else(|_| std::path::PathBuf::from(file));
    let (source, tree, mut analysis) = parse_file(file)?;
    if !resolve::is_valid_rename_name(new_name, analysis.names()) {
        return Err("rename: the new name must not be empty or whitespace".to_string());
    }
    read_as_imported(idx, &source, &tree, &mut analysis);
    analysis.enrich_imported_types_with_keys(Some(idx));
    // Same shape as the LSP handler: stage the origin, construct the set
    // once, project the rename — the per-arm policy (cross-file vs group vs
    // single-file, rewritability, the pack full-or-refuse) lives on the set.
    let (_staged, origin, origin_key) = ScopedOpenDoc::stage(ws, &file_path, std::sync::Arc::new(analysis));
    let cs = resolve::resolve(
        ws, &origin, origin_key, point,
        Some(idx), scope,
    );
    if cs.resolution().is_none() {
        return Err(format!("Nothing renameable at {}:{}", point.row, point.column));
    }
    let mut sources = SourceCache::new(fmt);
    let mut all_edits: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
    for (loc, text) in cs.rename_edits(new_name)? {
        let path = match &loc.key {
            open_docs::FileKey::Path(p) => p.display().to_string(),
            open_docs::FileKey::Url(u, _) => u.to_file_path()
                .map(|p| p.display().to_string()).unwrap_or_else(|_| u.to_string()),
        };
        let edit = span_to_json(&mut sources, &path, loc.span, text);
        all_edits.entry(path).or_default().push(edit);
    }
    Ok(serde_json::to_string_pretty(&serde_json::json!(all_edits)).unwrap())
}

/// Whole-tree diagnostics with enrichment parity: each workspace entry
/// goes through the hub's enrichment overlay (`enriched_snapshot` — a
/// derived, fingerprint-keyed copy; the same pass `publish_diagnostics`
/// runs on open docs), so cross-file-typed shapes hint here too. A file
/// whose snapshot fails degrades to its unenriched whole view rather
/// than vanishing.
/// Collected form for callers that need the whole set at once (`--batch`
/// diagnostics answers one JSON payload per request by protocol).
fn enriched_tree_diagnostics(
    idx: &module_index::ModuleIndex,
    options: symbols::DiagnosticOptions,
) -> Vec<(String, tower_lsp::lsp_types::Diagnostic)> {
    let mut all = Vec::new();
    for_each_enriched_diagnostic(idx, options, &mut |file, d| {
        all.push((file.to_string(), d));
    });
    all
}

/// One file's enriched diagnostics. Lifted out of the sweep so the serial and
/// parallel drivers cannot drift — the thread-locals it touches (the stall
/// watchdog's current file, the sweep memo, `enriched_snapshot`'s cycle guard
/// and depth counter) are per-worker by construction, which is what makes the
/// The sweep's in-flight source-byte budget.
fn sweep_admission_budget() -> u64 {
    crate::util::settings::Cap::SweepInflightSource.bytes_or_stock(8) as u64
}

/// A byte-weighted admission gate (see the call site's rationale). A single
/// file's want is clamped to the whole budget, so the largest file is always
/// admissible alone — no starvation, no deadlock.
struct SweepAdmission {
    budget: u64,
    avail: std::sync::Mutex<u64>,
    cv: std::sync::Condvar,
}

struct SweepPermit<'a> {
    gate: &'a SweepAdmission,
    held: u64,
}

impl SweepAdmission {
    fn new(budget: u64) -> Self {
        SweepAdmission {
            budget,
            avail: std::sync::Mutex::new(budget),
            cv: std::sync::Condvar::new(),
        }
    }

    fn acquire(&self, want: u64) -> SweepPermit<'_> {
        let want = want.clamp(1, self.budget);
        let mut avail = self.avail.lock().unwrap();
        if *avail < want {
            crate::util::ghost_stats::count("sweep.admission_waited");
        }
        while *avail < want {
            avail = self.cv.wait(avail).unwrap();
        }
        *avail -= want;
        SweepPermit { gate: self, held: want }
    }
}

impl Drop for SweepPermit<'_> {
    fn drop(&mut self) {
        let mut avail = self.gate.avail.lock().unwrap();
        *avail += self.held;
        self.gate.cv.notify_all();
    }
}

/// body safe to run concurrently.
fn sweep_one_file(
    idx: &module_index::ModuleIndex,
    options: symbols::DiagnosticOptions,
    path: &CanonicalPath,
    fa: &std::sync::Arc<file_analysis::FileAnalysis>,
    hub: bool,
) -> Vec<(String, tower_lsp::lsp_types::Diagnostic)> {
    let file = path.display().to_string();
    // Opened here, not only in the lints: enriching the file is part of
    // what it costs.
    let _file = timings::current_file_scope(crate::util::slow_files::Work::Checking, Some(path));
    let cached = std::sync::Arc::new(file_analysis::CachedModule::new(
        path.clone(),
        std::sync::Arc::clone(fa),
    ));
    let _sweep = crate::util::ghost_stats::SweepScope::start();
    let _memo = module_index::SweepMemoGuard::open(path);
    // The region the four `diag.*` tags did NOT cover, and the one that holds
    // the volume: enriching a file pulls its providers' analyses, and that
    // happens BEFORE `collect_diagnostics` is entered. Bounding the callee
    // from the inside is worth nothing if the caller is outside every region.
    // The guard lives in ITS OWN block: it must drop while `CURRENT_FILE` is
    // still set, or the per-file lane never sees diag.0 — the region that
    // holds the volume. (Exclusive time makes this guard honest: the checks'
    // parts subtract out as children, so diag.0's self-time IS enrichment, and a
    // large self-time here is the signal that something inside it is
    // uninstrumented.)
    let diags = if !hub {
        // A pack language's file is not cross-file-enriched: its
        // diagnostics read the whole copy, as the server publishes them.
        let whole = file_analysis::CrossFileLookup::whole_present(idx, &cached);
        symbols::collect_diagnostics(&whole, idx, options)
    } else {
        // The overlay's stamp and the lints share receiver resolutions.
        let _session = crate::model::witnesses::ResolutionSession::enter_with_receivers(idx);
        let _g_enrich =
            crate::util::ghost_stats::ScopedNs::start("diag.0_enriched_snapshot");
        match idx.enriched_snapshot(&cached) {
            Some(fa) => {
                // Which arm served this file is a DIMENSION: the two arms do
                // very different work, and a distribution that mixes them
                // describes neither.
                crate::util::ghost_stats::count_for_file("check.arm_enriched", 1);
                symbols::collect_diagnostics(&fa, idx, options)
            }
            None => {
                // Index copies may be refs/bag-evicted; diagnostics read refs AND
                // the bag, so degrade to the whole-on-both-axes view, not the
                // resident copy.
                crate::util::ghost_stats::count_for_file("check.arm_whole_fallback", 1);
                let whole = file_analysis::CrossFileLookup::whole_present(idx, &cached);
                symbols::collect_diagnostics(&whole, idx, options)
            }
        }
    };
    // Yield per check, per file. Cost-per-check divided by this is the number
    // that justifies gating a lint; neither half alone can.
    for d in &diags {
        if let Some(tower_lsp::lsp_types::NumberOrString::String(code)) = &d.code {
            crate::util::ghost_stats::count_for_file(&format!("yield.{code}"), 1);
        }
    }
    crate::util::ghost_stats::count_for_file("yield.total", diags.len() as u64);
    diags.into_iter().map(|d| (file.clone(), d)).collect()
}

/// The per-file diagnostics sweep, streamed: `emit` runs as each file's
/// diagnostics are computed, so `--check` produces output THROUGHOUT a
/// corpus-scale run instead of buffering hours of work into one final
/// print a timeout can discard whole (`docs/adr/instrument-blindness.md`
/// — a 0-byte output file at hour two answers "has anything been
/// PRINTED", not "has anything been found").
fn for_each_enriched_diagnostic(
    idx: &module_index::ModuleIndex,
    options: symbols::DiagnosticOptions,
    emit: &mut dyn FnMut(&str, tower_lsp::lsp_types::Diagnostic),
) {
    // Snapshot before working: values are `Arc`s, so this is a pointer copy
    // per file, and it releases the DashMap shard guards an `iter()` would
    // otherwise hold closed to writers for the whole sweep.
    // Which diagnostics a file takes is the backend's language dispatch, on
    // the process's one language (`sweep_one_file`).
    let hub = language_driver::LanguageRegistry::served().caps().hub_enrichment;
    let _g_snap = crate::util::timings::PhaseGuard::start("cli::diag_snapshot");
    let mut entries: Vec<(CanonicalPath, std::sync::Arc<file_analysis::FileAnalysis>)> =
        Vec::new();
    idx.for_each_registered_file(&mut |cm| {
        entries.push((cm.path.clone(), std::sync::Arc::clone(&cm.analysis)));
    });
    // Streaming survives the parallelism: workers send as each file finishes
    // and the calling thread drains, so `--check` still produces output
    // THROUGHOUT the run rather than buffering it into a final print a
    // timeout discards whole (`docs/adr/instrument-blindness.md`). `emit` is
    // `&mut` and stays on this thread — only the diagnostics cross.
    drop(_g_snap);
    // The sweep is the run's dominant phase and had no name — the startup
    // phases account for ~11s of an 80s run, so an unattributed remainder
    // reads as "startup is the cost" when it is not.
    let _g_sweep = crate::util::timings::PhaseGuard::start("cli::diag_sweep");
    let (tx, rx) =
        std::sync::mpsc::channel::<(String, tower_lsp::lsp_types::Diagnostic)>();
    // The sweep-wide consult-verdict store: one (query, candidate) chase per
    // SWEEP instead of per file. The per-build session memo cannot span
    // files (thread-local, per-build), and first-encounter pairs per build
    // are the n² a package-main corpus produces. Shared across the rayon
    // workers; stamp-cleared on any index shape change.
    let _answers = module_index::SweepAnswerGuard::open();
    // The sweep-wide row-probe store: the member and consult prefilters ask
    // the same (file, name, class) probes from every file, and each one
    // takes SQLite's process-global mutexes (#195).
    let _probes = module_index::SweepProbeGuard::open();
    // The sweep-wide shared PROVIDER cache: each provider decodes once per
    // sweep and is resident once, replacing up to worker-count OVERLAPPING
    // per-file memos (measured: 13,456 rehydrates for ~500 distinct
    // providers in one n=250 sweep — the majority component of the
    // per-worker in-flight sets that own the RSS crest).
    let _providers = module_index::SweepProviderGuard::open();
    // Byte-budgeted ADMISSION for the sweep: the RSS crest is the PRODUCT of
    // worker count and per-worker in-flight working set (memo + overlay clone
    // pair + rehydrated wholes), measured at ~414 MB marginal per worker on a
    // giant-file corpus — and bounding either factor alone failed: a flat
    // worker cap is corpus-tuned (memory-bound FHEM paid 4.9% wall for -67%
    // RSS; a CPU-bound corpus would pay real wall for nothing), and byte-
    // capping the memo slice measured NET-NEGATIVE (+51% wall, +15% RSS at
    // n=500: 19,929 drop-oldest evictions converted retention into re-decode
    // churn). Admission bounds the product WITHOUT converting anything — a
    // queued file is decoded later, not twice. Permits are the file's SOURCE
    // size (the a-priori proxy: analysis footprint measured ~65x source bytes
    // on the estimator probe; no decode needed to know it), so small-file
    // corpora never approach the budget and the gate provably no-ops there,
    // while giants queue among themselves and ordinary files flow around
    // them. `PERL_LSP_SWEEP_INFLIGHT_SOURCE_MB` overrides.
    // Heap composition of the resident set the sweep starts from (see
    // HeapJson's contract: stripped residents on a default run, whole under
    // NO_EVICT). Before the sweep scope because it consumes `entries`.
    {
        let mut hj = file_analysis::HeapJson::new();
        for (path, fa) in &entries {
            hj.push(path, fa);
        }
        hj.finish();
    }
    let admission = SweepAdmission::new(sweep_admission_budget());
    // Channel attribution: the unbounded mpsc holds diagnostics until the
    // single consumer drains them — a sweep-proportional holder candidate for
    // the FHEM RSS knee. Measured, not fit: sends, bytes, and PEAK BACKLOG
    // (sends minus receives, high-water) — if peak_pending × per-diag bytes
    // is GB-scale, the channel is the holder; if the counters are small, the
    // suspect dies by the same reading.
    let pending = std::sync::atomic::AtomicI64::new(0);
    let peak_pending = std::sync::atomic::AtomicI64::new(0);
    std::thread::scope(|scope| {
        let pending_ref = &pending;
        let peak_ref = &peak_pending;
        let admission_ref = &admission;
        scope.spawn(move || {
            use rayon::prelude::*;
            // A file whose diagnostics read a class nobody holds yet waits
            // on its worker for that landing (`ModuleIndex::get_cached`):
            // the resolver parses ahead in a pool of its own.
            entries.par_iter().for_each_with(tx.clone(), |tx, (path, fa)| {
                let src_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(1);
                let _permit = admission_ref.acquire(src_bytes.max(1));
                for (file, d) in sweep_one_file(idx, options, path, fa, hub) {
                    crate::util::ghost_stats::count("diag.sent");
                    crate::util::ghost_stats::add_n(
                        "diag.bytes_sent",
                        (file.len() + d.message.len() + 160) as u64,
                    );
                    let now =
                        pending_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    peak_ref.fetch_max(now, std::sync::atomic::Ordering::Relaxed);
                    let _ = tx.send((file, d));
                }
            });
            drop(tx);
        });
        for (file, d) in rx {
            pending.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            emit(&file, d);
        }
    });
    crate::util::ghost_stats::add_n(
        "diag.peak_pending",
        peak_pending.load(std::sync::atomic::Ordering::Relaxed).max(0) as u64,
    );
}

/// Whole-tree diagnostics as the pretty-JSON array string (warning+; shared by
/// `--batch` diagnostics requests). Mirrors `cli_check`'s JSON path.

fn batch_diagnostics(idx: &module_index::ModuleIndex) -> String {
    let options = symbols::DiagnosticOptions::default();
    let mut all = Vec::new();
    for (file, d) in enriched_tree_diagnostics(idx, options) {
        let sev = match d.severity {
            Some(s) if s == tower_lsp::lsp_types::DiagnosticSeverity::ERROR => "error",
            Some(s) if s == tower_lsp::lsp_types::DiagnosticSeverity::WARNING => "warning",
            Some(s) if s == tower_lsp::lsp_types::DiagnosticSeverity::INFORMATION => "info",
            Some(s) if s == tower_lsp::lsp_types::DiagnosticSeverity::HINT => "hint",
            _ => "warning",
        };
        all.push(serde_json::json!({
            "file": file, "line": d.range.start.line, "col": d.range.start.character,
            "severity": sev,
            "code": d.code.map(|c| match c {
                tower_lsp::lsp_types::NumberOrString::String(s) => s,
                tower_lsp::lsp_types::NumberOrString::Number(n) => n.to_string(),
            }).unwrap_or_default(),
            "message": d.message,
        }));
    }
    serde_json::to_string_pretty(&all).unwrap()
}

/// --batch <root> — read JSONL queries on stdin, share one startup, print one
/// JSON response per line. The harness substrate: amortizes the workspace-index
/// + @INC cost across every query instead of paying it per process.
pub(crate) fn cli_batch(root: &str) {
    use std::io::{BufRead, Write};
    // The requests arrive on stdin AFTER startup, so the batch serves the
    // `--lang` language (Perl without one); the gold harness groups rows by
    // root AND language.
    let (ws, idx) = cli_full_startup(root);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut diag_memo: Option<String> = None;
    for line in stdin.lock().lines() {
        let line = match line { Ok(l) => l, Err(_) => break };
        if line.trim().is_empty() { continue; }
        let req: BatchReq = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(out, "{}", serde_json::json!({"ok": false, "err": format!("bad request: {}", e)}));
                continue;
            }
        };
        // Whole-tree diagnostics are request-independent within one
        // batch process (ScopedOpenDoc closes any staging) —
        // compute the enriched pass once, replay it for every row.
        let result = if req.q == "diagnostics" {
            Ok(diag_memo
                .get_or_insert_with(|| batch_diagnostics(&idx))
                .clone())
        } else {
            // The batch protocol's input is engine-native (0-based/byte) and its
            // output dialect is fixed to what gold fixtures encode: the location
            // modes render 1-based/char (this fmt), while rename/workspace-symbol
            // stay engine-coordinated within `run_one` itself.
            let run = || run_one(&ws, &idx, &req, CoordFmt::EditorOneBasedChar);
            match req.text.clone() {
                Some(text) => crate::util::text::with_held_buffer(std::path::Path::new(&req.file), text, run),
                None => run(),
            }
        };
        let resp = match result {
            Ok(s)  => serde_json::json!({"id": req.id, "ok": true,  "out": s}),
            Err(e) => serde_json::json!({"id": req.id, "ok": false, "err": e}),
        };
        let _ = writeln!(out, "{}", serde_json::to_string(&resp).unwrap());
        let _ = out.flush();   // flush per line so a later abort still localizes
    }
}

/// Take `--override-scope <scope>` (or `=<scope>`) out of `args`.
fn take_override_scope(args: &mut Vec<String>) -> Result<resolve::OverrideScope, String> {
    const FLAG: &str = "--override-scope";
    let joined = |a: &String| a.strip_prefix(FLAG).and_then(|v| v.strip_prefix('=')).map(str::to_string);
    let Some(at) = args.iter().position(|a| a == FLAG || joined(a).is_some()) else {
        return Ok(Default::default());
    };
    let value = match joined(&args.remove(at)) {
        Some(v) => v,
        None if at < args.len() => args.remove(at),
        None => return Err(format!("`{FLAG}` needs `hierarchy` or `dispatch`")),
    };
    value.parse().map_err(|e| format!("`{FLAG}`: {e}"))
}

/// --rename <root> <file> <line> <col> <new> (positional, 0-based/byte) or
/// --rename <root> --at <file>:<line>:<col> <new> (editor, 1-based/char).
/// Either takes `--override-scope hierarchy|dispatch`, the editor's
/// `rename.overrideScope`. `args` is what follows `--rename`. Output edit
/// coordinates match the input dialect.
pub(crate) fn cli_rename(args: &[String]) {
    let mut args = args.to_vec();
    let scope = take_override_scope(&mut args).unwrap_or_else(|e| {
        eprintln!("perl-lsp --rename: {e}");
        super::exit_with(2, "exit");
    });
    let parsed = match args.as_slice() {
        [root, cursor @ .., new_name] => parse_cursor_target(cursor, root).map(|t| (root, new_name, t)),
        _ => None,
    };
    let (root, new_name, target) = parsed.unwrap_or_else(|| {
        eprintln!(
            "perl-lsp --rename: expected `<root> <file> <line> <col> <new>` or `<root> --at <file>:<line>:<col> <new>`"
        );
        super::exit_with(2, "exit");
    });
    emit_pos_annotation(&target);
    super::lock_for_file(std::path::Path::new(&target.file));
    // Full startup so workspace files are built with the same plugins, type
    // inference, and enrichment that the LSP backend would use.
    let (ws, idx) = cli_full_startup(root);
    match run_rename(&ws, &idx, &target.file, target.point, new_name, scope, target.fmt) {
        Ok(s) => println!("{}", s),
        Err(e) => {
            eprintln!("{}", e);
            super::exit_with(1, "exit");
        }
    }
}

/// Put every file declaring a package into a stable order.
///
/// Extracted so the property has a name and a test: this verb must collect
/// ALL declaring files and order them, never take whichever one an unordered
/// map yields first. The registry is a `DashMap`, so a `break` on the
/// first hit made the answer for any reopened package vary run to run.
fn order_declaring_files<T>(mut matches: Vec<(String, T)>) -> Vec<(String, T)> {
    matches.sort_by(|a, b| a.0.cmp(&b.0));
    matches
}

/// --dump-package <root> <package> — Dump every sub in a package with
/// derived type info. Debugging aid for the witness/reducer pipeline:
/// prints the raw `return_type` baked into the Symbol, the witness-bag
/// projection at the default and a few common arities, the structural
/// tail-delegation, every param's inferred type at a point
/// just past the sub's signature, and a witness count so you can see at
/// a glance whether the bag has anything to say.
pub(crate) fn cli_dump_package(root: &str, package_name: &str) {
    use std::sync::Arc;
    use file_analysis::{SymKind, SymbolDetail};

    let (_ws, module_index) = cli_full_startup(root);

    // Find a FileAnalysis whose package matches. Workspace first; fall
    // back to cached @INC modules. No bespoke discovery — only what
    // the normal startup populated.
    //
    // EVERY match, then sorted — not the first the iteration reaches. A Perl
    // package is open: `PPI::XSAccessor` reopens `PPI::Token`, so two
    // workspace files declare it, and the index's registry is a `DashMap` whose
    // iteration order varies run to run. This verb used to `break` on the
    // first hit, which made its answer for any reopened package a coin flip —
    // `--dump-package PPI::Token` alternated between `Token.pm` and
    // `XSAccessor.pm` across five consecutive runs of the same binary.
    //
    // That is worse than an arbitrary choice, because this output is used as a
    // comparison ORACLE ("byte-identical across 312 KB" appears in this
    // project's own measurement notes). A flaky oracle silently launders a
    // real difference into noise, and noise into a real difference.
    let mut matches: Vec<(String, Arc<file_analysis::CachedModule>)> = Vec::new();
    module_index.for_each_registered_file(&mut |cm| {
        let analysis = file_analysis::CrossFileLookup::whole_present(&module_index, cm);
        let has_package = analysis.symbols().types_named(package_name).next().is_some();
        if has_package {
            matches.push((cm.path.display().to_string(), Arc::clone(cm)));
        }
    });
    let matches = order_declaring_files(matches);
    if matches.len() > 1 {
        // Named, not just deduped. A reopened package is exactly the situation
        // where "why does this return X?" has a different answer per file, so
        // dumping one of them without saying the others exist answers a
        // question the user did not ask.
        eprintln!(
            "note: '{}' is declared in {} files; dumping the first and listing the rest:",
            package_name,
            matches.len()
        );
        for (p, _) in &matches {
            eprintln!("  {p}");
        }
    }
    let mut found = matches.into_iter().next();
    if found.is_none() {
        if let Some(cached) = module_index.get_cached(package_name, Acquire::Land) {
            found = Some((cached.path.display().to_string(), cached));
        }
    }

    let Some((path, cached)) = found else {
        eprintln!("Package '{}' not found in workspace or module cache.", package_name);
        eprintln!("(Run the LSP against this workspace once to populate cached @INC modules.)");
        super::exit_with(1, "exit");
    };

    // The enrichment overlay (R4): the same derived, fingerprint-keyed
    // enriched copy the diagnostics sweep reads,
    // shared Arc untouched. Degrade to the whole view when the
    // overlay declines (cycle guard).
    let analysis = module_index.enriched_snapshot(&cached).unwrap_or_else(|| {
        // Overlay declined (serde break / byte-cap giant / cycle taint):
        // dump unenriched, LOUDLY — silent degrade here looks exactly like
        // the inference bug the user is debugging.
        eprintln!(
            "warning: enrichment overlay declined for {path}; cross-file return \
             types will be missing from this dump"
        );
        file_analysis::CrossFileLookup::whole_present(&module_index, &cached)
    });

    // The dump's answer memo, as `Backend::run_query` opens one: it asks a
    // variable at each of its writes, which one loop may hold all of.
    let _answers = crate::model::witnesses::FoldMemoScope::for_request(&module_index);

    // Collect subs/methods declared inside this package.
    let mut subs: Vec<&file_analysis::Symbol> = analysis
        .symbols()
        .every()
        .filter(|s| {
            matches!(s.kind, SymKind::Sub | SymKind::Method)
                && s.package.as_deref() == Some(package_name)
        })
        .collect();
    subs.sort_by_key(|s| (s.span.start.row, s.span.start.column));

    let open: Vec<String> = analysis.open_causes(package_name, Some(&module_index)).iter().map(|c| c.to_string()).collect();
    let framework = analysis.package_framework(package_name).map(|f| format!("{:?}", f));

    let mut sub_entries = Vec::with_capacity(subs.len());
    for sym in &subs {
        let SymbolDetail::Sub {
            is_method,
            opaque_return,
            ref doc,
            ..
        } = sym.detail
        else {
            continue;
        };

        // A parameter's type is asked at the END of the sub body — the
        // same point signature help uses — so every binding-site fact
        // (`my $c = shift`, a plugin's claim anchored on that token) is in
        // the temporal window.
        let probe = sym.span.end;
        let params = analysis.params_of(sym);

        let bag_default = analysis
            .sub_return_type_at_arity_ctx(&sym.name, ArgCount::NoCall, Some(&module_index))
            .as_ref()
            .map(file_analysis::format_inferred_type);
        // The label reads every keyed shape as `HashRef`; the shape is the
        // keys, the binder of a value that holds itself, and each list the
        // value holds twice by a name.
        let bag_shape = analysis
            .sub_return_type_at_arity_ctx(&sym.name, ArgCount::NoCall, Some(&module_index))
            .filter(|t| t.any_node(&mut |t| t.is_shape()))
            .as_ref()
            .map(file_analysis::format_type_shape);
        let mut by_arity = serde_json::Map::new();
        for arity in 0u32..=2 {
            if let Some(t) = analysis.sub_return_type_at_arity_ctx(&sym.name, ArgCount::Exactly(arity), Some(&module_index)) {
                by_arity.insert(arity.to_string(), serde_json::json!(file_analysis::format_inferred_type(&t)));
            }
        }

        let param_entries: Vec<_> = params
            .iter()
            .map(|p| {
                let inferred = analysis
                    .variable_type_whole(&p.name, crate::model::witnesses::ReadPoint::position(probe), Some(&module_index))
                    .as_ref()
                    .map(file_analysis::format_inferred_type);
                serde_json::json!({
                    "name": p.name,
                    "is_invocant": p.is_invocant(),
                    "is_slurpy": p.pass.is_rest(),
                    "default": p.default,
                    "inferred_type": inferred,
                })
            })
            .collect();

        // Witness count on the sub's Symbol attachment — surfaces
        // arity / branch-arm observations the reducer is folding.
        let symbol_witness_count = analysis
            .witnesses
            .for_attachment(&witnesses::WitnessAttachment::Symbol(sym.id))
            .len();

        // Provenance: where did this return type come from? Default
        // (Inferred) is implicit; surfaced explicitly only when
        // something else (plugin override / reducer / delegation)
        // contributed. Critical debugging aid when inference grows
        // complex enough that "the LSP says X" needs to come with
        // "because Y" — without re-running the build.
        let provenance = match analysis.return_type_provenance(sym.id, Some(&module_index)) {
            file_analysis::TypeProvenance::Inferred => None,
            file_analysis::TypeProvenance::PluginOverride { plugin_id, reason } => {
                Some(serde_json::json!({
                    "kind": "PluginOverride",
                    "plugin_id": plugin_id,
                    "reason": reason,
                }))
            }
            file_analysis::TypeProvenance::ReducerFold { reducer, evidence } => {
                Some(serde_json::json!({
                    "kind": "ReducerFold",
                    "reducer": reducer,
                    "evidence": evidence,
                }))
            }
            file_analysis::TypeProvenance::Delegation { kind, via } => {
                Some(serde_json::json!({
                    "kind": "Delegation",
                    "delegation_kind": kind,
                    "via": via,
                }))
            }
            file_analysis::TypeProvenance::FrameworkSynthesis { framework, reason } => {
                Some(serde_json::json!({
                    "kind": "FrameworkSynthesis",
                    "framework": framework,
                    "reason": reason,
                }))
            }
        };

        // Variables typed inside this sub's scope. Surfaces chain
        // assignments like `my $route = $self->_route(...)->...->to(...)`
        // — when `$route` shows up here with a class type, the chain
        // typer worked. When it doesn't, the chain died at some link.
        // The same dump that answers "why is `_generate_route`'s
        // return type None" answers "is `$route` typed at all".
        let sub_scope_id = analysis
            .scopes
            .iter()
            .find(|s| {
                matches!(
                    &s.kind,
                    file_analysis::ScopeKind::Sub { name } | file_analysis::ScopeKind::Method { name }
                        if name == &sym.name
                ) && s.span.start == sym.span.start
            })
            .map(|s| s.id);
        let mut vars_in_scope: Vec<serde_json::Value> = Vec::new();
        if let Some(sid) = sub_scope_id {
            use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
            // Each write's value as the registry answers it at the write:
            // a binding is an edge to its source, so the raw witness is
            // rarely the type.
            let declared = analysis.variables_declared_in(sid).map(|v| analysis.declared_place(v));
            let places: Vec<file_analysis::Place> = declared
                .chain(std::iter::once(file_analysis::Place::variable(file_analysis::Binding::Arguments(sid))))
                .collect();
            for place in places {
              let name = analysis.binding_label(&place.root).0.to_string();
              let name = &name;
              for w in analysis.witnesses.iter_attachment(&WitnessAttachment::Place(Box::new(place.clone()))) {
                if !matches!(
                    w.payload,
                    WitnessPayload::InferredType(_) | WitnessPayload::OverInvocant(_) | WitnessPayload::Edge(_) | WitnessPayload::Projected { .. } | WitnessPayload::Blessed { .. }
                ) {
                    continue;
                }
                let Some(t) = analysis.variable_type_whole(name, crate::model::witnesses::ReadPoint::position(w.span.start), Some(&module_index)) else { continue };
                vars_in_scope.push(serde_json::json!({
                    "var": name,
                    "type": file_analysis::format_inferred_type(&t),
                    "line": w.span.start.row,
                }));
              }
            }
        }

        let fmt = |ms: &[file_analysis::Shown]| ms.iter().map(file_analysis::format_inferred_type).collect::<Vec<_>>();
        let widening: Vec<serde_json::Value> = analysis
            .return_widening(sym.id, Some(&module_index))
            .iter()
            .map(|w| match w {
                file_analysis::ShownWidening::Top { members } => serde_json::json!({ "kind": "Top", "members": fmt(members) }),
                file_analysis::ShownWidening::Merged { members, to } => serde_json::json!({
                    "kind": "Merged",
                    "members": fmt(members),
                    "to": file_analysis::format_inferred_type(to),
                }),
            })
            .collect();

        let mut entry = serde_json::json!({
            "name": sym.name,
            "kind": format!("{:?}", sym.kind),
            "is_method": is_method,
            "line": sym.selection_span.start.row,
            "params": param_entries,
            "bag_return_type": bag_default,
            "bag_return_type_at_arity": serde_json::Value::Object(by_arity),
            "symbol_witness_count": symbol_witness_count,
            "vars_in_scope": vars_in_scope,
        });
        if let Some(shape) = bag_shape {
            entry["bag_return_shape"] = serde_json::json!(shape);
        }
        if let Some(prov) = provenance {
            entry["return_type_provenance"] = prov;
        }
        // How a call to it ends, and who said so — shown only when
        // something did (the top is "no evidence").
        let ends = analysis.symbol_ends(sym.id);
        if ends != witnesses::Ends::all() {
            let stated: Vec<String> = analysis
                .witnesses
                .for_attachment(&witnesses::WitnessAttachment::SymbolEffects(sym.id))
                .iter()
                .map(|w| format!("{:?}", w.source))
                .collect();
            entry["ends"] = serde_json::json!(ends.iter_names().map(|(n, _)| n.to_lowercase()).collect::<Vec<_>>());
            entry["ends_provenance"] = serde_json::json!(stated);
        }
        if !widening.is_empty() {
            entry["return_type_widening"] = serde_json::json!(widening);
        }
        if let Some(d) = sym.presentation.display {
            entry["display"] = serde_json::json!(format!("{:?}", d));
        }
        if sym.presentation.hide_in_outline {
            entry["hide_in_outline"] = serde_json::json!(true);
        }
        if opaque_return {
            entry["opaque_return"] = serde_json::json!(true);
        }
        if let Some(outline) = sym.presentation.label() {
            entry["outline_label"] = serde_json::json!(outline);
        }
        if let Some(verb) = sym.presentation.verb() {
            entry["verb"] = serde_json::json!(verb);
        }
        if let Some(d) = doc.as_ref() {
            let first_line = d.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            if !first_line.is_empty() {
                entry["doc_first_line"] = serde_json::json!(first_line);
            }
        }
        sub_entries.push(entry);
    }

    let parents = analysis.declared_parents(package_name).to_vec();

    let out = serde_json::json!({
        "package": package_name,
        "file": path,
        "framework": framework,
        // Why a name of this package that nothing declares is not reported.
        "open": open,
        "parents": parents,
        "total_witnesses_in_file": analysis.witnesses.len(),
        "subs": sub_entries,
    });

    eprintln!(
        "Dumped {} subs from {} (file: {})",
        subs.len(),
        package_name,
        out.get("file").and_then(|v| v.as_str()).unwrap_or("?")
    );
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}

/// --workspace-symbol <root> <query> — Search symbols
pub(crate) fn cli_workspace_symbol(root: &str, query: &str) {
    // Full startup so workspace symbols reflect plugin-synthesized entities
    // (helpers, routes, accessors), built with `root`'s plugins not cwd's.
    let (ws, idx) = cli_full_startup(root);
    let req = BatchReq {
        id: String::new(), q: "workspace-symbol".into(),
        file: String::new(), line: 0, col: 0,
        query: Some(query.to_string()), newname: None, text: None, override_scope: resolve::OverrideScope::default(),
    };
    // workspace-symbol emits engine-coordinated spans (0-based/byte) directly,
    // independent of the location seam; the dialect here is nominal.
    print_run_one(&ws, &idx, &req, CoordFmt::ZeroBasedByte);
}

#[cfg(test)]
mod declaring_file_tests {
    use super::order_declaring_files;

    /// `--dump-package` must consider EVERY file declaring a package, in a
    /// stable order — not whichever one an unordered map happens to yield.
    ///
    /// Perl packages are open. `PPI::XSAccessor` reopens `PPI::Token`, so two
    /// workspace files declare it, and the store this verb scans is a
    /// `DashMap`. Taking the first hit made the answer a coin flip:
    /// `--dump-package PPI::Token` alternated between `Token.pm` and
    /// `XSAccessor.pm` across five consecutive runs of one binary.
    ///
    /// That matters beyond tidiness because this output is used as a
    /// comparison ORACLE elsewhere in the project. A flaky oracle launders a
    /// real difference into noise and noise into a real difference, in both
    /// directions, silently.
    ///
    /// Base-verify by restoring the `break` in the collection loop: only one
    /// match survives and the length assertion fails.
    #[test]
    fn every_declaring_file_is_kept_and_ordered() {
        let unordered = vec![
            ("/w/PPI/XSAccessor.pm".to_string(), 2u8),
            ("/w/PPI/Token.pm".to_string(), 1u8),
        ];
        let ordered = order_declaring_files(unordered);
        assert_eq!(
            ordered.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
            vec!["/w/PPI/Token.pm", "/w/PPI/XSAccessor.pm"],
            "a reopened package's files must be kept and ordered, so the verb's \
             answer does not depend on map iteration order"
        );
        // Reversing the input must not reverse the answer.
        let other_way = order_declaring_files(vec![
            ("/w/PPI/Token.pm".to_string(), 1u8),
            ("/w/PPI/XSAccessor.pm".to_string(), 2u8),
        ]);
        assert_eq!(
            ordered.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
            other_way.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
            "the order must come from the paths, not from the input's order"
        );
    }
}

#[cfg(test)]
mod override_scope_tests {
    use super::*;
    use crate::index::resolve::OverrideScope;

    fn take(args: &[&str]) -> Result<(OverrideScope, Vec<String>), String> {
        let mut args = args.iter().map(|a| a.to_string()).collect();
        take_override_scope(&mut args).map(|scope| (scope, args))
    }

    /// The option is taken from either position and spelling, and leaves the
    /// arguments the verb reads.
    #[test]
    fn the_option_is_taken_out_of_the_arguments() {
        let rest = vec!["root".to_string(), "go".to_string()];
        assert_eq!(take(&["root", "go"]), Ok((OverrideScope::Hierarchy, rest.clone())));
        assert_eq!(take(&["--override-scope", "hierarchy", "root", "go"]), Ok((OverrideScope::Hierarchy, rest.clone())));
        assert_eq!(take(&["--override-scope", "dispatch", "root", "go"]), Ok((OverrideScope::Dispatch, rest.clone())));
        assert_eq!(take(&["root", "go", "--override-scope=dispatch"]), Ok((OverrideScope::Dispatch, rest)));
    }

    #[test]
    fn a_scope_that_is_neither_word_is_refused() {
        let wide = take(&["root", "go", "--override-scope", "wide"]).unwrap_err();
        assert!(wide.contains("`wide`"), "{wide}");
        assert_eq!(take(&["root", "go", "--override-scope"]).unwrap_err(), "`--override-scope` needs `hierarchy` or `dispatch`");
    }

    /// Each `--batch` request carries its own scope: the whole override family
    /// by default, and with `dispatch` the definition asked about and its call.
    #[test]
    fn a_batch_rename_follows_the_scope_its_request_names() {
        let file = std::env::temp_dir().join(format!("perl-lsp-batch-scope-{}.pl", std::process::id()));
        std::fs::write(
            &file,
            "package Base;\nsub run { 1 }\npackage Kid;\nour @ISA = ('Base');\nsub run { 2 }\npackage main;\nBase->run;\nKid->run;\n",
        )
        .unwrap();
        let (ws, idx) = (open_docs::OpenDocs::new(), module_index::ModuleIndex::new_for_test());
        let renamed = |scope: serde_json::Value| -> Vec<u64> {
            let mut ask = serde_json::json!({
                "id": "1", "q": "rename", "file": file.to_str().unwrap(), "line": 1, "col": 4, "newname": "go",
            });
            ask.as_object_mut().unwrap().extend(scope.as_object().unwrap().clone());
            let req: BatchReq = serde_json::from_value(ask).unwrap();
            let edits: serde_json::Value = serde_json::from_str(&run_one(&ws, &idx, &req, CoordFmt::ZeroBasedByte).unwrap()).unwrap();
            let mut rows: Vec<u64> =
                edits.as_object().unwrap().values().flat_map(|f| f.as_array().unwrap()).map(|e| e["line"].as_u64().unwrap()).collect();
            rows.sort();
            rows
        };
        assert_eq!(renamed(serde_json::json!({})), [1, 4, 6, 7], "both definitions and both calls");
        assert_eq!(renamed(serde_json::json!({"overrideScope": "dispatch"})), [1, 6], "Base's definition and its call");
        let _ = std::fs::remove_file(&file);
    }
}
