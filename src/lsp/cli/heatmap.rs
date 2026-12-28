//! `--heatmap` (fan-in/fan-out/dead-code report, JSON/CSV/HTML).

use super::*;
use crate::util::canonical_path::CanonicalPath;

/// Which symbols a usage heatmap lists: nameable callables and packages.
/// A listing policy, not an identity decision — identity is minted by the
/// CandidateSet at the symbol's declaration. Anonymous subs (`(anon)`) and
/// other non-identifier names have no nameable reference graph (their name
/// would cross-link every other anon); lexical variables, hash-key/field
/// slots, and handlers have no meaningful cross-file usage count.
fn heatmap_symbol_eligible(sym: &file_analysis::Symbol) -> bool {
    use file_analysis::SymKind;
    sym.name.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && matches!(
            sym.kind,
            SymKind::Sub
                | SymKind::Method
                | SymKind::Package
                | SymKind::Class
                | SymKind::Module
        )
}

/// What one declaration's row says, before it is rendered. Rendering reads
/// the file's text for its columns, so it runs in file order, apart from the
/// counting, which runs by name.
struct RowFacts {
    fan_in: usize,
    fan_out: Option<usize>,
    exported: bool,
    guard: Option<&'static str>,
    is_callable: bool,
    dead: bool,
    dead_export: bool,
}

/// One declaration's facts — the shared body every gather loop calls, so
/// fan-in counts come from the SAME `references()` projection by
/// construction (no second ref walk), read through `shared`: the sites of
/// one name are worked out once for all its declarations. Tier-specific
/// behavior arrives as data, never a family flag: `visibility` is the mask
/// override to apply, and the entry-point guard reads the analysis
/// language's declared `entrypoint_symbols`.
///
/// `forced_fan_in` is the relational pre-prune verdict: `Some(0)` means the
/// row store proved this declaration's references projection empty (no ref
/// row for its name), so the `references()` walk is skipped and fan-in is 0.
/// The pre-prune may only ever assert PROVABLY-EMPTY, never a substituted
/// count — `None` runs the full projection, and every computed fan-in still
/// comes from `references()`. `dead_export_override` is the row-backed
/// unused-exports verdict, passed ONLY alongside a skipped walk (where it is
/// provably equal to what the projection would derive); whenever the
/// projection runs, `None` lets it decide (exported with zero cross-file
/// references) — strictly more accurate than candidate rows, which
/// over-approximate real references.
#[allow(clippy::too_many_arguments)]
fn heatmap_symbol_facts(
    ws: &open_docs::OpenDocs,
    shared: &resolve::SharedWalks<'_>,
    routing_idx: &dyn file_analysis::CrossFileLookup,
    path: &CanonicalPath,
    analysis: &file_analysis::FileAnalysis,
    sym: &file_analysis::Symbol,
    visibility: resolve::RoleMask,
    scope: resolve::OverrideScope,
    has_dynamic_dispatch: bool,
    forced_fan_in: Option<usize>,
    dead_export_override: Option<bool>,
) -> RowFacts {
    use file_analysis::{Namespace, RefKind, SymKind};
    use std::collections::HashSet;

    // fan_in = the references image minus the symbol's declaration site(s);
    // cross_file_fan_in additionally drops every same-file reference (the
    // dead-export test: an export used only by its own module is dead to
    // consumers). Both project from the ONE `references()` set minted at the
    // declaration — identity is never re-derived heatmap-side. Pack routing
    // is a construction fact (VISIBLE-wide walk), declared here exactly as
    // the references/goto-def CLI mirrors declare it.
    //
    // The relational pre-prune (`forced_fan_in`) may skip this walk only when
    // the row store proved it empty; a computed count always comes from here.
    let (fan_in, cross_file_fan_in) = match forced_fan_in {
        Some(n) => (n, 0usize),
        None => {
            let mut cs = crate::util::ghost_stats::timed("heatmap.mint", || resolve::resolve(
                ws,
                analysis,
                open_docs::FileKey::Path(path.clone()),
                sym.selection_span.start,
                Some(routing_idx),
                scope,
            ));
            cs = cs.with_visibility(visibility);
            let image = crate::util::ghost_stats::timed("heatmap.references", || cs.reference_image(shared));
            let fan_in = image.uses() - usize::from(image.is_use(path, sym.selection_span));
            let cross_file = image.uses() - image.uses_in(path);
            (fan_in, cross_file)
        }
    };

    // fan_out = distinct callee names referenced inside this body (subs /
    // methods only). Packages have no body to scan.
    let is_callable = matches!(sym.kind, SymKind::Sub | SymKind::Method);
    let fan_out: Option<usize> = if is_callable {
        let _t = crate::util::ghost_stats::ScopedNs::start("heatmap.fanout");
        let mut callees: HashSet<&str> = HashSet::new();
        for r in analysis.refs().inside(sym.span) {
            if matches!(
                analysis.resolved_kind(r, Some(routing_idx)),
                RefKind::FunctionCall | RefKind::MethodCall { .. } | RefKind::DispatchCall { .. }
            ) {
                callees.insert(r.unqualified_target_name(analysis.names()));
            }
        }
        callees.remove(sym.name.as_str());
        Some(callees.len())
    } else {
        None
    };

    let exported = analysis.exports_name(&sym.name);
    let native = matches!(sym.namespace, Namespace::Language);

    // Reachability guard — why a zero-fan-in symbol is NOT flagged dead.
    // Ordered most-specific-first. Address-taken / used-as-value functions
    // need no guard: a non-call reference (`&fn`, function-pointer decay) is
    // still a reference, so it lands in `fan_in` and never reaches here.
    let guard: Option<&'static str> = if fan_in > 0 {
        None
    } else if exported {
        Some("exported")
    } else if sym.is_constructor() {
        Some("constructor")
    } else if !native {
        Some("framework-synthesized")
    } else if is_callable
        && crate::build::language_driver::LanguageRegistry::caps(&analysis.language)
            .entrypoint_symbols
            .contains(&sym.name.as_str())
    {
        // Runtime entry (C/C++ `main`): entered over the ABI, never a source
        // call site the static graph can see. The language declares which
        // names are entry points; nothing here compares names or families.
        Some("entry-point")
    } else if matches!(sym.kind, SymKind::Package | SymKind::Class | SymKind::Module) {
        Some("package-implicit-use")
    } else if has_dynamic_dispatch
        && matches!(sym.kind, SymKind::Sub | SymKind::Method)
        && sym.package.as_deref().is_some_and(|p| p != "main")
    {
        Some("dynamic-dispatch")
    } else {
        None
    };

    let dead = fan_in == 0 && guard.is_none();
    // A dead export is an EXPORTED callable with no cross-file reference —
    // orthogonal to `dead_code_candidate` (which the `exported` guard shields).
    // Row-backed when the pre-prune supplied a verdict; otherwise the
    // projection's cross-file count answers it.
    let dead_export = match dead_export_override {
        Some(v) => v,
        None => is_callable && exported && cross_file_fan_in == 0,
    };
    RowFacts { fan_in, fan_out, exported, guard, is_callable, dead, dead_export }
}

fn heatmap_row(path: &CanonicalPath, sym: &file_analysis::Symbol, facts: &RowFacts, sources: &mut SourceCache) -> serde_json::Value {
    let path_str = path.display().to_string();
    let (line, col) = sources.display(
        &path_str,
        sym.selection_span.start.row,
        sym.selection_span.start.column,
    );
    serde_json::json!({
        "name": sym.name,
        "kind": format!("{:?}", sym.kind),
        "package": sym.package,
        "file": path_str,
        "line": line,
        "col": col,
        "fan_in": facts.fan_in,
        "fan_out": facts.fan_out,
        "exported": facts.exported,
        "dead_code_candidate": facts.dead,
        "dead_export": facts.dead_export,
        "reachable_guard": facts.guard,
    })
}

/// One declaration's heatmap row as the default sweep computes it
/// (workspace scope, the default override scope, no pre-prune).
#[cfg(all(test, feature = "php", feature = "python"))]
pub(crate) fn heatmap_row_for_test(
    ws: &open_docs::OpenDocs,
    idx: &(dyn file_analysis::CrossFileLookup + Sync),
    path: &std::path::Path,
    analysis: &file_analysis::FileAnalysis,
    sym: &file_analysis::Symbol,
) -> serde_json::Value {
    let path = crate::util::canonical_path::CanonicalPath::fixture(path);
    let facts = heatmap_symbol_facts(
        ws,
        &resolve::SharedWalks::new(ws, Some(idx)),
        idx,
        &path,
        analysis,
        sym,
        resolve::RoleMask::EDITABLE,
        resolve::OverrideScope::default(),
        false,
        None,
        None,
    );
    heatmap_row(&path, sym, &facts, &mut SourceCache::new(CoordFmt::EditorOneBasedChar))
}

/// The relational pre-prune a tier hands its items: the DISTINCT ref-name
/// key set (a name absent here has a provably-empty references projection)
/// and the unused-export keys, `(path, name, row, col)`.
type PruneIndex = (
    std::collections::HashSet<String>,
    std::collections::HashSet<(String, String, usize, usize)>,
);

/// One heatmap work item: an eligible declaration plus the tier facts its
/// row needs — the routing index, the pre-prune (row-store-backed tiers
/// only), the visibility override. Tier-specific behavior arrives as data
/// here, never as a family flag in the row builder.
struct HeatmapItem<'a> {
    routing: &'a (dyn file_analysis::CrossFileLookup + Sync),
    path: &'a CanonicalPath,
    analysis: &'a file_analysis::FileAnalysis,
    sym: &'a file_analysis::Symbol,
    prune: Option<&'a PruneIndex>,
    visibility: resolve::RoleMask,
}

impl HeatmapItem<'_> {
    /// The row store's verdict for this declaration, when its tier has one:
    /// `(forced_fan_in, dead_export_override)`. A name with no reference
    /// row anywhere has a provably-empty projection, so the walk is skipped
    /// and fan-in forced to 0; a `None` tier always takes the full
    /// projection. The dead-export verdict substitutes ONLY alongside a
    /// skipped walk, where it is provably equal to what the projection
    /// would derive (no ref rows at all ⇒ no cross-file references). When
    /// the walk runs, the projection decides: a candidate row is an
    /// over-approximation, so the rows can say "maybe used" for an export
    /// whose every candidate the matcher rejects — a real dead export the
    /// row verdict would mask.
    fn prune_verdict(&self) -> (Option<usize>, Option<bool>) {
        let Some((referenced_names, dead_keys)) = self.prune else {
            return (None, None);
        };
        let sym = self.sym;
        let key = file_analysis::name_match_key(&sym.name, self.analysis.names());
        let forced = if referenced_names.contains(&key) {
            None // has reference rows — the projection must run
        } else {
            Some(0usize) // no reference row anywhere → provably empty
        };
        let dead_export = forced.map(|_| {
            let is_callable = matches!(
                sym.kind,
                file_analysis::SymKind::Sub | file_analysis::SymKind::Method
            );
            let sel = sym.selection_span.start;
            is_callable
                && dead_keys.contains(&(
                    self.path.to_string_lossy().to_string(),
                    sym.name.clone(),
                    sel.row,
                    sel.column,
                ))
        });
        (forced, dead_export)
    }
}

/// --heatmap <root> [--csv|--html] [--include-deps] [--all] — Code-usage heatmap.
///
/// Emits per-symbol USAGE metrics as a projection of the resolution
/// CandidateSet (`docs/adr/resolution-candidate-set.md`): fan-in is the
/// `references()` image of the set minted at each symbol's declaration —
/// the SAME set the references/rename verbs project from, so heatmap counts
/// cannot diverge from what `textDocument/references` answers, and every
/// construction axis (visibility masks, group/attr field splats, override
/// families, future closure/delegation gating) is inherited for free. It is
/// a reporting view, not a new analysis tier:
///
///   * fan_in  — how many reference sites a symbol has across the workspace
///               (call sites; the symbol's own declaration is excluded).
///   * fan_out — how many DISTINCT callees a sub/method references in its body
///               (cheap intra-file span containment; `null` for packages).
///   * dead_code_candidate — fan_in == 0 AND no reachability guard fired.
///   * dead_export — an EXPORTED sub with zero CROSS-FILE references (the
///               unused-exports view, `docs/adr/relational-ref-index.md`);
///               orthogonal to dead_code_candidate, which the `exported`
///               guard shields. Sound in one direction (row candidates
///               over-approximate references). When the relational store
///               covers the workspace it also PRE-PRUNES the fan-in walk for
///               provably-unreferenced names; the answer is unchanged, only
///               the work is skipped, and it degrades to the full projection
///               when the store is absent (cold cache, `--include-deps`).
///
/// HONEST LABEL: a "dead-code candidate" here is an UNREFERENCED SYMBOL — a
/// reachability heuristic, NOT MISRA C:2012 Rule 2.2 dead code (undecidable).
/// We OVER-APPROXIMATE reachability (sound for "is it live?", may under-report
/// dead): a symbol is treated as reachable (never flagged) when it is exported,
/// is a constructor, or — for methods, when ANY file in the workspace dispatches
/// dynamically (`$obj->$method`) — could be reached through an edge the static
/// graph can't see. Failure modes: symbolic code refs (`\&name`, `&{$n}`),
/// `can`/`->$method` with an unresolved name, `AUTOLOAD`, and string `eval` are
/// invisible; function candidates assume none of these reach them.
pub(crate) fn cli_heatmap(root: &str, opts: &[String]) {
    let csv = opts.iter().any(|a| a == "--csv");
    let html = opts.iter().any(|a| a == "--html");
    let include_deps = opts.iter().any(|a| a == "--include-deps");
    // By default only candidate-eligible kinds (subs/methods/packages with a
    // body) are listed; `--all` keeps every counted symbol in `symbols`.
    let emit_all = opts.iter().any(|a| a == "--all");

    let (ws, idx) = cli_full_startup(root);

    let sweep = crate::index::sweep::CorpusSweep::open(&idx);
    if let Some(cap) = sweep.cache_cap() {
        eprintln!("Rehydration cache: {} MiB for the sweep", cap / (1024 * 1024));
    }
    let entries = sweep.registered_whole();

    // Workspace-level soundness gate. Any dynamic method dispatch makes the
    // static call graph an under-approximation of method reachability, so a
    // zero-fan-in METHOD can't be proven dead. Pack files contribute too
    // (virtual / function-pointer dispatch counts the same).
    let mut dynamic_dispatch_sites: u64 = 0;
    for (_p, analysis) in &entries {
        dynamic_dispatch_sites += analysis.dynamic_dispatch_sites as u64;
    }
    let has_dynamic_dispatch = dynamic_dispatch_sites > 0;

    // References across open + workspace files; `--include-deps` also walks
    // cached @INC modules so a library symbol used only from a dependency
    // shows nonzero fan-in. Applied as the CandidateSet's construction-time
    // visibility so every projection inherits it. The default matches the
    // set's own verdict — every heatmap symbol is workspace-declared, so
    // `references_mask_for` answers EDITABLE by construction — while skipping
    // that verdict's per-symbol whole-store scan.
    let mask = if include_deps {
        resolve::RoleMask::VISIBLE
    } else {
        resolve::RoleMask::EDITABLE
    };
    let scope = resolve::OverrideScope::default();

    // Heatmap output keeps its established 1-based/char coordinates
    // (`CoordFmt::EditorOneBasedChar`).
    let mut symbol_rows: Vec<serde_json::Value> = Vec::new();
    let mut dead_rows: Vec<serde_json::Value> = Vec::new();
    let mut dead_export_rows: Vec<serde_json::Value> = Vec::new();


    // Relational pre-prune (`docs/adr/relational-ref-index.md`, phase 4). The
    // row store answers two things the per-declaration `references()` walk
    // would otherwise rediscover file-by-file: which names have ANY reference
    // row (a name absent here has a provably-empty projection → fan-in 0, walk
    // skipped) and which exported syms have no cross-file reference (the
    // unused-exports view → the dead-export verdict, no walk). Both are SOUND
    // ONLY when the store covers every file the walk would scan, so this is
    // gated: the store available and covering every workspace entry, and EDITABLE scope — `--include-deps`
    // widens the walk to @INC files whose ref rows this Perl store does not
    // witness. Any gate unmet ⇒ `None` ⇒ every declaration takes the full
    // projection and the dead-export verdict is derived from it (unchanged
    // behavior; pure fallback). TODO(pack-prune): a pack language's symbols
    // always take the projection — the prune has only been proven against
    // Perl's store.
    let hub = crate::build::language_driver::LanguageRegistry::served().caps().hub_enrichment;
    let perl_prune: Option<PruneIndex> = if hub && !include_deps {
        match (idx.ref_prune_index(), idx.unused_exported_syms()) {
            (Some((referenced_names, shredded)), Some(dead)) => {
                let covered = entries
                    .iter()
                    .all(|(p, _)| shredded.contains(p.to_string_lossy().as_ref()));
                if covered {
                    let dead_keys = dead
                        .into_iter()
                        .map(|d| (d.path, d.name, d.start_row, d.start_col))
                        .collect();
                    Some((referenced_names, dead_keys))
                } else {
                    None
                }
            }
            _ => None,
        }
    } else {
        None
    };

    // One work item per eligible declaration, through `heatmap_symbol_facts`
    // — the one place fan-in/fan-out/dead are computed, so Perl and pack
    // share the exact `references()` projection. `hidden_in_outline` folds
    // arity-variant accessor twins / DSL-import infrastructure into their
    // listed primary (same contract the outline honors);
    // `heatmap_symbol_eligible` keeps it to nameable callables/packages.
    let mut items: Vec<HeatmapItem<'_>> = Vec::new();
    for (path, analysis) in &entries {
        for sym in analysis.symbols().every() {
            if sym.hidden_in_outline() || !heatmap_symbol_eligible(sym) {
                continue;
            }
            items.push(HeatmapItem { routing: &idx, path, analysis, sym, prune: perl_prune.as_ref(), visibility: mask });
        }
    }

    // The declarations of one name read the same sites, so they are gathered
    // together: a name's sites are worked out by the first of them and
    // dropped with the last, and at most one name per Rayon worker is held
    // (`RAYON_NUM_THREADS` bounds it — the knob that trades wall for peak
    // RSS, since each worker also holds its own in-flight rehydrated
    // candidates). The most declared names start first, so none is left to
    // run alone at the end. Results land IN ITEM ORDER and are folded below:
    // the report's sorts are stable and `dead_code_candidates` is emitted
    // unsorted, so gather order reaches the output and must equal the serial
    // order (two runs byte-identical is the acceptance). No channel — unlike
    // `--check` nothing streams; the report is sorted whole.
    let _g_gather = crate::util::timings::PhaseGuard::start("cli::heatmap_gather");
    let mut by_name: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
    for (i, item) in items.iter().enumerate() {
        by_name.entry(file_analysis::name_match_key(&item.sym.name, item.analysis.names())).or_default().push(i);
    }
    let mut names: Vec<Vec<usize>> = by_name.into_values().collect();
    names.sort_by_key(|declared| std::cmp::Reverse(declared.len()));
    let mut results: Vec<(usize, RowFacts)> = {
        use rayon::prelude::*;
        names
            .into_par_iter()
            .flat_map(|declared| {
                let shared = resolve::SharedWalks::new(&ws, Some(&idx));
                let facts = |i: usize| {
                    let item = &items[i];
                    let _file = crate::util::timings::current_file_scope(crate::util::slow_files::Work::Counting, Some(item.path));
                    let (forced_fan_in, dead_export_override) = item.prune_verdict();
                    let facts = heatmap_symbol_facts(
                        &ws,
                        &shared,
                        item.routing,
                        item.path,
                        item.analysis,
                        item.sym,
                        item.visibility,
                        scope,
                        has_dynamic_dispatch,
                        forced_fan_in,
                        dead_export_override,
                    );
                    (i, facts)
                };
                declared.into_par_iter().map(facts).collect::<Vec<_>>()
            })
            .collect()
    };
    results.sort_by_key(|(i, _)| *i);
    drop(_g_gather);
    let mut sources = SourceCache::new(CoordFmt::EditorOneBasedChar);
    for (i, facts) in &results {
        let row = heatmap_row(items[*i].path, items[*i].sym, facts, &mut sources);
        if facts.dead {
            dead_rows.push(row.clone());
        }
        if facts.dead_export {
            dead_export_rows.push(row.clone());
        }
        if emit_all || facts.is_callable || facts.dead {
            symbol_rows.push(row);
        }
    }

    // Heaviest fan-in first — the hotspots a reader wants up top.
    symbol_rows.sort_by(|a, b| {
        b["fan_in"].as_u64().cmp(&a["fan_in"].as_u64())
            .then_with(|| a["file"].as_str().cmp(&b["file"].as_str()))
            .then_with(|| a["line"].as_u64().cmp(&b["line"].as_u64()))
    });
    // Dead exports read best alphabetically — this is a to-triage list, not a
    // hotspot ranking.
    dead_export_rows.sort_by(|a, b| {
        a["name"].as_str().cmp(&b["name"].as_str())
            .then_with(|| a["file"].as_str().cmp(&b["file"].as_str()))
            .then_with(|| a["line"].as_u64().cmp(&b["line"].as_u64()))
    });

    if csv {
        println!("name,kind,package,file,line,col,fan_in,fan_out,exported,dead_code_candidate,dead_export,reachable_guard");
        let cell = |v: &serde_json::Value| -> String {
            match v {
                serde_json::Value::Null => String::new(),
                serde_json::Value::String(s) => csv_escape(s),
                other => other.to_string(),
            }
        };
        for r in &symbol_rows {
            println!(
                "{},{},{},{},{},{},{},{},{},{},{},{}",
                cell(&r["name"]), cell(&r["kind"]), cell(&r["package"]), cell(&r["file"]),
                cell(&r["line"]), cell(&r["col"]), cell(&r["fan_in"]), cell(&r["fan_out"]),
                cell(&r["exported"]), cell(&r["dead_code_candidate"]), cell(&r["dead_export"]),
                cell(&r["reachable_guard"]),
            );
        }
        return;
    }

    let out = serde_json::json!({
        "schema": "perl-lsp.heatmap.v1",
        "kind": "usage-heatmap",
        "label": "dead_code_candidate: a symbol with no references found — a review queue, not a delete list. Confirm it's unused before removing.",
        "dead_export_label": "dead_export: an EXPORTED sub with no reference from any OTHER file — its export earns nothing, though the module may use it internally. Sound-in-one-direction (rows over-approximate references, so zero cross-file candidates means truly unused by consumers; a nonzero count is never read as 'used'). A review queue for shrinking export surface, not a delete list.",
        "soundness": "Flagging errs toward reachable, so it never flags exported symbols, constructors, framework-synthesized members, packages, or (when the workspace uses dynamic dispatch) any method. C/C++ dead-code is more over-approximate: `main` and address-taken functions are shielded, but a zero-fan-in symbol may still be exported/`extern \"C\"` ABI surface, a callback wired through a function pointer the graph can't follow, or a template instantiated in an unscanned translation unit — treat the list as a review queue.",
        "root": root,
        "files_indexed": entries.len(),
        "dynamic_dispatch_sites": dynamic_dispatch_sites,
        "include_deps": include_deps,
        "summary": {
            "symbols_reported": symbol_rows.len(),
            "dead_code_candidates": dead_rows.len(),
            "dead_exports": dead_export_rows.len(),
        },
        "symbols": symbol_rows,
        "dead_code_candidates": dead_rows,
        "dead_exports": dead_export_rows,
    });

    // `--html` wraps the SAME report in a self-contained, offline viewer
    // (treemap heat + fan-in/fan-out butterfly). No external assets: the
    // report JSON is embedded so the file opens straight off disk.
    if html {
        println!("{}", heatmap_html(&out));
        return;
    }

    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}

/// Render a `--heatmap` report as a single self-contained HTML document.
///
/// The whole report is embedded as a `<script type="application/json">`
/// blob and drawn client-side with dependency-free SVG — no CDN, no build
/// step, opens with a `file://` URL. Two views over the same `symbols[]`:
/// a squarified treemap (tile area = fan_in+1, color = fan_in heat,
/// dead-code candidates outlined) and a back-to-back fan-in/fan-out
/// butterfly of the hottest symbols.
fn heatmap_html(report: &serde_json::Value) -> String {
    // The report carries file paths (attacker-adjacent text), so escape every
    // `<` to its JSON unicode form: that makes a stray `</script>` impossible
    // regardless of content, and `JSON.parse` restores the `<` client-side.
    let data = serde_json::to_string(report)
        .unwrap_or_else(|_| "{}".to_string())
        .replace('<', "\\u003c");
    HEATMAP_HTML_TEMPLATE.replace("__HEATMAP_DATA__", &data)
}

/// Self-contained viewer template; `__HEATMAP_DATA__` is replaced with the
/// embedded report JSON. Kept as one literal so the asset travels with the
/// binary (no runtime file lookup, no build-time bundling).
const HEATMAP_HTML_TEMPLATE: &str = include_str!("../../heatmap.html");

/// Minimal RFC-4180 CSV field escaping: quote when the value contains a
/// comma, quote, or newline; double embedded quotes.
fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}
