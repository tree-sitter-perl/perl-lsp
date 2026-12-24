//! The work and byte meters every top-level query runs under
//! (`docs/adr/answer-memo.md` §Query budgets).
//!
//! One meter per thread, opened by the outermost `QueryState` and charged by
//! every state nested in it, so a reducer re-entering the registry, a probe
//! or a cross-file chase spends its asker's budget. When either meter runs
//! out the query is SPENT: the solver stops where it is and answers what it
//! has proven, open. Nothing here knows what a query is; the registry and
//! the recursion solver charge and poll.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// A budget no query reaches: `unbounded` on the command line.
pub const UNBOUNDED: u64 = u64::MAX;

/// Work units per query (hops + recursion-graph nodes + skeleton pairs +
/// lattice joins): 12x the largest query measured on real code.
pub const DEFAULT_WORK: u64 = 32_000_000;

/// Bytes per query, the same in every process so an answer a budget shaped
/// is the same on every machine: 3x the largest completed query measured.
pub const DEFAULT_BYTES: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budgets {
    pub work: u64,
    pub bytes: u64,
}

impl Budgets {
    #[cfg(test)]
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
static NEXT_ORIGIN: AtomicU64 = AtomicU64::new(1);
static BYTES: AtomicU64 = AtomicU64::new(DEFAULT_BYTES);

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
    static LIMIT: Cell<Budgets> = const { Cell::new(Budgets { work: DEFAULT_WORK, bytes: DEFAULT_BYTES }) };
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    static LEDGER: RefCell<Ledger> = RefCell::new(Ledger::default());
    static STARTED: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    static CUT_AT: Cell<Option<std::time::Duration>> = const { Cell::new(None) };
    /// What the meter was charged: exact charges, and a hit's `bound` where
    /// the bound cleared the limit (`take`).
    static USED: Cell<Cost> = const { Cell::new(Cost { work: 0, bytes: 0 }) };
    /// How far the bounds charged so far, once settled, overcharged: `USED`
    /// less this is the query's exact spend once nothing is pending.
    static EXCESS: Cell<Cost> = const { Cell::new(Cost { work: 0, bytes: 0 }) };
    /// The part of `USED` that is hits: the rest is the query's own frames'.
    static HITS: Cell<Cost> = const { Cell::new(Cost { work: 0, bytes: 0 }) };
    static SPENT: Cell<Option<Lane>> = const { Cell::new(None) };
    /// Every time a meter on this thread ran out. Monotone, so a frame
    /// compares it before and after to learn whether it was stopped.
    static CUTS: Cell<u64> = const { Cell::new(0) };
    static OVERRIDE: Cell<Option<Budgets>> = const { Cell::new(None) };
    /// Every shared answer taken on this thread (`take`). Monotone, so
    /// `measure` can check that the work it measured took none.
    static TAKEN: Cell<u64> = const { Cell::new(0) };
    /// The top-level query the open frames belong to: its close order and
    /// the clock its frames open and close by.
    static LOG: RefCell<Option<Arc<OriginLog>>> = const { RefCell::new(None) };
    static TICK: Cell<u64> = const { Cell::new(0) };
}

/// One top-level query's frames in the order they opened and closed, with
/// what each closed frame spent itself, summed as it goes. Frames nest, so
/// every frame closed while another was open is reachable from it: a node's
/// reach within its own query is the one run of ticks its frame spanned.
pub struct OriginLog {
    id: u64,
    /// (tick a frame closed at, the `own` of every frame closed up to it).
    closes: std::sync::RwLock<Vec<(u64, Cost)>>,
}

impl OriginLog {
    fn new(id: u64) -> Arc<OriginLog> {
        Arc::new(OriginLog { id, closes: std::sync::RwLock::new(Vec::new()) })
    }

    fn heap_bytes(&self) -> usize {
        std::mem::size_of::<OriginLog>() + self.closes.read().unwrap_or_else(|e| e.into_inner()).capacity() * std::mem::size_of::<(u64, Cost)>()
    }

    fn record(&self, tick: u64, own: Cost) {
        let mut c = self.closes.write().unwrap_or_else(|e| e.into_inner());
        let sum = c.last().map_or(Cost::default(), |&(_, s)| s);
        c.push((tick, add(sum, own)));
    }

    /// The `own` of every frame closed at a tick in `lo..=hi`.
    fn sum(&self, lo: u64, hi: u64) -> Cost {
        let c = self.closes.read().unwrap_or_else(|e| e.into_inner());
        let upto = |t: u64| {
            let i = c.partition_point(|&(k, _)| k <= t);
            if i == 0 { Cost::default() } else { c[i - 1].1 }
        };
        let (a, b) = (if lo == 0 { Cost::default() } else { upto(lo - 1) }, upto(hi));
        Cost { work: b.work - a.work, bytes: b.bytes - a.bytes }
    }
}

/// A run of one query's ticks.
#[derive(Clone)]
struct Span {
    log: Arc<OriginLog>,
    lo: u64,
    hi: u64,
}

/// Sort by query then start, and join runs that touch.
fn normalize(mut v: Vec<Span>) -> Vec<Span> {
    v.sort_by_key(|s| (s.log.id, s.lo));
    let mut out: Vec<Span> = Vec::with_capacity(v.len());
    for s in v {
        match out.last_mut() {
            Some(l) if l.log.id == s.log.id && s.lo <= l.hi.saturating_add(1) => l.hi = l.hi.max(s.hi),
            _ => out.push(s),
        }
    }
    out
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
            EXCESS.with(|u| u.set(Cost::default()));
            HITS.with(|u| u.set(Cost::default()));
            SPENT.with(|s| s.set(None));
            FRAMES.with(|f| f.borrow_mut().clear());
            LEDGER.with(|l| l.borrow_mut().clear());
            LOG.with(|l| *l.borrow_mut() = Some(OriginLog::new(NEXT_ORIGIN.fetch_add(1, Ordering::Relaxed))));
            TICK.with(|t| t.set(0));
            CUT_AT.with(|c| c.set(None));
            if trace_enabled() {
                STARTED.with(|t| t.set(Some(std::time::Instant::now())));
            }
        }
        d.set(d.get() + 1);
    });
    QueryGuard { label: None, _not_send: std::marker::PhantomData }
}

impl Drop for QueryGuard {
    fn drop(&mut self) {
        if outermost() {
            if trace_enabled() {
                trace(self.label.as_deref().unwrap_or("-"));
            }
            // The ledger stays until the next query opens: `used` after the
            // query settles what it charged by bound.
            FRAMES.with(|f| f.borrow_mut().clear());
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

/// What the open query (or the last one on this thread) spent, exactly:
/// what a hit charged by bound is settled first.
pub fn used() -> Cost {
    settle();
    upper()
}

/// What the meter was charged, a hit charged by bound counted at its bound:
/// the unit a frame's own cost is measured in, since its hits are taken out
/// at the same amounts.
fn charged() -> Cost {
    USED.with(|u| u.get())
}

/// At least what the query spent: exact once nothing is pending.
fn upper() -> Cost {
    let (used, excess) = (charged(), EXCESS.with(|e| e.get()));
    Cost { work: used.work.saturating_sub(excess.work), bytes: used.bytes.saturating_sub(excess.bytes) }
}

/// At least what the query spent, whatever is pending: its own frames, and
/// every node its hits reach counted once. The exact charge counts a subset
/// of those nodes (`Paid`'s key rule skips some), so this is never less, and
/// it is read off the nodes' runs without walking them. With `hit`, what it
/// would be with that answer taken too.
fn ceiling(hit: Option<&CostNode>) -> Cost {
    let (used, hits) = (charged(), HITS.with(|h| h.get()));
    let own = Cost { work: used.work.saturating_sub(hits.work), bytes: used.bytes.saturating_sub(hits.bytes) };
    let reached = LEDGER.with(|l| {
        let cover = &mut l.borrow_mut().cover;
        match hit {
            Some(n) => cover.total_with(n),
            None => cover.total(),
        }
    });
    add(own, reached)
}

/// `spent + c` stays within `limit` in both lanes.
fn within(spent: Cost, c: Cost, limit: Budgets) -> bool {
    spent.work.saturating_add(c.work) <= limit.work && spent.bytes.saturating_add(c.bytes) <= limit.bytes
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
    USED.with(|u| u.set(add(u.get(), c)));
    if SPENT.with(|s| s.get()).is_some() {
        return;
    }
    let limit = limits();
    if within(upper(), Cost::default(), limit) {
        return;
    }
    if within(ceiling(None), Cost::default(), limit) {
        return;
    }
    // Past the limit on both upper counts: settle the hits, and decide on
    // what the query exactly spent.
    settle();
    let now = upper();
    let lane = if now.work > limit.work {
        Lane::Work
    } else if now.bytes > limit.bytes {
        Lane::Bytes
    } else {
        return;
    };
    SPENT.with(|s| s.set(Some(lane)));
    CUTS.with(|k| k.set(k.get() + 1));
    if let Some(t) = STARTED.with(|t| t.get()) {
        CUT_AT.with(|c| c.set(Some(t.elapsed())));
    }
}

/// Whether charging `c` now leaves the query unspent: a memo hit that would
/// not is computed instead, so it stops exactly where a fresh walk would.
///
/// The upper count is at least the exact spend, so a charge that fits
/// under it fits under the exact spend too: the hits charged by bound are
/// settled only when it does not, as `charge` settles them only past the
/// limit. Far from the limit, deciding costs no walk.
pub fn affords(c: Cost) -> bool {
    if !metering() {
        return true;
    }
    spent().is_none() && (within(upper(), c, limits()) || within(ceiling(None), c, limits()) || within(used(), c, limits()))
}

/// `f`'s result and what it charged the meter. `f` takes no shared answer
/// (`hit`, `reuse`), so everything it charged went to the meter at its
/// exact amount, and the difference in the charged count is exact without
/// settling the hits taken before it, which would walk the graph of every
/// hit pending at each measurement, near the limit or not.
pub fn measure<R>(f: impl FnOnce() -> R) -> (R, Cost) {
    let (before, taken) = (charged(), TAKEN.with(|t| t.get()));
    let r = f();
    let after = charged();
    debug_assert_eq!(TAKEN.with(|t| t.get()), taken, "a measured run took a shared answer, so its charge counts that hit at its bound");
    (r, Cost { work: after.work.saturating_sub(before.work), bytes: after.bytes.saturating_sub(before.bytes) })
}

/// Run `f` with this thread's queries under `b`: the seam tests use to
/// tune a budget without moving the process's.
#[cfg(test)]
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

/// What one question cost on a lane of its own (`own_lane`).
pub struct OwnLane<R> {
    pub value: R,
    /// The lane ran out: the answer is the question's under `limits`.
    pub cut: bool,
    /// The lane's cold walk, which the asker is charged as a hit on it is.
    pub node: Option<Arc<CostNode>>,
}

/// Run `f` as a top-level query of its own: a full lane at the open query's
/// limits, with its own ledger and origin, the open query's meter set aside
/// and put back after. A question a budget cut in what its asker had left is
/// asked again this way, so its answer is a function of the question and
/// the limits (`docs/adr/answer-memo.md` §Cut answers). The asker is
/// charged the lane's walk, `key`'s node, as a hit on the filed answer
/// charges it: past the limit when the lane ran out, so whoever reads a cut
/// answer is cut right after it, walked or served.
pub fn own_lane<R>(key: u64, f: impl FnOnce() -> R) -> OwnLane<R> {
    struct Saved {
        depth: u32,
        limit: Budgets,
        frames: Vec<Frame>,
        ledger: Ledger,
        started: Option<std::time::Instant>,
        cut_at: Option<std::time::Duration>,
        used: Cost,
        excess: Cost,
        hits: Cost,
        spent: Option<Lane>,
        log: Option<Arc<OriginLog>>,
        tick: u64,
    }
    impl Drop for Saved {
        fn drop(&mut self) {
            DEPTH.with(|d| d.set(self.depth));
            LIMIT.with(|l| l.set(self.limit));
            FRAMES.with(|f| *f.borrow_mut() = std::mem::take(&mut self.frames));
            LEDGER.with(|l| *l.borrow_mut() = std::mem::take(&mut self.ledger));
            STARTED.with(|t| t.set(self.started));
            CUT_AT.with(|c| c.set(self.cut_at));
            USED.with(|u| u.set(self.used));
            EXCESS.with(|e| e.set(self.excess));
            HITS.with(|e| e.set(self.hits));
            SPENT.with(|s| s.set(self.spent));
            LOG.with(|l| *l.borrow_mut() = self.log.take());
            TICK.with(|t| t.set(self.tick));
        }
    }
    let limit = limits();
    let lane = {
        let _saved = Saved {
            depth: DEPTH.with(|d| d.replace(0)),
            limit,
            frames: FRAMES.with(|f| std::mem::take(&mut *f.borrow_mut())),
            ledger: LEDGER.with(|l| std::mem::take(&mut *l.borrow_mut())),
            started: STARTED.with(|t| t.get()),
            cut_at: CUT_AT.with(|c| c.get()),
            used: USED.with(|u| u.get()),
            excess: EXCESS.with(|e| e.get()),
            hits: HITS.with(|e| e.get()),
            spent: SPENT.with(|s| s.get()),
            log: LOG.with(|l| l.borrow_mut().take()),
            tick: TICK.with(|t| t.get()),
        };
        let guard = enter();
        LIMIT.with(|l| l.set(limit));
        let frame = open_frame();
        let value = f();
        // A lane's answer is filed for every asker under its limits.
        let node = frame.close(key, Walk::Whole);
        let lane = OwnLane { value, cut: SPENT.with(|s| s.get()).is_some(), node };
        drop(guard);
        lane
    };
    reuse(lane.node.as_ref());
    lane
}

/// `PERL_LSP_BUDGET_TRACE=<file>`: one line per top-level query — its work,
/// bytes, the lane that cut it, its milliseconds and the millisecond the cut
/// came at — what the determinism check compares (the first three columns).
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
    let ms = |d: Option<std::time::Duration>| d.map_or("-".to_string(), |d| d.as_millis().to_string());
    let took = ms(STARTED.with(|t| t.get()).map(|t| t.elapsed()));
    let cut_at = ms(CUT_AT.with(|c| c.get()));
    if let Ok(mut w) = sink.lock() {
        let _ = writeln!(w, "{}\t{}\t{}\t{}\t{}\t{}", used.work, used.bytes, cut, took, cut_at, label);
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

/// What answering one question cost a cold walk: the work and bytes its own
/// frame spent, and the questions it needed answered on the way. A hit on a
/// shared answer charges the questions in it that the asking query has not
/// paid for yet, so a query costs what its cold walk would, whichever query
/// filled the memo and however its answers overlap.
pub struct CostNode {
    /// The question, hashed.
    key: u64,
    /// Whether its walk answered the question whole (`Paid`'s key rule).
    walk: Walk,
    own: Cost,
    /// `own` plus each dependency's bound (`tight`), saturating: the cold
    /// walk counted along every path, so a node two paths reach counts
    /// twice. A hit's exact charge counts each node it reaches once and
    /// skips the paid ones, so it is never more.
    bound: Cost,
    /// The cold walk with nothing paid, each node reached once: worked out
    /// the first time `bound` is too loose to decide a hit, and kept.
    whole: std::sync::OnceLock<Cost>,
    deps: Box<[Arc<CostNode>]>,
    /// The top-level query that walked it, and the ticks of that query's
    /// clock its frame opened and closed at.
    log: Arc<OriginLog>,
    t0: u64,
    t1: u64,
    /// Every node it reaches, as runs of their queries' ticks: worked out
    /// the first time `whole` is, from its deps' runs, and kept. A frame's
    /// own run holds every frame its query closed while it was open, so a
    /// chain of answers within one query is one run, not one entry each.
    reach: std::sync::OnceLock<Arc<[Span]>>,
}

/// A node's dependencies are as deep as the chase that made it (a fluent
/// chain, a cross-file walk), so the drop glue's recursion through
/// `deps` overflows a small stack: dropping walks the chain with a worklist,
/// unwrapping each node this one was the last owner of.
impl Drop for CostNode {
    fn drop(&mut self) {
        let mut stack: Vec<Arc<CostNode>> = std::mem::take(&mut self.deps).into_vec();
        while let Some(n) = stack.pop() {
            if let Some(mut owned) = Arc::into_inner(n) {
                stack.extend(std::mem::take(&mut owned.deps).into_vec());
            }
        }
    }
}

impl CostNode {
    /// The least known upper bound on what a hit on this node charges.
    fn tight(&self) -> Cost {
        match self.whole.get() {
            Some(w) => Cost { work: w.work.min(self.bound.work), bytes: w.bytes.min(self.bound.bytes) },
            None => self.bound,
        }
    }

    fn whole(&self) -> Cost {
        *self.whole.get_or_init(|| self.runs().iter().fold(Cost::default(), |c, r| add(c, r.log.sum(r.lo, r.hi))))
    }

    /// This node's runs, working out and keeping every dep's on the way,
    /// without recursing (a chain is as deep as the chase that made it).
    fn runs(&self) -> Arc<[Span]> {
        let mut stack: Vec<(&CostNode, bool)> = vec![(self, false)];
        while let Some((n, ready)) = stack.pop() {
            if n.reach.get().is_some() {
                continue;
            }
            if !ready {
                stack.push((n, true));
                stack.extend(n.deps.iter().filter(|d| d.reach.get().is_none()).map(|d| (&**d, false)));
                continue;
            }
            let mut v = vec![Span { log: Arc::clone(&n.log), lo: n.t0, hi: n.t1 }];
            for d in n.deps.iter() {
                v.extend(d.reach.get().expect("a dep's runs are worked out before its holder's").iter().cloned());
            }
            let _ = n.reach.set(normalize(v).into());
        }
        Arc::clone(self.reach.get().expect("worked out above"))
    }

    /// The node itself and its edges. What lies beneath is the deps' own:
    /// a node shared by many answers is charged where it is held, not once
    /// per answer reaching it.
    pub fn heap_bytes(&self) -> usize {
        std::mem::size_of::<CostNode>() + std::mem::size_of_val(&*self.deps) + self.reach.get().map_or(0, |r| std::mem::size_of_val(&**r))
    }

    /// The bytes of the graph this node keeps alive that `first` has not
    /// seen: every node reachable from it whose address `first` claims, with
    /// its edges. A holder outliving the frames that made the graph (the
    /// sweep tier, the overlay) passes one `first` across its entries and so
    /// counts each node once however many answers reach it; a node `first`
    /// declines is skipped with what lies beneath it, which the entry that
    /// claimed it already counted. A query's log is counted with the first
    /// of its nodes `first` claims, by the log's own address.
    pub fn graph_bytes(node: &Arc<CostNode>, mut first: impl FnMut(usize) -> bool) -> usize {
        let mut bytes = 0usize;
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if !first(Arc::as_ptr(n) as usize) {
                continue;
            }
            if first(Arc::as_ptr(&n.log) as usize) {
                bytes = bytes.saturating_add(n.log.heap_bytes());
            }
            bytes = bytes.saturating_add(n.heap_bytes());
            stack.extend(n.deps.iter());
        }
        bytes
    }
}

/// Shallow for the same reason: a derived `Debug` recurses through `deps`.
impl std::fmt::Debug for CostNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CostNode").field("key", &self.key).field("origin", &self.log.id).field("own", &self.own).field("bound", &self.bound).field("deps", &self.deps.len()).finish()
    }
}

struct Frame {
    /// The tick it opened at.
    t0: u64,
    start: Cost,
    /// What the frames and hits beneath it spent: not its own.
    beneath: Cost,
    deps: Deps,
}

/// A frame's dependencies, each node once however often it was handed
/// over: a pass's rounds re-ask the same children, and the cold-walk charge
/// (`Paid::unpaid`) counts a node once anyway, so a repeat edge only grows
/// the graph every shared answer keeps alive.
#[derive(Default)]
struct Deps {
    nodes: Vec<Arc<CostNode>>,
    seen: HashSet<usize, Fixed>,
}

impl Deps {
    fn push(&mut self, n: Arc<CostNode>) {
        if self.seen.insert(Arc::as_ptr(&n) as usize) {
            self.nodes.push(n);
        }
    }

    fn extend(&mut self, other: Deps) {
        for n in other.nodes {
            self.push(n);
        }
    }
}

/// One question being answered: what it spends until `close` is its own,
/// less the answers it is handed. Dropped unclosed, what it spent and needed
/// is its enclosing frame's.
/// How a frame's walk answered its question: whether a cold walk of the
/// query asks the question again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Walk {
    /// Answered whole: the query's own memo serves every later ask of it.
    Whole,
    /// Answered under what the open path assumed (inside a cycle, beneath a
    /// cut or the depth cap): kept only while that path is open, so a later
    /// ask outside it walks the question again.
    Assumed,
}

pub struct CostFrame {
    depth: Option<usize>,
}

pub fn open_frame() -> CostFrame {
    if !metering() {
        return CostFrame { depth: None };
    }
    let start = charged();
    let depth = FRAMES.with(|f| {
        let mut f = f.borrow_mut();
        let t0 = TICK.with(|t| t.replace(t.get() + 1));
        f.push(Frame { t0, start, beneath: Cost::default(), deps: Deps::default() });
        f.len() - 1
    });
    CostFrame { depth: Some(depth) }
}

impl CostFrame {
    /// The frame answered `key`: its node, which the answer is shared with.
    pub fn close(mut self, key: u64, walk: Walk) -> Option<Arc<CostNode>> {
        let depth = self.depth.take()?;
        let frame = pop_to(depth)?;
        let now = charged();
        let total = Cost { work: now.work.saturating_sub(frame.start.work), bytes: now.bytes.saturating_sub(frame.start.bytes) };
        let own = Cost { work: total.work.saturating_sub(frame.beneath.work), bytes: total.bytes.saturating_sub(frame.beneath.bytes) };
        let bound = frame.deps.nodes.iter().fold(own, |b, d| add(b, d.tight()));
        let t1 = TICK.with(|t| t.replace(t.get() + 1));
        let log = LOG.with(|l| l.borrow().clone()).expect("a metered frame belongs to a query, which opened a log");
        log.record(t1, own);
        let node = Arc::new(CostNode { key, walk, own, bound, whole: Default::default(), deps: frame.deps.nodes.into_boxed_slice(), log, t0: frame.t0, t1, reach: Default::default() });
        LEDGER.with(|l| l.borrow_mut().log(Pending::Closed(Arc::clone(&node))));
        FRAMES.with(|f| {
            if let Some(parent) = f.borrow_mut().last_mut() {
                parent.beneath = add(parent.beneath, total);
                parent.deps.push(Arc::clone(&node));
            }
        });
        Some(node)
    }
}

impl Drop for CostFrame {
    fn drop(&mut self) {
        if let Some(depth) = self.depth.take() {
            if let Some(frame) = pop_to(depth) {
                fold_into_parent(frame);
            }
        }
    }
}

fn add(a: Cost, b: Cost) -> Cost {
    Cost { work: a.work.saturating_add(b.work), bytes: a.bytes.saturating_add(b.bytes) }
}

/// Pop the frame at `depth`, folding any left open above it into it.
fn pop_to(depth: usize) -> Option<Frame> {
    FRAMES.with(|f| {
        let mut f = f.borrow_mut();
        if depth >= f.len() {
            return None;
        }
        while f.len() > depth + 1 {
            let above = f.pop()?;
            let parent = f.last_mut()?;
            parent.beneath = add(parent.beneath, above.beneath);
            parent.deps.extend(above.deps);
        }
        f.pop()
    })
}

fn fold_into_parent(frame: Frame) {
    FRAMES.with(|f| {
        if let Some(parent) = f.borrow_mut().last_mut() {
            parent.beneath = add(parent.beneath, frame.beneath);
            parent.deps.extend(frame.deps);
        }
    });
}

/// Keys here are addresses and question hashes: spread already and chosen
/// by no adversary, so a multiply and a fold hash them, the same in every
/// process.
#[derive(Default)]
struct Spread(u64);

impl Hasher for Spread {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    /// The table reads low bits for the bucket and high bits for the tag;
    /// an address's low bits are its alignment's zeros, so fold the high
    /// half down.
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

type Fixed = BuildHasherDefault<Spread>;

/// What the open query has paid for. One question answered in two top-level
/// queries is two nodes, and a cold walk of this query answers it once (its
/// own memo serves the second ask), so a question paid under one origin is
/// not paid again under another. Within one origin, two nodes of a question
/// are two walks of it (a pass's rounds, an answer its cycle kept from the
/// memo), and a cold walk pays both.
#[derive(Default)]
struct Paid {
    /// Each question paid, and the origin that paid it (`u64::MAX`: several).
    keys: std::collections::HashMap<u64, u64, Fixed>,
    nodes: HashSet<usize, Fixed>,
    /// The nodes counted, kept alive so an address names one node all query.
    held: Vec<Arc<CostNode>>,
}

impl Paid {
    fn holds(&self, n: &Arc<CostNode>) -> bool {
        self.nodes.contains(&(Arc::as_ptr(n) as usize)) || self.keys.get(&n.key).is_some_and(|&o| o != n.log.id)
    }

    fn mark(&mut self, n: &Arc<CostNode>) {
        if self.nodes.insert(Arc::as_ptr(n) as usize) {
            self.held.push(Arc::clone(n));
        }
        // A walk under an assumption is no answer a cold walk serves a later
        // ask from: that ask walks the question again, and pays.
        if n.walk == Walk::Assumed {
            return;
        }
        let o = self.keys.entry(n.key).or_insert(n.log.id);
        if *o != n.log.id {
            *o = u64::MAX;
        }
    }

    /// What `node` costs on top of what is paid, and the nodes that pays for.
    fn unpaid(&self, node: &Arc<CostNode>) -> (Cost, Vec<Arc<CostNode>>) {
        let mut seen: HashSet<usize, Fixed> = HashSet::default();
        let mut counted = Vec::new();
        let mut stack = vec![node];
        let mut cost = Cost::default();
        while let Some(n) = stack.pop() {
            if self.holds(n) || !seen.insert(Arc::as_ptr(n) as usize) {
                continue;
            }
            cost = add(cost, n.own);
            counted.push(Arc::clone(n));
            stack.extend(n.deps.iter());
        }
        (cost, counted)
    }
}

/// Every node the query's hits reach, as runs of the ticks they closed at:
/// what they cost with each node counted once. A hit waits here until an
/// upper count near the limit is asked for, so a query far from it works
/// out no runs.
#[derive(Default)]
struct Cover {
    waiting: Vec<Arc<CostNode>>,
    /// Per query, disjoint runs: start to end.
    runs: std::collections::HashMap<u64, std::collections::BTreeMap<u64, u64>, Fixed>,
    sum: Cost,
}

impl Cover {
    fn total(&mut self) -> Cost {
        for n in std::mem::take(&mut self.waiting) {
            for s in n.runs().iter() {
                self.sum = add(self.sum, self.uncovered(s));
                self.lay(s);
            }
        }
        self.sum
    }

    /// What `s` holds outside the runs already laid.
    fn uncovered(&self, s: &Span) -> Cost {
        // The open query's own frames were charged as they ran.
        if LOG.with(|l| l.borrow().as_ref().is_some_and(|l| l.id == s.log.id)) {
            return Cost::default();
        }
        let whole = s.log.sum(s.lo, s.hi);
        let Some(runs) = self.runs.get(&s.log.id) else { return whole };
        runs.range(..=s.hi).rev().take_while(|&(_, &hi)| hi >= s.lo).fold(whole, |c, (&lo, &hi)| {
            let held = s.log.sum(lo.max(s.lo), hi.min(s.hi));
            Cost { work: c.work - held.work, bytes: c.bytes - held.bytes }
        })
    }

    fn lay(&mut self, s: &Span) {
        let runs = self.runs.entry(s.log.id).or_default();
        let (mut lo, mut hi) = (s.lo, s.hi);
        while let Some((&l, &h)) = runs.range(..=hi).next_back().filter(|&(_, &h)| h >= lo) {
            runs.remove(&l);
            (lo, hi) = (lo.min(l), hi.max(h));
        }
        runs.insert(lo, hi);
    }

    /// `total`, were `node` hit too, not taking it.
    fn total_with(&mut self, node: &CostNode) -> Cost {
        let total = self.total();
        node.runs().iter().fold(total, |c, s| add(c, self.uncovered(s)))
    }
}

/// The query's charging, kept in the order it happened so the exact charge
/// of a hit taken by bound can be worked out later and come out as it
/// would have then.
#[derive(Default)]
struct Ledger {
    /// What is paid as of the last `settle`.
    paid: Paid,
    /// What happened since, in order.
    pending: Vec<Pending>,
    /// Every node closed or taken in the query: one taken again costs
    /// nothing more, settled or not, since a paid node stays paid.
    taken: HashSet<usize, Fixed>,
    cover: Cover,
}

enum Pending {
    /// A frame closed: its node is paid.
    Closed(Arc<CostNode>),
    /// A hit charged an upper bound on its exact charge.
    Bounded(Arc<CostNode>, Cost),
}

impl Ledger {
    fn clear(&mut self) {
        *self = Ledger::default();
    }

    fn log(&mut self, p: Pending) {
        let (Pending::Closed(n) | Pending::Bounded(n, _)) = &p;
        self.taken.insert(Arc::as_ptr(n) as usize);
        if let Pending::Bounded(n, _) = &p {
            self.cover.waiting.push(Arc::clone(n));
        }
        self.pending.push(p);
    }

    /// Pay what is pending in order, and return how much more the hits
    /// charged at their bounds were charged than their exact cost.
    fn settle(&mut self) -> Cost {
        let mut excess = Cost::default();
        for p in std::mem::take(&mut self.pending) {
            match p {
                Pending::Closed(n) => self.paid.mark(&n),
                Pending::Bounded(n, charged) => {
                    let (cost, counted) = self.paid.unpaid(&n);
                    for c in &counted {
                        self.paid.mark(c);
                    }
                    self.paid.mark(&n);
                    excess = add(excess, Cost { work: charged.work.saturating_sub(cost.work), bytes: charged.bytes.saturating_sub(cost.bytes) });
                }
            }
        }
        excess
    }
}

/// Work out the exact charge of every hit charged by bound so far.
fn settle() {
    let excess = LEDGER.with(|l| {
        let mut l = l.borrow_mut();
        if l.pending.is_empty() {
            return None;
        }
        Some(l.settle())
    });
    if let Some(excess) = excess {
        EXCESS.with(|e| e.set(add(e.get(), excess)));
    }
}

/// Take a shared answer whose cold walk is `node`: charge the questions in
/// it the query has not paid for, when that leaves the budget standing.
/// `false`: the asker walks it instead, and stops where a cold walk stops.
pub fn hit(node: Option<&Arc<CostNode>>) -> bool {
    take(node, false)
}

/// `hit`, charged whatever the budget says: an answer the query already holds.
pub fn reuse(node: Option<&Arc<CostNode>>) {
    take(node, true);
}

fn take(node: Option<&Arc<CostNode>>, forced: bool) -> bool {
    if !metering() {
        return true;
    }
    let Some(node) = node else { return true };
    TAKEN.with(|t| t.set(t.get() + 1));
    take_bounded(node, forced).unwrap_or_else(|| take_exact(Some(node), forced))
}

/// A hit decided without walking what this query paid: a node the query
/// has taken already costs nothing more, and one whose bound fits under
/// the limit on top of what the query has spent at most is charged the
/// bound, its exact charge left to `settle` (the decision is the exact
/// one's either way, since the exact charge is at most the bound). The
/// bound is `tight`, then the node's `whole` walk, worked out once for the
/// node's lifetime, then what it adds to everything the query's hits reach
/// (`ceiling`), which counts what two hits share once. `None`: none of them
/// settles it, so walk.
fn take_bounded(node: &Arc<CostNode>, forced: bool) -> Option<bool> {
    // Nothing fits a spent budget.
    if !forced && spent().is_some() {
        return Some(false);
    }
    let ptr = Arc::as_ptr(node) as usize;
    let repeat = LEDGER.with(|l| l.borrow().taken.contains(&ptr));
    let cost = if repeat {
        Cost::default()
    } else {
        let (spent, limit) = (upper(), limits());
        let bound = Some(node.tight()).filter(|&b| within(spent, b, limit)).or_else(|| Some(node.whole()).filter(|&w| within(spent, w, limit)))
            .or_else(|| Some(node.whole()).filter(|_| within(ceiling(Some(node)), Cost::default(), limit)))?;
        LEDGER.with(|l| l.borrow_mut().log(Pending::Bounded(Arc::clone(node), bound)));
        USED.with(|u| u.set(add(u.get(), bound)));
        HITS.with(|h| h.set(add(h.get(), bound)));
        bound
    };
    hand_over(node, cost);
    Some(true)
}

/// A hit charged by walking its graph: every bound charge before it is
/// settled, so the walk sees what is paid and the limit sees what is spent.
fn take_exact(node: Option<&Arc<CostNode>>, forced: bool) -> bool {
    settle();
    super::ghost_stats::count("budget.meter.exact");
    let Some(node) = node else { return true };
    let (cost, counted) = LEDGER.with(|l| l.borrow().paid.unpaid(node));
    if !forced && !affords(cost) {
        return false;
    }
    LEDGER.with(|l| {
        let mut l = l.borrow_mut();
        for n in &counted {
            l.paid.mark(n);
        }
        l.paid.mark(node);
        l.taken.insert(Arc::as_ptr(node) as usize);
        l.cover.waiting.push(Arc::clone(node));
    });
    HITS.with(|h| h.set(add(h.get(), cost)));
    charge(cost);
    hand_over(node, cost);
    true
}

/// The open frame was handed `node` at `cost`.
fn hand_over(node: &Arc<CostNode>, cost: Cost) {
    FRAMES.with(|f| {
        if let Some(frame) = f.borrow_mut().last_mut() {
            frame.beneath = add(frame.beneath, cost);
            frame.deps.push(Arc::clone(node));
        }
    });
}

/// What a shared answer carries to charge its askers: its cold walk, or
/// nothing when it was made outside any query.
pub type Charge = Option<Arc<CostNode>>;

#[cfg(test)]
mod tests {
    use super::*;

    /// A cost graph as deep as a long chase is charged and dropped without
    /// recursing: on a stack a few hundred recursive drops would overflow in a
    /// debug build, a 100k-deep chain is charged by a hit and then freed.
    #[test]
    fn a_deep_cost_chain_charges_and_drops_on_a_small_stack() {
        const DEPTH: usize = 100_000;
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let root = {
                    let _q = enter();
                    let mut frames: Vec<CostFrame> = (0..DEPTH)
                        .map(|_| {
                            let f = open_frame();
                            charge_work(1);
                            f
                        })
                        .collect();
                    let mut last = None;
                    while let Some(f) = frames.pop() {
                        last = f.close(frames.len() as u64, Walk::Whole);
                    }
                    last.expect("a metered frame closes to a node")
                };
                {
                    let _q = enter();
                    assert!(hit(Some(&root)));
                    assert_eq!(used().work, DEPTH as u64, "a hit charges the whole chain's cold walk");
                }
                drop(root);
            })
            .expect("spawn")
            .join()
            .expect("charging and dropping a deep chain must not overflow the stack");
    }

    /// A frame handed one answer twice depends on it once, and the cold-walk
    /// charge is what it was with the repeat.
    #[test]
    fn a_repeated_hit_is_one_dependency() {
        let child = {
            let _q = enter();
            let f = open_frame();
            charge_work(7);
            f.close(1, Walk::Whole).expect("metered")
        };
        let parent = {
            let _q = enter();
            let f = open_frame();
            assert!(hit(Some(&child)));
            assert!(hit(Some(&child)));
            reuse(Some(&child));
            assert_eq!(used().work, 7, "a node is paid once per query");
            f.close(2, Walk::Whole).expect("metered")
        };
        assert_eq!(parent.deps.len(), 1);
        let _q = enter();
        assert!(hit(Some(&parent)));
        assert_eq!(used().work, 7);
    }

    /// A diamond's bound counts its shared node once per path and its exact
    /// once: a hit is charged exactly whether the bound fits (settled after)
    /// or not (walked then), so where the bound alone would cut, it does not.
    #[test]
    fn a_hit_charges_its_exact_walk_whatever_its_bound() {
        let (shared, top) = {
            let _q = enter();
            let p = open_frame();
            let shared = {
                let c = open_frame();
                charge_work(10);
                c.close(1, Walk::Whole).expect("metered")
            };
            let arms: Vec<_> = (2..4)
                .map(|k| {
                    let f = open_frame();
                    assert!(hit(Some(&shared)));
                    f.close(k, Walk::Whole).expect("metered")
                })
                .collect();
            assert_eq!(used().work, 10, "the second arm is handed a node the query paid for");
            for a in &arms {
                assert!(hit(Some(a)));
            }
            (Arc::clone(&shared), p.close(9, Walk::Whole).expect("metered"))
        };
        assert_eq!(top.bound.work, 30, "the bound counts the shared node on each of its three paths");
        for (limit, path) in [(UNBOUNDED, "by bound"), (25, "by its whole walk")] {
            with_budgets(Budgets { work: limit, bytes: UNBOUNDED }, || {
                let _q = enter();
                assert!(hit(Some(&top)), "{path}: a cold walk costs 10, within {limit}");
                assert_eq!(used().work, 10, "{path}: the exact charge");
                assert!(spent().is_none());
            });
        }
        with_budgets(Budgets { work: 15, bytes: UNBOUNDED }, || {
            let _q = enter();
            assert!(hit(Some(&shared)));
            assert!(hit(Some(&top)), "by walk: all of it is paid but the root");
            assert_eq!(used().work, 10);
        });
        with_budgets(Budgets { work: 9, bytes: UNBOUNDED }, || {
            let _q = enter();
            assert!(!hit(Some(&top)), "past the limit the asker walks it instead");
            assert_eq!(used().work, 0);
        });
    }

    /// A replayed charge that fits under the upper count is decided, and a
    /// measured run is charged, without settling the hits taken by bound:
    /// the pending hit is still pending after both, and once it settles the
    /// query's spend is the exact walk plus the measured work.
    #[test]
    fn measuring_and_deciding_a_replay_leave_hits_by_bound_pending() {
        let top = {
            let _q = enter();
            let p = open_frame();
            let shared = {
                let c = open_frame();
                charge_work(10);
                c.close(1, Walk::Whole).expect("metered")
            };
            for k in 2..4 {
                let f = open_frame();
                assert!(hit(Some(&shared)));
                f.close(k, Walk::Whole).expect("metered");
            }
            p.close(9, Walk::Whole).expect("metered")
        };
        let pending = || LEDGER.with(|l| l.borrow().pending.len());
        with_budgets(Budgets { work: 1000, bytes: UNBOUNDED }, || {
            let _q = enter();
            assert!(hit(Some(&top)));
            let waiting = pending();
            assert!(waiting > 0, "a hit whose bound fits is charged by bound");
            assert!(affords(Cost { work: 5, bytes: 0 }));
            let ((), c) = measure(|| charge_work(5));
            assert_eq!(c, Cost { work: 5, bytes: 0 });
            assert_eq!(pending(), waiting, "neither settled the hit");
            assert_eq!(used().work, 15, "settled: the cold walk of 10 and the measured 5");
        });
        with_budgets(Budgets { work: 30, bytes: UNBOUNDED }, || {
            let _q = enter();
            assert!(hit(Some(&top)));
            assert!(affords(Cost { work: 15, bytes: 0 }), "past the bound of 30 but within the exact 10 + 15: settled, then decided");
            assert!(!affords(Cost { work: 21, bytes: 0 }));
        });
    }

    /// A node's cold walk is the frames its own run holds plus what its
    /// deps reach, each once: an answer one query closed earlier and handed
    /// back to a later frame of the same query lies outside that frame's
    /// run and counts once, and so does the answer two of another query's
    /// answers share.
    #[test]
    fn a_whole_walk_counts_each_node_once_across_runs_and_queries() {
        let (a, b) = {
            let _q = enter();
            let a = open_frame();
            let shared = {
                let f = open_frame();
                charge_work(10);
                f.close(1, Walk::Whole).expect("metered")
            };
            charge_work(1);
            let a = a.close(2, Walk::Whole).expect("metered");
            let b = open_frame();
            reuse(Some(&shared));
            charge_work(2);
            (a, b.close(3, Walk::Whole).expect("metered"))
        };
        assert_eq!(a.whole().work, 11);
        assert_eq!(b.whole().work, 12, "the shared answer closed before b opened, outside b's run");
        let top = {
            let _q = enter();
            let f = open_frame();
            assert!(hit(Some(&a)));
            assert!(hit(Some(&b)));
            charge_work(3);
            f.close(4, Walk::Whole).expect("metered")
        };
        assert_eq!(top.whole().work, 16, "3 + 1 + 10 + 2: the shared answer once");
        assert_eq!(top.runs().len(), 2, "the other query's frames are one run, this query's frame another");
    }

    /// Two hits sharing an answer are decided on what they reach together:
    /// their own bounds sum past the limit, and neither is walked.
    #[test]
    fn hits_that_overlap_are_decided_without_a_walk() {
        let (a, b) = {
            let _q = enter();
            let shared = open_frame();
            charge_work(10);
            let shared = shared.close(1, Walk::Whole).expect("metered");
            let arm = |key, own| {
                let f = open_frame();
                reuse(Some(&shared));
                charge_work(own);
                f.close(key, Walk::Whole).expect("metered")
            };
            (arm(2, 1), arm(3, 2))
        };
        with_budgets(Budgets { work: 15, bytes: UNBOUNDED }, || {
            let _q = enter();
            assert!(hit(Some(&a)));
            assert!(hit(Some(&b)), "11 and 12 apart, 13 together");
            charge_work(2);
            assert_eq!(LEDGER.with(|l| l.borrow().pending.len()), 2, "neither hit was settled");
            assert!(spent().is_none());
            assert_eq!(used().work, 15);
            assert!(!affords(Cost { work: 1, bytes: 0 }));
        });
    }

    /// An answer beneath a question another query's walk already paid is
    /// reached but not paid, so a later hit on it still pays: what the hits
    /// reach is an upper count of the whole query, never of one hit.
    #[test]
    fn an_answer_beneath_a_paid_question_is_still_owed() {
        let answered = |own: u64, dep: Option<&Arc<CostNode>>, key| {
            let _q = enter();
            let f = open_frame();
            reuse(dep);
            charge_work(own);
            f.close(key, Walk::Whole).expect("metered")
        };
        let once = answered(5, None, 1);
        let beneath = answered(20, None, 4);
        let again = answered(5, Some(&beneath), 1);
        let holder = answered(3, Some(&again), 2);
        for (limit, fits) in [(28, true), (27, false)] {
            with_budgets(Budgets { work: limit, bytes: UNBOUNDED }, || {
                let _q = enter();
                assert!(hit(Some(&once)));
                assert!(hit(Some(&holder)));
                assert_eq!(used().work, 8, "question 1 is paid, so its second answer is skipped with what lies beneath");
                assert_eq!(hit(Some(&beneath)), fits, "5 + 3 + 20 within {limit}");
            });
        }
    }

    /// A holder counts the whole graph an answer keeps alive, and a node two
    /// of its answers reach once.
    #[test]
    fn a_holder_counts_each_node_it_keeps_alive_once() {
        let (child, parent) = {
            let _q = enter();
            let p = open_frame();
            let c = open_frame();
            charge_work(1);
            let child = c.close(1, Walk::Whole).expect("metered");
            (child, p.close(2, Walk::Whole).expect("metered"))
        };
        let mut seen = HashSet::new();
        let whole = CostNode::graph_bytes(&parent, |p| seen.insert(p));
        assert_eq!(whole, parent.heap_bytes() + child.heap_bytes() + parent.log.heap_bytes(), "one query's log, counted once");
        assert_eq!(CostNode::graph_bytes(&child, |p| seen.insert(p)), 0, "already counted through the parent");
        assert_eq!(CostNode::graph_bytes(&child, |_| true), child.heap_bytes() + child.log.heap_bytes());
    }
}
