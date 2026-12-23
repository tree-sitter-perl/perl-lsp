//! What the open query was charged, and for which answers.
//!
//! Two counts bound a query's exact spend from above without walking a cost
//! graph: what it was charged (`upper`), and its own work plus everything its
//! hits reach (`ceiling`). They are right only while each hit is in both, in
//! the paid set's queue and in the open frame. So this module keeps all of
//! them private and `hit` is the one function that takes an answer.

use super::{add, Cost, CostNode, Fixed, Span, Walk, FRAMES, LOG};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::Arc;

thread_local! {
    static COUNTS: Cell<Counts> = const { Cell::new(Counts::ZERO) };
    static LEDGER: RefCell<Ledger> = RefCell::new(Ledger::default());
}

#[derive(Clone, Copy)]
struct Counts {
    /// What the query's own frames spent.
    own: Cost,
    /// What its hits were charged: exactly, or at a bound that cleared the
    /// limit.
    hits: Cost,
    /// How far the bounds settled so far overcharged.
    excess: Cost,
}

impl Counts {
    const ZERO: Counts = {
        let none = Cost { work: 0, bytes: 0 };
        Counts { own: none, hits: none, excess: none }
    };
}

fn count(f: impl FnOnce(&mut Counts)) {
    COUNTS.with(|c| {
        let mut now = c.get();
        f(&mut now);
        c.set(now);
    });
}

/// A top-level query opened: nothing charged yet.
pub(super) fn open() {
    COUNTS.with(|c| c.set(Counts::ZERO));
    LEDGER.with(|l| *l.borrow_mut() = Ledger::default());
}

/// The open query's ledger, put back when dropped.
pub(super) struct Aside(Counts, Ledger);

pub(super) fn set_aside() -> Aside {
    Aside(COUNTS.with(|c| c.replace(Counts::ZERO)), LEDGER.with(|l| std::mem::take(&mut *l.borrow_mut())))
}

impl Drop for Aside {
    fn drop(&mut self) {
        COUNTS.with(|c| c.set(self.0));
        LEDGER.with(|l| *l.borrow_mut() = std::mem::take(&mut self.1));
    }
}

/// The open query's own frame spent `c`.
pub(super) fn own(c: Cost) {
    count(|n| n.own = add(n.own, c));
}

/// A frame of the open query closed to `node`, which is paid from here on.
pub(super) fn closed(node: &Arc<CostNode>) {
    LEDGER.with(|l| l.borrow_mut().log(Pending::Closed(Arc::clone(node))));
}

/// A shared answer and what taking it is charged.
pub(super) enum Charged<'a> {
    /// At least its exact charge, which `settle` works out later.
    Bound(&'a Arc<CostNode>, Cost),
    /// What walking its graph found unpaid.
    Exact(Owed),
}

/// What a node costs on top of everything paid (`owed`).
pub(super) struct Owed {
    node: Arc<CostNode>,
    cost: Cost,
    nodes: Vec<Arc<CostNode>>,
    pub(super) fits: bool,
}

/// The exact charge of a hit on `node` now, every bound before it settled.
/// More than `room`, it is what was counted when that showed, and the rest of
/// the graph is not walked. A query near its limit is refused at answer after
/// answer, each time over most of the graph it cannot afford; and one that
/// has to take such an answer (a cut one) is spent whatever else it holds.
pub(super) fn owed(node: &Arc<CostNode>, room: impl Fn(Cost) -> bool) -> Owed {
    settle();
    let (cost, nodes) = LEDGER.with(|l| {
        let mut l = l.borrow_mut();
        let (cost, nodes) = l.paid.unpaid(node, &room);
        l.walked += nodes.len() as u64;
        (cost, nodes)
    });
    let fits = room(cost);
    Owed { node: Arc::clone(node), cost, nodes, fits }
}

/// Whether the query has walked more of its hits' graphs than it has done
/// work.
pub(super) fn overwalked() -> bool {
    LEDGER.with(|l| l.borrow().walked) > upper().work
}

/// Take `node` for nothing, when the query took or closed this very node
/// before.
pub(super) fn again(node: &Arc<CostNode>) -> bool {
    let taken = LEDGER.with(|l| l.borrow().taken.contains(&(Arc::as_ptr(node) as usize)));
    if taken {
        hand_over(node, Cost::default());
    }
    taken
}

/// The open query takes a shared answer it has not taken before.
pub(super) fn hit(charged: Charged) {
    let (node, cost) = LEDGER.with(|l| {
        let mut l = l.borrow_mut();
        let (node, cost) = match charged {
            Charged::Bound(node, cost) => {
                l.log(Pending::Bounded(Arc::clone(node), cost));
                (Arc::clone(node), cost)
            }
            Charged::Exact(Owed { node, cost, nodes, .. }) => {
                l.paid.pay(&node, &nodes);
                l.taken.insert(Arc::as_ptr(&node) as usize);
                (node, cost)
            }
        };
        l.cover.waiting.push(Arc::clone(&node));
        (node, cost)
    });
    count(|n| n.hits = add(n.hits, cost));
    hand_over(&node, cost);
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

/// What the open query (or the last one on this thread) spent, exactly:
/// what a hit charged by bound is settled first.
pub fn used() -> Cost {
    settle();
    upper()
}

/// What the meter was charged, a hit charged by bound counted at its bound:
/// the unit a frame's own cost is measured in, since its hits are taken out
/// at the same amounts.
pub(super) fn charged() -> Cost {
    let n = COUNTS.with(|c| c.get());
    add(n.own, n.hits)
}

/// At least what the query spent: exact once nothing is pending.
pub(super) fn upper() -> Cost {
    let (used, excess) = (charged(), COUNTS.with(|c| c.get()).excess);
    Cost { work: used.work.saturating_sub(excess.work), bytes: used.bytes.saturating_sub(excess.bytes) }
}

/// At least what the query spent, whatever is pending: its own frames, and
/// every node its hits reach counted once. The exact charge counts a subset
/// of those nodes (`Paid`'s key rule skips some), so this is never less, and
/// it is read off the nodes' runs without walking them. With `hit`, what it
/// would be with that answer taken too.
pub(super) fn ceiling(hit: Option<&CostNode>) -> Cost {
    let reached = LEDGER.with(|l| {
        let cover = &mut l.borrow_mut().cover;
        match hit {
            Some(n) => cover.total_with(n),
            None => cover.total(),
        }
    });
    add(COUNTS.with(|c| c.get()).own, reached)
}

/// Work out the exact charge of every hit charged by bound so far.
fn settle() {
    let excess = LEDGER.with(|l| {
        let mut l = l.borrow_mut();
        (!l.pending.is_empty()).then(|| l.settle())
    });
    if let Some(excess) = excess {
        count(|n| n.excess = add(n.excess, excess));
    }
}

/// How many nodes the open query counted to decide hits.
#[cfg(test)]
pub(super) fn walked() -> u64 {
    LEDGER.with(|l| l.borrow().walked)
}

/// How many closes and bounds wait to be settled.
#[cfg(test)]
pub(super) fn pending() -> usize {
    LEDGER.with(|l| l.borrow().pending.len())
}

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

    /// A hit on `node` paid for `counted`, which `unpaid` found.
    fn pay(&mut self, node: &Arc<CostNode>, counted: &[Arc<CostNode>]) {
        for n in counted {
            self.mark(n);
        }
        self.mark(node);
    }

    /// What `node` costs on top of what is paid, and the nodes that pays for,
    /// counted until it is more than `room` takes.
    fn unpaid(&self, node: &Arc<CostNode>, room: impl Fn(Cost) -> bool) -> (Cost, Vec<Arc<CostNode>>) {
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
            if !room(cost) {
                break;
            }
            stack.extend(n.deps.iter());
        }
        super::super::ghost_stats::count_by("budget.meter.walked", counted.len() as u64);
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
    /// Nodes counted to decide hits (`owed`).
    walked: u64,
}

enum Pending {
    /// A frame closed: its node is paid.
    Closed(Arc<CostNode>),
    /// A hit charged an upper bound on its exact charge.
    Bounded(Arc<CostNode>, Cost),
}

impl Ledger {
    fn log(&mut self, p: Pending) {
        let (Pending::Closed(n) | Pending::Bounded(n, _)) = &p;
        self.taken.insert(Arc::as_ptr(n) as usize);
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
                    let (cost, counted) = self.paid.unpaid(&n, |_| true);
                    self.paid.pay(&n, &counted);
                    excess = add(excess, Cost { work: charged.work.saturating_sub(cost.work), bytes: charged.bytes.saturating_sub(cost.bytes) });
                }
            }
        }
        excess
    }
}
