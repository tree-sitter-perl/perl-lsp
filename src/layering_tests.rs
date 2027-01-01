//! The layer DAG, enforced. CLAUDE.md's architecture rules #1/#2 say
//! data flows down only and the model never touches the tree; this
//! suite makes a violation a red `cargo test` instead of a review
//! catch. (The alternative — a crate-per-layer workspace — buys the
//! same guarantee from the compiler at the price of five published
//! crates; the executed-and-rejected split lives on branch `workspace-split`.)
//!
//! The tree IS the map: a module's layer is its top-level directory
//! (`src/model/**` = Model, `src/build/**` = Build, …), so placing a
//! file places it in the architecture. The only non-directory members
//! are `cst.rs` (the Cst layer is one module) and `main.rs` (the Lsp
//! entry point); any other `.rs` directly under `src/` is unassigned
//! and fails the walk.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// Layer order — an import may only point at the same layer or lower.
/// `Util` sits below everything: std-only instrumentation with no crate
/// imports at all (`util_tier_is_std_only` enforces the stronger rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Layer {
    Util = 0,
    Solver = 1,
    Model = 2,
    Cst = 3,
    Build = 4,
    Index = 5,
    Lsp = 6,
}

/// Top-level path segment → layer. `crate::build::builder::…` resolves
/// through its first segment, so the directory name is the whole story.
fn layer_of_segment(seg: &str) -> Option<Layer> {
    Some(match seg {
        "util" => Layer::Util,
        "solver" => Layer::Solver,
        "model" => Layer::Model,
        "cst" => Layer::Cst,
        "build" => Layer::Build,
        "index" => Layer::Index,
        "lsp" => Layer::Lsp,
        _ => return None,
    })
}

/// Non-test source files with their layer and owning module, derived
/// from the tree. A file directly under a layer dir IS its module; a
/// file nested deeper (a split module's directory) reports the
/// directory's module name, so a submodule can't dodge the DAG or the
/// allowlists below. Test suites (`*_tests.rs` / `*_test.rs`) are
/// exempt — they deliberately drive lower layers through upper ones.
fn source_files() -> Vec<(PathBuf, Layer, String)> {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = Vec::new();
    for entry in fs::read_dir(&src).expect("read src/") {
        let path = entry.expect("dir entry").path();
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
        if path.is_dir() {
            let layer = layer_of_segment(&stem)
                .unwrap_or_else(|| panic!("src/{stem}/ is not a layer directory"));
            collect_rs(&path, layer, None, &mut out);
            continue;
        }
        if path.extension().is_none_or(|e| e != "rs") || is_test_file(&stem) {
            continue;
        }
        let layer = match stem.as_str() {
            "main" => Layer::Lsp,
            "cst" => Layer::Cst,
            _ => panic!(
                "unassigned module src/{stem}.rs — place it in a layer directory \
                 (util/ solver/ model/ cst build/ index/ lsp/)"
            ),
        };
        out.push((path, layer, stem));
    }
    out
}

fn is_test_file(stem: &str) -> bool {
    // `_test_corpus`: data-only fixture files consumed via `#[path]` from
    // test suites — never compiled into the production binary.
    stem.ends_with("_tests")
        || stem.ends_with("_test")
        || stem.ends_with("_test_corpus")
        || stem == "layering_tests"
}

fn collect_rs(
    dir: &PathBuf,
    layer: Layer,
    module: Option<&str>,
    out: &mut Vec<(PathBuf, Layer, String)>,
) {
    for entry in fs::read_dir(dir).unwrap_or_else(|_| panic!("read {}", dir.display())) {
        let path = entry.expect("dir entry").path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string)
        else {
            continue;
        };
        if path.is_dir() {
            // First directory under the layer names the module; deeper
            // nesting stays attributed to it.
            collect_rs(&path, layer, Some(module.unwrap_or(&stem)), out);
            continue;
        }
        if path.extension().is_none_or(|e| e != "rs") || is_test_file(&stem) {
            continue;
        }
        out.push((path.clone(), layer, module.unwrap_or(&stem).to_string()));
    }
}

/// `crate::xxx` references in non-test code, with `use` lines and
/// inline paths both counted. Lines inside `#[cfg(test)]` regions are
/// NOT excluded — test modules live in `_tests.rs` files here, which
/// the walker already skips.
fn crate_refs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let needle = b"crate::";
    let mut i = 0;
    while let Some(j) = text[i..].find("crate::").map(|j| i + j) {
        i = j + needle.len();
        // skip `::crate::` false positives and doc-comment mentions in
        // strings is overkill; module names are what we extract.
        let rest = &bytes[i..];
        let end = rest
            .iter()
            .position(|c| !(c.is_ascii_alphanumeric() || *c == b'_'))
            .unwrap_or(rest.len());
        if end > 0 {
            out.push(text[i..i + end].to_string());
        }
    }
    out
}

/// The util tier's charter is stricter than down-only: std-only, no
/// `crate::` references at all. Without this, util would be a laundering
/// hole — a file could dodge the DAG by moving there while still
/// importing model/build internals.
#[test]
fn util_tier_is_std_only() {
    let mut violations = Vec::new();
    for (f, layer, _module) in source_files() {
        if layer != Layer::Util {
            continue;
        }
        let text = fs::read_to_string(&f).expect("read source");
        for (ln, line) in text.lines().enumerate() {
            if line.contains("crate::") {
                violations.push(format!(
                    "{}:{}: util is std-only — no crate:: references",
                    f.display(),
                    ln + 1,
                ));
            }
        }
    }
    assert!(violations.is_empty(), "util-tier violations:\n{}", violations.join("\n"));
}

/// The solver's charter is stricter than down-only too: it names no crate
/// module but itself and util, so the engine's types never leak into it
/// and what it needs of the engine arrives through `EngineRules`.
#[test]
fn solver_layer_names_only_util() {
    let mut violations = Vec::new();
    for (f, layer, _module) in source_files() {
        if layer != Layer::Solver {
            continue;
        }
        let text = fs::read_to_string(&f).expect("read source");
        for target in crate_refs(&text) {
            if !matches!(target.as_str(), "solver" | "util") {
                violations.push(format!("{} names crate::{target} — the solver names only itself and util", f.display()));
            }
        }
    }
    assert!(violations.is_empty(), "solver-layer violations:\n{}", violations.join("\n"));
}

/// A persisted Surface is stamped with the sources that decide its content
/// (build.rs): the model and every layer under it. One left out keeps
/// serving surfaces an older build of that layer computed.
#[test]
fn surfaces_are_stamped_by_the_model_and_every_layer_under_it() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let build = fs::read_to_string(root.join("build.rs")).expect("read build.rs");
    let list = build.lines().find(|l| l.contains("for layer in [")).expect("the surface lane's layers");
    for (f, layer, _module) in source_files() {
        let dir = f.strip_prefix(root.join("src")).ok().and_then(|p| p.iter().next()).expect("src/<layer>").to_string_lossy();
        let named = list.contains(&format!("\"src/{dir}\""));
        assert_eq!(named, layer <= Layer::Model, "src/{dir} in build.rs's surface lane");
    }
}

/// Rule: every `crate::X` reference points at the same layer or lower.
#[test]
fn imports_flow_down_only() {
    let mut violations = Vec::new();
    for (f, my_layer, _module) in source_files() {
        let text = fs::read_to_string(&f).expect("read source");
        for target in crate_refs(&text) {
            let Some(target_layer) = layer_of_segment(&target) else {
                continue; // not a layer path (a type/fn at crate root, etc.)
            };
            if target_layer > my_layer {
                violations.push(format!(
                    "{} ({:?}) imports crate::{} ({:?}) — data flows down only",
                    f.display(),
                    my_layer,
                    target,
                    target_layer,
                ));
            }
        }
    }
    assert!(violations.is_empty(), "layer violations:\n{}", violations.join("\n"));
}

/// Rule #2's teeth: the model layer never touches the tree. The only
/// tree-sitter name it may utter is `Point` (plus the serde shim that
/// wraps it). `cst` may not appear at all — the typed view is for
/// sanctioned tree consumers, and the model is not one.
#[test]
fn model_layer_cannot_walk_trees() {
    let mut violations = Vec::new();
    for (f, layer, _module) in source_files() {
        if !matches!(layer, Layer::Model | Layer::Solver) {
            continue;
        }
        let text = fs::read_to_string(&f).expect("read source");
        for (ln, line) in text.lines().enumerate() {
            let mut i = 0;
            while let Some(j) = line[i..].find("tree_sitter::").map(|j| i + j) {
                i = j + "tree_sitter::".len();
                let rest = &line[i..];
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                let name = &rest[..end];
                if name != "Point" {
                    violations.push(format!(
                        "{}:{}: tree_sitter::{} — the model is Point-only",
                        f.display(),
                        ln + 1,
                        name,
                    ));
                }
            }
            for forbidden in ["TreeCursor", "child_by_field_name", "named_child("] {
                if line.contains(forbidden) {
                    violations.push(format!(
                        "{}:{}: `{}` — tree walking belongs in the builder",
                        f.display(),
                        ln + 1,
                        forbidden,
                    ));
                }
            }
        }
        if text.contains("crate::cst") {
            violations.push(format!(
                "{}: imports crate::cst — the typed view is for tree consumers",
                f.display(),
            ));
        }
    }
    assert!(violations.is_empty(), "rule #2 violations:\n{}", violations.join("\n"));
}

/// Only the builder layer (and `cst` itself) may speak the grammar:
/// `ts_parser_perl::` anywhere above `build` means a second parser
/// entry point is growing. The index layer gets a pass for parsing
/// (resolver/document call `builder::create_parser`), so the check is
/// on the grammar crate, not `tree_sitter` generally.
#[test]
fn grammar_stays_in_the_builder_layer() {
    let mut violations = Vec::new();
    for (f, layer, _module) in source_files() {
        if layer == Layer::Build || layer == Layer::Cst {
            continue;
        }
        // main.rs hosts --parse; backend/document parse via
        // builder::create_parser. Direct grammar naming outside
        // build/cst is the smell.
        let text = fs::read_to_string(&f).expect("read source");
        for (ln, line) in text.lines().enumerate() {
            if line.contains("ts_parser_perl::") {
                violations.push(format!(
                    "{}:{}: names the grammar directly — route through builder::create_parser",
                    f.display(),
                    ln + 1,
                ));
            }
        }
    }
    assert!(violations.is_empty(), "grammar violations:\n{}", violations.join("\n"));
}

/// Whole-copy registration is BUDGETED, not free: every call site of an API
/// that pins an unstripped `FileAnalysis` resident must appear here with a
/// reason its residency is bounded. The stripped alternatives
/// (`register_symbols_stripping` / `register_workspace_stripping` /
/// `prepare_pack_parts` / `workspace_parts` + the deferred writer
/// halves) are the DEFAULT for anything bulk — a new call site of the APIs
/// below compiles and passes every functional test while silently
/// re-pinning the gigabytes the eviction axes strip (the chromium 20 GB
/// wall), so this test is the tripwire: to add one, add the (file, count)
/// here WITH a bounded-residency justification in the code.
#[test]
fn whole_copy_registration_sites_are_allowlisted() {
    // fn name → (file stem, expected call-site count, why it's bounded)
    let allow: Vec<(&str, Vec<(&str, usize, &str)>)> = vec![
        (
            "register_symbols",
            vec![
                // The degraded/unpersisted worker arm (tripwire-counted).
                ("module_resolver", 1, "degraded/unpersisted arm, tripwire-counted"),
                // The invalidation swap's unpersisted fallback — bounded by
                // in-session edit volume, whole so the bag stays recoverable.
                ("pack_invalidator", 1, "unpersisted-edit fallback"),
            ],
        ),
        (
            "register_symbols_inner",
            vec![
                ("module_index", 2, "the two registration front doors"),
                (
                    "module_resolver",
                    3,
                    "stub/full warm lanes + deferred writer — all take prepare_pack_parts output",
                ),
            ],
        ),
        // register_workspace_module: TEST-ONLY today (fixtures build whole
        // copies directly). Its first production caller lands here.
        ("register_workspace_module", vec![]),
        // `insert_cache` stores a WHOLE copy by construction (`persisted:
        // false` — nothing was written, so the strip has no licence): CLI and
        // test fixtures only. A production caller pins whole copies without
        // tripping any other gate, so it lands here first.
        ("insert_cache", vec![]),
        (
            "register_workspace_resident",
            vec![
                ("backend", 1, "watcher re-register — bounded by external change volume"),
                ("module_index", 1, "register_workspace_module's residency half"),
            ],
        ),
        (
            "register_workspace_residency",
            vec![
                ("module_index", 1, "register_workspace_stripping's residency half"),
                ("module_resolver", 2, "deferred writer halves — stripped arcs only"),
            ],
        ),
    ];
    let mut violations: Vec<String> = Vec::new();
    for (name, files) in &allow {
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (path, _layer, stem) in source_files() {
            let text = fs::read_to_string(&path).unwrap();
            let needle = format!("{name}(");
            for line in text.lines() {
                let t = line.trim_start();
                if t.starts_with("//") {
                    continue;
                }
                let mut rest = t;
                while let Some(pos) = rest.find(&needle) {
                    // A call site, not the definition, and not a
                    // longer-named sibling (`register_symbols_inner(`
                    // must not count as `register_symbols(`).
                    let before = &rest[..pos];
                    let defn = before.trim_end().ends_with("fn");
                    let word_start = pos == 0
                        || !rest[..pos]
                            .chars()
                            .next_back()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    if !defn && word_start {
                        *seen.entry(stem.clone()).or_default() += 1;
                    }
                    rest = &rest[pos + needle.len()..];
                }
            }
        }
        let expected: HashMap<String, usize> =
            files.iter().map(|(f, n, _)| (f.to_string(), *n)).collect();
        for (file, n) in &seen {
            match expected.get(file) {
                Some(exp) if exp == n => {}
                Some(exp) => violations.push(format!(
                    "{name}() call-site count changed in {file}: {n} (allowlisted {exp}) — \
                     if the new site registers WHOLE copies, justify its residency bound here; \
                     bulk paths use the stripping/parts APIs"
                )),
                None => violations.push(format!(
                    "{name}() called from {file} ({n} site(s)) — not allowlisted. Bulk \
                     registration must go through the stripping/parts APIs; a deliberate \
                     whole-copy site needs an entry here with its residency bound"
                )),
            }
        }
        for (file, exp) in &expected {
            if !seen.contains_key(file) {
                violations.push(format!(
                    "{name}() allowlisted in {file} ({exp}) but no call site found — \
                     update the allowlist"
                ));
            }
        }
    }
    assert!(violations.is_empty(), "whole-copy registration drift:\n{}", violations.join("\n"));
}

/// `FileAnalysis::inferred_type` is raw-seed-state introspection for tests
/// only. Its last production caller (the MCB early-out) is gone — the
/// MCB→bag bridge publishes `Edge(Member)` witnesses and lets the
/// registry's fold precedence arbitrate, so a new production
/// `.inferred_type(` call re-opens a parallel type query beside
/// `inferred_type_via_bag`.
#[test]
fn inferred_type_has_no_production_caller() {
    let mut violations = Vec::new();
    for (path, _layer, _stem) in source_files() {
        let text = fs::read_to_string(&path).unwrap();
        for (i, line) in text.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") {
                continue;
            }
            if t.contains(".inferred_type(") {
                violations.push(format!("{}:{}: {}", path.display(), i + 1, t));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "production code must query types via inferred_type_via_bag (the registry), \
         never the raw seed-state reader:\n{}",
        violations.join("\n")
    );
}

/// A recursion is read by opening it (`Held::open`, the drills): its
/// equations and back-references mean nothing outside the recursion that
/// binds them, so nothing outside the type's own modules (`solver/value/`,
/// and `model/file_analysis/` which lowers and reads it) names them. The
/// compiler keeps the fields private to `solver::value`; `Held::term` and
/// `Recursion`'s accessors are crate-visible for those readers, so this
/// holds the patterns (`docs/adr/structural-shapes.md`).
#[test]
fn a_recursion_is_named_only_by_the_type_module() {
    let files: Vec<(String, String)> = source_files()
        .into_iter()
        .map(|(path, _, _)| (path.to_string_lossy().to_string(), fs::read_to_string(&path).unwrap()))
        .filter(|(rel, _)| !rel.contains("model/file_analysis/") && !rel.contains("solver/value/") && !rel.ends_with("layering_tests.rs"))
        .collect();
    let seen = count_lines(&files, &|l| {
        ["::Rec(", "::RecVar(", "RecVar(", "DefIndex", "Recursion {"].iter().any(|n| l.contains(n))
    });
    assert!(seen.is_empty(), "a recursion's internals named outside its type's modules: {seen:?}");
}

/// A type query is answered with the index the asker holds: a chain
/// through another file resolves only there, so an asker that passes
/// `None` gets an in-file guess and stores or shows it as the answer. The
/// index-less wrappers are `#[cfg(test)]`; this pins the production calls
/// that still pass `None`, each with the reason it reads one file alone.
/// Count-exact, shrink-only.
#[test]
fn type_queries_take_the_askers_index() {
    const ENTRIES: &[&str] = &["variable_type_whole", "variable_top", "sub_return_type_at_arity_ctx", "symbol_return_type_via_bag_ctx"];
    const SITES: &[(&str, usize, &str)] = &[
        ("model/file_analysis/queries.rs", 2, "the `#[cfg(test)]` wrappers `inferred_type_via_bag` and `sub_return_type_at_arity`"),
        ("model/file_analysis/class_queries.rs", 1, "`symbol_return_type_stated`: what the file states, for the Surface, descent and the cross-file chase"),
        ("build/query_extract/skeleton.rs", 1, "a build has no index: the slot owner is TODO(slot-owner-deferred)"),
    ];
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found: Vec<(String, usize)> = Vec::new();
    for (path, _layer, stem) in source_files() {
        let rel = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        if stem.ends_with("_tests") || stem.ends_with("_test") || stem == "tests" || rel.contains("/tests/") {
            continue;
        }
        let code = without_test_modules(&code_only(&fs::read_to_string(&path).unwrap()));
        let mut n = 0;
        for entry in ENTRIES {
            let needle = format!("{entry}(");
            for (at, _) in code.match_indices(&needle) {
                if code[..at].ends_with("fn ") {
                    continue;
                }
                if call_args(&code, at + needle.len() - 1).last().is_some_and(|a| a == "None") {
                    n += 1;
                }
            }
        }
        if n > 0 {
            found.push((rel, n));
        }
    }
    found.sort();
    let mut want: Vec<(String, usize)> = SITES.iter().map(|(p, n, _)| (p.to_string(), *n)).collect();
    want.sort();
    assert_eq!(found, want, "a type query passes no index: hand it the asker's (`Some(idx)`), or add the site with the reason it reads one file alone");
}

/// A whole read types every slot of the value, so a reader that asks one
/// per reference costs the size of the value times the references to it. It
/// is asked for by name, and the reader that needs only the value's top asks
/// for that (`Top`), which has no slots to read. This pins every whole read,
/// with what it does with the slots.
#[test]
fn a_whole_read_says_why() {
    const SITES: &[(&str, usize, &str)] = &[
        ("build/cursor_sentinel.rs", 1, "cursor time: member completion goes on into the value"),
        ("index/resolve/hierarchy.rs", 1, "a member's receiver, whose slot the member may be"),
        ("index/sub_needs.rs", 1, "an argument a sub dies on, shown in the warning, once there is one"),
        ("lsp/cli/query.rs", 3, "`--type-at` and `--dump-package` print the type"),
        ("lsp/cursor_context.rs", 2, "cursor time: key completion offers the slots"),
        ("lsp/symbols/completion.rs", 1, "whether a variable suits a parameter's type, slots included"),
        ("lsp/symbols/hover.rs", 1, "hover shows the receiver's own arguments"),
        ("model/file_analysis/callee.rs", 1, "a list's length, which a slot that never finishes moves"),
        ("model/file_analysis/callers.rs", 3, "what the calls pass, which the body is then read with; the variable, shown"),
        ("model/file_analysis/callers/by_value.rs", 5, "what the calls that run a sub through a value pass, likewise"),
        ("model/file_analysis/child_contracts.rs", 1, "a value handed to a parent's method"),
        ("model/file_analysis/class_queries.rs", 2, "a member's declared type, shown or gone into"),
        ("model/file_analysis/completion.rs", 2, "a parameter's type, shown: of its variable, or of its name where it has none"),
        ("model/file_analysis/enrichment.rs", 2, "a load's config; the arms a message names, once there is one"),
        ("model/file_analysis/hover.rs", 2, "the type, shown"),
        ("model/file_analysis/invocants.rs", 2, "a test-only entry, and an invocant's value, whose member is read on"),
        ("model/file_analysis/queries.rs", 9, "the whole entries and their test-only spellings"),
        ("model/file_analysis/shown.rs", 1, "the return's arms, shown"),
        ("model/file_analysis/type_hints.rs", 1, "the type, shown"),
        ("model/surface.rs", 1, "a load's config, kept in the surface"),
        ("model/witnesses/registry.rs", 7, "the registry's own: the default entries, what `Whole` does, whether a container's slot leaves with it, and which arguments a value turns on"),
    ];
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let files: Vec<(String, String)> = source_files()
        .into_iter()
        .map(|(path, _, stem)| (path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/"), stem.to_string(), path))
        .filter(|(rel, stem, _)| !stem.ends_with("_tests") && !stem.ends_with("_test") && stem != "tests" && !rel.contains("/tests/"))
        .map(|(rel, _, path)| (rel, without_test_modules(&code_only(&fs::read_to_string(&path).unwrap()))))
        .collect();
    let seen = count_lines(&files, &|l| {
        [".variable_type_whole(", ".expr_type_whole(", ".place_type_whole(", "Reads::Whole"].iter().any(|n| l.contains(n))
    });
    let drift = allowlist_drift("a whole read", &seen, SITES);
    assert!(drift.is_empty(), "ask for the top (`variable_top`, `expr_top`, `place_top`), or add the site with what it does with the slots:\n{}", drift.join("\n"));
}

/// The solver's hash is a tree whose lists the hashes a write apart share, and
/// a loop makes one hash a line: a step that goes over every key of each is N
/// squared (`docs/adr/order-free-solver.md`, "A hash of the solver is a tree
/// too"). A step goes over the lists (`met`, `each_untold`, `ListTable`,
/// `node`), and this pins what still goes over the keys, with why.
#[test]
fn a_walk_over_every_key_of_a_solver_hash_says_why() {
    const SITES: &[(&str, usize, &str)] = &[(
        "solver/graph.rs",
        15,
        "a literal, as it is written: its names, its slots, what each holds (6 lines); \
         `for` over a hash, `keys` and `values`, a read by a key nothing names, and a hash read as a list: each asks of every key (5); \
         the numbered keys a rest takes in (2); \
         a hash as it is read back, less the keys that can only be missing (1); the names a hash is ordered by, each compared only as far as two hashes agree (1)",
    )];
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let files: Vec<(String, String)> = source_files()
        .into_iter()
        .map(|(path, _, stem)| (path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/"), stem.to_string(), path))
        .filter(|(rel, stem, _)| rel.starts_with("solver/") && !rel.starts_with("solver/value/") && !stem.ends_with("_tests") && rel != "solver/graph/lab.rs")
        .map(|(rel, _, path)| (rel, without_test_modules(&code_only(&fs::read_to_string(&path).unwrap()))))
        .filter(|(_, code)| code.contains("Arm::Hash"))
        .collect();
    let seen = count_lines(&files, &|l| {
        let whole = ["keys.iter()", "in keys ", "in &keys ", "keys.to_vec()"].iter().any(|n| l.contains(n));
        // one list of the tree
        whole && !l.contains("ListOf::Items(")
    });
    let drift = allowlist_drift("a walk over every key", &seen, SITES);
    assert!(drift.is_empty(), "go over the lists, or add the site with why it asks of every key:\n{}", drift.join("\n"));
}

/// The build reads no type: it records syntax, edges and witnesses, and a
/// type is the registry's answer at the read, with the asker's index
/// (`docs/adr/bag-canonical.md`). A build that asks the registry answers
/// without the index and freezes the guess into what it records. This pins
/// every type query reachable from `src/build/`, each with the reason it is
/// there. Count-exact, shrink-only.
#[test]
fn the_build_reads_no_type() {
    const ENTRIES: &[&str] = &[
        "ReducerRegistry",
        "ReducerQuery",
        "query_variable_place",
        "query_place_type",
        "query_sub_return_type",
        "inferred_type_via_bag",
        "variable_type_whole",
        "variable_top",
        "sub_return_type_at_arity",
        "sub_return_type_at_arity_ctx",
        "symbol_return_type_stated",
        "symbol_return_type_via_bag_ctx",
        "expr_type_whole",
        "expr_top",
        "find_method_return_type",
    ];
    const SITES: &[(&str, usize, &str)] = &[
        ("build/query_extract/skeleton.rs", 2, "a slot's owner is read from its receiver at extraction: TODO(slot-owner-deferred)"),
        ("build/cursor_sentinel.rs", 1, "cursor time, not the build: it runs on a finished analysis with the asker's index"),
    ];
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found: Vec<(String, usize)> = Vec::new();
    for (path, _layer, stem) in source_files() {
        let rel = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        if !rel.starts_with("build/")
            || stem.ends_with("_tests")
            || stem.ends_with("_test")
            || stem == "tests"
            || rel.contains("/tests/")
        {
            continue;
        }
        let code = without_test_modules(&code_only(&fs::read_to_string(&path).unwrap()));
        let n: usize = ENTRIES
            .iter()
            .map(|entry| {
                code.match_indices(entry)
                    .filter(|(at, m)| {
                        let before = code[..*at].chars().next_back();
                        let after = code[at + m.len()..].chars().next();
                        !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                            && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
                    })
                    .count()
            })
            .sum();
        if n > 0 {
            found.push((rel, n));
        }
    }
    found.sort();
    let mut want: Vec<(String, usize)> = SITES.iter().map(|(p, n, _)| (p.to_string(), *n)).collect();
    want.sort();
    assert_eq!(found, want, "the build asks for a type: record an edge or a witness the registry opens at the read, never the answer");
}

/// One lattice (unification layer 5): code that computes with a type —
/// receivers, dispatch, key owners, narrowing, the lints they decide, packs
/// and plugin declarations — asks a question the solver answers (a method on
/// its value) instead of destructuring the engine's type, and only
/// presentation (hover, inlay, labels, diagnostic wording) reads the closed
/// answer, as a `Shown` that names no type outside `shown.rs`. This counts
/// the lines outside `src/solver/` that name the type (`InferredType`, the
/// solver's `Value` spelled with the engine's kinds) or destructure it, per file, so each port group shrinks its entries and none
/// grows. Asking the registry for an answer is not counted: the bag speaking
/// the solver's form is its own layer, and counting the asks would push a
/// reader past the registry. The groups are in
/// `/mnt/project-files/unification/reader-census-2026-12-21.md`.
/// Count-exact, shrink-only.
#[test]
fn only_the_solver_and_presentation_destructure_types() {
    // The engine's own vocabulary (the lattice the solver absorbs), and the one
    // file that reads an answer back to write it (`Shown`).
    const OWNED: &[&str] =
        &["model/file_analysis/types.rs", "model/file_analysis/list_reads.rs", "model/file_analysis/shown.rs"];
    const SITES: &[(&str, usize, &str)] = &[
        ("build/cursor_sentinel.rs", 4, "(a) receivers and dispatch: the pack cursor's receiver; the domain slot is (d) completion by expected type"),
        ("index/module_index/lookup.rs", 1, "(c) packs and the plugin API's declarations: loader shapes"),
        ("index/module_index/queries.rs", 1, "(a) receivers and dispatch: a cached sub return"),
        ("index/module_index/mod.rs", 1, "(a) receivers and dispatch: the test-only cached sub return's import"),
        ("lsp/cursor_context.rs", 6, "(a) receivers and dispatch: completion's receiver"),
        ("lsp/cursor_slot.rs", 5, "(d) completion by expected type"),
        ("lsp/cli/query.rs", 1, "minted payloads: layer 4 (the bag speaks it) (`--dump-package` lists the writes whose payload is a type)"),
        ("lsp/plugin_cli.rs", 2, "minted payloads: layer 4 (the bag speaks it) (`--plugin-run` prints the payloads a plugin added)"),
        ("lsp/symbols/completion.rs", 3, "(d) completion by expected type; member completion on a receiver is (a) receivers and dispatch"),
        ("lsp/symbols/diagnostics.rs", 1, "a warning names the arms the model decided on: presentation, inline"),
        ("lsp/symbols/hover.rs", 1, "(a) receivers and dispatch: hover picks the receiver's arm and substitutes a template"),
        ("lsp/symbols/mod.rs", 1, "a re-export"),
        ("model/file_analysis/child_contracts.rs", 4, "(b) key owners, narrowing and the lints they decide: the arms a child hands its parent's code"),
        ("model/file_analysis/class_queries.rs", 8, "(a) receivers and dispatch; misplaced writes and field domains are (b) key owners, narrowing and the lints they decide"),
        ("model/file_analysis/completion.rs", 7, "(d) completion by expected type: signature param types and what a parameter takes (+1 the keys of a value in hand)"),
        ("model/file_analysis/cross_file.rs", 4, "(a) receivers and dispatch: a cross-file sub's return; loader shapes are (c) packs and the plugin API's declarations"),
        ("model/file_analysis/callers.rs", 14, "(d) what the calls pass a sub, for a person: joined, and handed to the body's own reads (+3 `KeptCalls`: kept for the next question; +2 `Typing`: who types what a call writes)"),
        ("model/file_analysis/callers/reach.rs", 4, "(d) likewise, for the calls that run it through a value: whether what a fact states is the sub"),
        ("model/file_analysis/callers/by_value.rs", 5, "(d) likewise, for the calls that run it through a value: whether a value is the sub, and what those calls pass"),
        ("model/file_analysis/call_sites.rs", 1, "(d) the sub a value written here is, by its name"),
        ("model/file_analysis/dispatch.rs", 3, "(b) key owners, narrowing and the lints they decide: deref verdicts and guard predicates; receiver owners are (a) receivers and dispatch"),
        ("model/file_analysis/enrichment.rs", 3, "(b) key owners, narrowing and the lints they decide: guard redundancy, deref verdicts; loader config params are (c) packs and the plugin API's declarations"),
        ("model/file_analysis/hover.rs", 1, "hover applies the use to the read (`used`): (b) key owners, narrowing and the lints they decide"),
        ("model/file_analysis/invocants.rs", 23, "(a) receivers and dispatch: the invocant ladder and dispatch projections (+3 `contained_in`: what an object of a container's class holds; +1 the object `shift` and `$_[0]` read while it is still first; +1 a receiver read as its callers enter the body)"),
        ("model/file_analysis/mod.rs", 4, "the `KTerm`, `Keyer` and `Lower` aliases and plugin loader config ((c) packs and the plugin API's declarations)"),
        ("model/file_analysis/queries.rs", 23, "(a) receivers and dispatch: the query front doors shape their answers (+3 the same, asked of a body as its callers enter it)"),
        ("model/file_analysis/top.rs", 4, "(a) receivers and dispatch: `Top` holds an answer and passes its questions on"),
        ("model/file_analysis/recursion.rs", 6, "the engine's aliases for the solver's recursion types: go with the alias at layer 6"),
        ("model/file_analysis/solver_rules.rs", 25, "what the solver asks the engine about a value it holds whole (`EngineRules`); +1 `is_an_object`: whether an operator may run a class's overload on it; +1 `ref_tag`: what `ref` gives of a value no code can have blessed; `text_of` reads the exact string a list names a key by"),
        ("model/surface.rs", 9, "the stored form: layer 6"),
        ("model/file_analysis/edge_systems.rs", 2, "the stored form: layer 6 (a place is passed: which type is no matter)"),
        ("model/witnesses/index_reads.rs", 2, "(c) packs and the plugin API's declarations: loader shapes"),
        ("model/witnesses/lazy.rs", 3, "minted payloads and literal types: layer 4 (the bag speaks it)"),
        ("model/witnesses/mod.rs", 2, "minted payloads and literal types: layer 4 (the bag speaks it)"),
        ("model/witnesses/mutation_extension.rs", 39, "engine value rules: layer 3 (one join, write, part read) (what a write makes where nothing stands; +1 typing the right sides a write looks into; +5 `SlotWrites`: what the writes to a class's slot leave in it)"),
        ("model/witnesses/query.rs", 10, "engine value rules: layer 3 (one join, write, part read) (+2 the object a sub is asked to be called on, and what is first in its `@_` then) (+1 what a package's sub returns, handed on)"),
        ("model/witnesses/reducers.rs", 132, "engine value rules: layer 3 (one join, write, part read) (+1 `as_type`: an answer read as the type it is; +9 the object a call is made on, passed with what it holds, and the class one is known by; +9 `PassedArgs` and `Given`: the values a call passes by name, and what a parameter finds among them; +1 a choice whose every arm that runs gives `undef`; +2 `PassedArgs`: the receiver a held call is asked with; +1 `push_first`: the name a held call waits on) (+1 `open_first`: the list a call gives in the first place; +6 `ReturnExpr::Given` and `Picked`: what a call's arguments say of a type parameter, and the list or object made of it); +1 `CallableOf`: the callable a written type names, once a call says its parts (+2 `held_under`: a value read under its declared type) (+4 `ReducerQuery::arg`, `object` and `seen`: the one value of a call a reader asks for, and the others as it saw them; +2 `EnteredBy`: what a body's callers pass, and what it says itself where they are left free)"),
        ("model/witnesses/registry.rs", 593, "engine value rules: layer 3 (one join, write, part read); payload reads: layer 4 (+1 `Unblessed`: a container the code makes, told as an empty one; +32 `operated`, `operand_gives`, `overload_gives`: an operator on each value an operand may be, by the overload its class has; +2 `as_class`: an object seen as one of a class above it, with its type arguments; +1 `beside_open`: what a class writes to a slot, beside a parent's answer still being solved; +5 `settle_self`, `may_name_invocant`: whose object a body runs on, and which arguments may be it; +5 `settle_on`: what an answer that names its receiver says once the receiver is known; +1 a noted use nothing passes, read as unknown; +3 `brought_by`: the slots an object is brought by the value it is made of; +2 `settable_as` and `Question::Constructed`: a slot whoever holds the object may set; +8 `containers_told`: which of an object's slots leave the solver with it; +11 `blessed` and `object_made`: what a constructor puts in the object it makes; +10 `arm_by_arm`, `invocant_where_not_held` and `or_below`: the receiver a call hands on while it is still solved for, and whether an object may be of a child; +1 `answered_for`: the receiver another one stands for, passed whole; +1 `plugin_code`: what a plugin's code answers, as the witness its text stands for; +2 `settle_in_hand`: a value held while others were asked, read again before it is written on; +5 `HeldRun`: the values a run of calls may write, whether one is anything at all, and what stood under them; +2 `Filling`: the body a call's receivers are looked for in, and the case it is given; +16 `RoundCall` and `TakenIn`: arguments held as unknowns, those it has taken in, what a call reads of it, and the top a further one takes; +1 `one_past_few`: a value of many unknowns under one name; +4 `StandsUnder`: the lists still being solved an arm is counted by, and the arm held under them; +1 `edge_row`: what takes a row's answer down; +7 `held_at`: what a write put under the keys asked for; +4 the read a later one continues from: what it is told, and whether writes are laid over it; +1 `asks_itself`: a stored system that says nothing but its own question; +9 `unpacked` and `Parameter`: what a collection unpacked into a call gives, and what a parameter holds; +1 `receiver_under`: the object a method asked again is asked on; +1 what a slot starts from where only its own writes fill it; +4 `answer_ask`, `call_value`: a held question asked for each of its askers, a callback's call among them; +4 a list only the asker measures, as one entry of a held call; +1 `force_crowds`: the value whose fullest slots are typed; +1 `answer_residual`: an arm nothing answers, joined as open; +2 `CandidateAnswers`: what the files that open one package each say of a member, and the one nothing types; +1 `dispatch_on_each`: the call of a method held by name; +3 `keeps`: whether what is written into, or guarded, is any part of a value, and what a dropped write leaves; +7 `written_as_called`: what a callable writes to a slot out of what it was passed; +1 `written_when`: the object of a write still being solved; +2 `ask_held`: a question whose answer is its own unknown, and the name that stands for it; +5 `Stepped`: the values a reading puts in for the unknowns it stepped; +3 `reference_to`: a reference to a container that may be of another kind or is not known, and the slot whose writes a row's reader solves; +2 `looked_up`: a part read by a key that is a value; +3 `Kept`, `Constructs` and `LeafRead`: what the object a method runs on holds, and the object a constructor nobody wrote makes; +10 `dispatch_on_each_class`, `dispatch_as` and marks on an object of several classes at once: the class a call is asked on and the whole object it stands for; +2 `beneath`: the method a wrapper is handed, and an object nobody told; +3 `reference_to`: a reference to a container that may be of another kind or is not known, and the slot whose writes a row's reader solves; +3 `Callee::Runs`: one of the subs a called value may be; +10 `Entry` and `ask_method`: the answer of a question, by name or as it stands, and a place that holds anything; +3 what the bag holds, matched past its seal: a tag's subject, what an array holds as its callable is entered, and a number under `|=`; +1 `gives_own`: a round call walked for any argument); +1 `run_in_its_file`: the callable a call runs in the file that wrote it; +5 what a list spread into a call surely starts with, and what is unpacked of it; +1 what a callback is passed, unknown where nothing says; +2 `refined_by_reader`: a comment's type and the declared one beside it, handed to who can tell which is sharper (+8 `one_of_the_passed` and `gives_own`: the list a call passes as a reader of one place saw it, and whether what a walk gives is each call's own; +1 `stated_arguments`: what a body says of its own parameters; +1 `arguments_read`: those it says itself; +5 `handed` and `passed_by_contract`: what a contract passes a callback, for whoever asks if it is theirs)"),
        ("model/witnesses/registry/operand.rs", 9, "a value read to compute with, told apart by whether it is still waited for"),
        ("model/witnesses/registry/constructed.rs", 18, "the object a constructor nobody wrote makes: the arguments read by name, and the slots they fill (+3 `constructed_on`: the class a constructor was called on, joined into what its body answers)"),
        ("model/witnesses/registry/by_value.rs", 13, "engine value rules: layer 3 (one join, write, part read) (what a held call passes, read as the solve has it, and what it answers; +2 `folded`: what each argument is told as)"),
        ("model/witnesses/registry/filled.rs", 5, "what a declared return leaves out, read off the body (`Value::filled_in`): the types it is handed and hands on, none opened"),
        ("model/witnesses/registry/named_callable.rs", 7, "the function or the method a value names (`Value::names_callable`): the values it is handed and hands on, none opened"),
        ("model/witnesses/solver/engine.rs", 203, "the equations set aside for a solve, whose terms are values (+2 `filled`: the stated type an answer is filled in from; +2 `SendCall::otherwise`: what an operator gives where no class overloads it; +1 `reaches_unknown`: whether a value names an unknown at all; +8 `Gain`: the arms a frame has more, brought to a solve that stays open; +3 `reaches`: whether what a value waits for holds an invocant; +3 `SettledOn`: the object a call's answer is about, and the class whose invocant it stands for; +6 `Taken`: a value an object is made of that is still waited for; +1 `wanted`: a base read as what has closed; +2 `hand_whole`: the object a call is made on, given whole to its case; +3 `Made`: what an object of a class not known yet holds; +2 `untold`: the objects whose class is asked for a part they do not hold; +2 `or_else`: what a call answers when the reader finds nothing; +6 what an answer names: whether it names an open system, which names still settle, the one name many stand as; +2 `Closed::Lazy`: which right sides a write looks into; +1 `opened_closed`: the store read as a type; +5 `TypedLazies`: a right side a solve met, and what it reads as; +1 `makes`: a write with no type to give yet; +4 `Asking`, `AskCall::measured`: whether a value reaches a question, and the lists it is asked with; +1 `reading_row`: the names a row's answer leaves to the row around it; +1 `Solved`: what a kept system answered; +1 `TurnsOnAnother`: whether a value turns on what a caller passes; +9 `wanted`, `Dispatched`: what a write is laid over, whether that keeps it, and the classes read off each equation; +25 `read_off_front`: whether a value may be a list, the first values of a list still being solved, what is left past them, and whether its length passes a test; +3 `solve_reached`: the values a call held back passes, and what they reach; +9 `OpenSolve`: the values a call held back passes, and the equations its system was brought; +1 `Met::of`: a name a place is still to be read off) (+2 `is_left_to_reader`: whether a reader of a stored answer has a part of it to fill in)"),
        ("model/witnesses/solver/equations.rs", 5, "the stored form: layer 6 (what a digest hashes of each equation)"),
        ("model/witnesses/solver/stored.rs", 24, "the stored form: layer 6 (+1 `StoredOp::Send`: the same, stored)"),
        ("model/witnesses/stated.rs", 16, "the form the bag holds a type in (`BagType`), its seal (`Said`), and what opens a stated one: layer 6"),
        ("model/witnesses/types.rs", 32, "minted payloads and literal types: layer 4 (the bag speaks it) (the payload enum; +1 `map_seen`: what an object is seen as; +1 `Holds`: a value asked whether it may be what it must; +1 `prove_too`: two types one test proves, held together; +1 `holds_of_undef`: a stated type an undef passes) (+1 `Under`: a value and its bound, held for that reader)"),
    ];

    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (path, layer, stem) in source_files() {
        let rel = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        if layer == Layer::Solver || OWNED.contains(&rel.as_str()) || stem == "tests" || rel.contains("/tests/") {
            continue;
        }
        let code = without_test_modules(&code_only(&fs::read_to_string(&path).unwrap()));
        // The solver's value is told from serde's by what the file imports.
        // Any import of the module counts, an alias of it included.
        let names_value = ["solver::value", "solver::Value", "solver as "].iter().any(|i| code.contains(i));
        let n = code
            .lines()
            .filter(|l| {
                let words: Vec<&str> = l.split(|c: char| !(c.is_alphanumeric() || c == '_')).collect();
                words.contains(&"InferredType")
                    || words.contains(&"EngineKinds")
                    || (names_value && words.contains(&"Value") && !l.contains("json::Value"))
            })
            .count();
        if n > 0 {
            seen.insert(rel, n);
        }
    }
    let drift = allowlist_drift("types destructured outside the solver and presentation", &seen, SITES);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A label is the end of the line: `Shown` keeps the answer it was read from
/// to itself, so nothing that prints a type can hand one back to a query, a
/// dispatch or the solver. Privacy holds the field; this holds the file, the
/// one place that could write a way out: no signature there answers a type, no
/// conversion or dereference leads back to one, and no field exposes it.
#[test]
fn a_shown_type_has_no_way_back() {
    const TYPES: &[&str] = &["InferredType", "ParametricType", "Value", "Held", "Seq", "Recursion", "EngineKinds"];
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/model/file_analysis/shown.rs");
    let code = without_test_modules(&code_only(&fs::read_to_string(path).unwrap()));
    let names = |text: &str| text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| TYPES.contains(&w));
    let mut out: Vec<String> = Vec::new();
    // What a function answers, a closure handed in included.
    for (at, _) in code.match_indices("->") {
        let answer = code[at..].split(['{', ';']).next().unwrap();
        if names(answer.split("where").next().unwrap()) {
            out.push(answer.trim().to_string());
        }
    }
    for line in code.lines().map(str::trim) {
        let leaves = line.starts_with("impl")
            && line.split_once(" for ").is_some_and(|(what, whom)| {
                names(whom) || ["Deref", "AsRef", "Borrow", "Into", "Serialize"].iter().any(|t| what.contains(t))
            });
        let exposes = (line.starts_with("pub") && !line.contains("fn ") && !line.starts_with("pub use")) && names(line);
        if (leaves || exposes) && line != "pub struct Shown(InferredType);" {
            out.push(line.to_string());
        }
    }
    assert!(out.is_empty(), "a type leaves the display form: {out:#?}");
}

/// `Never` is a projection of the effect lane, made where the registry
/// answers an expression or a call and nowhere else (`docs/adr/cfg-tier.md`
/// §Effects, §Unbinding). A builtin row, a declared type, a plugin override or a
/// witness that wrote it would store what only the effect may say.
/// Count-exact, shrink-only; patterns (`=>`, `matches!`, `| …`) don't count.
#[test]
fn never_is_made_only_by_the_registry() {
    const SITES: &[(&str, usize, &str)] = &[
        ("model/witnesses/registry.rs", 6, "an expression that states it leaves; a join's arm that no path comes out of; a call whose callee cannot come back; a read of a name a write unbound; the solver's least value an equation set aside reads for a name that answered nothing; what a slot starts from where only its own writes fill it"),
        ("model/witnesses/solver/engine.rs", 1, "what a guard on a list's length leaves where the front of the list alone says it cannot pass"),
    ];
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found: Vec<(String, usize)> = Vec::new();
    for (path, _layer, _stem) in source_files() {
        let text = fs::read_to_string(&path).unwrap();
        let n = text
            .lines()
            .map(str::trim_start)
            .filter(|t| !t.starts_with("//") && t.contains("InferredType::Never"))
            .filter(|t| !t.contains("=>") && !t.contains("matches!") && !t.starts_with('|'))
            .count();
        if n > 0 {
            let rel = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
            found.push((rel, n));
        }
    }
    found.sort();
    let mut want: Vec<(String, usize)> = SITES.iter().map(|(p, n, _)| (p.to_string(), *n)).collect();
    want.sort();
    assert_eq!(found, want, "`InferredType::Never` is constructed outside the registry's projection sites");
}

/// Human type labels read in the file's language: `FileAnalysis::render_type`
/// / `display_type_of` carry the language's words (`type_label`), so an
/// adapter or index site rendering with the vocabulary-free engine spelling
/// shows a PHP user Perl's words on that one surface. The engine spelling
/// stays legal in the model (keys, `--dump-package` provenance) and in the
/// CLI's machine-readable JSON.
#[test]
fn type_labels_go_through_the_language_vocabulary() {
    let mut violations = Vec::new();
    for (path, layer, _stem) in source_files() {
        let in_cli = path.components().any(|c| c.as_os_str() == "cli");
        if layer <= Layer::Model || in_cli {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        for (i, line) in text.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") {
                continue;
            }
            if t.contains("format_inferred_type") || t.contains(".display_type(") {
                violations.push(format!("{}:{}: {}", path.display(), i + 1, t));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "render type labels through `FileAnalysis::render_type` / `display_type_of` \
         (the language's vocabulary), not the engine spelling:\n{}",
        violations.join("\n")
    );
}

/// A narrow-axis view is BAG-STRIPPED. `symbols_present` / `refs_present`
/// hand back a copy whose witness bag may be gone, so a bag-backed query on
/// one answers `None` — not an error, not a panic, just a quietly missing
/// type. Every site today is a deliberate symbols-axis read and says so in a
/// comment, but a comment is not a type: this scans for the shape instead.
///
/// The residency ADR's reader-side typed view would make this unwritable;
/// until then this is the tripwire. Bind a narrow view, call a bag-backed
/// accessor on it, and the test names the line and tells you to take
/// `bag_present` (or `whole_present`) instead.
#[test]
fn a_narrow_axis_view_is_never_asked_a_bag_question() {
    // Accessors that consult the witness bag. `return_type` covers the
    // `SubInfo` projection, whose answer is a bag query one hop away.
    const BAG_BACKED: &[&str] = &[
        "inferred_type_via_bag",
        "variable_type_whole",
        "variable_top",
        "sub_return_type_at_arity",
        "find_method_return_type",
        "expr_type_whole",
        "expr_top",
        "mutated_keys_on_class",
        "applicable_dispatches",
        "witness_bag",
        "return_type(",
    ];
    const NARROW: &[&str] = &["symbols_present", "refs_present"];
    let mut violations = Vec::new();
    for (path, _layer, _stem) in source_files() {
        if path.to_string_lossy().contains("layering_tests") {
            continue;
        }
        // `source_files()` hands back the file STEM, not its contents — read
        // the text here, or this scans a one-word string and passes vacuously.
        let text = fs::read_to_string(&path).expect("read source");
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let Some(reader) = NARROW.iter().find(|r| line.contains(**r)) else {
                continue;
            };
            let t = line.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            // Chained directly off the reader: `.symbols_present(x).return_type()`.
            if let Some(rest) = line.split_once(*reader).map(|(_, r)| r) {
                if let Some(acc) = BAG_BACKED.iter().find(|a| rest.contains(**a)) {
                    violations.push(format!(
                        "{}:{}: `{}` chained onto `{}` — the view is bag-stripped",
                        path.display(),
                        i + 1,
                        acc,
                        reader
                    ));
                }
            }
            // Bound to a name, then asked later in the same scope. Scope end is
            // approximated by DEDENT rather than brace matching: a brace matcher
            // that desyncs on one string literal swallows the rest of the file
            // and reports nonsense, and a tripwire that cries wolf gets deleted.
            let Some(name) = line
                .split_once(" = ")
                .and_then(|(lhs, _)| lhs.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next())
                .filter(|n| !n.is_empty())
            else {
                continue;
            };
            let indent = line.len() - line.trim_start().len();
            for probe in lines.iter().skip(i + 1) {
                let p = probe.trim_start();
                if p.is_empty() || p.starts_with("//") {
                    continue;
                }
                if probe.len() - p.len() < indent {
                    break; // left the binding's scope
                }
                if let Some(rest) = probe.split_once(&format!("{}.", name)).map(|(_, r)| r) {
                    if let Some(acc) = BAG_BACKED.iter().find(|a| rest.starts_with(**a)) {
                        violations.push(format!(
                            "{}: `{}.{}` — `{}` is bag-stripped; take `bag_present` \
                             (or `whole_present`) if the bag is really needed",
                            path.display(),
                            name,
                            acc,
                            reader
                        ));
                    }
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "bag-backed query on a narrow-axis view — it answers None instead of failing:\n  {}",
        violations.join("\n  ")
    );
}

/// Slot detection asks the DRIVER which detector serves a language
/// (`DriverCaps::cursor_context`), never the language's name. A name compare
/// is a partial enumeration: it serves the languages someone remembered to
/// list, and a second tree-native driver would be routed to the sentinel path
/// while its cap says otherwise — silently, because both arms return a
/// well-formed `DetectedSlot`. The cap is the value-borne property, so the
/// consumer asks it and the driver answers. This is the source half of the
/// pin; the behavioural half is `cursor_slot_tests`, whose Perl slots
/// (`Slot::ModulePath` on `use Foo::`) only the tree-native arm produces, so
/// flipping the cap off fails there.
#[test]
fn slot_detection_dispatches_on_driver_caps_not_language_names() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/lsp/cursor_slot.rs");
    let text = fs::read_to_string(&path).unwrap();
    // Every id the registry can hand this file, whatever features are on.
    let ids = crate::build::language_driver::LanguageRegistry::compiled()
        .languages()
        .into_iter()
        .collect::<Vec<_>>();
    let mut violations = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") || t.starts_with("///") {
            continue;
        }
        for id in &ids {
            let quoted = format!("\"{}\"", id);
            if line.contains(&format!("== {}", quoted))
                || line.contains(&format!("{} ==", quoted))
                || line.contains(&format!("matches!(language, {}", quoted))
            {
                violations.push(format!("{}: {}", i + 1, line.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "cursor_slot.rs compares a language id to a literal — ask the driver's \
         caps instead (DriverCaps::cursor_context selects the tree-native arm):\n  {}",
        violations.join("\n  ")
    );
}

/// D4: the blocking decision rides the query API, not per-handler memory.
/// Handlers reach set construction, the symbol search, and the
/// rehydration readers only through `run_query`'s `QueryCx` (minted on the
/// blocking pool) — the raw spellings appearing in the handler file mean a
/// verb grew an inline I/O path on the reactor.
#[test]
fn query_verbs_route_through_run_query() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/lsp/backend/server.rs");
    let text = fs::read_to_string(&path).unwrap();
    let forbidden = [
        "index::resolve::resolve(", // set construction → QueryCx::set
        "symbol_search::search(",   // resident copies + rows → QueryCx::search_symbols
        ".whole_present(",          // rehydration reader → QueryCx lanes
    ];
    let mut violations = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") {
            continue;
        }
        for f in forbidden {
            if t.contains(f) {
                violations.push(format!("{}:{}: {}", path.display(), i + 1, t));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "query verbs reach I/O-capable lookups only through Backend::run_query's \
         QueryCx (the blocking hop):\n{}",
        violations.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Grammar-kind tripwire
// ---------------------------------------------------------------------------

/// Kinds a `kind()` comparison may name even though the grammar does not have
/// them YET. Everything here is deliberate forward-compatibility, not debt.
///
/// Adding a name here is a claim that a future grammar release will define it,
/// and the entry must be removed the release it lands, or the tripwire would
/// keep excusing a spelling the grammar could now contradict. Anything else
/// belongs in the grammar or out of the code.
///
/// Per-language on purpose: a kind one grammar defines (tree-sitter-cpp has
/// had `parenthesized_expression` all along) must not excuse a Perl-side arm,
/// so the check runs against each language's own kind set, never the union.
const DECLARED_FUTURE_PERL_KINDS: &[&str] = &[];

/// Dead `kind()` arms that already existed when this tripwire landed.
///
/// These are BUGS, not exemptions. Each one names a kind the Perl grammar does
/// not have, so the arm never fires — it is inert code sitting next to a
/// working sibling, which is exactly what makes the class hard to see. They
/// are quarantined rather than fixed here because a dead arm can be masking a
/// real behavioural gap whose fix wants its own change and its own test; see
/// the audit on issue #120.
///
/// **This list may only shrink.** Adding to it means shipping a new dead arm.
/// Keyed by (path suffix, kind) rather than line so it survives edits.
const KNOWN_DEAD_KIND_ARMS: &[(&str, &str)] = &[
    // Real kind is `loopex_expression` for all three, so `last if $x;` and
    // friends are not recognized as control-flow exits and do not narrow the
    // rest of the block. The one finding here with visible behaviour behind it.
    ("build/builder/narrowing.rs", "last_expression"),
    ("build/builder/narrowing.rs", "next_expression"),
    ("build/builder/narrowing.rs", "redo_expression"),
    // A Perl qualified name (`Foo::Bar::baz`) is a `bareword`; there is no
    // `scoped_identifier` in this grammar. Both sites pair it with `bareword`,
    // which does match, so no behaviour is lost — it is the textbook shape of
    // the hazard: a dead half that reads as handled.
    ("build/builder/emit.rs", "scoped_identifier"),
    // `do { }` is `do_expression` wrapping a `block`; the `block` arm already
    // claims the body, so this half is inert.
    ("build/builder/visit_decl.rs", "do_block"),
    // `foreach` is `for_statement`, which is listed alongside it, so the
    // parent-kind exclusion still works.
    ("build/builder/visit_decl.rs", "foreach_statement"),
    // `if`/`unless` are `conditional_statement`, `while`/`until` are
    // `loop_statement`. The fold range these arms wanted is added by the
    // `block` arm anyway, so folding is unaffected.
    ("build/builder/visit_decl.rs", "if_statement"),
    ("build/builder/visit_decl.rs", "unless_statement"),
    ("build/builder/visit_decl.rs", "until_statement"),
    ("build/builder/visit_decl.rs", "while_statement"),
];

/// Kinds tree-sitter defines for every grammar, so they never appear in a
/// grammar's own node list.
const TREE_SITTER_BUILTIN_KINDS: &[&str] = &["ERROR", "MISSING"];

/// Every kind a grammar can produce, NAMED AND ANONYMOUS.
///
/// Anonymous keyword tokens count: `node.kind()` returns `"my"`, `"sub"`,
/// `"and"` and friends for them, and the codebase legitimately compares
/// against those. Filtering to named kinds only would flag correct code.
fn grammar_kinds(lang: &tree_sitter::Language) -> std::collections::HashSet<String> {
    (0..lang.node_kind_count())
        .filter_map(|i| lang.node_kind_for_id(i as u16))
        .filter(|k| lang.id_for_node_kind(k, true) != 0 || lang.id_for_node_kind(k, false) != 0)
        .map(str::to_string)
        .collect()
}

/// Index just past the `close` matching the `open` at `start`.
///
/// Skips strings, char literals and comments. A brace inside any of those is
/// not structure, and one desync makes a block swallow the rest of the file —
/// which is exactly how an unrelated `match export_var_basename(..) { "EXPORT" => .. }`
/// first looked like a kind comparison.
fn balanced_from(src: &str, start: usize, open: u8, close: u8) -> usize {
    let b = src.as_bytes();
    let (mut i, mut depth) = (start, 0usize);
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            // `'x'` / `'\n'` is a char literal; `'a` alone is a lifetime and
            // closes nothing, so only the quoted form is skipped.
            b'\'' => {
                let rest = &b[i..];
                let lit = match rest {
                    [_, b'\\', _, b'\'', ..] => Some(4),
                    [_, c, b'\'', ..] if *c != b'\\' => Some(3),
                    _ => None,
                };
                if let Some(n) = lit {
                    i += n - 1;
                }
            }
            b'/' if src[i..].starts_with("//") => {
                i = src[i..].find('\n').map_or(b.len(), |n| i + n);
            }
            b'/' if src[i..].starts_with("/*") => {
                i = src[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 1);
            }
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// String literals in `s`, in order.
fn string_literals(s: &str) -> Vec<String> {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'"' {
            let start = i + 1;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            if i <= b.len() {
                out.push(s[start..i.min(b.len())].to_string());
            }
        }
        i += 1;
    }
    out
}

fn is_kindish(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
}

/// Every string this source compares against a tree-sitter `kind()`, with the
/// line it sits on.
///
/// Deliberately high-precision rather than exhaustive: a false positive fails
/// the build on correct code, which is far worse than missing an arm. Four
/// shapes are recognized, covering how this codebase actually spells it —
/// `k.kind() == "x"`, `matches!(k.kind(), "a" | "b")`, `match k.kind() { .. }`,
/// and the same three through a local bound from `.kind()`.
fn kind_comparison_literals(src: &str) -> Vec<(usize, String)> {
    let line_of = |idx: usize| src[..idx].matches('\n').count() + 1;
    let mut out: Vec<(usize, String)> = Vec::new();

    // Locals bound straight from `.kind()`, e.g. `let parent_kind = p.kind();`
    let mut bound: Vec<&str> = Vec::new();
    for (i, _) in src.match_indices(".kind()") {
        let head = &src[..i];
        if let Some(l) = head.rfind("let ") {
            let decl = &head[l + 4..];
            if !decl.contains(';') && !decl.contains('{') {
                let name = decl.trim().trim_start_matches("mut ").trim();
                let name = name.split(['=', ':', ' ']).next().unwrap_or("").trim();
                if !name.is_empty() && is_kindish(name) && src[i..].starts_with(".kind();") {
                    bound.push(name);
                }
            }
        }
    }
    let is_kind_expr = |head: &str| {
        head.contains(".kind()") || bound.iter().any(|b| head.split_whitespace().any(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_') == *b))
    };

    // (1) `<kind expr> == "x"` / `!= "x"` / `== Some("x")`
    for (i, _) in src.match_indices(".kind()") {
        let rest = src[i + 7..].trim_start();
        let rest = rest.strip_prefix(')').unwrap_or(rest).trim_start();
        if let Some(r) = rest.strip_prefix("==").or_else(|| rest.strip_prefix("!=")) {
            let r = r.trim_start();
            let r = r.strip_prefix("Some(").unwrap_or(r).trim_start();
            if r.starts_with('"') {
                if let Some(lit) = string_literals(r).into_iter().next() {
                    out.push((line_of(i), lit));
                }
            }
        }
    }
    for name in &bound {
        for (i, _) in src.match_indices(name.to_owned()) {
            let rest = src[i + name.len()..].trim_start();
            if let Some(r) = rest.strip_prefix("==").or_else(|| rest.strip_prefix("!=")) {
                let r = r.trim_start();
                if r.starts_with('"') {
                    if let Some(lit) = string_literals(r).into_iter().next() {
                        out.push((line_of(i), lit));
                    }
                }
            }
        }
    }

    // (2) `matches!(<kind expr>, "a" | "b" | ...)`
    for (i, _) in src.match_indices("matches!(") {
        let open = i + "matches!".len();
        let end = balanced_from(src, open, b'(', b')');
        let inner = &src[open + 1..end.saturating_sub(1)];
        let Some(comma) = inner.find(',') else { continue };
        if !is_kind_expr(&inner[..comma]) {
            continue;
        }
        for lit in string_literals(&inner[comma..]) {
            out.push((line_of(i), lit));
        }
    }

    // (3) `match <kind expr> { "a" => .., "b" | "c" => .. }` — pattern position
    //     only, so a string in an arm BODY is never mistaken for a kind.
    for (i, _) in src.match_indices("match ") {
        let after = &src[i + 6..];
        let Some(brace_rel) = after.find('{') else { continue };
        let head = &after[..brace_rel];
        if head.contains(';') || head.contains(')') && !head.contains(".kind()") {
            continue;
        }
        if !is_kind_expr(head) {
            continue;
        }
        let open = i + 6 + brace_rel;
        let end = balanced_from(src, open, b'{', b'}');
        for (n, line) in src[open..end].split('\n').enumerate() {
            let pat = match line.split_once("=>") {
                Some((before, _)) => before.to_string(),
                None => {
                    let t = line.trim();
                    // A continued pattern line is only literals, `|` and space.
                    let only_pat = !t.is_empty()
                        && t.chars().all(|c| c == '"' || c == '|' || c == '_' || c.is_whitespace() || c.is_alphanumeric());
                    if only_pat && t.contains('"') { t.to_string() } else { String::new() }
                }
            };
            for lit in string_literals(&pat) {
                out.push((line_of(open) + n, lit));
            }
        }
    }

    out.retain(|(_, s)| is_kindish(s));
    out.sort();
    out.dedup();
    out
}

/// A `kind()` compared against a string the grammar does not define is a
/// SILENT no-op: the arm never fires, and it reads like handled behaviour
/// sitting next to a working sibling. Two live bugs came from exactly that —
/// a skip-list naming `require_statement` (the real kind is
/// `require_expression`), and `"bareword" | "scoped_identifier"` arms where
/// only the first half can ever match.
///
/// Per-language on purpose: see `DECLARED_FUTURE_PERL_KINDS`.
#[test]
fn kind_comparisons_name_real_grammar_kinds() {
    let perl = grammar_kinds(&ts_parser_perl::LANGUAGE.into());
    let pod = grammar_kinds(&ts_parser_pod::LANGUAGE.into());
    let cpp = grammar_kinds(&tree_sitter_cpp::LANGUAGE.into());
    assert!(perl.len() > 100 && cpp.len() > 100, "grammars failed to enumerate");

    let builtin: std::collections::HashSet<&str> = TREE_SITTER_BUILTIN_KINDS.iter().copied().collect();
    let future: std::collections::HashSet<&str> = DECLARED_FUTURE_PERL_KINDS.iter().copied().collect();

    let mut dead: Vec<String> = Vec::new();
    for (path, _, _) in source_files() {
        let rel = path.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap_or(&path).display().to_string();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        // Which grammar do this file's trees come from? Path-derived, because
        // that is how the codebase separates them.
        let (known, lang): (std::collections::HashSet<&str>, &str) =
            if rel.ends_with("build/pod.rs") {
                (pod.iter().map(String::as_str).collect(), "pod")
            } else if rel.contains("query_extract") {
                // The generic extraction driver serves every pack language.
                (perl.iter().chain(pod.iter()).chain(cpp.iter()).map(String::as_str).collect(), "any")
            } else if name.starts_with("cpp_") || rel.contains("cpp_reparse") {
                (cpp.iter().map(String::as_str).collect(), "cpp")
            } else {
                (perl.iter().map(String::as_str).collect(), "perl")
            };

        let text = fs::read_to_string(&path).expect("read source");
        for (line, lit) in kind_comparison_literals(&text) {
            if known.contains(lit.as_str()) || builtin.contains(lit.as_str()) {
                continue;
            }
            if lang == "perl" && future.contains(lit.as_str()) {
                continue;
            }
            if KNOWN_DEAD_KIND_ARMS
                .iter()
                .any(|(f, k)| *k == lit && rel.replace('\\', "/").ends_with(f))
            {
                continue;
            }
            dead.push(format!("{rel}:{line}: `{lit}` is not a {lang} grammar kind"));
        }
    }

    assert!(
        dead.is_empty(),
        "these `kind()` comparisons can never match — the arm is dead code that \
         reads as handled behaviour.\nFix the spelling, or if the kind is coming \
         in a future grammar release, add it to DECLARED_FUTURE_PERL_KINDS with \
         a note saying so:\n{}",
        dead.join("\n")
    );
}

/// Every producer that can PARK on the bounded persist queue is allowlisted,
/// because parking is only safe while holding no lock the writer needs.
///
/// `run_persist_writer`'s committed and fallback lanes take `ModuleIndex`,
/// `OpenDocs` and bag-cache guards. A producer that blocked on a full queue
/// while holding one of those could never be woken — the writer cannot drain
/// to free a slot. Today every site hands over fully-owned values
/// (`prepare_*_parts` tokens, encoded blobs) with no guard live, which is the
/// property that makes the bound safe. It is not self-evident from the call
/// site, so a NEW one fails here until its author has answered the same
/// question. This is the `filestore-guard-discipline` family, which has
/// already produced two deadlocks in this codebase.
#[test]
fn persist_queue_producers_are_allowlisted() {
    // file stem → (call sites, why parking there is safe)
    // `source_files` reports the LAYER-directory stem, so both bulk
    // indexers land under one key; the reasons are per file.
    let allow: Vec<(&str, usize, &str)> = vec![(
        "module_resolver",
        4,
        "index_perl's deferred + whole lanes (parts/blob owned; the OpenDocs write \
         happens AFTER the send) and index_pack's two (register_symbols completes \
         BEFORE the send)",
    )];
    let expected: HashMap<String, usize> =
        allow.iter().map(|(f, n, _)| (f.to_string(), *n)).collect();

    let mut seen: HashMap<String, usize> = HashMap::new();
    for (path, _layer, stem) in source_files() {
        let text = fs::read_to_string(&path).unwrap();
        let n = text
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                !t.starts_with("//") && t.contains("send_to_writer(")
            })
            .count();
        // The definition itself lives in `persist`; don't count it.
        if n > 0 && !text.contains("pub(crate) fn send_to_writer") {
            *seen.entry(stem.clone()).or_default() += n;
        }
    }

    let mut violations: Vec<String> = Vec::new();
    for (file, n) in &seen {
        match expected.get(file) {
            Some(exp) if exp == n => {}
            Some(exp) => violations.push(format!(
                "send_to_writer() call-site count changed in {file}: {n} (allowlisted {exp}) —                  state what guard, if any, is held at the new send"
            )),
            None => violations.push(format!(
                "send_to_writer() called from {file} ({n} site(s)) — not allowlisted. A producer                  may park on a full queue, so it must hold NO index/store guard at the send"
            )),
        }
    }
    for (file, exp) in &expected {
        if !seen.contains_key(file) {
            violations.push(format!(
                "send_to_writer() allowlisted in {file} ({exp}) but no call site found —                  update the allowlist"
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "persist-queue producer drift:\n{}",
        violations.join("\n")
    );
}

/// Every verb's readiness policy is enumerated here, because a wrong one is
/// SILENT.
///
/// `WaitPolicy` is data at the call site and redirecting a verb is a one-word
/// change — which is the strength and the hazard. `ReadyGate` is a runtime
/// latch, so a verb that waits `Interactive` on the index gate when its answer
/// must not be partial does not fail, warn, or look different; it just
/// under-reports during a cold window, which is this arc's signature failure.
/// Nothing else in the tree records the intended mapping, so this table is it:
/// a policy change is deliberate or it is a test failure.
///
/// The rule the table encodes: an answer that writes (rename) is `Whole` or an
/// error; a references sweep waits `Complete`; a list worth having early
/// (symbol search, a hierarchy) answers `Partial` and says so; a
/// latency-critical answer that heals via a refresh channel stays
/// `Interactive`.
#[test]
fn verb_readiness_policies_are_enumerated() {
    // (verb, gate, policy)
    let expected: &[(&str, &str, &str)] = &[
        // Act-on-able: silently partial is worse than slow.
        ("document_symbol", "await_open_ready", "Complete"),
        ("goto_implementation", "await_index_ready", "Complete"),
        ("goto_implementation", "await_open_full", "Complete"),
        ("goto_implementation", "await_open_ready", "Complete"),
        ("prepare_call_hierarchy", "await_index_ready", "Partial"),
        ("prepare_call_hierarchy", "await_open_full", "Partial"),
        ("prepare_call_hierarchy", "await_open_ready", "Complete"),
        ("prepare_type_hierarchy", "await_index_ready", "Partial"),
        ("prepare_type_hierarchy", "await_open_full", "Partial"),
        ("prepare_type_hierarchy", "await_open_ready", "Complete"),
        ("references", "await_index_ready", "Complete"),
        ("references", "await_open_full", "Complete"),
        ("references", "await_open_ready", "Complete"),
        ("rename", "await_index_ready", "Whole"),
        ("rename", "await_open_full", "Whole"),
        ("rename", "await_open_ready", "Whole"),
        // Worth having early, and the reader is told what is missing.
        ("incoming_calls", "await_index_ready", "Partial"),
        ("incoming_calls", "await_open_full", "Partial"),
        ("outgoing_calls", "await_index_ready", "Partial"),
        ("outgoing_calls", "await_open_full", "Partial"),
        ("subtypes", "await_index_ready", "Partial"),
        ("subtypes", "await_open_full", "Partial"),
        ("supertypes", "await_index_ready", "Partial"),
        ("supertypes", "await_open_full", "Partial"),
        ("symbol", "await_index_ready", "Partial"),
        // Latency-critical: best-effort now, healed by a refresh channel.
        ("code_action", "await_open_ready", "Interactive"),
        ("completion", "await_open_ready", "Interactive"),
        ("document_highlight", "await_open_ready", "Interactive"),
        ("folding_range", "await_open_ready", "Interactive"),
        ("goto_definition", "await_index_ready", "Interactive"),
        ("goto_definition", "await_open_ready", "Interactive"),
        ("goto_type_definition", "await_index_ready", "Interactive"),
        ("goto_type_definition", "await_open_ready", "Interactive"),
        ("hover", "await_index_ready", "Interactive"),
        ("hover", "await_open_ready", "Interactive"),
        ("inlay_hint", "await_open_ready", "Interactive"),
        // `prepare_rename` only validates the token; `rename` does the edits.
        ("prepare_rename", "await_open_ready", "Interactive"),
        ("selection_range", "await_open_ready", "Interactive"),
        ("semantic_tokens_full", "await_open_ready", "Interactive"),
        ("signature_help", "await_open_ready", "Interactive"),
    ];

    let text = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/lsp/backend/server.rs"),
    )
    .expect("read server.rs");

    let mut found: Vec<(String, String, String)> = Vec::new();
    let mut verb = String::new();
    for line in text.lines() {
        let t = line.trim_start();
        // Method definitions sit at one indent level inside the impl.
        if line.starts_with("    ") && !line.starts_with("     ") {
            if let Some(rest) = t
                .strip_prefix("pub async fn ")
                .or_else(|| t.strip_prefix("async fn "))
                .or_else(|| t.strip_prefix("pub fn "))
                .or_else(|| t.strip_prefix("fn "))
            {
                verb = rest
                    .split(|c: char| c == '(' || c == '<')
                    .next()
                    .unwrap_or("")
                    .to_string();
            }
        }
        if t.starts_with("//") {
            continue;
        }
        for gate in ["await_index_ready", "await_open_ready", "await_open_full"] {
            if !t.contains(&format!("{gate}(")) {
                continue;
            }
            let policy = t
                .split("WaitPolicy::")
                .nth(1)
                .map(|r| {
                    r.chars()
                        .take_while(|c| c.is_alphabetic())
                        .collect::<String>()
                })
                .unwrap_or_default();
            found.push((verb.clone(), gate.to_string(), policy));
        }
    }
    found.sort();
    found.dedup();

    let want: Vec<(String, String, String)> = expected
        .iter()
        .map(|(v, g, p)| (v.to_string(), g.to_string(), p.to_string()))
        .collect();
    let mut want_sorted = want.clone();
    want_sorted.sort();

    let missing: Vec<_> = want_sorted.iter().filter(|r| !found.contains(r)).collect();
    let extra: Vec<_> = found.iter().filter(|r| !want_sorted.contains(r)).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "verb readiness policy drift.\n  no longer present: {missing:?}\n  \
         not enumerated:   {extra:?}\nA policy change is fine — say so here. \
         An unnoticed one under-reports silently during a cold window."
    );
}

/// The environment is read in `util/settings.rs` and nowhere else, whatever
/// the read is spelled as. There a variable is a variant of its role's enum
/// (cap, budget, build budget, instrument, host), so a new one is given a role before it can
/// be read, and one nothing reads does not compile.
#[test]
fn the_environment_is_read_only_in_settings() {
    const READERS: &[&str] = &[
        "util/settings.rs",
        "util/nextest_only.rs", // test builds only; `tests/*.rs` include it by path
    ];
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = Vec::new();
    for (path, _, _) in source_files() {
        let rel = path.strip_prefix(&src).expect("under src/").to_string_lossy().replace('\\', "/");
        if READERS.contains(&rel.as_str()) {
            continue;
        }
        let code = without_test_modules(&code_only(&fs::read_to_string(&path).expect("read source")));
        for at in environment_reads(&code) {
            let line = code[..at].matches('\n').count() + 1;
            let text = code[at..].lines().next().unwrap_or("").trim();
            out.push(format!("src/{rel}:{line}: `{text}`"));
        }
    }
    assert!(
        out.is_empty(),
        "read the environment through crate::util::settings: a budget, cap, instrument or host \
         setting is a variant there. Anything that turns a memo, cut, prefilter or lane off, or \
         picks between two paths, is not allowed:\n{}",
        out.join("\n")
    );
}

/// Offsets in `code` that can reach an environment variable: any item of
/// `std::env` but the few that read none, the module renamed or globbed, the
/// compile-time read, and libc's.
fn environment_reads(code: &str) -> Vec<usize> {
    const HARMLESS: &[&str] = &["args", "args_os", "temp_dir", "current_dir", "current_exe", "split_paths", "join_paths"];
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = Vec::new();
    for word in ["env", "option_env", "getenv", "environ"] {
        for (at, _) in code.match_indices(word) {
            let after = &code[at + word.len()..];
            if code[..at].ends_with(ident) || after.starts_with(ident) {
                continue;
            }
            let after = after.trim_start();
            let reads = match after.strip_prefix("::") {
                _ if word != "env" => true,
                Some(item) => {
                    let item = item.trim_start();
                    let name = &item[..item.find(|c| !ident(c)).unwrap_or(item.len())];
                    !HARMLESS.contains(&name)
                }
                None => after.starts_with("as "),
            };
            if reads {
                out.push(at);
            }
        }
    }
    out
}

#[test]
fn every_spelling_of_an_environment_read_is_seen() {
    for code in [
        r#"std::env::var("X")"#,
        r#"std::env::var_os("X")"#,
        r#"use std::env::var; fn f() { var("X"); }"#,
        r#"use std::env::{self, var};"#,
        r#"use std::env::*;"#,
        r#"use std::env as e;"#,
        r#"Some("X").map(std::env::var)"#,
        r#"std::env::vars()"#,
        r#"std::env :: var("X")"#,
        r#"option_env!("X")"#,
        r#"unsafe { libc::getenv(name) }"#,
    ] {
        assert!(!environment_reads(code).is_empty(), "missed: {code}");
    }
    for code in ["std::env::args()", "std::env::temp_dir()", r#"env!("CARGO_MANIFEST_DIR")"#, "let env = 1;"] {
        assert!(environment_reads(code).is_empty(), "wrongly flagged: {code}");
    }
}

/// A time-valued tunable must say its unit in its name.
///
/// `BENCH_REQ_TIMEOUT` held seconds while `PERL_LSP_RESOLVE_BUDGET_MS` held
/// milliseconds, and a brief that guessed wrong cost an agent a 50-minute run
/// — the value looked plausible either way, so nothing failed, it just measured
/// the wrong thing. A name that carries the unit cannot be misread. Counts
/// (`_CAP`, `_DEPTH`, `_FUEL`, `_ITERS`) and sizes (`_MB`) are not time and are
/// not covered here.
#[test]
fn time_valued_env_vars_name_their_unit() {
    let settings = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/util/settings.rs");
    let text = fs::read_to_string(settings).expect("read settings");
    let names: Vec<&str> =
        text.lines().filter_map(|l| l.split_once(" = \"")?.1.split_once("\",")).map(|(name, _)| name).collect();
    for known in ["PERL_LSP_MAX_SECONDS", "PERL_LSP_RHAI_MAX_OPS"] {
        assert!(names.contains(&known), "the settings' names were not found: {names:?}");
    }
    let mut offenders: Vec<&str> = names
        .into_iter()
        .filter(|name| {
            // Names that promise a duration but do not say in what unit.
            let time_shaped = ["_MS", "_SEC", "_SECS"].iter().any(|end| name.ends_with(end))
                || ["TIMEOUT", "_WAIT", "_DELAY", "_INTERVAL"].iter().any(|part| name.contains(part));
            time_shaped && !name.ends_with("_SECONDS") && !name.ends_with("_MILLISECONDS")
        })
        .collect();
    offenders.sort();
    offenders.dedup();
    assert!(
        offenders.is_empty(),
        "time-valued env vars must end in _SECONDS or _MILLISECONDS so the unit \
         cannot be guessed wrong:\n{}",
        offenders.join("\n")
    );
}

/// `ReducedValue` is the type-inference answer, and a new variant on it is a
/// sweep, not a widening: a catch-all arm — or an `if let` — swallows the new
/// variant, compiles, and answers "no type" at exactly the sites that needed
/// to understand it. Nothing fails; inference just goes dark.
///
/// So every consumer names its variants, the way `FileAnalysis::surface_feed`
/// destructures with no `..`. Then the compiler produces the worklist. This
/// scans for the shapes that would take the enforcement back out.
#[test]
fn every_reduced_value_match_names_its_variants() {
    fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).expect("read dir") {
            let p = entry.expect("dir entry").path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);

    let indent_of = |l: &str| l.len() - l.trim_start().len();
    let mut violations = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") {
                continue;
            }
            if t.starts_with("if let ReducedValue::") {
                violations.push(format!(
                    "{}:{}: `if let` on ReducedValue — spell it as a match, \
                     empty arm and all",
                    path.display(),
                    i + 1
                ));
                continue;
            }
            // An arm on a ReducedValue match: scan its siblings (same
            // indent, until the block dedents) for a catch-all. Nested
            // matches sit deeper, so they don't trip this.
            if !(t.starts_with("ReducedValue::") && t.contains("=>")) {
                continue;
            }
            let arm_indent = indent_of(line);
            for (j, sib) in lines.iter().enumerate().skip(i + 1) {
                let s = sib.trim_start();
                if s.is_empty() || s.starts_with("//") {
                    continue;
                }
                if indent_of(sib) < arm_indent {
                    break;
                }
                if indent_of(sib) == arm_indent
                    && (s.starts_with("_ =>") || s.starts_with("_ if "))
                {
                    violations.push(format!(
                        "{}:{}: catch-all arm on a ReducedValue match",
                        path.display(),
                        j + 1
                    ));
                    break;
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "a ReducedValue consumer must name every variant, so adding one is a \
         compile error rather than silent `None`:\n{}",
        violations.join("\n")
    );
}


/// A key's owners are a set read at query time (`KeyOwners`,
/// `docs/adr/structural-shapes.md` §Whose keys a held value carries): a
/// lexical's group stamped on its ref is one member of that set, never the
/// answer. A reader that takes the stamp as the owner answers with the
/// holder alone and drops the value it holds, so outside the build and the
/// ladder the stamp is read only verbatim (a link to a def minted under the
/// same stamp) or for its absence. `bound_call`, the one-call shortcut the
/// set replaced, has no reader.
#[test]
fn key_owner_stamps_are_read_through_the_ladder() {
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Index, Layer::Lsp]);
    let seen = count_lines(&files, &|l| l.contains(".hash_key_owner()"));
    let drift = allowlist_drift(
        "key-owner stamp read outside the ladder",
        &seen,
        &[
            ("model/file_analysis/key_owners.rs", 3, "the ladder: a stamp other than a group is exclusive, asked at once or as an equation; a group closes the set"),
            ("model/file_analysis/core_types.rs", 2, "the bake gate (a group is unbaked) and the row seed's owner column"),
            ("model/file_analysis/cursor_queries.rs", 1, "absence of a stamp: an unbound call-argument key"),
            ("model/file_analysis/lifecycle.rs", 1, "verbatim: links a ref to the def minted under the same stamp"),
        ],
    );
    assert!(drift.is_empty(), "{}", drift.join("\n"));
    let all = layer_files(&[Layer::Util, Layer::Solver, Layer::Model, Layer::Cst, Layer::Build, Layer::Index, Layer::Lsp]);
    let bound = count_lines(&all, &|l| l.contains("bound_call(") || l.contains("fn bound_call"));
    assert!(bound.is_empty(), "`bound_call` is retired; read the owners with `key_owner`: {bound:?}");
}

/// Rule: every test binary links `util/nextest_only.rs`, so none starts
/// without the per-test budget. The unit-test binary links it through `util`;
/// an integration test is its own binary and must name it, and a new
/// `tests/*.rs` that forgets would run every test in it unbudgeted.
#[test]
fn every_test_binary_refuses_to_run_unbudgeted() {
    let util = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/util/mod.rs"))
        .expect("read util/mod.rs");
    assert!(util.contains("mod nextest_only;"), "util/mod.rs must link nextest_only under cfg(test)");
    let mut missing = Vec::new();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    for entry in fs::read_dir(dir).expect("read tests/") {
        let path = entry.expect("tests/ entry").path();
        if path.extension().is_some_and(|e| e == "rs") {
            let text = fs::read_to_string(&path).expect("read test file");
            if !text.contains("#[path = \"../src/util/nextest_only.rs\"]") {
                missing.push(path.display().to_string());
            }
        }
    }
    assert!(
        missing.is_empty(),
        "each integration test links the nextest guard \
         (`#[path = \"../src/util/nextest_only.rs\"] mod nextest_only;`):\n{}",
        missing.join("\n")
    );
}

/// Rule: the process leaves through `ghost_stats::exit_flushed`, never bare
/// `process::exit`. A bare exit skips destructors, which silently discards
/// everything the run measured — and the failure rots, because the next exit
/// someone adds (a CLI verb, a watchdog trip, a parent-death check) is
/// unmeasured forever. Every non-test source file is scanned; the one
/// sanctioned site carries a `sanctioned-exit` marker, and there is exactly one.
#[test]
fn process_exits_flush_instrumentation() {
    let mut violations = Vec::new();
    let mut sanctioned = Vec::new();
    for (path, _, _) in source_files() {
        let text = fs::read_to_string(&path).expect("read source");
        for (ln, line) in text.lines().enumerate() {
            if !line.contains("process::exit") || line.trim_start().starts_with("//") {
                continue;
            }
            let site = format!("{}:{}", path.display(), ln + 1);
            if line.contains("sanctioned-exit") {
                sanctioned.push(site);
            } else {
                violations.push(site);
            }
        }
    }
    assert!(
        violations.is_empty(),
        "bare process::exit — route through ghost_stats::exit_flushed (or \
         cli::exit_with) so instrumentation flushes:\n{}",
        violations.join("\n")
    );
    assert!(
        sanctioned.len() == 1 && sanctioned[0].contains("util/ghost_stats.rs"),
        "exactly one sanctioned exit, in `util/ghost_stats.rs::exit_flushed`; found {sanctioned:?}"
    );
}

// ---- Rules #12–#14 tripwires ----------------------------------------------
//
// Each is a count-exact, shrink-only allowlist keyed by path relative to
// `src/`: a NEW site fails until it is added here with a reason, and a
// retired site fails until its entry goes — so the list can never quietly
// grow, and an entry marked `retire:` is a known debt with an owner.

/// Non-test source files in `layers`, keyed by their `src/`-relative path.
fn layer_files(layers: &[Layer]) -> Vec<(String, String)> {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    source_files()
        .into_iter()
        .filter(|(_, layer, _)| layers.contains(layer))
        .map(|(path, _, _)| {
            let rel = path.strip_prefix(&src).expect("under src/").to_string_lossy().to_string();
            (rel, fs::read_to_string(&path).expect("read source"))
        })
        .collect()
}

/// Count, per file, the non-comment lines `hit` accepts.
fn count_lines(files: &[(String, String)], hit: &dyn Fn(&str) -> bool) -> HashMap<String, usize> {
    let mut seen = HashMap::new();
    for (rel, text) in files {
        let n = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .filter(|l| hit(l))
            .count();
        if n > 0 {
            seen.insert(rel.clone(), n);
        }
    }
    seen
}

/// Diff `seen` against `allow` — every site allowlisted with its exact count,
/// every allowlisted count still present. `what` names the rule for the
/// message.
fn allowlist_drift(what: &str, seen: &HashMap<String, usize>, allow: &[(&str, usize, &str)]) -> Vec<String> {
    let mut out = Vec::new();
    let expected: HashMap<&str, (usize, &str)> = allow.iter().map(|(f, n, why)| (*f, (*n, *why))).collect();
    let mut files: Vec<&String> = seen.keys().collect();
    files.sort();
    for file in files {
        let n = seen[file];
        match expected.get(file.as_str()) {
            Some((exp, _)) if *exp == n => {}
            Some((exp, why)) => out.push(format!(
                "{what}: {file} has {n} site(s), allowlisted {exp} ({why}) — a new site is a \
                 rule violation until it is justified here; a retired one shrinks the entry"
            )),
            None => out.push(format!(
                "{what}: {file} has {n} site(s) and is not allowlisted — see CLAUDE.md rules #12–#15"
            )),
        }
    }
    for (file, exp, _) in allow {
        if !seen.contains_key(*file) {
            out.push(format!("{what}: {file} allowlisted ({exp}) but no site found — drop the entry"));
        }
    }
    out
}

/// Code nothing calls goes. An item kept for a reason says it in
/// `#[expect(dead_code, reason = …)]`, which warns once something calls it;
/// one a feature or the tests alone read names them (`#[cfg_attr(…)]`). A
/// plain `allow` excuses an item for good and says nothing when it goes
/// stale.
#[test]
fn dead_code_is_never_allowed_outright() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let all: Vec<(String, String)> = source_files()
        .into_iter()
        .map(|(path, _, _)| {
            let rel = path.strip_prefix(&src).expect("under src/").to_string_lossy().to_string();
            (rel, fs::read_to_string(&path).expect("read source"))
        })
        .collect();
    let seen = count_lines(&all, &|l| l.contains("#[allow(dead_code)]"));
    let allow: &[(&str, usize, &str)] = &[
        ("util/settings.rs", 2, "generated per role; not every role reads both ways"),
    ];
    let drift = allowlist_drift("an outright `allow(dead_code)`", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// What a Perl builtin does with its operand is a column of
/// `model/builtins.rs`: the build and the CST view ask the table's question
/// (`takes_list_end`, `asks_of_operand`), and a name spelled beside it is a
/// second list that drifts. Every name whose row carries the column is
/// probed, so a new row is covered from the commit that adds it.
#[test]
fn handled_builtins_are_read_off_the_table() {
    let names: Vec<String> = crate::model::builtins::handled_names().map(|n| format!("\"{n}\"")).collect();
    let files: Vec<(String, String)> = layer_files(&[Layer::Cst, Layer::Build])
        .into_iter()
        .filter(|(rel, _)| rel.starts_with("build/builder/") || rel.starts_with("cst"))
        .filter(|(rel, _)| !rel.contains("/tests/") && !rel.ends_with("_tests.rs"))
        .collect();
    let seen = count_lines(&files, &|l| names.iter().any(|n| l.contains(n.as_str())));
    let drift = allowlist_drift("a builtin named beside its table", &seen, &[]);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// Rule #12: a language's spellings have ONE home — `conventions.rs` for
/// Perl, the `LangPack` (as data on `PackFacts`) for a pack. A namespace
/// separator, a sigil, or an attribute name as a LITERAL anywhere else in
/// the model, index or LSP tiers is that language leaking upward. The
/// adapter is covered because that is where the leak keeps reappearing: a
/// verb serving every language reaches for the separator of the one its
/// author had in mind.
#[test]
fn language_spellings_have_one_home() {
    // Half one: the separator and sigil literals, in the tiers that serve
    // every language.
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Index, Layer::Lsp]);
    let seen = count_lines(&files, &|l| {
        l.contains("'\\\\'") || l.contains("\"\\\\\"") || l.contains("'$'")
    });
    let allow: &[(&str, usize, &str)] = &[
        ("index/module_cache/rows.rs", 1, "SQLite LIKE escaping — SQL syntax, not a language spelling"),
        ("index/module_cache/sql.rs", 1, "the LIKE statement's `ESCAPE` clause — SQL syntax, not a language spelling"),
        ("model/conventions.rs", 13, "Perl's home: `PERL_SPELLINGS`, `Sigil::char` and the sigil sites, the reference mark in a prototype, the escape in a pattern's text (`pattern_holds_code`, `pattern_captures`), the sigil of a numbered capture, plus the test's php-shaped fixture spellings and its use-map assertion"),
        ("model/file_analysis/class_queries.rs", 1, "Perl sigil trim on a Corinna field (legacy)"),
        ("model/file_analysis/completion.rs", 7, "Perl sigils re-derived outside conventions.rs — legacy, shrink-only"),
        ("model/file_analysis/cursor_queries.rs", 2, "Perl sigil sites (legacy)"),
        ("model/file_analysis/enrichment.rs", 1, "Perl sigil on a hash-key access (legacy)"),
        ("model/file_analysis/invocants.rs", 2, "Perl sigil sites (legacy)"),
        ("model/file_analysis/outline.rs", 1, "Perl sigil default (legacy)"),
        ("model/file_analysis/queries.rs", 1, "Perl sigil probe (legacy)"),
        ("lsp/cursor_context.rs", 3, "the sanctioned Perl cursor detector (rule #6): Perl's sigils in source text at the cursor"),
        ("lsp/symbols/links.rs", 1, "Perl interpolation sigils in the documentLink text scan: source text, the Perl lane"),
    ];
    let mut drift = allowlist_drift("rule #12 (separators and sigils)", &seen, allow);

    // Half two: every attribute spelling that HAS a `SymbolFlags` twin,
    // read out of the canonical table so the probe cannot lag a flag
    // someone adds. `Build` is in scope because that is where the strings
    // are minted: the half of the round trip a model-only probe never sees.
    let twinned = flag_twinned_spellings();
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Index, Layer::Lsp, Layer::Build]);
    let seen = count_lines(&files, &|l| twinned.iter().any(|a| l.contains(a.as_str())));
    let allow: &[(&str, usize, &str)] = &[
        ("build/cpp_reparse/defs.rs", 5, "the C++ keyword table: grammar vocabulary in the pack's own tier"),
        ("build/packs/php/spelling.rs", 1, "`static` as a type keyword (`static|null`): the pack parsing its own type spelling, not the attribute"),
        ("build/packs/php/doc.rs", 2, "`param`, a role `queries/php/docblock` gives a tag, and `static`, the modifier before a `@method`'s type: words of the docblock, not the attribute"),
        ("build/language_driver.rs", 1, "the driver mints the pack attribute `include_guard`: the minting side"),
        ("build/plugin/rhai_host.rs", 3, "a manifest signal name in an inline test fixture"),
        ("build/query_extract/extract/defs.rs", 2, "the extractor mints `anonymous` and `inline`: the minting side"),
        ("build/query_extract/vocab.rs", 21, "the closed capture vocabulary: capture suffixes (`doc.param` among them), the attribute each def kind marks, and the `@mark` suffixes spelled as the attribute they mint"),
        ("model/builtins.rs", 1, "the `deprecated` category of `warnings.pm`, a word of its own"),
        ("model/conventions.rs", 2, "Perl's own attribute spellings (`field_attribute_flag`), mapped onto the canonical names: Perl's home"),
        ("model/file_analysis/core_types.rs", 22, "the canonical attribute vocabulary (`TryFrom<&str> for SymbolFlags`): the one table every language maps its spellings onto; plus `DeclKind::label`, a decl kind rendered as outline/completion detail text"),
        ("model/file_analysis/outline.rs", 1, "outline detail text for a union container"),
        ("lsp/symbols/hover.rs", 1, "the hover LABEL for a macro-shaped Sub: display text (the fact itself is read as a flag)"),
    ];
    drift.extend(allowlist_drift("rule #12 (attribute spellings)", &seen, allow));

    // Half three: the derived probe can only see spellings that already
    // have a flag, so an attribute with no twin is invisible to it, which
    // is where the next leak lives. Every attribute literal a consumer
    // compares either has a twin or is named in `UNTWINNED_ATTRIBUTES`.
    for (rel, text) in layer_files(&[Layer::Solver, Layer::Model, Layer::Index, Layer::Lsp]) {
        for lit in attribute_literals(&text) {
            let ok = twinned.iter().any(|t| t.trim_matches('"') == lit)
                || UNTWINNED_ATTRIBUTES.contains(&lit.as_str());
            if !ok {
                drift.push(format!(
                    "{rel}: compares the attribute `{lit}`, which no SymbolFlags \
                     bit answers to — mint a flag for it, or name it in UNTWINNED_ATTRIBUTES"
                ));
            }
        }
    }
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// Attribute spellings a consumer compares that no `SymbolFlags` bit
/// answers to. Shrink-only: an entry here is a declaration fact the model
/// should carry as a flag, and the derived probe cannot see it.
const UNTWINNED_ATTRIBUTES: &[&str] = &[];

/// Every string literal on a line that reads a symbol's `attributes`: the
/// shape of an attribute comparison in a consumer. The word inside a literal
/// reads nothing (the limit tagged `changed-attributes`).
fn attribute_literals(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim_start().starts_with("//")) {
        if !line.split('"').step_by(2).any(|code| code.contains("attributes")) {
            continue;
        }
        for (i, part) in line.split('"').enumerate() {
            if i % 2 == 1 && !part.is_empty() && !part.contains(' ') {
                out.push(part.to_string());
            }
        }
    }
    out
}

/// Every attribute spelling with a `SymbolFlags` twin, read out of the
/// canonical `TryFrom<&str>` table so the tripwire and the table are one
/// list. A flag added there is probed from the same commit.
fn flag_twinned_spellings() -> Vec<String> {
    let text = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/model/file_analysis/core_types.rs"),
    )
    .expect("read core_types.rs");
    let start = text.find("impl TryFrom<&str> for SymbolFlags {").expect("the flag table");
    let body = &text[start..];
    let end = body.find("\n}\n").expect("table end");
    let mut out: Vec<String> = Vec::new();
    for line in body[..end].lines().filter(|l| l.contains("=> SymbolFlags::")) {
        for lit in line.split("=> SymbolFlags::").next().unwrap_or("").split('|') {
            let lit = lit.trim();
            if lit.starts_with('"') && lit.ends_with('"') && lit.len() > 2 {
                out.push(lit.to_string());
            }
        }
    }
    assert!(out.len() >= 15, "the flag table parse found only {out:?}");
    out
}

/// A pack declares its OWN spellings; it never borrows another language's.
/// `__PACKAGE__` is Perl's token for the enclosing package, and a pack that
/// canonicalizes its receiver onto it puts Perl's vocabulary into an
/// analysis of a language that has no such word. A receiver that names the
/// class it is written in mints the class itself.
#[test]
fn packs_do_not_borrow_perls_current_package_token() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/build/packs");
    let mut offenders: Vec<String> = Vec::new();
    let mut stack = vec![dir.clone()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).expect("read packs dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = fs::read_to_string(&path).expect("read pack source");
                if text.contains("CURRENT_PACKAGE_TOKEN") || text.contains("__PACKAGE__") {
                    offenders.push(path.strip_prefix(&dir).expect("under packs/").display().to_string());
                }
            }
        }
    }
    offenders.sort();
    assert!(
        offenders.is_empty(),
        "pack sources spelling Perl's current-package token: {offenders:?} — \
         mint the class the receiver names at extraction"
    );
}

/// The namespace lane is written through `OpenSections`, the one closing
/// rule: a section minted by hand never gets cut short by the next
/// statement form at its depth, so a builder that pushes its own disagrees
/// with the lookup about which section is in force.
#[test]
fn namespace_lane_is_written_through_open_sections() {
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Build, Layer::Index, Layer::Lsp]);
    let seen = count_lines(&files, &|l| l.contains("NamespaceRange {") || l.contains("namespace_ranges.push("));
    let allow: &[(&str, usize, &str)] = &[
        ("model/file_analysis/core_types.rs", 3, "the struct itself and `OpenSections`' two writers"),
        ("model/file_analysis/nested.rs", 1, "the trait impl that says where a section is"),
    ];
    let drift = allowlist_drift("namespace lane writers", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// `TryFrom<&str> for SymbolFlags` is the one table from a spelling to a
/// flag: a language maps its own spellings onto the canonical names, never
/// onto a flag directly, so a second table cannot drift from the first (and
/// `language_spellings_have_one_home` reads its vocabulary out of this one).
/// A line pairing a string literal with a flag constant is a second table.
#[test]
fn one_table_maps_spellings_to_flags() {
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Build, Layer::Index, Layer::Lsp]);
    let seen = count_lines(&files, &|l| {
        l.trim_start().starts_with('"') && l.contains("=> SymbolFlags::")
    });
    let allow: &[(&str, usize, &str)] =
        &[("model/file_analysis/core_types.rs", 21, "the canonical table itself")];
    let drift = allowlist_drift("spelling → flag tables", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// `rails_reached_from` is the one speller of the edge from a class to a
/// rail. A second test of `reached_from` answers an edge that drifts from the
/// one the walks take.
#[test]
fn rail_edge_has_one_speller() {
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Build, Layer::Index, Layer::Lsp]);
    let seen = count_lines(&files, &|l| {
        l.contains("reached_from") && (l.contains(".any(") || l.contains(".contains("))
    });
    let allow: &[(&str, usize, &str)] =
        &[("model/file_analysis/ancestry.rs", 1, "`rails_reached_from` itself")];
    let drift = allowlist_drift("rail edge spellers", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// The `::` separator has two homes: Perl's (`conventions::PERL_SEP`, behind
/// `PERL_SPELLINGS`) and a pack's own declaration. Everywhere else a name is
/// split through `split_qualified` with the spellings of its language, so a
/// qualified-name rule decided once cannot be re-decided per site, and a
/// language with another separator is never split on Perl's.
#[test]
fn qualified_names_split_through_the_spellings() {
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Build, Layer::Index, Layer::Lsp, Layer::Cst]);
    let seen = count_lines(&files, &|l| l.contains("\"::\""));
    let allow: &[(&str, usize, &str)] = &[
        ("model/conventions.rs", 1, "`PERL_SEP`: Perl's home"),
        ("build/packs/cpp.rs", 1, "`CPP_SEP`: the cpp pack's own declaration"),
        ("build/packs/php.rs", 1, "what parts a class from its method in a string PHP calls (`called_name`): the pack's own declaration"),
        ("build/packs/php/spelling.rs", 1, "PHP's constant of a class (`Foo::BAR_*`) in a docblock type: an operator the pack reads past, no separator of a name"),
        (
            "index/resolve/collect.rs",
            1,
            "retire: `qualifier_at_point` scans C++'s `::` OWNER operator for every pack; \
             `NameSpellings` needs an owner-operator field (PHP's static `::`, none for Python)",
        ),
        (
            "solver/value/join.rs",
            1,
            "retire: `ParametricType::instance_from_spelling` parses a C++ template \
             spelling in the solver's value; it is text → structure the cpp pack should own (rule #15)",
        ),
    ];
    let drift = allowlist_drift("separator literals", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// `cst::pair_items` is the one key/value pair walk over Perl's CST. A
/// hand-rolled `i += 2` stride in the builder re-decides what a separator, a
/// comment or a spread is, and drifts from the walk every other pair reader
/// takes. (Byte scans over source TEXT live outside the builder.)
#[test]
fn perl_pair_walks_go_through_pair_items() {
    let files: Vec<(String, String)> = layer_files(&[Layer::Build, Layer::Cst])
        .into_iter()
        .filter(|(rel, _)| rel.starts_with("build/builder/") || rel == "cst.rs")
        .collect();
    let seen = count_lines(&files, &|l| l.contains("+= 2"));
    let drift = allowlist_drift("hand-rolled pair strides", &seen, &[]);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// `builder::create_parser` is the one Perl parser constructor, so a grammar
/// upgrade or a parser setting (timeout, logger) lands on every parse.
#[test]
fn perl_parsers_come_from_create_parser() {
    let files = layer_files(&[Layer::Build, Layer::Index, Layer::Lsp, Layer::Cst]);
    let seen = count_lines(&files, &|l| l.contains("set_language(&ts_parser_perl"));
    let allow: &[(&str, usize, &str)] =
        &[("build/builder/mod.rs", 1, "`create_parser` itself")];
    let drift = allowlist_drift("Perl parser constructors", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// The name-keyed winner slot (`IndexCore::cache`) is written only by
/// `IndexCore::set_slot` / `clear_slot` / `offer_slot`, which move the
/// enrichment epoch with the write. A direct write is a `get_cached` answer
/// that changes under a memo still keyed on the old one.
#[test]
fn name_slot_writes_move_the_epoch() {
    let files = layer_files(&[Layer::Index]);
    let seen = count_lines(&files, &|l| {
        [".cache.insert(", ".cache.remove(", ".cache.entry(", ".cache.clear(", ".cache.retain("]
            .iter()
            .any(|w| l.contains(w))
            && !l.contains("bag_cache")
    });
    let allow: &[(&str, usize, &str)] = &[(
        "index/module_index/index_core.rs",
        3,
        "`set_slot`, `clear_slot` and `offer_slot` themselves",
    )];
    let drift = allowlist_drift("name-slot writers", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A query never asks the filesystem how a path is spelled. `realpath`
/// costs one `readlink` per path component, and re-canonicalizing an
/// already-registered path per candidate file per `references()` call was
/// half of a heatmap sweep's kernel time. The canonical spelling is minted
/// where a path enters (`CanonicalPath`, `util/canonical_path.rs`) and the
/// query tiers read it; `from_stored` re-adopts a persisted spelling and
/// stays with the cache that wrote it. Outside the query tiers the index
/// and the server still resolve paths at their entry points, but only
/// through `CanonicalPath::resolve`, the one owner of the spelling rule
/// (a deleted file rejoins through its parent).
#[test]
fn query_paths_never_canonicalize() {
    let files: Vec<(String, String)> = layer_files(&[Layer::Solver, Layer::Model, Layer::Index])
        .into_iter()
        .filter(|(rel, _)| rel.starts_with("model/") || rel.starts_with("index/resolve/"))
        .collect();
    let seen = count_lines(&files, &|l| {
        l.contains("canonicalize(") || l.contains("CanonicalPath::resolve(")
    });
    let allow: &[(&str, usize, &str)] = &[(
        "model/file_analysis/cross_file.rs",
        1,
        "`VisibilityAxis::for_origin` resolves the `use lib` directories a file's SOURCE names — \
         not a registered path re-spelled; only an origin that declares `use lib` reaches it",
    )];
    let mut drift = allowlist_drift("query-time canonicalize", &seen, allow);

    let files: Vec<(String, String)> = layer_files(&[Layer::Index, Layer::Lsp])
        .into_iter()
        .filter(|(rel, _)| rel.starts_with("index/") || rel.starts_with("lsp/backend/"))
        .collect();
    let seen = count_lines(&files, &|l| l.contains("canonicalize("));
    drift.extend(allowlist_drift("raw canonicalize beside CanonicalPath::resolve", &seen, &[]));

    let files = layer_files(&[Layer::Util, Layer::Solver, Layer::Model, Layer::Cst, Layer::Build, Layer::Index, Layer::Lsp]);
    let seen = count_lines(&files, &|l| l.contains("CanonicalPath::from_stored("));
    let allow: &[(&str, usize, &str)] = &[
        ("index/module_index/lookup.rs", 6, "ref-row retrieval and the stored calls of a name hand back the paths registration shredded the rows under; \
          the included-by and module-member edges and the package fill hold registered paths"),
        ("index/resolve/definitions.rs", 1, "an include target is the canonical spelling the build minted"),
        ("index/symbol_search.rs", 1, "a stored row's file is the path registration shredded the row under"),
        ("model/witnesses/registry.rs", 1, "a right side names the file whose bag laid it by the path that file is registered under"),
    ];
    drift.extend(allowlist_drift("CanonicalPath::from_stored", &seen, allow));
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A held file's role (workspace / dependency) is a fact on its record,
/// minted where the file lands and read through `FileRecords::role_of` — never
/// inferred from which table a path is missing from, the absence test that
/// made any file outside the front doors a dependency by default. Pinned in
/// three halves: the sites that read a role, no membership test on the path
/// home, and the two sweeps over it (the workspace sweep filters by role in
/// its one iterator, so a file of another role in the home is left out in
/// one place).
#[test]
fn file_roles_are_read_from_the_record() {
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Index, Layer::Lsp]);
    let seen = count_lines(&files, &|l| l.contains("role_of(") || l.contains(".file_role("));
    let allow: &[(&str, usize, &str)] = &[
        ("index/module_index/file_records.rs", 1, "the accessor"),
        ("index/module_index/lookup.rs", 3, "`CrossFileLookup::file_role` for the index; `program_of` relates the \
          project's files only"),
        ("model/file_analysis/cross_file.rs", 2, "`ScopedLookup` delegates to the index it scopes; an installed \
          module's own imports, which no program holds"),
        ("model/witnesses/index_reads.rs", 1, "`IndexReads` delegates to the index it reads through"),
        ("index/module_index/index_core.rs", 5, "the name slot ranks a workspace candidate first (`derive_slot`, \
          a landing's shadow check), an installed file's root needs no naming (`loadable`), the tier never lands a file the project registered (`tier_providers`), and \
          a dependency's surface keeps its equations (`surface_depth_of`)"),
        ("index/module_index/registration.rs", 2, "`for_each_registered_file` is the workspace sweep; \
          `mark_doc_closed` re-records only the front door's copy"),
        ("index/resolve/refs.rs", 1, "`index_role`: the role as a `RoleMask`, the one projection resolve's \
          consumers read"),
        ("index/module_resolver/reread.rs", 1, "a file read again is saved and held as the front door or the tier \
          that brought it does"),
        ("index/module_resolver/prepare.rs", 1, "`prepare_batch` leaves a file the index holds, in either role, to \
          its landing"),
        ("model/file_analysis/completion.rs", 1, "`MemberPlace::in_file`: a member ranks by the role of the file \
          declaring it, and a dependency's internal member waits for its prefix"),
        ("lsp/symbols/checks/inputs/names.rs", 1, "the classes below an installed package's class are in files nobody \
          asked for, so a method missing from it is a hint"),
    ];
    let mut drift = allowlist_drift("file role read", &seen, allow);
    let seen = count_lines(&files, &|l| l.contains("all_files.contains_key("));
    drift.extend(allowlist_drift("path-home membership as a role", &seen, &[]));
    let seen = count_lines(&files, &|l| l.contains("all_files.iter()"));
    let allow: &[(&str, usize, &str)] = &[
        ("index/module_index/registration.rs", 1, "`for_each_registered_file`, the role-filtered workspace sweep"),
        ("index/module_index/lookup.rs", 1, "`for_each_cached_file`: every held file, every role"),
    ];
    drift.extend(allowlist_drift("sweep over the path home", &seen, allow));
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A package lives in any number of files, so a reader that takes one by the
/// package's name (`get_cached`) answers from the wrong one whenever another
/// holds what was asked. Which symbol a name runs is `declaration_of`'s and
/// `declared_in_package`'s, and a reader of a whole package goes over
/// `visible_def_candidates`. What is left keeps the index itself.
#[test]
fn a_file_is_never_picked_by_its_package_name() {
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Build, Layer::Index, Layer::Lsp]);
    let seen = count_lines(&files, &|l| l.contains(".get_cached("));
    let allow: &[(&str, usize, &str)] = &[
        ("index/module_index/lookup.rs", 3, "the trait's delegation; the split's nudge to land a name and its fallback to the slot"),
        ("index/module_index/queries.rs", 2, "`get_cached_scoped`, when nothing of the name is reachable, and a test-only read"),
        ("lsp/cli/query.rs", 1, "`--dump-package` for a package no walked file declares: any file of it"),
        ("model/file_analysis/cross_file.rs", 6, "the trait's defaults for an index of one file a name, whether a class is held at all, `ScopedLookup` delegating to the index it scopes, and C's answer when no file it includes has the name"),
        ("model/witnesses/index_reads.rs", 1, "`IndexReads` delegates to the index it reads through"),
    ];
    let drift = allowlist_drift("a file picked by its package's name", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// Whether two analyses are of one file is `CachedModule::is_file_of`'s: a
/// file has several copies at once, each with a bag of its own, and a chase
/// that compares bags to skip its own file asks that file again through every
/// other copy. A bag is compared only to tell the copies themselves apart.
#[test]
fn a_file_is_told_by_its_path_never_by_its_bag() {
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Index, Layer::Lsp]);
    let seen = count_lines(&files, &|l| (l.contains("witnesses.id()") || l.contains("bag.id()")) && (l.contains("==") || l.contains("!=")));
    let allow: &[(&str, usize, &str)] = &[
        ("model/file_analysis/cross_file.rs", 1, "`is_file_of`, for an analysis nobody named a file for"),
        ("model/witnesses/registry.rs", 5, "whether the enriched copy is another than the one just asked (twice), \
          which copy a lazy right side was read from (twice), and whether a memo's pass is over this bag"),
        ("model/witnesses/reducers.rs", 3, "a symbol id is read in the bag that holds it"),
        ("model/witnesses/solver/engine.rs", 1, "which copy a call of a bag's own runs in"),
    ];
    let drift = allowlist_drift("bags compared", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A chase reaches the index only through `IndexReads`, which records each
/// question as an exit: `BagContext` carries the handle, never the index.
/// A raw `CrossFileLookup` in the witnesses module is a way around it, so
/// every mention is allowlisted with what it receives.
#[test]
fn the_chase_reads_the_index_through_its_handle() {
    let files: Vec<(String, String)> = layer_files(&[Layer::Solver, Layer::Model])
        .into_iter()
        .filter(|(rel, _)| rel.starts_with("model/witnesses/"))
        .collect();
    let seen = count_lines(&files, &|l| l.contains("CrossFileLookup"));
    let allow: &[(&str, usize, &str)] = &[
        ("model/witnesses/index_reads.rs", 8, "the handle itself, which stays on its thread"),
        ("model/witnesses/registry.rs", 17, "the copy the index holds of a bag's file (`indexed_copy`: which row stands for a bag, never an answer), a memo scope keyed by the index it was opened on (identity only), \
          a request's scope and the key-owner answers a solve files in it (the asking lookup's identity and \
          resolution epoch, read to file an answer, never to answer one), and consult helpers handed the \
          handle's own `lookup()`, among them the two that remember a candidate's answer once its \
          passes have closed, the sweep filing that refuses a walk a spent budget may have stopped, \
          the candidate walk beneath the wrapper that holds its reads aside, what of the asking file \
          that walk's answer is keyed by (`heard_by`), and what a child's file \
          replaces on an object (`children_writing`)"),
        ("model/witnesses/session.rs", 22, "resolution sessions keyed by the index's identity, a split walk's among them, the epoch an answer began \
          under and is kept under (`AsOf`), the query \
          budget meters read off it, and the sweep's receiver memo keyed by its identity and epoch; \
          the consult passes the handle's `lookup()`; a question of its own, asked apart"),
        ("model/witnesses/reducers.rs", 1, "the facts a deferred question is decided by: the handle's own `lookup()`"),
    ];
    let drift = allowlist_drift("raw index in the witnesses module", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// Rule #13: the model and the adapter never parse a string this codebase
/// rendered. Every `split`-family call in those tiers is allowlisted with
/// the reason it is SOURCE-side (a written spelling, a source-spelled name,
/// a CLI argument); a rendered label, a joined row, or a formatted type
/// being split is a violation.
#[test]
fn rendered_strings_are_not_reparsed() {
    let files = layer_files(&[Layer::Solver, Layer::Model, Layer::Lsp]);
    let fns = [".split(", ".rsplit(", ".split_once(", ".rsplit_once(", ".splitn(", ".rsplitn("];
    let seen = count_lines(&files, &|l| fns.iter().any(|f| l.contains(f)));
    let allow: &[(&str, usize, &str)] = &[
        ("model/conventions.rs", 10, "source text: the class and the method in a string that is called, a pattern's classes and comments, a name split on its language's declared separator, the last word of a name as written, class-token segments, Perl method tokens, a `use VERSION` number, and an iteration document's comments and `key=N` words"),
        ("solver/value/join.rs", 1, "canonical_template_spelling — a C++ instance as written in source"),
        ("model/file_analysis/loads.rs", 1, "the path a plugin's `MayLoad` was written with, at its `*`"),
        ("model/file_analysis/path_shape.rs", 1, "a `do` path or a `use lib` folder as the source wrote it, by component"),
        ("model/file_analysis/use_map.rs", 2, "a WRITTEN spelling's leaf and its qualifier's head segment"),
        ("lsp/cli/positions.rs", 1, "a `file:line:col` CLI argument: what the user typed, not what we rendered"),
        ("lsp/cursor_context.rs", 1, "Perl source text at the cursor, split on Perl's own separator"),
        ("lsp/symbols/links.rs", 2, "POD link text and a module path as the source wrote them"),
    ];
    let drift = allowlist_drift("rule #13 (rendered strings)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// Rule #14: a `WitnessSource` tag is provenance (clear-and-emit,
/// `--dump-package`), never a semantic switch. A reducer or registry
/// branch comparing a witness's source against a `*_SOURCE` constant is
/// reading a kind that belongs on the payload or the attachment.
#[test]
fn source_tags_are_provenance_only() {
    let files = layer_files(&[Layer::Solver, Layer::Model]);
    let seen = count_lines(&files, &|l| {
        l.contains("_SOURCE") && (l.contains("==") || l.contains("!=")) && !l.contains("remove_by_source_tag")
    });
    let allow: &[(&str, usize, &str)] = &[];
    let drift = allowlist_drift("rule #14 (source tags)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// Rule #15: the query document owns a language's syntax. A node kind or a
/// field name in a Rust table on the `LangPack` is the document's job done
/// a second time, by a consumer that cannot see the capture, so it drifts
/// from the patterns the extractor matched without a sound.
///
/// Checked against the grammar itself, so the test cannot lag a rename:
/// every string a pack declares is compared to that language's node kinds
/// and field names. The allowlist only shrinks; each entry names the PR
/// that moves it.
#[test]
fn pack_fields_name_no_grammar_shapes() {
    let seen =
        pack_string_sites(&|value, kinds, fields| kinds.contains(value) || fields.contains(value));
    const TRIGGERS: &str =
        "kept: the LSP client's trigger characters, which collide with the grammar's anonymous \
         tokens by coincidence. A protocol vocabulary, not the language's syntax";
    const CURSOR: &str = "moves when the cursor reads the document, as it already does for \
         member accesses: which nodes are bare variables, wrappers, strings and comparisons is \
         answered by the patterns that capture them";
    let allow: &[(&str, &str, usize, &str)] = &[
        ("cmake", "trigger_chars", 2, TRIGGERS),
        ("cpp", "domain_compare_kinds", 1, CURSOR),
        ("cpp", "domain_compare_ops", 2, CURSOR),
        ("cpp", "recv_peel", 2, CURSOR),
        ("cpp", "simple_var_kinds", 1, CURSOR),
        ("cpp", "skip_kinds", 4, CURSOR),
        ("cpp", "trigger_chars", 3, TRIGGERS),
        ("php", "trigger_chars", 3, TRIGGERS),
        ("python", "recv_peel", 1, CURSOR),
        ("python", "simple_var_kinds", 1, CURSOR),
        ("python", "skip_kinds", 4, CURSOR),
        ("python", "trigger_chars", 1, TRIGGERS),
        ("r", "trigger_chars", 3, TRIGGERS),
    ];
    let drift = pack_allowlist_drift("rule #15 (grammar shapes on the pack)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// Rule #15's other half: a language's VOCABULARY (the token texts, callee
/// names and runtime-provided names a pattern must fire on) belongs in the
/// query document as an `#eq?` / `#any-of?` predicate, or in a data
/// document a plugin dir extends. A Rust table of them is an enumeration a
/// consumer maintains and a document cannot extend.
///
/// The grammar cannot check these (`"main"` names no node kind), so they
/// are ratcheted by count instead. `trigger_chars` is not here: the LSP
/// protocol's trigger characters are the client's vocabulary, not the
/// language's.
/// A comment or POD is a grammar extra and a named child, so a raw
/// `named_child(i)` / `named_child_count()` read of a list, argument list
/// or block counts it as an element (#268). Positional reads go through
/// `NodeExt::elements` and `cst::nth_element`; the raw sites left are inside
/// nodes that cannot hold an extra, or kind-gated. Shrink-only.
#[test]
fn positional_reads_skip_grammar_extras() {
    let files = layer_files(&[Layer::Build, Layer::Cst, Layer::Lsp]);
    let seen = count_lines(&files, &|l| {
        l.contains(".named_child(") || l.contains(".named_child_count(") || l.contains(".named_children(")
    });
    let allow: &[(&str, usize, &str)] = &[
        ("build/builder/arity.rs", 7, "legacy: inside nodes that hold no extra, or kind-gated"),
        ("build/builder/emit.rs", 6, "legacy: inside nodes that hold no extra, or kind-gated"),
        ("build/builder/extract.rs", 2, "legacy: inside nodes that hold no extra, or kind-gated"),
        ("build/builder/frameworks.rs", 3, "legacy: inside nodes that hold no extra, or kind-gated"),
        ("build/builder/narrowing.rs", 1, "legacy: inside nodes that hold no extra, or kind-gated"),
        ("build/builder/visit_calls.rs", 26, "legacy: inside nodes that hold no extra, or kind-gated"),
        ("build/builder/visit_decl.rs", 16, "legacy: inside nodes that hold no extra, or kind-gated"),
        ("build/builder/visit_method.rs", 3, "legacy: inside nodes that hold no extra, or kind-gated"),
        ("build/builder/visit_use.rs", 9, "legacy: inside nodes that hold no extra, or kind-gated"),
        ("build/cpp_reparse/defs.rs", 7, "C++ reparse spike: legacy"),
        ("build/cpp_reparse/synthetic.rs", 2, "C++ reparse spike: legacy"),
        ("build/cpp_reparse/validate.rs", 2, "C++ reparse spike: legacy"),
        ("build/cursor_sentinel.rs", 3, "the domain-comparison operands and the receiver peel over the sentinel reparse: legacy"),
        ("build/pod.rs", 21, "the POD grammar: legacy"),
        ("cst.rs", 11, "the typed view: `elements()` itself, reads inside nodes that hold no extra, and `braced_varname`'s scan of every child for the brace token (not positional)"),
        ("lsp/cursor_context.rs", 2, "the Perl cursor detector (rule #6): legacy"),
    ];
    let drift = allowlist_drift("positional reads (NodeExt::elements)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// The callable a value passes is read through `Builder::passed_callable`
/// (a `sub {...}` or `\&name` as written, or the one a constant-folded
/// scalar holds), and "a callable as written" is `cst::is_written_callable`.
/// A fresh anonymous-sub or code-refgen kind check in the builder answers
/// for the written spelling only and misses the held one. The sites left
/// are walk dispatch, scope and node-kind lists, and the producers of a
/// callable's own witness. Shrink-only.
#[test]
fn callables_are_read_through_passed_callable() {
    let files = layer_files(&[Layer::Build]);
    let seen = count_lines(&files, &|l| {
        l.contains("Kind::AnonymousSubroutineExpression") || l.contains("is_anonymous_callable(") || l.contains("RefgenOperand::Code")
    });
    let allow: &[(&str, usize, &str)] = &[
        ("build/builder/emit.rs", 2, "a written callable's own Expr witness (mints its symbol)"),
        ("build/builder/frameworks.rs", 1, "Sub::Exporter generator values to skip: a value-shape list"),
        ("build/builder/infra.rs", 1, "`coderef_return_edge_for`, reached with the passed callable"),
        ("build/builder/plugin_emit.rs", 1, "params of the callable `passed_callable` returned"),
        ("build/builder/prototypes.rs", 2, "a sub a glob is given, and whose body code is in: read off the tree before there is a builder to ask"),
        ("build/builder/visit_calls.rs", 2, "Exporter::Declare pair-form signal: any reference value, not a callable read; the written sub a glob takes, out of what `passed_callable` returned"),
        ("build/builder/visit_decl.rs", 1, "walk dispatch"),
    ];
    let drift = allowlist_drift("callable kind checks (Builder::passed_callable)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A tree field is read by its generated id (`NodeExt::field` with a
/// grammar's `Field`), so a field the grammar lacks fails the build and no
/// read searches the grammar's name table (`docs/adr/grammar-vocabulary.md`).
/// The by-name sites left read a tree whose grammar this build may not link.
/// Shrink-only.
#[test]
fn tree_fields_are_read_by_id() {
    let files = layer_files(&[Layer::Build, Layer::Cst, Layer::Lsp, Layer::Index, Layer::Solver, Layer::Model]);
    let seen = count_lines(&files, &|l| {
        l.contains("child_by_field_name(") || l.contains("children_by_field_name(") || l.contains("field_id_for_name(")
    });
    let allow: &[(&str, usize, &str)] = &[
        ("build/cpp_reparse/defs.rs", 16, "the C++ reparse compiles in builds that do not link its grammar: legacy"),
        ("build/cpp_reparse/synthetic.rs", 6, "the C++ reparse compiles in builds that do not link its grammar: legacy"),
        ("build/cpp_reparse/validate.rs", 3, "the C++ reparse compiles in builds that do not link its grammar: legacy"),
    ];
    let drift = allowlist_drift("by-name field reads (NodeExt::field)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A node's kind is read as its grammar's `Kind` (`NodeExt::kind_of` /
/// `NodeExt::is`), so a kind the grammar lacks fails the build and no read
/// decodes a kind string (`docs/adr/grammar-vocabulary.md`). What is left
/// reads a token, which a vocabulary does not name, or a kind a query
/// document or another grammar names. Shrink-only.
#[test]
fn node_kinds_are_read_by_id() {
    let files = layer_files(&[Layer::Build, Layer::Cst, Layer::Lsp, Layer::Index, Layer::Solver, Layer::Model]);
    let seen = count_lines(&files, &|l| l.contains(".kind()") && !l.contains("ErrorKind"));
    let allow: &[(&str, usize, &str)] = &[
        ("build/builder/extract.rs", 1, "the declarator keyword (`my` / `our` / `state` / `field`): a token"),
        ("build/builder/frameworks.rs", 1, "the kind's name, handed to a plugin as text"),
        ("build/builder/visit_decl.rs", 2, "the `sub` keyword, and the arrow or bracket a half-typed access opens with: tokens"),
        ("build/cpp_reparse/defs.rs", 11, "the C++ reparse compiles in builds that do not link its grammar: legacy"),
        ("build/cpp_reparse/synthetic.rs", 7, "the C++ reparse compiles in builds that do not link its grammar: legacy"),
        ("build/cpp_reparse/validate.rs", 9, "the C++ reparse compiles in builds that do not link its grammar: legacy"),
        ("build/cursor_sentinel.rs", 5, "kinds a pack declares by name, for any grammar"),
        ("build/query_predicates.rs", 2, "kinds a query document names, for any grammar"),
        ("cst.rs", 7, "tokens: the assignment operator, `=>`, a binary operator, `no`, `grep`, `{`, `until`, and a func1op's keyword"),
        ("cst/syntax.rs", 2, "`SyntaxNode::kind`, the name itself, and its Debug"),
        ("lsp/cli/mod.rs", 1, "`--parse` prints the kind's name"),
        ("lsp/cursor_context.rs", 5, "the Perl cursor detector (rule #6): `->`, brackets and commas are tokens"),
    ];
    let drift = allowlist_drift("kind-string reads (NodeExt::kind_of)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A fact about a node hangs off the node: a `NodeFacts` column keyed by
/// `NodeId`, nested by the tree's own parent links
/// (`docs/adr/core-syntax-tree.md`). A side index keyed by where a node sits
/// — a map or set keyed by a `Span`, a `Point`, a range or a row/column
/// pair, or a sorted vector searched with `partition_point` /
/// `binary_search` — is a second copy of that structure, and every one of
/// them was justified by a guess about real code ("files without the shape
/// pay nothing") that corpora have a way of proving wrong. Shrink-only.
#[test]
fn build_facts_are_not_keyed_by_position() {
    let files = layer_files(&[Layer::Build]);
    let mut seen = HashMap::new();
    for (rel, text) in &files {
        let n = position_keyed_sites(&without_test_modules(&code_only(text)));
        if n > 0 {
            seen.insert(rel.clone(), n);
        }
    }
    let allow: &[(&str, usize, &str)] = &[
        ("build/builder/demand.rs", 1, "the early exits of a block, searched by element index, not a position"),
        ("build/builder/mod.rs", 4, "a slot write's stored value by the key's span, read back from the write's ref, which holds a span and no node (TODO(ref-site-links)); `use`, dispatch and method-call emissions deduplicated by the span the emission names, a plugin's own data with no node behind it"),
        ("build/builder/pattern_dispatch.rs", 2, "a match seen again in a later round, by the union of its captures' spans, which is no one node; a pattern's owner by pattern index, not a position"),
        ("build/cpp_reparse/defs.rs", 1, "a sorted keyword table, not a position"),
        ("build/cpp_reparse/mod.rs", 1, "the splice map: a transformed byte offset to the source's, a map between two texts"),
        ("build/dependency_map.rs", 1, "a dependency map's name table, searched by name, not a position"),
        ("build/language_driver.rs", 3, "the line index (a byte to its row, text not tree); macro expansion sites by span, which cross from an expansion to its call site (the macro rework's)"),
        ("build/query_extract/extract/narrowing.rs", 2, "how far past each construct a test's join holds, by the construct's span, the key the model's `GuardFacts::bounds` is read by; which construct tests at a node, by the span the control view names a construct by"),
        ("build/query_extract/skeleton.rs", 5, "call arguments and claimed refs, which cross from a macro's expansion to its call site (the macro rework's); how far past each construct a test's join holds, by the construct's span, the key the model's `GuardFacts::bounds` is read by"),
    ];
    let drift = allowlist_drift("position-keyed side indexes", &seen, allow);
    assert!(
        drift.is_empty(),
        "{}\n\nRule #1: a fact about a node is a `NodeFacts` column keyed by `NodeId`, and its nesting is \
         the tree's parent links (`docs/adr/core-syntax-tree.md`): a node in hand is lifted, a \
         span is answered by `SyntaxForest::covering`. A search that is not over positions is \
         allowlisted with its reason.",
        drift.join("\n")
    );
}

/// The position-keyed index sites in `code` (`code_only` text): every map or
/// set type whose key mentions `Span`, `Point` or `Range`, or leads with two
/// integers (a row/column or byte pair), and every `partition_point` /
/// `binary_search*` call.
fn position_keyed_sites(code: &str) -> usize {
    const MAPS: &[&str] = &["HashMap", "HashSet", "BTreeMap", "BTreeSet", "IndexMap", "IndexSet", "DashMap"];
    const INTS: &[&str] = &["usize", "u32", "u64", "isize", "i32", "i64"];
    let b = code.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut n = code.matches(".partition_point(").count() + code.matches(".binary_search").count();
    for map in MAPS {
        let mut from = 0;
        while let Some(at) = code[from..].find(map).map(|i| from + i) {
            from = at + map.len();
            if at > 0 && ident(b[at - 1]) || b.get(from).is_some_and(|&c| ident(c)) {
                continue;
            }
            let rest = code[from..].trim_start();
            let rest = rest.strip_prefix("::").map_or(rest, str::trim_start);
            let Some(args) = rest.strip_prefix('<') else { continue };
            // The key: the first generic argument, up to a top-level `,` or `>`.
            let (mut depth, mut end) = (0usize, args.len());
            for (i, c) in args.char_indices() {
                match c {
                    '<' | '(' | '[' => depth += 1,
                    '>' if args[..i].ends_with('-') => {}
                    '>' | ')' | ']' if depth == 0 => {
                        end = i;
                        break;
                    }
                    '>' | ')' | ']' => depth -= 1,
                    ',' if depth == 0 => {
                        end = i;
                        break;
                    }
                    _ => {}
                }
            }
            let key = &args[..end];
            let words: Vec<&str> =
                key.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
            let named = words.iter().any(|w| matches!(*w, "Span" | "Point" | "Range"));
            let pair = key.trim_start().starts_with('(')
                && words.len() >= 2
                && words[..2].iter().all(|w| INTS.contains(w));
            if named || pair {
                n += 1;
            }
        }
    }
    n
}

/// A query runs through `build/query_run.rs`: a cursor of its own keeps a
/// match open at every level of a deep expression, and a chain of N costs
/// N².
#[test]
fn queries_run_in_one_place() {
    let files: Vec<(String, String)> = layer_files(&[Layer::Cst, Layer::Build, Layer::Lsp, Layer::Index])
        .into_iter()
        .filter(|(rel, _)| !rel.contains("/tests/") && !rel.ends_with("_tests.rs"))
        .map(|(rel, text)| (rel, without_test_modules(&code_only(&text))))
        .collect();
    let seen = count_lines(&files, &|l| l.contains("QueryCursor"));
    let drift = allowlist_drift("query cursors (query_run::each_match)", &seen, &[("build/query_run.rs", 2, "the one home")]);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A climb to the root asked by every node of a chain costs the square of
/// it: an `elsif` is a level deeper than the arm before it. An answer read
/// off the nodes above is kept per node (`Climbed`, `SyntaxForest::around`).
/// The sites left climb each node once themselves, or through what a list
/// literal's own parens hold. Shrink-only.
#[test]
fn climbs_keep_their_answers() {
    let files: Vec<(String, String)> = layer_files(&[Layer::Cst, Layer::Build])
        .into_iter()
        .filter(|(rel, _)| rel != "cst/syntax.rs")
        .map(|(rel, text)| (rel, code_only(&text)))
        .collect();
    let seen = count_lines(&files, &|l| {
        l.contains(".ancestors(") || l.contains("while let") && (l.contains(".parent(") || l.contains(".parent_raw(") || l.contains(".up()"))
    });
    let allow: &[(&str, usize, &str)] = &[
        ("build/builder/joins.rs", 1, "stops at the first node a climb before it passed"),
        ("cst.rs", 3, "a fixed few levels, or out through the list literals nested around a target"),
    ];
    assert_eq!(seen, allow.iter().map(|(f, n, _)| (f.to_string(), *n)).collect());
}

/// A node's text is read off the node (`utf8_text`). Reading the whole file
/// as text to slice one node out of it checks every byte of the file, once
/// per node asked.
#[test]
fn a_node_never_decodes_the_whole_file() {
    let files: Vec<(String, String)> = layer_files(&[Layer::Build]).into_iter().map(|(rel, text)| (rel, code_only(&text))).collect();
    let seen = count_lines(&files, &|l| l.contains("from_utf8(self.source)") || l.contains("from_utf8_lossy(self.source)"));
    assert!(seen.is_empty(), "{seen:?}");
}

/// Upward and sideways steps go through the core syntax tree
/// (`cst::SyntaxForest`, `docs/adr/core-syntax-tree.md`). tree-sitter's
/// `Node::parent` and its sibling steps rescan from the root on every call
/// — linear in each level's width, so a climb on a flat 750-statement file
/// costs hundreds of steps per hop, and per-use climbs are what made
/// Webmin's build slower with every feature. The tree's own steps have names
/// of their own (`SyntaxNode::up` / `next` / `prev`). The raw sites left run once per
/// request, read a `Path`, or walk a tree no build forest holds yet; each says
/// which. Shrink-only.
#[test]
fn tree_steps_go_through_the_syntax_tree() {
    let files: Vec<(String, String)> = layer_files(&[Layer::Cst, Layer::Build, Layer::Lsp])
        .into_iter()
        .filter(|(rel, _)| rel != "cst/syntax.rs")
        .collect();
    let seen = count_lines(&files, &|l| {
        [".parent()", ".prev_sibling()", ".next_sibling()", ".prev_named_sibling()", ".next_named_sibling()", "child_with_descendant("]
            .iter()
            .any(|p| l.contains(p))
    });
    let allow: &[(&str, usize, &str)] = &[
        ("build/cpp_reparse/defs.rs", 2, "the C++ reparse's own trees, outside any build forest"),
        ("build/cpp_reparse/expand.rs", 1, "the C++ reparse's own trees, outside any build forest"),
        ("build/cpp_reparse/gather.rs", 2, "std::path::Path, not a tree"),
        ("build/cpp_reparse/synthetic.rs", 1, "the C++ reparse's own trees, outside any build forest"),
        ("build/cpp_reparse/validate.rs", 3, "the C++ reparse's own trees, outside any build forest"),
        ("build/cursor_positions.rs", 3, "cursor time: one climb per request over the finished buffer's tree"),
        ("build/cursor_sentinel.rs", 2, "cursor time: one climb per request over the sentinel reparse"),
        ("build/syntax_docs.rs", 1, "cursor time: one climb per hover request, to the token's grandparent the query runs under"),
        ("build/dependency_map.rs", 1, "std::path::Path, not a tree"),
        ("build/packs/python.rs", 3, "std::path::Path, not a tree"),
        ("build/venv.rs", 1, "std::path::Path, not a tree"),
        ("build/walk_markers.rs", 4, "std::path::Path, not a tree"),
        ("lsp/backend/server.rs", 1, "std::path::Path, not a tree"),
        ("lsp/cli/mod.rs", 1, "std::path::Path, not a tree"),
        ("lsp/cli/query.rs", 1, "std::path::Path, not a tree"),
        ("lsp/cursor_context.rs", 12, "the Perl cursor detector (rule #6): one climb per request"),
        ("lsp/symbols/signature.rs", 3, "cursor time: one climb per signature-help request"),
    ];
    let drift = allowlist_drift("tree steps (cst::SyntaxForest)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// What a `use` binds is read through `ImportTable` with an `ImportScope`
/// (`binding` / `in_scope` / `keyword`), never off the statement: a name
/// imported into one package binds nothing in another. The field is private,
/// so this catches only `pub(crate)` creep and a revived file-global keyword set.
#[test]
fn import_names_are_read_through_a_scope() {
    let files: Vec<(String, String)> =
        layer_files(&[Layer::Util, Layer::Solver, Layer::Model, Layer::Cst, Layer::Build, Layer::Index, Layer::Lsp])
            .into_iter()
            .filter(|(rel, _)| rel != "model/file_analysis/imports.rs")
            .filter(|(rel, _)| !rel.contains("/tests/") && !rel.ends_with("_tests.rs"))
            .map(|(rel, text)| (rel, without_test_modules(&code_only(&text))))
            .collect();
    let seen = count_lines(&files, &|l| l.contains(".imported_symbols") || l.contains(".framework_imports"));
    let drift = allowlist_drift("import names read off the statement (ask ImportTable with a scope)", &seen, &[]);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A name lookup walks `lookup_chain` — the `LookupChain` a scope's
/// bindings are listed through, which carries every language's scoping
/// rule (`Scope::direct`, …). A raw climb up `Scope::parent` sees every
/// enclosing scope's names, so a lookup written as one silently ignores
/// those rules (a Python method offered its class body's names). The raw
/// climbs that remain answer CONTAINMENT — what a scope is inside — and
/// each is listed with that reason; a new one fails until it is either
/// moved onto the lookup chain or justified here. The walkers themselves
/// live in `model/file_analysis/dispatch.rs`.
#[test]
fn raw_scope_climbs_are_containment_only() {
    let files: Vec<(String, String)> =
        layer_files(&[Layer::Util, Layer::Solver, Layer::Model, Layer::Cst, Layer::Build, Layer::Index, Layer::Lsp])
            .into_iter()
            .filter(|(rel, _)| rel != "model/file_analysis/dispatch.rs")
            .collect();
    let seen = count_lines(&files, &|l| {
        let t = l.trim();
        let chain_call = (t.contains("scope_chain(") || t.contains("scope_chain_of(")) && !t.contains("fn scope_chain");
        let parent_step = t.ends_with(".parent;") && t.contains(" = ");
        chain_call || parent_step || t.contains("scope_parent") || (t.contains("successors(") && t.contains(".parent"))
    });
    let allow: &[(&str, usize, &str)] = &[
        ("cst/syntax.rs", 4, "the syntax tree's own node parents, not scopes"),
        ("build/cursor_positions.rs", 1, "`labels`: the finished tree's own node parents, not scopes"),
        ("build/builder/visit_use.rs", 2, "find_sub_symbol_for[_scope]: the Sub/Method body a scope sits in"),
        ("model/file_analysis/core_types.rs", 2, "scope_depth: nesting depth, the innermost-scope tie-break and the variable-completion rank; owning_callable: the first body up the tree that names its callable"),
        ("model/file_analysis/class_queries.rs", 3, "a member's declaring scope inside its class body; package_at's innermost scope that names a package; whether a member write sits inside a constructor body, its closures included"),
        ("model/file_analysis/invocants.rs", 4, "the enclosing class or package of a scope (x2), the body that elides its receiver, a symbol's class-span containment"),
        ("model/file_analysis/callers.rs", 1, "subs_around: the callables whose bodies a cursor is in"),
        ("model/file_analysis/outline.rs", 1, "scope_within_sub_body: whether a scope sits inside a callable"),
        ("model/file_analysis/queries.rs", 3, "the `scope_chain` wrapper itself; move-after-use: is the move inside a callable; declaration_required_at: the strict rule in force is the innermost enclosing block that switches it, a lexical pragma, not a name"),
        ("model/file_analysis/control.rs", 3, "Reach::of: a write's or a test's scopes out to its binding, where each join lands and which blocks the write leaves; bodies_around: the later-running bodies a read or write sits in, out to its binding's scope; callable_around: the body a member write or a return runs in"),
    ];
    let drift = allowlist_drift("raw scope climbs (a lookup takes LookupChain)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A size is not a depth: measured in rows, a file without a trailing
/// newline and the sub it ends with tie, and the answer then rides push
/// order. What holds a point innermost is decided by containment
/// (`inner_first`, `Nested::at`), never by a row-difference size.
#[test]
fn innermost_is_containment_not_size() {
    let files: Vec<(String, String)> =
        layer_files(&[Layer::Util, Layer::Solver, Layer::Model, Layer::Cst, Layer::Build, Layer::Index, Layer::Lsp])
            .into_iter()
            .filter(|(rel, _)| !rel.contains("/tests/") && !rel.ends_with("_tests.rs"))
            .map(|(rel, text)| (rel, without_test_modules(&code_only(&text))))
            .collect();
    let seen = count_lines(&files, &|l| {
        let rows = (l.contains("end.row") && l.contains("start.row")) && (l.contains("saturating_sub") || l.contains(" - "));
        rows || l.contains("span_size(")
    });
    let allow: &[(&str, usize, &str)] = &[];
    let drift = allowlist_drift("row-difference sizes (innermost is containment)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

#[test]
fn pack_string_tables_are_ratcheted() {
    let seen = pack_string_sites(&|value, kinds, fields| {
        !kinds.contains(value) && !fields.contains(value)
    });
    let seen: HashMap<String, usize> =
        seen.into_iter().filter(|(k, _)| !k.ends_with(":trigger_chars")).collect();
    let allow: &[(&str, &str, usize, &str)] = &[
        ("cpp", "entrypoint_symbols", 1, "moves when the heatmap's entry guard reads a \
          minted fact: an entry point is a fact the document mints, not a name list"),
    ];
    let drift = pack_allowlist_drift("rule #15 (vocabulary tables on the pack)", &seen, allow);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// Every pack this build serves, with its language id and grammar. Perl's
/// skeleton pack is test-only and registered nowhere, so it is added by hand.
fn packs_with_grammars() -> Vec<(&'static str, crate::build::query_extract::LangPack, tree_sitter::Language)> {
    use crate::build::language_driver::LanguageRegistry;
    let perl_parser = crate::build::builder::create_parser();
    let mut out = vec![(
        "perl",
        crate::build::packs::perl_pack(),
        (*perl_parser.language().expect("the perl grammar")).clone(),
    )];
    let registry = LanguageRegistry::compiled();
    for id in registry.languages() {
        let Some(driver) = registry.for_id(id) else { continue };
        let Some(pack) = driver.lang_pack() else { continue };
        let parser = driver.make_parser();
        let language = (*parser.language().expect("the pack's grammar")).clone();
        out.push((id, pack, language));
    }
    out
}

/// Each pack's declared strings that `keep` admits, counted per
/// `<lang>:<field>`.
fn pack_string_sites(
    keep: &dyn Fn(&str, &std::collections::HashSet<String>, &std::collections::HashSet<&str>) -> bool,
) -> HashMap<String, usize> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (id, pack, language) in packs_with_grammars() {
        let kinds = grammar_kinds(&language);
        let fields: std::collections::HashSet<&str> = (1..=language.field_count() as u16)
            .filter_map(|id| language.field_name_for_id(id))
            .collect();
        for (field, value) in pack.declared_strings() {
            if keep(value, &kinds, &fields) {
                *seen.entry(format!("{id}:{field}")).or_default() += 1;
            }
        }
    }
    seen
}

/// `allowlist_drift` over a per-(language, field) allowlist, restricted to
/// the languages this build serves. A pack behind a feature flag is absent
/// rather than a missing entry, so one allowlist reads correctly whichever
/// languages are compiled in, and stays count-exact for the ones that are.
fn pack_allowlist_drift(
    what: &str,
    seen: &HashMap<String, usize>,
    allow: &[(&'static str, &'static str, usize, &'static str)],
) -> Vec<String> {
    let present: std::collections::HashSet<&str> =
        packs_with_grammars().iter().map(|(id, ..)| *id).collect();
    let rows: Vec<(String, usize, &'static str)> = allow
        .iter()
        .filter(|(lang, ..)| present.contains(lang))
        .map(|(lang, field, n, why)| (format!("{lang}:{field}"), *n, *why))
        .collect();
    let borrowed: Vec<(&str, usize, &str)> =
        rows.iter().map(|(k, n, why)| (k.as_str(), *n, *why)).collect();
    allowlist_drift(what, seen, &borrowed)
}

/// Rule #14: `PackFacts` is per-FILE facts. A per-language constant (the
/// same value for every file of a language) does not belong on it, and a
/// per-site fact a query joins back to a symbol is a witness or a ref
/// binding, not a new `Vec` here. The count is a ratchet: adding a field
/// means bumping it AND saying in the owning ADR why the fact is neither.
#[test]
fn pack_facts_fields_are_ratcheted() {
    let text = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/model/file_analysis/pack_facts.rs"),
    )
    .expect("read pack_facts.rs");
    let start = text.find("pub struct PackFacts {").expect("PackFacts struct");
    let body = &text[start..];
    let end = body.find("\n}\n").expect("struct end");
    let fields = body[..end].lines().filter(|l| l.starts_with("    pub ")).count();
    const RATCHET: usize = 21;
    assert!(
        fields <= RATCHET,
        "PackFacts grew to {fields} fields (ratchet {RATCHET}). A per-language constant goes on \
         the language's conventions; a per-site fact is a witness or a ref binding (CLAUDE.md \
         rule #14). If this field is genuinely per-file and neither, bump the ratchet in the \
         same commit and say why in the owning ADR."
    );
    assert!(
        fields == RATCHET,
        "PackFacts shrank to {fields} fields — lower the ratchet ({RATCHET}) so it keeps biting"
    );
}

/// `src` with every comment and every string/char literal's CONTENTS blanked
/// to spaces (delimiters and newlines kept), so byte offsets and line numbers
/// still match the original and a scan over it sees only code.
fn code_only(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = b.to_vec();
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for c in &mut out[from..to.min(b.len())] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    };
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut i = 0;
    while i < b.len() {
        if src[i..].starts_with("//") {
            let end = src[i..].find('\n').map_or(b.len(), |n| i + n);
            blank(&mut out, i, end);
            i = end;
        } else if src[i..].starts_with("/*") {
            let (mut j, mut depth) = (i + 2, 1usize);
            while j < b.len() && depth > 0 {
                if src[j..].starts_with("/*") {
                    depth += 1;
                    j += 2;
                } else if src[j..].starts_with("*/") {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            blank(&mut out, i, j);
            i = j;
        } else if b[i] == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i + 1, j);
            i = j + 1;
        } else if (b[i] == b'r' || (b[i] == b'b' && b.get(i + 1) == Some(&b'r')))
            && (i == 0 || !ident(b[i - 1]))
        {
            let start = if b[i] == b'b' { i + 2 } else { i + 1 };
            let hashes = b[start..].iter().take_while(|&&c| c == b'#').count();
            if b.get(start + hashes) == Some(&b'"') {
                let close = format!("\"{}", "#".repeat(hashes));
                let body = start + hashes + 1;
                let end = src[body..].find(&close).map_or(b.len(), |n| body + n);
                blank(&mut out, body, end);
                i = end + close.len();
            } else {
                i += 1;
            }
        } else if b[i] == b'\'' {
            // A char literal is skipped; `'a` alone is a lifetime.
            let len = if b.get(i + 1) == Some(&b'\\') {
                // Past the backslash AND the escaped char, which may be `'`.
                src.get(i + 3..).and_then(|r| r.find('\'')).map(|n| n + 4)
            } else {
                src[i + 1..].chars().next().and_then(|c| {
                    let w = c.len_utf8();
                    (b.get(i + 1 + w) == Some(&b'\'')).then_some(w + 2)
                })
            };
            match len {
                Some(n) => {
                    blank(&mut out, i + 1, i + n - 1);
                    i += n;
                }
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).expect("blanking keeps UTF-8")
}

/// `code` (from `code_only`) with every `#[cfg(test)]` module body blanked —
/// a test module inside a production file is test code.
fn without_test_modules(code: &str) -> String {
    let mut out = code.to_string();
    let mut from = 0;
    while let Some(at) = code[from..].find("#[cfg(test)]").map(|n| from + n) {
        from = at + 1;
        let mut rest = code[at + "#[cfg(test)]".len()..].trim_start();
        while rest.starts_with("#[") {
            let skip = rest.find(']').map_or(rest.len(), |n| n + 1);
            rest = rest[skip..].trim_start();
        }
        let rest = rest.strip_prefix("pub(crate) ").or_else(|| rest.strip_prefix("pub ")).unwrap_or(rest);
        let Some(after_mod) = rest.strip_prefix("mod ") else { continue };
        let name_len = after_mod.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(0);
        if !after_mod[name_len..].trim_start().starts_with('{') {
            continue;
        }
        let open = code.len() - after_mod.len() + name_len + after_mod[name_len..].find('{').unwrap();
        let end = balanced_from(code, open, b'{', b'}');
        out.replace_range(at..end, &" ".repeat(end - at));
    }
    out
}

/// The top-level arguments of the call whose `(` is at `open` in `code`.
/// `::<…>` counts as nesting, so a turbofish's comma splits nothing.
fn call_args(code: &str, open: usize) -> Vec<String> {
    let b = code.as_bytes();
    let (mut depth, mut angle, mut start, mut i) = (0usize, 0usize, open + 1, open);
    let mut args = Vec::new();
    while i < b.len() {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    args.push(code[start..i].trim().to_string());
                    break;
                }
            }
            b'<' if code[..i].ends_with("::") => angle += 1,
            b'>' if angle > 0 => angle -= 1,
            b',' if depth == 1 && angle == 0 => {
                args.push(code[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if args.last().is_some_and(|a| a.is_empty()) {
        args.pop();
    }
    args
}

/// Every SQL statement runs from the module cache's registry
/// (`index/module_cache/sql.rs`), where `registered_statements_plan_without_
/// scratch` EXPLAINs it: a statement that builds a scratch b-tree per call
/// serializes parallel sweep workers on SQLite's process-global page-cache
/// mutex, and nothing at the call site shows the shape. So a rusqlite call
/// that takes SQL must take it as `<Sql>.registered()` — and `Sql` can only be
/// minted by the registry. A `Connection` call is told from the `Statement`
/// method of the same name by its arity. The rusqlite helpers that compose
/// their own SQL (pragma, transaction, savepoint) are refused outright.
#[test]
fn sql_runs_only_registered_statements() {
    // method → the argument count of the `Connection` form (None: any).
    const SQL_CALLS: &[(&str, Option<usize>)] = &[
        ("prepare", None),
        ("prepare_cached", None),
        ("execute_batch", None),
        ("execute", Some(2)),
        ("query_row", Some(3)),
        ("query_row_and_then", Some(3)),
    ];
    const SELF_COMPOSING: &[&str] = &[
        "pragma",
        "pragma_query",
        "pragma_query_value",
        "pragma_update",
        "pragma_update_and_check",
        "transaction",
        "transaction_with_behavior",
        "unchecked_transaction",
        "savepoint",
        "savepoint_with_name",
    ];
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let registry_file = PathBuf::from("index/module_cache/sql.rs");
    let is_registered = |arg: &str| {
        arg.strip_suffix(".registered()").is_some_and(|recv| {
            !recv.is_empty() && recv.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':')
        })
    };
    let mut violations = Vec::new();
    for (path, _, _) in source_files() {
        let rel = path.strip_prefix(&src).expect("under src/").to_path_buf();
        let text = fs::read_to_string(&path).expect("read source");
        let code = without_test_modules(&code_only(&text));
        let site = |at: usize| {
            let line = code[..at].matches('\n').count() + 1;
            let shown = text.lines().nth(line - 1).unwrap_or_default().trim();
            format!("{}:{line}: `{shown}`", rel.display())
        };
        if rel == registry_file {
            // The tuple constructor appears once in the struct and once in
            // the `registry!` arm; anything else mints `Sql` off the books.
            let mints = code.matches("Sql(").count();
            if mints != 2 {
                violations.push(format!(
                    "{}: `Sql(` appears {mints} times — only the `registry!` macro may build one",
                    rel.display()
                ));
            }
            continue;
        }
        if code.contains("fn registered(") {
            violations.push(format!("{}: defines `registered()` outside the registry", rel.display()));
        }
        for (method, conn_arity) in SQL_CALLS {
            let needle = format!(".{method}(");
            for (at, _) in code.match_indices(&needle) {
                let args = call_args(&code, at + needle.len() - 1);
                if conn_arity.is_some_and(|n| args.len() != n) {
                    continue;
                }
                let sql = args.first().map(String::as_str).unwrap_or("");
                if !is_registered(sql) {
                    violations.push(format!(
                        "{} — .{method}() is handed SQL that is not registered: add it to \
                         index/module_cache/sql.rs and pass `sql::NAME.registered()`",
                        site(at)
                    ));
                }
            }
        }
        for method in SELF_COMPOSING {
            let needle = format!(".{method}(");
            for (at, _) in code.match_indices(&needle) {
                violations.push(format!(
                    "{} — .{method}() runs SQL rusqlite composes, which the registry cannot \
                     check; spell it as a registered statement",
                    site(at)
                ));
            }
        }
    }
    assert!(violations.is_empty(), "unregistered SQL:\n{}", violations.join("\n"));
}

/// Source text is read through `util::text::read_source`, which takes a
/// non-UTF-8 file as Latin-1. `read_to_string` refuses one outright, and a
/// reader that used it skipped that file from the index or killed the CLI.
/// The files below read something other than a source file (a plugin
/// script, perlfunc.pod, `/proc`, a test expectation) and say which.
#[test]
fn source_files_are_read_through_read_source() {
    const NOT_SOURCE: &[(&str, &str)] = &[
        ("build/plugin/rhai_host.rs", "plugin scripts"),
        ("lsp/plugin_cli.rs", "plugin scripts and expected-output files"),
        ("index/builtins_pod.rs", "perlfunc.pod"),
        ("util/watchdog.rs", "/proc/self/status"),
    ];
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    for (f, _layer, _module) in source_files() {
        let rel = f.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        let code = without_test_modules(&code_only(&fs::read_to_string(&f).expect("read source")));
        let reads: Vec<usize> =
            code.lines().enumerate().filter(|(_, l)| l.contains("read_to_string(")).map(|(n, _)| n + 1).collect();
        if NOT_SOURCE.iter().any(|(p, _)| *p == rel) {
            // Shrink-only: an entry with nothing left to excuse goes.
            if reads.is_empty() {
                violations.push(format!("src/{rel}: on the allowlist with no read left; remove it"));
            }
            continue;
        }
        violations.extend(reads.iter().map(|n| format!("src/{rel}:{n}")));
    }
    assert!(
        violations.is_empty(),
        "read source text with crate::util::text::read_source, not read_to_string:\n{}",
        violations.join("\n")
    );
}

/// A thread-local flag is set with `util::hold::hold`, whose guard puts it
/// back. A panic is caught per file and the thread goes on to the next one,
/// so a flag set and put back by two statements stays set for every file
/// after a panic between them.
#[test]
fn thread_flags_are_held_by_a_guard() {
    const SET_BY_HAND: &[(&str, usize, &str)] = &[
        ("index/module_resolver/thread.rs", 1, "set once, for the resolver thread's life"),
        ("model/witnesses/registry.rs", 2, "TOUCHED_EXPR, a counter's own mark, cleared by each query that starts"),
    ];
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut seen = HashMap::new();
    for (f, _layer, _module) in source_files() {
        let rel = f.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        let code = without_test_modules(&code_only(&fs::read_to_string(&f).expect("read source")));
        // `KEY.with(|c| c.set(true))`, or `KEY.set(true)`
        let of_a_thread_local = |l: &str| {
            l.contains(".with(|") || l.split(".set(").next().is_some_and(|key| {
                let name = key.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("");
                name.len() > 1 && !name.chars().any(char::is_lowercase)
            })
        };
        let n = code.lines().filter(|l| (l.contains(".set(true)") || l.contains(".set(false)")) && of_a_thread_local(l)).count();
        if n > 0 {
            seen.insert(rel, n);
        }
    }
    let drift = allowlist_drift("a thread-local flag set by hand", &seen, SET_BY_HAND);
    assert!(drift.is_empty(), "{}", drift.join("\n"));
}

/// A bag walk that recurses on its own — directly, or through one helper in
/// the same file — follows edges `query_rec` never frames, so it carries its
/// own cycle guard and grows its own stack (`with_stack_headroom` marks the
/// pair). The bag is not a DAG: a span several nodes collapse onto (a C macro
/// expansion) edges to itself, and a walk without both aborts the process.
#[test]
fn recursive_bag_walks_grow_their_own_stack() {
    let mut unguarded = Vec::new();
    for (path, layer, _stem) in source_files() {
        if !matches!(layer, Layer::Model | Layer::Solver) {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let mut bodies: HashMap<String, String> = HashMap::new();
        let mut at = 0;
        while let Some(off) = text[at..].find("fn ") {
            let start = at + off + 3;
            at = start;
            if text[..start - 3].chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let name: String = text[start..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            let (Some(open), semi) = (text[start..].find('{'), text[start..].find(';')) else { continue };
            if name.is_empty() || semi.is_some_and(|s| s < open) {
                continue;
            }
            let open = start + open;
            let end = balanced_from(&text, open, b'{', b'}');
            bodies.entry(name).or_default().push_str(&text[open..end]);
        }
        let calls = |body: &str, callee: &str| {
            body.match_indices(callee).any(|(i, _)| {
                let before = body[..i].chars().last();
                let after = body[i + callee.len()..].chars().next();
                !before.is_some_and(|c| c.is_alphanumeric() || c == '_') && matches!(after, Some('(') | Some(':'))
            })
        };
        for (name, body) in &bodies {
            let reads_edges = (body.contains("iter_attachment(") || body.contains("for_attachment("))
                && body.contains("WitnessPayload::Edge(");
            if !reads_edges {
                continue;
            }
            let cycle: Vec<&String> = bodies
                .iter()
                .filter(|(other, other_body)| {
                    if *other == name { calls(body, name) } else { calls(body, other) && calls(other_body, name) }
                })
                .map(|(other, _)| other)
                .collect();
            if !cycle.is_empty() && !std::iter::once(name).chain(cycle).any(|f| bodies[f].contains("with_stack_headroom(")) {
                unguarded.push(format!("{}::{name}", path.display()));
            }
        }
    }
    assert!(unguarded.is_empty(), "recursive bag walks without their own guard: {unguarded:?}");
}

/// The answer memo names an analysis' content by its lanes' generations
/// (`FileAnalysis::content_generation`), so every `&mut` access to the ref
/// and symbol tables must draw a fresh one: a mutator that skips the bump
/// lets a remembered key-owner answer be served for content it never saw.
/// Each `&mut self` fn in the two lane files opens with `self.touched();`
/// or is allowlisted with why it needs none.
#[test]
fn lane_mutators_move_their_generation() {
    let allow: &[(&str, &str, &str)] = &[
        ("ref_table.rs", "touched", "the bump itself"),
        ("ref_table.rs", "index_keys", "private, reached only from `push`, which bumps"),
        ("ref_table.rs", "binding", "on `RefFacts`, handed out only by `every_mut`, which bumps"),
        ("symbol_table.rs", "touched", "the bump itself"),
        ("symbol_table.rs", "adopt_path_symbols", "on `FileAnalysis`: mutates through `SymbolTable::push`"),
        ("symbol_table.rs", "edit_symbols", "on `FileAnalysis`: mutates through `SymbolTable::edit_each`"),
        ("symbol_table.rs", "index", "private, reached only from `push` / `rebuild_indices`, which bump"),
        ("symbol_table.rs", "file", "private, reached only from `index` / `edit`, which bump"),
        ("symbol_table.rs", "unfile", "private, reached only from `edit`, which bumps"),
        ("symbol_table.rs", "next", "an answer's own iterator: it moves through ids, not the table"),
    ];
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/model/file_analysis");
    let mut bad = Vec::new();
    let mut allowed_seen = 0;
    for file in ["ref_table.rs", "symbol_table.rs"] {
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            let Some(at) = l.find("fn ") else { continue };
            if !l.contains("(&mut self") {
                continue;
            }
            let name: String = l[at + 3..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if allow.iter().any(|(f, n, _)| *f == file && *n == name) {
                allowed_seen += 1;
                continue;
            }
            if lines.get(i + 1).map(|n| n.trim()) != Some("self.touched();") {
                bad.push(format!("{file}:{} `{name}` takes &mut self without `self.touched();` first", i + 1));
            }
        }
    }
    assert_eq!(allowed_seen, allow.len(), "an allowlisted mutator is gone: shrink the list");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A read of a whole table is spelled `every`, and `Rows` is the only way to
/// one, so this is every place that takes it. Each is asked once per file,
/// pass or request: asked once per symbol, ref or line it costs the file's
/// length squared. A reader that knows a name, a place, an owner or a class
/// asks the table's index (`SymbolTable`, `RefTable`), which this never
/// lists; `rows.` in stress/shapes/growth.tsv is what a wrong entry trips.
#[test]
fn whole_table_reads_are_listed() {
    let reads = count_lines(&layer_files(&[Layer::Model, Layer::Build, Layer::Index, Layer::Lsp]), &|l| {
        l.contains(".every()") || l.contains(".every_mut()")
    });
    let bad = allowlist_drift(
        "whole-table reads",
        &reads,
        &[
            ("build/builder/aliases.rs", 2, "once per pass of the build"),
            ("build/builder/docs.rs", 1, "once per pass of the build"),
            ("build/builder/fold.rs", 6, "once per pass of the build"),
            ("build/builder/joins.rs", 4, "once per pass of the build"),
            ("build/builder/pipeline.rs", 7, "once per pass of the build"),
            ("build/builder/plugin_emit.rs", 3, "once per pass of the build"),
            ("build/builder/visit_decl.rs", 2, "once per pass of the build"),
            ("build/query_extract/skeleton.rs", 14, "once per pass of the build"),
            ("index/document.rs", 1, "once per file landed or listed"),
            ("index/module_index/mod.rs", 3, "once per file landed or listed"),
            ("index/module_index/parts.rs", 2, "once per file landed or listed"),
            ("index/module_index/registration.rs", 1, "once per file landed or listed"),
            ("index/resolve/completion.rs", 1, "once per file a request reads"),
            ("index/resolve/hierarchy.rs", 1, "once per file a request reads"),
            ("lsp/cli/mod.rs", 1, "once per request or per listing"),
            ("lsp/cli/query.rs", 2, "once per request or per listing"),
            ("lsp/plugin_cli.rs", 3, "once per request or per listing"),
            ("lsp/symbols/checks/inputs/classes.rs", 1, "once per file checked"),
            ("lsp/symbols/checks/inputs/names.rs", 4, "once per file checked"),
            ("lsp/symbols/code_actions.rs", 1, "once per request or per listing"),
            ("lsp/symbols/completion.rs", 1, "once per request or per listing"),
            ("lsp/symbols/hover.rs", 3, "once per request or per listing"),
            ("lsp/symbols/signature.rs", 2, "once per request or per listing"),
            ("model/file_analysis/ancestry.rs", 2, "once per file, for a pass or a listing"),
            ("model/file_analysis/callee.rs", 3, "once per file, for a pass or a listing"),
            ("model/file_analysis/class_queries.rs", 9, "once per file, for a pass or a listing"),
            ("model/file_analysis/completion.rs", 6, "once per completion"),
            ("model/file_analysis/control.rs", 4, "once per file, for a pass or a listing"),
            ("model/file_analysis/cross_file.rs", 1, "once per file, for a pass or a listing"),
            ("model/file_analysis/cursor_queries.rs", 1, "once per cursor"),
            ("model/file_analysis/dispatch.rs", 2, "once per file, for a pass or a listing"),
            ("model/file_analysis/edge_systems.rs", 3, "once per file, for a pass or a listing"),
            ("model/file_analysis/enrichment.rs", 4, "once per enrichment or view"),
            ("model/file_analysis/invocants.rs", 2, "once per file, for a pass or a listing"),
            ("model/file_analysis/lifecycle.rs", 9, "once per file, as its tables are indexed and sealed"),
            ("model/file_analysis/mod.rs", 2, "once per file, for a pass or a listing"),
            ("model/file_analysis/openness.rs", 2, "once per file whose class lacks a called method, and per file that puts a sub into a computed package"),
            ("model/file_analysis/outline.rs", 4, "once per listing"),
            ("model/file_analysis/queries.rs", 4, "once per file, for a pass or a listing"),
            ("model/file_analysis/ref_table.rs", 1, "its test spelling"),
            ("model/file_analysis/sym_index.rs", 1, "once per listing"),
            ("model/file_analysis/symbol_table.rs", 9, "an index over the table, its settling, its alternates and its histories once per build, or its test spelling"),
            ("model/file_analysis/type_hints.rs", 1, "once per listing"),
            ("model/surface.rs", 5, "once per projection"),
            ("model/witnesses/comes_back.rs", 1, "once per solve of a file's ends"),
            ("model/witnesses/index_reads.rs", 1, "once per file, as its keys are held as equations"),
        ],
    );
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// What the solver keeps is keyed and ordered by names a run repeats. A
/// table under std's hasher is walked in a new order every process, and a
/// witness bag's address differs between two copies of one file, so either
/// makes the same check do different work each run (`solver::FixedState`,
/// `witnesses::BagId`).
#[test]
fn the_solver_repeats_itself() {
    let std_tables = count_lines(&layer_files(&[Layer::Solver]), &|l| l.contains("std::collections::Hash") || l.contains("collections::{") && l.contains("Hash"));
    let mut bad = allowlist_drift(
        "std-hashed solver tables",
        &std_tables,
        &[("solver/mod.rs", 2, "the aliases over `FixedState`")],
    );
    let addresses = count_lines(&layer_files(&[Layer::Model]), &|l| {
        l.contains("bag as *const")
            || l.contains("self as *const FileAnalysis")
            || l.contains("scopes.as_ptr()")
            || (l.contains("ptr_eq(") || l.contains("ptr::eq(")) && ["bag", "witnesses", "full", "enriched", "whole", "fa"].iter().any(|n| l.contains(n))
            || l.contains("self as *const Self as usize")
    });
    bad.extend(allowlist_drift("a file's copy named by its address", &addresses, &[]));
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `InferredType::takes` names every kind of value for every use, so a new one
/// of either does not compile until somebody answers for it. A catch-all arm
/// would answer in silence.
#[test]
fn a_use_is_answered_for_every_kind_of_value() {
    let source = code_only(&fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/model/file_analysis/list_reads.rs")).unwrap());
    let body = source.split("pub fn takes(").nth(1).and_then(|rest| rest.split("\n    }\n").next()).expect("`takes` is in list_reads.rs");
    let silent: Vec<&str> = body.lines().filter(|l| l.contains("_ =>") || l.contains("_ if") || l.contains("matches!") || l.contains("if let")).collect();
    assert!(silent.is_empty(), "name the kinds these lines answer for:\n{}", silent.join("\n"));
}

/// Every bundled iteration document reads: a pack's `conventions()` drops
/// one that doesn't, so a typo would silently iterate nothing.
#[test]
fn bundled_iteration_documents_read() {
    for (id, pack, _) in packs_with_grammars() {
        if let Err(e) = crate::model::conventions::IterationProtocol::parse(pack.iteration_source) {
            panic!("queries/{id}/iteration: {e}");
        }
    }
}
