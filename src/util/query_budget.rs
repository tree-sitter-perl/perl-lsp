//! The work and byte meters every top-level query runs under
//! (`docs/adr/answer-memo.md` §Query budgets).
//!
//! One meter per thread, opened by the outermost `QueryState` and charged by
//! every state nested in it, so a reducer re-entering the registry, a probe
//! or a cross-file chase spends its asker's budget. When either meter runs
//! out the query is SPENT: the solver stops where it is and answers what it
//! has proven, open. Nothing here knows what a query is; the registry and
//! the recursion solver charge and poll.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

/// A budget no query reaches: `unbounded` on the command line.
pub const UNBOUNDED: u64 = u64::MAX;

/// Work units per query (hops + recursion-graph nodes + skeleton pairs +
/// lattice joins): 12x the largest query measured on real code.
pub const DEFAULT_WORK: u64 = 32_000_000;

/// The per-query byte budget never falls below this, however many workers
/// split the process budget: 3x the largest completed query measured.
pub const BYTE_FLOOR: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budgets {
    pub work: u64,
    pub bytes: u64,
}

impl Budgets {
    pub const UNBOUNDED: Budgets = Budgets { work: UNBOUNDED, bytes: UNBOUNDED };

    /// How a budget reads in a cache key and on the command line.
    pub fn spelled(self) -> String {
        let one = |n: u64| if n == UNBOUNDED { "unbounded".to_string() } else { n.to_string() };
        format!("{}/{}", one(self.work), one(self.bytes))
    }
}

/// A value of `--query-work` / `--query-bytes` / their variables: a count,
/// or `unbounded`.
pub fn parse_limit(s: &str) -> Option<u64> {
    match s.trim() {
        "unbounded" => Some(UNBOUNDED),
        n => n.parse().ok(),
    }
}

static WORK: AtomicU64 = AtomicU64::new(DEFAULT_WORK);
static BYTES: AtomicU64 = AtomicU64::new(BYTE_FLOOR);

/// Set the process's budgets. Read by each top-level query as it opens, so
/// one query never runs under two.
pub fn configure(b: Budgets) {
    WORK.store(b.work, Ordering::Relaxed);
    BYTES.store(b.bytes, Ordering::Relaxed);
}

pub fn configured() -> Budgets {
    OVERRIDE.with(|o| o.get()).unwrap_or_else(|| Budgets { work: WORK.load(Ordering::Relaxed), bytes: BYTES.load(Ordering::Relaxed) })
}

/// What a computation spent: the cost a memo entry carries and a hit
/// charges again, so whether a query is cut never turns on who filled the
/// memo first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    pub work: u64,
    pub bytes: u64,
}

impl Cost {
    pub fn since(start: Cost) -> Cost {
        let now = used();
        Cost { work: now.work.saturating_sub(start.work), bytes: now.bytes.saturating_sub(start.bytes) }
    }
}

/// Which meter ran out first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Work,
    Bytes,
}

impl Lane {
    pub fn name(self) -> &'static str {
        match self {
            Lane::Work => "work",
            Lane::Bytes => "bytes",
        }
    }
}

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static LIMIT: Cell<Budgets> = const { Cell::new(Budgets { work: DEFAULT_WORK, bytes: BYTE_FLOOR }) };
    static USED: Cell<Cost> = const { Cell::new(Cost { work: 0, bytes: 0 }) };
    static SPENT: Cell<Option<Lane>> = const { Cell::new(None) };
    /// Every time a meter on this thread ran out. Monotone, so a frame
    /// compares it before and after to learn whether it was stopped.
    static CUTS: Cell<u64> = const { Cell::new(0) };
    static OVERRIDE: Cell<Option<Budgets>> = const { Cell::new(None) };
}

/// The meter of the query this guard opened, or of the one it is nested in.
pub struct QueryGuard {
    label: Option<String>,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl QueryGuard {
    /// What the trace line names the query by.
    pub fn label(&mut self, label: String) {
        self.label = Some(label);
    }
}

pub fn enter() -> QueryGuard {
    DEPTH.with(|d| {
        if d.get() == 0 {
            LIMIT.with(|l| l.set(configured()));
            USED.with(|u| u.set(Cost::default()));
            SPENT.with(|s| s.set(None));
        }
        d.set(d.get() + 1);
    });
    QueryGuard { label: None, _not_send: std::marker::PhantomData }
}

impl Drop for QueryGuard {
    fn drop(&mut self) {
        if outermost() && trace_enabled() {
            trace(self.label.as_deref().unwrap_or("-"));
        }
        DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// Inside a query at all: charges outside one go nowhere.
pub fn metering() -> bool {
    DEPTH.with(|d| d.get() > 0)
}

/// The guard being opened or held is the outermost one.
pub fn outermost() -> bool {
    DEPTH.with(|d| d.get() == 1)
}

pub fn used() -> Cost {
    USED.with(|u| u.get())
}

/// The lane that ran out in the open query; `None` outside one, whatever
/// the last query on the thread came to.
pub fn spent() -> Option<Lane> {
    match metering() {
        true => SPENT.with(|s| s.get()),
        false => None,
    }
}

pub fn cuts() -> u64 {
    CUTS.with(|c| c.get())
}

/// The budgets the open query runs under.
pub fn limits() -> Budgets {
    LIMIT.with(|l| l.get())
}

/// Nothing charged yet: the outermost query's first step.
pub fn fresh() -> bool {
    outermost() && used() == Cost::default() && spent().is_none()
}

pub fn charge_work(n: u64) {
    charge(Cost { work: n, bytes: 0 });
}

pub fn charge_bytes(n: u64) {
    charge(Cost { work: 0, bytes: n });
}

pub fn charge(c: Cost) {
    if !metering() {
        return;
    }
    let now = USED.with(|u| {
        let now = Cost { work: u.get().work.saturating_add(c.work), bytes: u.get().bytes.saturating_add(c.bytes) };
        u.set(now);
        now
    });
    if SPENT.with(|s| s.get()).is_some() {
        return;
    }
    let limit = limits();
    let lane = if now.work > limit.work {
        Lane::Work
    } else if now.bytes > limit.bytes {
        Lane::Bytes
    } else {
        return;
    };
    SPENT.with(|s| s.set(Some(lane)));
    CUTS.with(|k| k.set(k.get() + 1));
}

/// Whether charging `c` now leaves the query unspent: a memo hit that would
/// not is computed instead, so it stops exactly where a fresh walk would.
pub fn affords(c: Cost) -> bool {
    if !metering() {
        return true;
    }
    let now = used();
    let limit = limits();
    spent().is_none() && now.work.saturating_add(c.work) <= limit.work && now.bytes.saturating_add(c.bytes) <= limit.bytes
}

/// Run `f` with this thread's queries under `b`: the seam tests use to
/// tune a budget without moving the process's.
pub fn with_budgets<R>(b: Budgets, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Budgets>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OVERRIDE.with(|o| o.set(self.0));
        }
    }
    let _restore = Restore(OVERRIDE.with(|o| o.replace(Some(b))));
    f()
}

/// `PERL_LSP_BUDGET_TRACE=<file>`: one line per top-level query, its cost
/// and whether it was cut — what the determinism check compares.
pub fn trace_enabled() -> bool {
    trace_sink().is_some()
}

fn trace_sink() -> Option<&'static std::sync::Mutex<std::io::BufWriter<std::fs::File>>> {
    static SINK: std::sync::OnceLock<Option<std::sync::Mutex<std::io::BufWriter<std::fs::File>>>> = std::sync::OnceLock::new();
    SINK.get_or_init(|| {
        let path = std::env::var_os("PERL_LSP_BUDGET_TRACE")?;
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
        Some(std::sync::Mutex::new(std::io::BufWriter::new(file)))
    })
    .as_ref()
}

fn trace(label: &str) {
    use std::io::Write;
    let Some(sink) = trace_sink() else { return };
    let used = used();
    let cut = spent().map_or("-", Lane::name);
    if let Ok(mut w) = sink.lock() {
        let _ = writeln!(w, "{}\t{}\t{}\t{}", used.work, used.bytes, cut, label);
    }
}

pub fn flush_trace() {
    use std::io::Write;
    if let Some(sink) = trace_sink() {
        if let Ok(mut w) = sink.lock() {
            let _ = w.flush();
        }
    }
}
