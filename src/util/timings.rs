//! Opt-in per-module build-timing instrumentation.
//!
//! Off by default: the gate is a single relaxed atomic load, so the hot
//! indexing/resolve paths pay nothing when timings aren't requested. When
//! enabled (via `--timings` on `--check` / `cli_full_startup`, or
//! `PERL_LSP_TIMINGS=1`), each module's parse + build wall time is recorded
//! into a global thread-safe collector and dumped slowest-first to stderr
//! after the index/check completes — so a cold-start outlier (the
//! `SQL::Abstract` blowup) is visible in one command.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Duration;

use super::settings::Instrument;

static ENABLED: AtomicBool = AtomicBool::new(false);

/// One module's timing breakdown. `cached` marks a module served from the
/// SQLite blob (no parse/build) vs freshly built.
#[derive(Clone)]
struct Entry {
    module: String,
    parse: Duration,
    build: Duration,
    cached: bool,
}

fn collector() -> &'static Mutex<Vec<Entry>> {
    static COLLECTOR: OnceLock<Mutex<Vec<Entry>>> = OnceLock::new();
    COLLECTOR.get_or_init(|| Mutex::new(Vec::new()))
}

/// Turn instrumentation on. Honors an explicit flag OR `PERL_LSP_TIMINGS`.
/// Idempotent; safe to call from multiple CLI entry points.
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

/// Enable from environment if `PERL_LSP_TIMINGS` is set (any value).
pub fn enable_from_env() {
    if Instrument::Timings.on() {
        enable();
    }
}

#[inline]
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Record a freshly-built module's parse + build durations. Cheap no-op
/// when disabled (callers already gate the `Instant` capture on
/// `is_enabled()`, but this guards the lock too).
pub fn record_built(module: impl Into<String>, parse: Duration, build: Duration) {
    if !is_enabled() {
        return;
    }
    record(Entry {
        module: module.into(),
        parse,
        build,
        cached: false,
    });
}

/// Record a module served from the SQLite cache (no parse/build cost).
pub fn record_cached(module: impl Into<String>) {
    if !is_enabled() {
        return;
    }
    record(Entry {
        module: module.into(),
        parse: Duration::ZERO,
        build: Duration::ZERO,
        cached: true,
    });
}

fn record(e: Entry) {
    if let Ok(mut v) = collector().lock() {
        v.push(e);
    }
}

/// How many of the slowest entries to print in full. The rest are summarized.
const TOP_N: usize = 50;

/// Print the slowest-first breakdown to stderr. No-op when disabled or empty.
/// Dump EVERY module's parse/build to `$PERL_LSP_TIMINGS_JSON`, if set.
///
/// `report` prints slowest-first for a human; this writes all of them,
/// because the distribution is the point. One 33s file inside an otherwise
/// healthy total is invisible to a mean and to a top-N that happens to be
/// shorter than the tail — and that exact shape was the giant-file quadratic.
pub fn write_json() -> bool {
    use std::fmt::Write as _;
    let c = collector().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = String::from("{\n  \"modules\": [");
    for (i, e) in c.iter().enumerate() {
        let _ = write!(
            out,
            "{}\n    {{\"module\": \"{}\", \"parse_ns\": {}, \"build_ns\": {}, \"cached\": {}}}",
            if i == 0 { "" } else { "," },
            super::json_sink::esc(&e.module),
            e.parse.as_nanos(),
            e.build.as_nanos(),
            e.cached
        );
    }
    let _ = write!(out, "{}]\n}}\n", if c.is_empty() { "" } else { "\n  " });
    drop(c);
    super::json_sink::write_if_requested(super::json_sink::Sink::Timings, &out)
}

pub fn report() {
    if !is_enabled() {
        return;
    }
    // CLONE, never drain. Draining made the collector single-consumer: the
    // human report and the JSON sink both read it, and whichever ran first
    // left the other with an empty file that looked like "nothing was built".
    let mut entries = match collector().lock() {
        Ok(v) => v.clone(),
        Err(_) => return,
    };
    if entries.is_empty() {
        return;
    }

    entries.sort_by(|a, b| {
        let ta = a.parse + a.build;
        let tb = b.parse + b.build;
        tb.cmp(&ta)
    });

    let total: Duration = entries.iter().map(|e| e.parse + e.build).sum();
    let built = entries.iter().filter(|e| !e.cached).count();
    let cached = entries.len() - built;

    eprintln!();
    eprintln!(
        "=== per-module build timings ({} modules: {} built, {} cache-hit) ===",
        entries.len(),
        built,
        cached
    );
    eprintln!(
        "{:>10}  {:>10}  {:>10}  {:>6}  {}",
        "total_ms", "parse_ms", "build_ms", "source", "module"
    );

    for e in entries.iter().take(TOP_N) {
        let src = if e.cached { "cache" } else { "built" };
        eprintln!(
            "{:>10.3}  {:>10.3}  {:>10.3}  {:>6}  {}",
            (e.parse + e.build).as_secs_f64() * 1000.0,
            e.parse.as_secs_f64() * 1000.0,
            e.build.as_secs_f64() * 1000.0,
            src,
            e.module
        );
    }

    if entries.len() > TOP_N {
        eprintln!(
            "... {} more modules omitted (showing slowest {})",
            entries.len() - TOP_N,
            TOP_N
        );
    }
    eprintln!(
        "=== total build time across {} freshly-built modules: {:.3} ms ===",
        built,
        total.as_secs_f64() * 1000.0
    );
}

// ── The parts of checking a file ───────────────────────────────────────
//
// A check, or an input the checks read, is one part. Its time goes to three
// readers: `--timings` (`check_parts`), the ghost counters and per-file lanes
// (`ghost_stats`), and the slow-file report (`slow_files`), which is always on.

/// What one part came to over the run.
#[derive(Clone, Debug)]
pub struct PartTime {
    pub name: &'static str,
    /// Without the parts worked out inside it, so the parts add up.
    pub own: Duration,
    pub times: u64,
}

fn parts() -> &'static Mutex<Vec<PartTime>> {
    static P: Mutex<Vec<PartTime>> = Mutex::new(Vec::new());
    &P
}

/// Every part that ran, in the order they first finished; none unless timings
/// are on.
pub fn check_parts() -> Vec<PartTime> {
    parts().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

thread_local! {
    /// Time spent in parts inside each open part of this thread.
    static INSIDE: std::cell::RefCell<Vec<Duration>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// One part of checking a file, from here to drop.
#[must_use]
pub struct CheckPart {
    name: &'static str,
    since: Option<std::time::Instant>,
    _doing: super::slow_files::Doing,
    _work: super::ghost_stats::WorkFor,
    _ns: super::ghost_stats::ScopedNs,
}

/// A part's name that is not written in the source: a plugin's check. Kept for
/// the life of the process, once per name.
pub fn part_name(name: &str) -> &'static str {
    static NAMES: std::sync::Mutex<std::collections::BTreeSet<&'static str>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(kept) = names.get(name) {
        return kept;
    }
    let kept: &'static str = Box::leak(name.into());
    names.insert(kept);
    kept
}

pub fn check_part(name: &'static str) -> CheckPart {
    let since = is_enabled().then(std::time::Instant::now);
    if since.is_some() {
        INSIDE.with(|i| i.borrow_mut().push(Duration::ZERO));
    }
    CheckPart {
        name,
        since,
        _doing: super::slow_files::doing(name),
        _work: super::ghost_stats::work_for(name),
        _ns: super::ghost_stats::ScopedNs::start(name),
    }
}

impl Drop for CheckPart {
    fn drop(&mut self) {
        let Some(since) = self.since else { return };
        let took = since.elapsed();
        let inside = INSIDE.with(|i| {
            let mut open = i.borrow_mut();
            let inside = open.pop().unwrap_or_default();
            if let Some(outer) = open.last_mut() {
                *outer += took;
            }
            inside
        });
        let own = took.saturating_sub(inside);
        let mut parts = parts().lock().unwrap_or_else(|e| e.into_inner());
        match parts.iter_mut().find(|p| p.name == self.name) {
            Some(part) => {
                part.own += own;
                part.times += 1;
            }
            None => parts.push(PartTime { name: self.name, own, times: 1 }),
        }
    }
}

// ── Plugin pattern-match telemetry ─────────────────────────────────────
//
// `PERL_LSP_PLUGIN_STATS` turns on per-(plugin, pattern) match/dispatch
// counters, aggregated across every file the build touches and dumped
// once via `report_pattern_stats()` (called alongside `report()`). This
// is the query medium's observability answer: one workspace index run
// tells you which of your patterns never matched (a wrong pattern
// matches NOTHING, silently) and which matched but never dispatched
// (trigger gate never true).

/// Cached `PERL_LSP_PLUGIN_STATS` gate, read once.
pub fn pattern_stats_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| Instrument::PluginStats.on())
}

#[derive(Default, Clone, Copy)]
struct PatternStat {
    /// Query matches seen (pre-gating), summed across files.
    matched: u64,
    /// Matches that passed the trigger gate and dispatched `on_match`.
    dispatched: u64,
}

fn pattern_collector() -> &'static Mutex<std::collections::HashMap<(String, String), PatternStat>>
{
    static C: OnceLock<Mutex<std::collections::HashMap<(String, String), PatternStat>>> =
        OnceLock::new();
    C.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Record one file's raw match count for a pattern (called even when
/// zero, so never-matching patterns appear in the report at 0).
pub fn record_pattern_matches(plugin: &str, pattern: &str, matched: usize) {
    if !pattern_stats_enabled() {
        return;
    }
    if let Ok(mut m) = pattern_collector().lock() {
        m.entry((plugin.to_string(), pattern.to_string()))
            .or_default()
            .matched += matched as u64;
    }
}

/// Record one dispatched (gate-passing) match for a pattern.
pub fn record_pattern_dispatch(plugin: &str, pattern: &str) {
    if !pattern_stats_enabled() {
        return;
    }
    if let Ok(mut m) = pattern_collector().lock() {
        m.entry((plugin.to_string(), pattern.to_string()))
            .or_default()
            .dispatched += 1;
    }
}

/// Print the per-pattern counters to stderr. No-op when the gate is off
/// or nothing was recorded.
pub fn report_pattern_stats() {
    if !pattern_stats_enabled() {
        return;
    }
    let entries: Vec<((String, String), PatternStat)> = match pattern_collector().lock() {
        Ok(mut m) => m.drain().collect(),
        Err(_) => return,
    };
    if entries.is_empty() {
        return;
    }
    let mut entries = entries;
    entries.sort_by(|a, b| b.1.matched.cmp(&a.1.matched).then(a.0.cmp(&b.0)));
    eprintln!();
    eprintln!("=== plugin pattern stats ({} patterns) ===", entries.len());
    eprintln!("{:>10}  {:>10}  {}", "matched", "dispatched", "plugin:pattern");
    for ((plugin, pattern), s) in &entries {
        let flag = if s.matched == 0 {
            "  <- never matched"
        } else if s.dispatched == 0 {
            "  <- never passed the trigger gate"
        } else {
            ""
        };
        eprintln!(
            "{:>10}  {:>10}  {}:{}{}",
            s.matched, s.dispatched, plugin, pattern, flag
        );
    }
}

// ── Fine-grained per-phase timing ──────────────────────────────────────
//
// `phase()` wraps a single build() pass or query step; `PERL_LSP_PHASE_TIMING`
// turns it on — a finer cut than the per-module report above. All phase timing
// routes through here (including the `bphase!` / `tphase!` call-site sugar) so
// the gate is read once and the output format stays uniform.

/// Cached `PERL_LSP_PHASE_TIMING` gate, read from the environment once so the
/// hot build path never re-hits `std::env`.
pub fn phases_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| Instrument::PhaseTiming.on())
}

/// Time `body`, returning its result; when phase timing is on, print
/// `[PHASE] <label>  <ms>` to stderr, else run it untouched.
#[inline]
pub fn phase<T>(label: &str, body: impl FnOnce() -> T) -> T {
    if !phases_enabled() {
        return body();
    }
    let started = std::time::Instant::now();
    let out = body();
    eprintln!(
        "[PHASE] {label:<32} {:>8.2} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
    out
}

/// A scoped `phase` for a region that cannot be wrapped in a closure —
/// a loop that borrows its surroundings mutably. Times from `start` to
/// drop and prints the same `[PHASE]` line, so a call site chooses the
/// shape that fits without a second output format.
pub struct PhaseGuard {
    label: &'static str,
    started: Option<std::time::Instant>,
}

impl PhaseGuard {
    pub fn start(label: &'static str) -> Self {
        PhaseGuard {
            label,
            started: phases_enabled().then(std::time::Instant::now),
        }
    }
}

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        if let Some(started) = self.started {
            eprintln!(
                "[PHASE] {:<32} {:>8.2} ms",
                self.label,
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Per-file breadcrumbs. At corpus scale (100k+ files) any failure that doesn't
// name its input costs a debugging session — a stack overflow in a rayon
// worker is uncatchable, so the only way to locate the culprit after the
// abort is the last breadcrumb printed before it.

/// Cached `PERL_LSP_TRACE_FILE` gate: when set, the bulk indexers announce
/// each file on stderr immediately BEFORE analyzing it. Completely inert
/// when unset.
pub fn trace_files_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| Instrument::TraceFile.on())
}

/// Breadcrumb: print `path` before its analysis starts (gated, flushed —
/// stderr is unbuffered). If the analysis aborts the process, this is the
/// line that names the culprit.
pub fn trace_file(path: &std::path::Path) {
    if trace_files_enabled() {
        eprintln!("[trace-file] {}", path.display());
    }
}

thread_local! {
    /// The Arc rides beside the PathBuf so per-event readers (the ghost
    /// per-file lane fires on every ScopedNs drop) pay a refcount bump, not
    /// a String allocation — an allocation per drop cost gold ~4.5s of wall.
    static CURRENT_FILE: std::cell::RefCell<Option<(std::path::PathBuf, std::sync::Arc<str>)>> =
        const { std::cell::RefCell::new(None) };
}

/// Names the file this thread works on until drop, for failure messages from
/// deep inside a build, the per-file counters and the slow-file report
/// (`slow_files`). The file named before comes back on drop, so a scope inside
/// another (a check that builds a module) hands attribution back.
///
/// Every production build takes one, so a file can't be built unnamed. It
/// names the file for ONE thread, so it is not `Send`: an async handler can't
/// hold it across an `.await`.
#[must_use]
pub struct CurrentFileScope {
    path: Option<std::path::PathBuf>,
    before: Option<(std::path::PathBuf, std::sync::Arc<str>)>,
    pass: Option<super::slow_files::Pass>,
    one_thread: std::marker::PhantomData<*const ()>,
}

impl CurrentFileScope {
    /// The file named, `None` for a pathless buffer.
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }
}

/// `None` for a pathless buffer: nothing to name, and no file is current.
/// Ungated: a path clone per file is noise next to a parse.
pub fn current_file_scope(work: super::slow_files::Work, path: Option<&std::path::Path>) -> CurrentFileScope {
    // What is staged belongs to the file being left.
    super::ghost_stats::flush_file_stage();
    let named = path.map(|p| (p.to_path_buf(), std::sync::Arc::from(p.display().to_string())));
    CurrentFileScope {
        path: path.map(std::path::Path::to_path_buf),
        before: CURRENT_FILE.with(|c| std::mem::replace(&mut *c.borrow_mut(), named)),
        pass: path.and_then(|p| super::slow_files::pass(work, p)),
        one_thread: std::marker::PhantomData,
    }
}

impl Drop for CurrentFileScope {
    fn drop(&mut self) {
        super::ghost_stats::flush_file_stage();
        CURRENT_FILE.with(|c| *c.borrow_mut() = self.before.take());
        self.pass.take();
    }
}

/// The file this thread is analyzing, if the current work unit declared one.
pub fn current_file() -> Option<String> {
    CURRENT_FILE.with(|c| c.borrow().as_ref().map(|(p, _)| p.display().to_string()))
}

/// Zero-allocation twin of [`current_file`] for per-event consumers.
pub fn current_file_arc() -> Option<std::sync::Arc<str>> {
    CURRENT_FILE.with(|c| c.borrow().as_ref().map(|(_, a)| std::sync::Arc::clone(a)))
}
