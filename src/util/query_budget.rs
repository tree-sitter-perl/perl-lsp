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
use std::hash::BuildHasherDefault;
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
    static LIMIT: Cell<Budgets> = const { Cell::new(Budgets { work: DEFAULT_WORK, bytes: DEFAULT_BYTES }) };
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    static PAID: RefCell<Paid> = RefCell::new(Paid::default());
    /// The top-level query the open frames belong to (`CostNode::origin`).
    static ORIGIN: Cell<u64> = const { Cell::new(0) };
    static STARTED: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    static CUT_AT: Cell<Option<std::time::Duration>> = const { Cell::new(None) };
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
            FRAMES.with(|f| f.borrow_mut().clear());
            PAID.with(|p| p.borrow_mut().clear());
            ORIGIN.with(|o| o.set(NEXT_ORIGIN.fetch_add(1, Ordering::Relaxed)));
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
            FRAMES.with(|f| f.borrow_mut().clear());
            PAID.with(|p| p.borrow_mut().clear());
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
    if let Some(t) = STARTED.with(|t| t.get()) {
        CUT_AT.with(|c| c.set(Some(t.elapsed())));
    }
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
    /// The top-level query that walked it.
    origin: u64,
    own: Cost,
    deps: Box<[Arc<CostNode>]>,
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
    /// The node itself and its edges. What lies beneath is the deps' own:
    /// a node shared by many answers is charged where it is held, not once
    /// per answer reaching it.
    pub fn heap_bytes(&self) -> usize {
        std::mem::size_of::<CostNode>() + std::mem::size_of_val(&*self.deps)
    }

    /// The bytes of the graph this node keeps alive that `first` has not
    /// seen: every node reachable from it whose address `first` claims, with
    /// its edges. A holder outliving the frames that made the graph (the
    /// sweep tier, the overlay) passes one `first` across its entries and so
    /// counts each node once however many answers reach it; a node `first`
    /// declines is skipped with what lies beneath it, which the entry that
    /// claimed it already counted.
    pub fn graph_bytes(node: &Arc<CostNode>, mut first: impl FnMut(usize) -> bool) -> usize {
        let mut bytes = 0usize;
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if !first(Arc::as_ptr(n) as usize) {
                continue;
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
        f.debug_struct("CostNode").field("key", &self.key).field("origin", &self.origin).field("own", &self.own).field("deps", &self.deps.len()).finish()
    }
}

struct Frame {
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
pub struct CostFrame {
    depth: Option<usize>,
}

pub fn open_frame() -> CostFrame {
    if !metering() {
        return CostFrame { depth: None };
    }
    let start = used();
    let depth = FRAMES.with(|f| {
        let mut f = f.borrow_mut();
        f.push(Frame { start, beneath: Cost::default(), deps: Deps::default() });
        f.len() - 1
    });
    CostFrame { depth: Some(depth) }
}

impl CostFrame {
    /// The frame answered `key`: its node, which the answer is shared with.
    pub fn close(mut self, key: u64) -> Option<Arc<CostNode>> {
        let depth = self.depth.take()?;
        let frame = pop_to(depth)?;
        let total = Cost::since(frame.start);
        let own = Cost { work: total.work.saturating_sub(frame.beneath.work), bytes: total.bytes.saturating_sub(frame.beneath.bytes) };
        let node = Arc::new(CostNode { key, origin: ORIGIN.with(|o| o.get()), own, deps: frame.deps.nodes.into_boxed_slice() });
        PAID.with(|p| p.borrow_mut().mark(&node));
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

type Fixed = BuildHasherDefault<std::collections::hash_map::DefaultHasher>;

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
    fn clear(&mut self) {
        *self = Paid::default();
    }

    fn holds(&self, n: &Arc<CostNode>) -> bool {
        self.nodes.contains(&(Arc::as_ptr(n) as usize)) || self.keys.get(&n.key).is_some_and(|&o| o != n.origin)
    }

    fn mark(&mut self, n: &Arc<CostNode>) {
        if self.nodes.insert(Arc::as_ptr(n) as usize) {
            self.held.push(Arc::clone(n));
        }
        let o = self.keys.entry(n.key).or_insert(n.origin);
        if *o != n.origin {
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

/// `PERL_LSP_BUDGET_COLD=1`: every query walks cold — a shared answer is
/// taken only when this query made it — so its meter reads what a hit on
/// its answers is meant to charge. The check of the charging, not a mode.
fn cold() -> bool {
    static COLD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *COLD.get_or_init(|| std::env::var_os("PERL_LSP_BUDGET_COLD").is_some())
}

fn take(node: Option<&Arc<CostNode>>, forced: bool) -> bool {
    if !forced && metering() && cold() && !node.is_some_and(|n| PAID.with(|p| p.borrow().holds(n))) {
        return false;
    }
    let Some(node) = node.filter(|_| metering()) else { return true };
    let (cost, counted) = PAID.with(|p| p.borrow().unpaid(node));
    if !forced && !affords(cost) {
        return false;
    }
    PAID.with(|p| {
        let mut p = p.borrow_mut();
        for n in &counted {
            p.mark(n);
        }
        p.mark(node);
    });
    charge(cost);
    FRAMES.with(|f| {
        if let Some(frame) = f.borrow_mut().last_mut() {
            frame.beneath = add(frame.beneath, cost);
            frame.deps.push(Arc::clone(node));
        }
    });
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
                        last = f.close(frames.len() as u64);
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
            f.close(1).expect("metered")
        };
        let parent = {
            let _q = enter();
            let f = open_frame();
            assert!(hit(Some(&child)));
            assert!(hit(Some(&child)));
            reuse(Some(&child));
            assert_eq!(used().work, 7, "a node is paid once per query");
            f.close(2).expect("metered")
        };
        assert_eq!(parent.deps.len(), 1);
        let _q = enter();
        assert!(hit(Some(&parent)));
        assert_eq!(used().work, 7);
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
            let child = c.close(1).expect("metered");
            (child, p.close(2).expect("metered"))
        };
        let mut seen = HashSet::new();
        let whole = CostNode::graph_bytes(&parent, |p| seen.insert(p));
        assert_eq!(whole, parent.heap_bytes() + child.heap_bytes());
        assert_eq!(CostNode::graph_bytes(&child, |p| seen.insert(p)), 0, "already counted through the parent");
        assert_eq!(CostNode::graph_bytes(&child, |_| true), child.heap_bytes());
    }
}
