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

mod lanes;
mod ledger;
pub use lanes::{lane_ended, lane_would_end, open_question};
pub use ledger::used;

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
    static STARTED: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    static CUT_AT: Cell<Option<std::time::Duration>> = const { Cell::new(None) };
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
    /// (tick a question was entered at, the question): what a walk entered
    /// is the one run of ticks its frame spanned, as what it cost is.
    entries: std::sync::RwLock<Vec<(u64, u64)>>,
}

impl OriginLog {
    fn new(id: u64) -> Arc<OriginLog> {
        Arc::new(OriginLog { id, closes: Default::default(), entries: Default::default() })
    }

    fn heap_bytes(&self) -> usize {
        std::mem::size_of::<OriginLog>()
            + self.closes.read().unwrap_or_else(|e| e.into_inner()).capacity() * std::mem::size_of::<(u64, Cost)>()
            + self.entries.read().unwrap_or_else(|e| e.into_inner()).capacity() * std::mem::size_of::<(u64, u64)>()
    }

    fn entered(&self, tick: u64, question: u64) {
        self.entries.write().unwrap_or_else(|e| e.into_inner()).push((tick, question));
    }

    /// Every question entered at a tick in `lo..=hi`.
    fn each_entered(&self, lo: u64, hi: u64, mut f: impl FnMut(u64)) {
        let entries = self.entries.read().unwrap_or_else(|e| e.into_inner());
        let from = entries.partition_point(|&(t, _)| t < lo);
        entries[from..].iter().take_while(|&&(t, _)| t <= hi).for_each(|&(_, q)| f(q));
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

/// Runs of ticks already counted or looked through, per query and disjoint:
/// start to end.
#[derive(Default)]
struct Runs(std::collections::HashMap<u64, std::collections::BTreeMap<u64, u64>, Fixed>);

impl Runs {
    /// The parts of `s` laid already.
    fn held<'a>(&'a self, s: &'a Span) -> impl Iterator<Item = (u64, u64)> + 'a {
        let runs = self.0.get(&s.log.id).into_iter();
        runs.flat_map(|runs| runs.range(..=s.hi).rev().take_while(|&(_, &hi)| hi >= s.lo).map(|(&lo, &hi)| (lo.max(s.lo), hi.min(s.hi))))
    }

    /// The parts of `s` not laid yet.
    fn gaps(&self, s: &Span) -> Vec<(u64, u64)> {
        let mut gaps = Vec::new();
        // Latest first, as `held` answers.
        let mut end = Some(s.hi);
        for (lo, hi) in self.held(s) {
            gaps.extend(end.filter(|&end| hi < end).map(|end| (hi + 1, end)));
            end = lo.checked_sub(1);
        }
        gaps.extend(end.filter(|&end| s.lo <= end).map(|end| (s.lo, end)));
        gaps
    }

    fn lay(&mut self, s: &Span) {
        let runs = self.0.entry(s.log.id).or_default();
        let (mut lo, mut hi) = (s.lo, s.hi);
        while let Some((&l, &h)) = runs.range(..=hi).next_back().filter(|&(_, &h)| h >= lo) {
            runs.remove(&l);
            (lo, hi) = (lo.min(l), hi.max(h));
        }
        runs.insert(lo, hi);
    }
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
            SPENT.with(|s| s.set(None));
            FRAMES.with(|f| f.borrow_mut().clear());
            ledger::open();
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

pub fn charge_work(n: u64) {
    charge(Cost { work: n, bytes: 0 });
}

pub fn charge_bytes(n: u64) {
    charge(Cost { work: 0, bytes: n });
}

pub fn charge(c: Cost) {
    // Work a memo hit saved is `reuse`'s, never counted here.
    super::ghost_stats::count_by("work.steps", c.work);
    super::ghost_stats::count_by("work.bytes", c.bytes);
    if !metering() {
        return;
    }
    ledger::own(c);
    stop_past_limit();
}

/// Cut the open query once it is past its limit: every charge that can take
/// it there ends here.
fn stop_past_limit() {
    if SPENT.with(|s| s.get()).is_some() {
        return;
    }
    let limit = limits();
    if within(ledger::upper(), Cost::default(), limit) {
        return;
    }
    if within(ledger::ceiling(None), Cost::default(), limit) {
        return;
    }
    // Past the limit on both upper counts: settle the hits, and decide on
    // what the query exactly spent.
    let now = used();
    let lane = if now.work > limit.work {
        Lane::Work
    } else if now.bytes > limit.bytes {
        Lane::Bytes
    } else {
        return;
    };
    cut_at(lane);
}

/// Cut the open query though its meters stand.
fn stop() {
    if SPENT.with(|s| s.get()).is_none() {
        cut_at(Lane::Work);
    }
}

fn cut_at(lane: Lane) {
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
    spent().is_none() && (within(ledger::upper(), c, limits()) || within(ledger::ceiling(None), c, limits()) || within(used(), c, limits()))
}

/// `f`'s result and what it charged the meter. `f` takes no shared answer
/// (`hit`, `reuse`), so everything it charged went to the meter at its
/// exact amount, and the difference in the charged count is exact without
/// settling the hits taken before it, which would walk the graph of every
/// hit pending at each measurement, near the limit or not.
pub fn measure<R>(f: impl FnOnce() -> R) -> (R, Cost) {
    let (before, taken) = (ledger::charged(), TAKEN.with(|t| t.get()));
    let r = f();
    let after = ledger::charged();
    debug_assert_eq!(TAKEN.with(|t| t.get()), taken, "a measured run took a shared answer, so its charge counts that hit at its bound");
    (r, Cost { work: after.work.saturating_sub(before.work), bytes: after.bytes.saturating_sub(before.bytes) })
}

/// Run `f` with this thread's queries under `b`: the seam tests use to
/// tune a budget without moving the process's.
#[cfg(test)]
pub fn with_budgets<R>(b: Budgets, f: impl FnOnce() -> R) -> R {
    let _under = super::hold::hold(&OVERRIDE, Some(b));
    f()
}

/// What one question cost on a lane of its own (`own_lane`).
pub struct OwnLane<R> {
    pub value: R,
    /// The lane ran out: the answer is the question's under `limits`.
    pub cut: bool,
    /// It ended at a question open above it (`lanes`): no answer at all.
    pub ended: bool,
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
        started: Option<std::time::Instant>,
        cut_at: Option<std::time::Duration>,
        spent: Option<Lane>,
        log: Option<Arc<OriginLog>>,
        tick: u64,
    }
    impl Drop for Saved {
        fn drop(&mut self) {
            DEPTH.with(|d| d.set(self.depth));
            LIMIT.with(|l| l.set(self.limit));
            FRAMES.with(|f| *f.borrow_mut() = std::mem::take(&mut self.frames));
            STARTED.with(|t| t.set(self.started));
            CUT_AT.with(|c| c.set(self.cut_at));
            SPENT.with(|s| s.set(self.spent));
            LOG.with(|l| *l.borrow_mut() = self.log.take());
            TICK.with(|t| t.set(self.tick));
        }
    }
    let limit = limits();
    let lane = {
        let _ledger = ledger::set_aside();
        let _saved = Saved {
            depth: DEPTH.with(|d| d.replace(0)),
            limit,
            frames: FRAMES.with(|f| std::mem::take(&mut *f.borrow_mut())),
            started: STARTED.with(|t| t.get()),
            cut_at: CUT_AT.with(|c| c.get()),
            spent: SPENT.with(|s| s.get()),
            log: LOG.with(|l| l.borrow_mut().take()),
            tick: TICK.with(|t| t.get()),
        };
        let guard = enter();
        LIMIT.with(|l| l.set(limit));
        let frame = open_frame();
        let (value, ended) = lanes::run(f);
        // A lane's answer is filed for every asker under its limits.
        let node = frame.close(key, Walk::Whole);
        let lane = OwnLane { value, ended, cut: SPENT.with(|s| s.get()).is_some(), node };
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
        let path = super::settings::Instrument::BudgetTrace.path()?;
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
    let start = ledger::charged();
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
        let now = ledger::charged();
        let total = Cost { work: now.work.saturating_sub(frame.start.work), bytes: now.bytes.saturating_sub(frame.start.bytes) };
        let own = Cost { work: total.work.saturating_sub(frame.beneath.work), bytes: total.bytes.saturating_sub(frame.beneath.bytes) };
        let bound = frame.deps.nodes.iter().fold(own, |b, d| add(b, d.tight()));
        let t1 = TICK.with(|t| t.replace(t.get() + 1));
        let log = LOG.with(|l| l.borrow().clone()).expect("a metered frame belongs to a query, which opened a log");
        log.record(t1, own);
        let node = Arc::new(CostNode { key, walk, own, bound, whole: Default::default(), deps: frame.deps.nodes.into_boxed_slice(), log, t0: frame.t0, t1, reach: Default::default() });
        ledger::closed(&node);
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

/// Take a shared answer whose cold walk is `node`: charge the questions in
/// it the query has not paid for, when that leaves the budget standing.
/// `false`: the asker walks it instead, and stops where a cold walk stops.
pub fn hit(node: Option<&Arc<CostNode>>) -> bool {
    !node.is_some_and(|n| metering() && lanes::ends_at_hit(n)) && take(node, false)
}

/// `hit` on an answer a lane was cut in. The query is cut in it, whatever its
/// meters read: the walk passes the limit from nothing, and what the query has
/// paid of it is part of what the query has spent, so walking the rest passes
/// it too.
pub fn hit_cut(node: Option<&Arc<CostNode>>) -> bool {
    let Some(node) = node.filter(|_| metering()) else { return true };
    if lanes::ends_at_hit(node) {
        return false;
    }
    reuse(Some(node));
    stop();
    true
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
    take_bounded(node, forced).unwrap_or_else(|| take_exact(node, forced))
}

/// A hit decided without walking what this query paid: a node the query
/// has taken already costs nothing more, and one whose bound fits under
/// the limit on top of what the query has spent at most is charged the
/// bound, its exact charge left to `settle` (the decision is the exact
/// one's either way, since the exact charge is at most the bound). The
/// bound is `tight`, then the node's `whole` walk, worked out once for the
/// node's lifetime, then what it adds to everything the query's hits reach
/// (`ledger::ceiling`), which counts what two hits share once. `None`: none of them
/// settles it, so walk.
fn take_bounded(node: &Arc<CostNode>, forced: bool) -> Option<bool> {
    // Nothing fits a spent budget.
    if !forced && spent().is_some() {
        return Some(false);
    }
    if ledger::again(node) {
        return Some(true);
    }
    let (spent, limit) = (ledger::upper(), limits());
    let bound = Some(node.tight()).filter(|&b| within(spent, b, limit)).or_else(|| Some(node.whole()).filter(|&w| within(spent, w, limit)))
        .or_else(|| Some(node.whole()).filter(|_| within(ledger::ceiling(Some(node)), Cost::default(), limit)))?;
    ledger::hit(ledger::Charged::Bound(node, bound));
    Some(true)
}

/// A hit charged by walking its graph.
///
/// A query just short of its limit is refused at one answer after another,
/// and each refusal walks as many nodes as there is budget left. So the walks
/// are held to the query's own work: past it, an answer is refused unwalked.
/// That costs time and never an answer, since the asker then walks the
/// question itself and stops where a cold walk stops.
fn take_exact(node: &Arc<CostNode>, forced: bool) -> bool {
    super::ghost_stats::count("budget.meter.exact");
    if !forced && ledger::overwalked() {
        super::ghost_stats::count("budget.meter.overwalked");
        return false;
    }
    // Settled before the walk, so what is spent is exact and does not move
    // under it.
    let (used, limit) = (used(), limits());
    if !forced && spent().is_some() {
        return false;
    }
    let owed = ledger::owed(node, |c| within(used, c, limit));
    if !forced && !owed.fits {
        return false;
    }
    ledger::hit(ledger::Charged::Exact(owed));
    stop_past_limit();
    true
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
        let pending = ledger::pending;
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
            assert_eq!(ledger::pending(), 2, "neither hit was settled");
            assert!(spent().is_none());
            assert_eq!(used().work, 15);
            assert!(!affords(Cost { work: 1, bytes: 0 }));
        });
    }

    /// An answer that costs more than is left is refused, or spends the query
    /// that has to take it, once the walk of its graph has counted more than
    /// is left, whatever lies beyond.
    #[test]
    fn an_answer_past_the_budget_is_not_walked_to_its_end() {
        let row = {
            let _q = enter();
            let top = open_frame();
            for key in 0..1_000 {
                let f = open_frame();
                charge_work(1);
                f.close(key, Walk::Whole);
            }
            top.close(1_000, Walk::Whole).expect("metered")
        };
        with_budgets(Budgets { work: 10, bytes: UNBOUNDED }, || {
            let _q = enter();
            let counted = Cell::new(0);
            let owed = ledger::owed(&row, |c| {
                counted.set(counted.get() + 1);
                c.work <= 10
            });
            assert!(!owed.fits);
            assert!(counted.get() < 20, "{} nodes counted for 10 units of room", counted.get());
            assert!(!hit(Some(&row)));
            assert!(spent().is_none(), "refused, not charged");
            reuse(Some(&row));
            assert_eq!(spent(), Some(Lane::Work));
            assert_eq!(used().work, 11, "counted until it was past the limit");
        });
    }

    /// Answers a query cannot afford, asked over and over: the walks that say
    /// so stop at the work it has done.
    #[test]
    fn a_query_short_of_its_limit_does_not_walk_every_answer_it_is_refused() {
        let row = |keys: std::ops::Range<u64>| {
            let _q = enter();
            let top = open_frame();
            for key in keys {
                let f = open_frame();
                charge_work(1);
                f.close(key, Walk::Whole);
            }
            top.close(u64::MAX, Walk::Whole).expect("metered")
        };
        let rows: Vec<_> = (0..200).map(|i| row(i * 1_000..(i + 1) * 1_000)).collect();
        with_budgets(Budgets { work: 1_000, bytes: UNBOUNDED }, || {
            let _q = enter();
            charge_work(500);
            for row in &rows {
                assert!(!hit(Some(row)));
            }
            assert!(ledger::walked() <= 1_100, "{} nodes walked for 500 units of work", ledger::walked());
            assert!(spent().is_none());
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

    /// An answer a lane was cut in cuts whoever takes it, room left or not.
    #[test]
    fn a_cut_answer_cuts_its_reader() {
        let cut = {
            let _q = enter();
            let f = open_frame();
            charge_work(10);
            f.close(1, Walk::Assumed).expect("metered")
        };
        with_budgets(Budgets { work: 12, bytes: UNBOUNDED }, || {
            let _q = enter();
            assert!(spent().is_none());
            assert!(hit_cut(Some(&cut)));
            assert!(spent().is_some(), "whoever reads a cut answer is cut in it");
        });
    }

    /// A lane that enters a question open above it ends there, live or by the
    /// answer a hit hands it; one that enters none answers.
    #[test]
    fn a_lane_ends_at_a_question_open_above_it() {
        let reaches = {
            let _q = enter();
            let f = open_frame();
            let _inner = open_question(7);
            f.close(1, Walk::Whole).expect("metered")
        };
        let _q = enter();
        let _above = open_question(7);
        assert!(own_lane(2, || drop(open_question(7))).ended);
        assert!(lane_would_end(), "so would one asked anywhere beneath that question");
        assert!(own_lane(2, || assert!(!hit(Some(&reaches)))).ended);
        assert!(!own_lane(2, || drop(open_question(8))).ended);
        assert!(spent().is_none(), "a lane that ends is no spend of its asker's");
        drop(_above);
        assert!(!lane_would_end());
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
