//! The CLI machinery behind the `perl-lsp --…` modes: one-shot startup
//! helpers, usage text, and the utility commands `main()` dispatches to.

use crate::build::{language_driver, plugin};
use crate::index::{document, open_docs, module_cache, module_index, module_resolver, resolve};
use crate::lsp::{backend, symbols};
use crate::model::{file_analysis, witnesses};
use crate::util::canonical_path::WorkspaceRoot;
use crate::util::timings;

/// Time one CLI query step — `tphase!("completion_items", expr)` prints a
/// `[PHASE]` line when `PERL_LSP_PHASE_TIMING` is set. Sugar over `timings::phase`.
macro_rules! tphase {
    ($label:literal, $body:expr) => {
        $crate::util::timings::phase($label, || $body)
    };
}

mod heatmap;
mod positions;
mod query;

pub(crate) use heatmap::*;
use positions::*;
pub(crate) use query::*;

/// Print the languages this distribution was compiled to serve. A
/// default build prints `perl`; a `cpp-lsp` build (`--features cpp`)
/// prints `perl, cpp`.
/// A CLI verb's exit: the process-wide [`exit_flushed`](crate::util::ghost_stats::exit_flushed).
pub(crate) fn exit_with(code: i32, moment: &str) -> ! {
    crate::util::ghost_stats::exit_flushed(code, moment)
}

/// Lock the process to `path`'s language unless `--lang` already chose one,
/// and hand back the served driver. Exits on a refused lock — answering in a
/// language other than the one the caller asked for is never a fallback.
pub(crate) fn lock_for_file(path: &std::path::Path) -> &'static dyn language_driver::LanguageDriver {
    language_driver::LanguageRegistry::lock_process_language_for(path)
        .and_then(|d| language_driver::LanguageRegistry::admits(d, path).map(|()| d))
        .unwrap_or_else(|e| {
            eprintln!("perl-lsp: {e}");
            exit_with(2, "exit");
        })
}

/// Remove `--lang <id>` / `--lang=<id>` from `args`, locking the process to
/// `<id>`. Exits on an id this build was not compiled with, or a missing
/// value.
pub(crate) fn take_lang_flag(args: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let id = if a == "--lang" {
            it.next().unwrap_or_else(|| {
                eprintln!("perl-lsp: `--lang` needs a language id");
                exit_with(2, "exit");
            })
        } else if let Some(id) = a.strip_prefix("--lang=") {
            id.to_string()
        } else {
            out.push(a);
            continue;
        };
        if let Err(e) = language_driver::LanguageRegistry::lock_process_language(&id) {
            eprintln!("perl-lsp: {e}");
            exit_with(2, "exit");
        }
    }
    out
}

/// Take `--query-work <n>` / `--query-bytes <n>` (or `=<n>`; `unbounded` for
/// either) out of `args`, read `PERL_LSP_QUERY_WORK` / `PERL_LSP_QUERY_BYTES`
/// beneath them, and set the budgets every top-level query runs under —
/// before anything queries, the server and every CLI mode alike.
pub(crate) fn take_budget_flags(args: Vec<String>) -> Vec<String> {
    use crate::util::query_budget::parse_limit;
    let mut out = Vec::with_capacity(args.len());
    let (mut work, mut bytes) = (None, None);
    let limit = |flag: &str, v: Option<String>| -> u64 {
        let v = v.unwrap_or_else(|| {
            eprintln!("perl-lsp: `{flag}` needs a count or `unbounded`");
            exit_with(2, "exit");
        });
        parse_limit(&v).unwrap_or_else(|| {
            eprintln!("perl-lsp: `{flag} {v}`: not a count or `unbounded`");
            exit_with(2, "exit");
        })
    };
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut taken = false;
        for (flag, slot) in [("--query-work", &mut work), ("--query-bytes", &mut bytes)] {
            if a == flag {
                *slot = Some(limit(flag, it.next()));
                taken = true;
            } else if let Some(v) = a.strip_prefix(flag).and_then(|v| v.strip_prefix('=')) {
                *slot = Some(limit(flag, Some(v.to_string())));
                taken = true;
            }
        }
        if !taken {
            out.push(a);
        }
    }
    use crate::util::settings::Budget;
    let work = work.or_else(|| {
        Budget::QueryWork.spelled().map(|v| limit(Budget::QueryWork.name(), Some(v)))
    });
    let bytes = bytes.or_else(|| {
        Budget::QueryBytes.spelled().map(|v| limit(Budget::QueryBytes.name(), Some(v)))
    });
    let budgets = crate::index::cache_policy::query_budgets(work, bytes);
    crate::util::query_budget::configure(budgets);
    out
}

pub(crate) fn cli_languages() {
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    // `id` first, maturity as a trailing parenthetical: consumers that parse
    // this line split on `, ` and read the id up to ` (`. `gold-corpus/run.pl`
    // is one — it decides which fixture rows to run from this output, so a
    // format change that hides an id silently SKIPS that language's rows
    // while still reporting green.
    let listed: Vec<String> = reg
        .languages()
        .into_iter()
        .map(|id| {
            let suffix = reg.for_id(id).map(|d| d.maturity().suffix()).unwrap_or("");
            format!("{id}{suffix}")
        })
        .collect();
    println!(
        "perl-lsp {} — languages: {}",
        env!("CARGO_PKG_VERSION"),
        listed.join(", "),
    );
}

/// Print what the program knows it leaves out (`model::limits`), a line each.
/// `--unanswered` prints only what Veesh has not said may ship, and fails if
/// there is any: CI's gate on the way to `main`.
pub(crate) fn cli_limits(args: &[String]) {
    use crate::model::limits::{self, Example, Owner, Seen};
    let unanswered = args.iter().any(|a| a == "--unanswered");
    let mut printed = 0;
    for row in limits::ALL.iter().filter(|r| !unanswered || r.is_unanswered()) {
        printed += 1;
        let says = match row.seen {
            Seen::Inside(why) => format!("nothing a person sees: {why}"),
            Seen::ShippedUnread => "on main before this table, not looked at yet".to_string(),
            Seen::Loses { example: Example::Gold(id), loses, veesh } => format!("{loses} [{veesh:?}; gold row {id}]"),
            Seen::Loses { example: Example::NotMade(why), loses, veesh } => format!("{loses} [{veesh:?}; no example: {why}]"),
        };
        let owner = match row.owner {
            Owner::Taken(work) => format!("{work:?}"),
            Owner::Fits(work) => format!("nobody (fits {work:?})"),
            Owner::Waits(on) => format!("waits for {on}"),
        };
        println!("{}\t{:?}\t{owner}\t{says}", row.tag, row.limit);
    }
    if unanswered && printed > 0 {
        eprintln!("{printed} limits need Veesh's answer before they reach main (docs/adr/limits.md)");
        exit_with(1, "limits");
    }
}

/// Analyze one file through the served `LanguageDriver` and dump the
/// outline. A `.cpp` file goes through the C++ driver (macro reparse →
/// extract) when the process serves C++.
pub(crate) fn cli_lang_analyze(file: &str) {
    let path = std::path::Path::new(file);
    let Ok(src) = crate::util::text::read_source(path) else {
        eprintln!("cannot read {file}");
        exit_with(1, "exit");
    };
    let driver = lock_for_file(path);
    // Persist the transitive macro table across invocations — keyed on the
    // file's directory (the CLI has no workspace root). Without this the LSP-only
    // `set_macro_persist_dir` never fires here, so every `--lang-analyze` run
    // re-gathered the whole #include closure cold (op.c: ~1.5s). The on-disk tier
    // now makes a second run warm.
    if let Some(dir) = path.parent() {
        let key = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        crate::build::cpp_reparse::set_macro_persist_dir(
            crate::index::module_cache::cache_dir_for_workspace(Some(&key.to_string_lossy())),
        );
    }
    // `PERL_LSP_BENCH_ITERS=N` re-analyzes N times in-process — the 2nd+ runs
    // are WARM (macro tables cached), which is where the per-analyze macro-
    // expansion cost shows. Combine with `PERL_LSP_PHASE_TIMING=1` for the
    // gather/expand breakdown. Default 1 (single cold analyze).
    let iters = crate::util::settings::Budget::BenchIterations
        .number()
        .filter(|&n| n >= 1)
        .unwrap_or(1);
    let mut fa = driver.analyze_with_path(&src, Some(std::path::Path::new(path)));
    for _ in 1..iters {
        fa = driver.analyze_with_path(&src, Some(std::path::Path::new(path)));
    }
    println!("# {file} [{}] — {} symbols", driver.id(), fa.symbols().len());
    for s in fa.symbols().every() {
        let pkg = s.package.as_deref().unwrap_or("");
        let name = crate::model::conventions::join_qualified(pkg, &s.name, fa.names().sep().unwrap_or_default());
        println!(
            "{:<8} {name}\t{}:{}",
            format!("{:?}", s.kind),
            s.span.start.row + 1,
            s.span.start.column + 1,
        );
    }
}

pub(crate) fn print_usage() {
    eprintln!("perl-lsp {} — Perl Language Server", env!("CARGO_PKG_VERSION"));
    eprintln!();
    eprintln!("USAGE:");
    eprintln!("  perl-lsp                                              Start LSP server (stdio)");
    eprintln!();
    eprintln!("  Cursor position — two input forms, output MATCHES the form you use:");
    eprintln!("    positional  <file> <line> <col>       0-based line, byte column (engine-native)");
    eprintln!("                                          -> output renders 0-based / byte too");
    eprintln!("    editor      --at <file>:<line>:<col>  1-based line, character column (editor-native,");
    eprintln!("                                          matches grep -n and this tool's own");
    eprintln!("                                          path:line:col output) -> output renders");
    eprintln!("                                          1-based / char, so it round-trips straight");
    eprintln!("                                          back into the next query's --at");
    eprintln!("    e.g.  perl-lsp --definition <root> lib/Foo.pm 12 4");
    eprintln!("          perl-lsp --references <root> --at lib/Foo.pm:13:5");
    eprintln!("    Each cursor query prints a [pos] annotation to stderr showing how the");
    eprintln!("    input was read, the internal 0-based point, and the landed token.");
    eprintln!("    --rename accepts both forms too (its edit spans follow the same rule).");
    eprintln!("    NOTE: --workspace-symbol / --outline JSON always emit engine coordinates");
    eprintln!("          (0-based / byte); the --batch protocol keeps its established output.");
    eprintln!();
    eprintln!("ANALYSIS:");
    eprintln!("  perl-lsp --check [<root>] [--severity error|warning]    Batch diagnostics (CI)");
    eprintln!("                           [--format json|human]");
    eprintln!("                           [--timings]                    Time per module built, per check and per check input (stderr, slowest first)");
    eprintln!("  perl-lsp --outline <root> <file>                       Document symbol outline");
    eprintln!("  perl-lsp --hover <root> <file> <line> <col>            Type info and docs");
    eprintln!("  perl-lsp --type-at <root> <file> <line> <col>          Single type query");
    eprintln!("  perl-lsp --definition <root> <file> <line> <col>       Cross-file goto-def");
    eprintln!("  perl-lsp --type-definition <root> <file> <line> <col>  Def of the value's inferred class");
    eprintln!("  perl-lsp --implementations <root> <file> <line> <col>  Descendant defs (role composers, overrides)");
    eprintln!("  perl-lsp --type-hierarchy <root> <file> <line> <col>   Class item + direct supertypes/subtypes");
    eprintln!("  perl-lsp --call-hierarchy <root> <file> <line> <col>   Callable item + incoming/outgoing calls");
    eprintln!("  perl-lsp --references <root> <file> <line> <col>       Cross-file find-refs");
    eprintln!("  perl-lsp --completion <root> <file> <line> <col>       Completion items at point");
    eprintln!("  perl-lsp --signature-help <root> <file> <line> <col>   Signature help at point");
    eprintln!("  perl-lsp --document-highlight <root> <file> <line> <col> In-file occurrences (read/write)");
    eprintln!("  perl-lsp --linked-editing <root> <file> <line> <col>   Linked-editing occurrence set");
    eprintln!("  perl-lsp --semantic-tokens <root> <file>               Semantic token classification");
    eprintln!("  perl-lsp --document-link <root> <file>                 POD L<> links, comment URLs, path loads");
    eprintln!();
    eprintln!("REFACTORING:");
    eprintln!("  perl-lsp --rename <root> <file> <line> <col> <new>     Cross-file rename");
    eprintln!("    [--override-scope hierarchy|dispatch]                rename a method with its overrides");
    eprintln!("                                                         (default), or only the calls that");
    eprintln!("                                                         reach the one at the cursor");
    eprintln!("  perl-lsp --workspace-symbol <root> <query>             Search symbols");
    eprintln!("  perl-lsp --batch <root>                                Stream JSONL queries (one startup, many)");
    eprintln!();
    eprintln!("INSIGHT:");
    eprintln!("  perl-lsp --heatmap <root> [--csv|--html] [--include-deps] [--all]");
    eprintln!("                                                         Per-symbol usage (fan-in/fan-out)");
    eprintln!("                                                         + unreferenced-symbol candidates");
    eprintln!("                                                         (JSON default; --csv / --html viewer)");
    eprintln!();
    eprintln!("PLUGIN AUTHORING:");
    eprintln!("  perl-lsp --plugin-check <file.rhai>                    Lint a Rhai plugin");
    eprintln!("  perl-lsp --plugin-run <file.rhai> --on <fixture.pl>    Run plugin on one Perl file");
    eprintln!("  perl-lsp --plugin-test <plugin-dir> [--update]         Snapshot-test a plugin dir");
    eprintln!();
    eprintln!("DEBUG:");
    eprintln!("  perl-lsp --equiv-dump <out-dir> <file|dir>...          Canonical analysis dump of every");
    eprintln!("                                                         file, for base-vs-head diffs");
    eprintln!("                                                         (scripts/equiv/README.md)");
    eprintln!("  perl-lsp --dump-package <root> <package>               Dump every sub in <package>");
    eprintln!("                                                         with derived type info");
    eprintln!("  perl-lsp --gc-cache <root>                             Drop stale dependency rows and");
    eprintln!("                                                          reclaim unreferenced interned");
    eprintln!("                                                          strings (run when nothing else");
    eprintln!("                                                          is writing the cache)");
    eprintln!("  perl-lsp --clear-cache [<root>]                        Wipe the module cache for");
    eprintln!("                                                         <root>, or every project if");
    eprintln!("                                                         <root> is omitted");
    eprintln!("  perl-lsp --parse <file|->                              Print the served language's");
    eprintln!("                                                         tree-sitter parse tree (`-` reads");
    eprintln!("                                                         stdin; `--lang cpp` for C++)");
    eprintln!();
    eprintln!("LANGUAGES (pack drivers, opt-in at build time; one language per process):");
    eprintln!("  perl-lsp --lang <id> [...]                             Serve <id> instead of Perl. Any mode;");
    eprintln!("                                                         a file-target verb without it serves");
    eprintln!("                                                         its file's language");
    eprintln!("  perl-lsp --languages                                   Languages this build can serve");
    eprintln!("  perl-lsp --lang-analyze <file>...                      Analyze file(s) via the served driver");
    eprintln!("                                                         (shared caches; dump outline)");
    eprintln!("    Build a cpp-lsp:  cargo build --features cpp; run `perl-lsp --lang cpp`");
    eprintln!();
    eprintln!("  perl-lsp --version                                     Print version");
}

// ---- Helpers ----

/// Read, parse and analyze one file as the served driver would. An `Err`
/// is the message a single-shot verb prints before exiting (`or_exit`) and
/// `--batch` returns for that row alone.
fn parse_file(path: &str) -> Result<(String, tree_sitter::Tree, file_analysis::FileAnalysis), String> {
    let file = timings::current_file_scope(crate::util::slow_files::Work::Reading, Some(std::path::Path::new(path)));
    let source = crate::util::text::read_source(path).map_err(|e| format!("Cannot read {}: {}", path, e))?;
    // The served driver, as the LSP server would analyze it. A driver that
    // builds from the caller's tree (no pre-parse transform) analyzes the
    // one parse we already hold; the rest analyze independently.
    let driver = lock_for_file(std::path::Path::new(path));
    let mut parser = driver.make_parser();
    let tree = parser.parse(&source, None).ok_or_else(|| format!("Parse failed: {}", path))?;
    let analysis = driver
        .analyze_from_tree(&file, &tree, &source)
        .unwrap_or_else(|| driver.analyze_with_path(&source, file.path()));
    Ok((source, tree, analysis))
}

/// Full CLI workspace setup: index the workspace, then ask the dependency
/// tier for what the project's files name and wait for the resolver thread
/// to land it. Mirrors the LSP server's startup, synchronously: a one-shot
/// run has no partial answer to give. Used by every CLI command that needs
/// cross-file resolution to behave like the running server.
fn cli_full_startup(root: &str) -> (open_docs::OpenDocs, module_index::ModuleIndex) {
    // `--check --timings` already flipped this on; the env var lets any
    // startup-driven CLI mode (dump-package, etc.) opt in too.
    timings::enable_from_env();
    let ws_root = WorkspaceRoot::resolve(root);
    let root_path = ws_root.dir().to_path_buf();
    // Pin repo-local `.perl-lsp/` plugin discovery to the same root the
    // cache keys on, before the first build() (workspace indexing) fires.
    plugin::rhai_host::set_workspace_root(Some(&ws_root));

    // Register workspace files INTO the module index (not just a OpenDocs)
    // so their plugin bridges + package names participate in cross-file
    // lookups — the whole point of "act like the server just started".
    // Indexing without the index (bridge-less) is what forced callers to
    // hand-roll their own `index_workspace_with_index`, and they drifted.
    let module_index = module_index::ModuleIndex::new_for_cli();
    // Wake the headless resolver: it blocks on this channel for the
    // map's name listing + SQLite warm.
    module_index.set_workspace_root(Some(&ws_root));
    let ws = open_docs::OpenDocs::new();
    // Only the served language's tree is walked — the same choice the
    // server's `didOpen` latch makes.
    let served = language_driver::LanguageRegistry::served();
    let indexed = if served.caps().hub_enrichment {
        timings::phase("cli::index_workspace", || {
            module_resolver::index_workspace_with_index(&root_path, &module_index, None, None)
        })
    } else {
        timings::phase("cli::index_pack", || {
            module_resolver::index_pack_language(
                served,
                &root_path,
                Some(ws_root.cache_key()),
                &module_index,
                None,
                crate::lsp::backend::max_cache_mb_default().saturating_mul(1024 * 1024),
            )
        })
    };
    if indexed > 0 {
        eprintln!(
            "Indexed {} {} files",
            indexed,
            language_driver::LanguageRegistry::display_name(served.id())
        );
    }

    // A language with no dependency map has no tier to ask.
    if !module_index.serves_dependency_tier() {
        return (ws, module_index);
    }

    // The project's demand goes through the one acquisition, as an editor's
    // does: the resolver thread reads the map, gates the store and lands
    // every ask; a one-shot run waits for it to go idle.
    let _resolve_phase = timings::PhaseGuard::start("cli::resolve_imports");
    module_index.for_each_registered_file(&mut |cached| module_index.request_demand_of(&cached.analysis));
    module_index.wait_idle();
    drop(_resolve_phase);
    // From here a read that reaches a name nobody holds (a class a
    // dependency returns) asks for it and waits for it to land.
    module_index.reads_wait_for_landings();
    let (landed, missed) = module_index.asked_counts();
    eprintln!("Modules: {} landed, {} missed", landed, missed);
    if crate::util::ghost_stats::enabled() {
        let (records, bytes) = module_index.freshness_heap_estimate();
        crate::util::ghost_stats::count_by("freshness.records", records as u64);
        crate::util::ghost_stats::count_by("freshness.heap_kib", (bytes / 1024) as u64);
    }

    (ws, module_index)
}

fn is_json_format(args: &[String]) -> bool {
    args.windows(2).any(|w| w[0] == "--format" && w[1] == "json")
}

fn get_arg_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].as_str())
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "error" => 0,
        "warning" => 1,
        "info" => 2,
        "hint" => 3,
        _ => 1,
    }
}

/// --gc-cache <root> — drop dependency rows and kept maps no run can take, and reclaim
/// interned strings nothing references.
///
/// A MAINTENANCE verb, not an automatic sweep, and the distinction is the
/// point. `strings` is append-only in normal operation: every deletion path
/// drops `refs`/`syms` rows and leaves their names behind, so a long-lived
/// workspace accumulates every name it has ever seen (measured: deleting
/// half a 300-module set orphans 34.6% of the table, deleting all orphans
/// 100%).
///
/// It is not wired into startup. A sweep that freed a string a shred had
/// just interned would leave rows carrying a `name_id` nothing joins to:
/// retrieval answers EMPTY, not wrong, but silently. Every shred runs as one
/// savepoint (`shred_derived_rows`), so such a sweep should fail the shred's
/// insert on a stale snapshot instead; that race is untested, so this still
/// runs only when the caller knows nothing else is writing.
pub(crate) fn cli_gc_cache(root: &str) {
    let ws_root = WorkspaceRoot::resolve(root);
    // The served language's store: a pack's dependency rows and kept map
    // live in its own, never in Perl's.
    let lang = crate::build::language_driver::LanguageRegistry::served().id();
    let Some(conn) = module_cache::open_cache_db(Some(ws_root.cache_key()), lang) else {
        eprintln!("No cache database for {root}");
        exit_with(1, "exit");
    };
    use module_cache::sql;
    let n = |count: sql::Sql| -> i64 {
        conn.query_row(count.registered(), [], |r| r.get(0)).unwrap_or(-1)
    };
    let before = n(sql::GC_COUNT_STRINGS);
    // Report the whole derived store, not just the table being swept: a
    // `strings` sweep that reclaims nothing because DEAD FILE rows are still
    // holding their names looks identical to a store with no garbage in it,
    // and those are very different situations.
    eprintln!(
        "before: files={} refs={} syms={} held={} strings={} (of which {} orphaned)",
        n(sql::GC_COUNT_FILES),
        n(sql::GC_COUNT_REFS),
        n(sql::GC_COUNT_SYMS),
        n(sql::GC_COUNT_HELD),
        before,
        n(sql::GC_COUNT_ORPHANED_STRINGS),
    );
    // Before the strings sweep, so the names a dropped row held are freed
    // in the same run.
    let dependency_rows = module_cache::gc_dependency_rows(&conn);
    let retired_meta = module_cache::forget_retired_meta(&conn);
    let maps = module_cache::gc_dependency_maps(&conn);
    eprintln!(
        "Dropped {dependency_rows} dependency rows no landing can take; {maps} kept dependency maps no run can serve; {retired_meta} retired meta rows"
    );
    let missing = n(sql::GC_COUNT_WORKSPACE_FILES);
    let reclaimed = module_cache::gc_strings(&conn);
    eprintln!(
        "Reclaimed {reclaimed} of {before} interned strings ({:.1}%); {missing} workspace file rows remain",
        100.0 * reclaimed as f64 / before.max(1) as f64
    );
}

/// --clear-cache [<root>] — Remove the SQLite module cache.
///
/// Without `<root>`: nuke the entire `~/.cache/perl-lsp` (or
/// `$XDG_CACHE_HOME/perl-lsp`) tree — every project the user has
/// touched. With `<root>`: only the per-project cache dir
/// (`<base>/<workspace_hash>`) is removed; other projects keep theirs.
///
/// `<root>` is resolved as a `WorkspaceRoot`, the value the LSP server and
/// `cli_full_startup` key their store under; a relative or symlinked
/// spelling would otherwise hash to a different bucket and silently
/// "clear" a non-existent dir.
///
/// On the next LSP start the cache is recreated from scratch — the
/// resolver re-resolves modules lazily and the workspace indexer
/// re-walks the tree. Pure side-effect command; prints what was
/// removed so it's obvious whether anything happened.
pub(crate) fn cli_clear_cache(root: Option<&str>) {
    let target = match root {
        Some(r) => module_cache::cache_dir_for_workspace(Some(WorkspaceRoot::resolve(r).cache_key())),
        None => module_cache::cache_base_dir(),
    };
    let Some(path) = target else {
        eprintln!("Cannot determine cache dir: $HOME and $XDG_CACHE_HOME are both unset");
        exit_with(1, "exit");
    };
    if !path.exists() {
        eprintln!("Cache already absent: {}", path.display());
        return;
    }
    match std::fs::remove_dir_all(&path) {
        Ok(()) => eprintln!("Cleared cache: {}", path.display()),
        Err(e) => {
            eprintln!("Failed to remove {}: {}", path.display(), e);
            exit_with(1, "exit");
        }
    }
}

/// `--equiv-dump <out-dir> <file|dir>...`: build every file of the served
/// language under the given paths and write each analysis's canonical dump
/// to `<out-dir>` (`build/equiv_dump.rs`). Builds only — no index, no cache,
/// no enrichment — so the dump is a function of the inputs and the binary.
/// Directories are walked whole, ignore files included: a dependency tree
/// such as the gold substrate is usually git-ignored.
pub(crate) fn cli_equiv_dump(out: &str, paths: &[String]) {
    use rayon::prelude::*;
    if let Err(e) = crate::build::equiv_dump::enable(std::path::PathBuf::from(out)) {
        eprintln!("perl-lsp: --equiv-dump: {e}");
        exit_with(2, "exit");
    }
    let served = language_driver::LanguageRegistry::served();
    let claims = |p: &std::path::Path| {
        language_driver::LanguageRegistry::compiled()
            .for_path(p)
            .is_some_and(|d| d.id() == served.id())
    };
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    for root in paths {
        let root = std::path::Path::new(root);
        if root.is_file() {
            files.push(root.to_path_buf());
            continue;
        }
        for entry in ignore::WalkBuilder::new(root).standard_filters(false).build().flatten() {
            let p = entry.path();
            if entry.file_type().is_some_and(|t| t.is_file()) && claims(p) {
                files.push(p.to_path_buf());
            }
        }
    }
    files.sort();
    let unreadable: usize = files
        .par_iter()
        .map(|path| {
            // Non-UTF-8 is skipped, as the workspace walk skips it.
            let Ok(src) = crate::util::text::read_source(path) else { return 1 };
            served.analyze_with_path(&src, Some(path));
            0
        })
        .sum();
    eprintln!(
        "equiv-dump: {} {} files built, {} unreadable -> {}",
        files.len() - unreadable,
        served.id(),
        unreadable,
        out
    );
}

/// Pretty-print the tree-sitter parse tree for a Perl source file.
/// `<file>` may be `-` to read from stdin. Mirrors `tree-sitter parse`
/// output shape — `(node_kind [row, col] - [row, col]` per line,
/// 2-space indent per depth, field names prefixed (`field: kind`).
pub(crate) fn cli_parse(path: &str) {
    use std::io::Read;
    let source = if path == "-" {
        let mut bytes = Vec::new();
        if let Err(e) = std::io::stdin().read_to_end(&mut bytes) {
            eprintln!("read stdin: {}", e);
            exit_with(1, "exit");
        }
        crate::util::text::decode_source(bytes)
    } else {
        match crate::util::text::read_source(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("read {}: {}", path, e);
                exit_with(1, "exit");
            }
        }
    };
    // The served grammar — the SAME tree the extractor sees. stdin has no
    // path, so it parses as the `--lang` language (Perl without one).
    let driver = if path == "-" {
        language_driver::LanguageRegistry::served()
    } else {
        lock_for_file(std::path::Path::new(path))
    };
    let mut parser = driver.make_parser();
    let Some(tree) = parser.parse(&source, None) else {
        eprintln!("parse failed");
        exit_with(1, "exit");
    };
    use std::io::IsTerminal;
    let color = std::io::stdout().is_terminal();
    // 6 rainbow ANSI 256-color picks. Both the paren AND the node
    // kind name share the depth's color — that's the visual cue
    // for "this paren matches this kind." Field names + line
    // ranges get distinct colors so they don't blur into the
    // rainbow.
    const RAINBOW: [&str; 6] = [
        "\x1b[38;5;196m", // red
        "\x1b[38;5;208m", // orange
        "\x1b[38;5;226m", // yellow
        "\x1b[38;5;46m",  // green
        "\x1b[38;5;39m",  // blue
        "\x1b[38;5;165m", // magenta
    ];
    const FIELD: &str = "\x1b[38;5;245m"; // gray
    const RANGE: &str = "\x1b[38;5;242m"; // darker gray
    const RESET: &str = "\x1b[0m";
    fn walk(node: tree_sitter::Node, field: Option<&str>, depth: usize, color: bool) {
        let pad = "  ".repeat(depth);
        let (hue, fc, rc, rs) = if color {
            (RAINBOW[depth % 6], FIELD, RANGE, RESET)
        } else {
            ("", "", "", "")
        };
        let prefix = field
            .map(|f| format!("{}{}: {}", fc, f, rs))
            .unwrap_or_default();
        let s = node.start_position();
        let e = node.end_position();
        print!(
            "{}{}{}({}{} {}[{}, {}] - [{}, {}]{}",
            pad,
            prefix,
            hue,
            node.kind(),
            rs,
            rc,
            s.row,
            s.column,
            e.row,
            e.column,
            rs,
        );
        let mut cursor = node.walk();
        let mut field_idx: u32 = 0;
        for child in node.children(&mut cursor) {
            let fname = node.field_name_for_child(field_idx);
            field_idx += 1;
            if !child.is_named() {
                continue;
            }
            println!();
            walk(child, fname, depth + 1, color);
        }
        print!("{}){}", hue, rs);
    }
    walk(tree.root_node(), None, 0, color);
    println!();
}

#[cfg(test)]
mod budget_flag_tests {
    /// Only the budget flags themselves are taken: a longer flag that merely
    /// starts with one's name is left for its own parser.
    #[test]
    fn a_flag_that_only_starts_with_a_budget_flag_is_kept() {
        let args = vec!["--query-workers".to_string(), "--query-bytesize".to_string(), "x".to_string()];
        assert_eq!(super::take_budget_flags(args.clone()), args);
    }
}
