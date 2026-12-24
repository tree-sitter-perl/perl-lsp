//! The questions open on this thread, and the lanes asked beneath them.
//!
//! A lane (`own_lane`) answers its question from nothing, so its answer is
//! the question's only where the open questions it was asked beneath play no
//! part in it. A walk in place that reaches one of them again closes a cycle
//! there; the lane would walk it afresh instead, and be cut somewhere else.
//! So a lane that enters a question open above it ends there and answers
//! nothing, live or by an answer it is handed (`docs/adr/answer-memo.md`
//! §Cut answers).

use super::{CostNode, Fixed, Runs, LOG, TICK};
use std::cell::RefCell;
use std::sync::Arc;

#[derive(Default)]
struct Open {
    /// Outermost first.
    questions: Vec<u64>,
    /// Where each open question first stands in `questions`.
    first: std::collections::HashMap<u64, usize, Fixed>,
    /// The lanes running, outermost first.
    lanes: Vec<Lane>,
    /// Where the outermost question a lane ended at stands, while it is open.
    ended_at: Option<usize>,
}

struct Lane {
    /// The questions open when it was asked: `questions[..beneath]`.
    beneath: usize,
    /// It entered one of them.
    ended: bool,
    /// What its hits were found to enter, so an answer they share is looked
    /// through once.
    looked: Runs,
}

thread_local! {
    static OPEN: RefCell<Open> = RefCell::new(Open::default());
}

/// A question held open until dropped.
pub struct OpenQuestion {
    at: usize,
    _not_send: std::marker::PhantomData<*const ()>,
}

/// The walk enters `question`, a cycle guard's own key for it.
pub fn open_question(question: u64) -> OpenQuestion {
    enters(question);
    LOG.with(|l| {
        if let Some(log) = l.borrow().as_ref() {
            log.entered(TICK.with(|t| t.replace(t.get() + 1)), question);
        }
    });
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let at = o.questions.len();
        o.questions.push(question);
        o.first.entry(question).or_insert(at);
        OpenQuestion { at, _not_send: std::marker::PhantomData }
    })
}

impl Drop for OpenQuestion {
    fn drop(&mut self) {
        OPEN.with(|o| {
            let mut o = o.borrow_mut();
            while o.questions.len() > self.at {
                let at = o.questions.len() - 1;
                let question = o.questions.pop().expect("longer than `at`");
                if o.first.get(&question) == Some(&at) {
                    o.first.remove(&question);
                }
                o.ended_at = o.ended_at.filter(|&ended| ended < at);
            }
        });
    }
}

/// The walk reaches `question` again without opening it, or is about to open
/// it: a lane asked beneath it ends.
fn enters(question: u64) {
    let above = OPEN.with(|o| {
        let o = o.borrow();
        let beneath = o.lanes.last()?.beneath;
        o.first.get(&question).copied().filter(|&at| at < beneath)
    });
    if let Some(at) = above {
        end_lanes_beneath(at);
    }
}

/// Every lane asked beneath the question at `at` ends here: the innermost is
/// stopped, and those around it are only unwinding, cut before they asked it.
fn end_lanes_beneath(at: usize) {
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        o.lanes.iter_mut().filter(|l| at < l.beneath).for_each(|l| l.ended = true);
        o.ended_at = Some(o.ended_at.map_or(at, |ended| ended.min(at)));
    });
    super::super::ghost_stats::count("budget.own_lane.ended");
    super::stop();
}

/// Run a lane; whether it ended at a question open above it.
pub(super) fn run<R>(f: impl FnOnce() -> R) -> (R, bool) {
    struct Close;
    impl Drop for Close {
        fn drop(&mut self) {
            OPEN.with(|o| o.borrow_mut().lanes.pop());
        }
    }
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let beneath = o.questions.len();
        o.lanes.push(Lane { beneath, ended: false, looked: Runs::default() });
    });
    let close = Close;
    let r = f();
    let ended = lane_ended();
    drop(close);
    (r, ended)
}

/// The lane this walk is on ended at a question open above it: its answer
/// goes unused, and its walk is only unwinding.
pub fn lane_ended() -> bool {
    OPEN.with(|o| o.borrow().lanes.last().is_some_and(|l| l.ended))
}

/// A lane asked here would end as the last one did: every question between
/// the one it ended at and the one it was asked for reaches the second, and
/// through it the first, so a lane for it would end there too. The walk is
/// only unwinding to the open question.
pub fn lane_would_end() -> bool {
    lane_ended() || OPEN.with(|o| o.borrow().ended_at.is_some())
}

/// The answer a hit would take entered a question the open lane was asked
/// beneath: the lane ends, as walking the answer would end it.
pub(super) fn ends_at_hit(node: &Arc<CostNode>) -> bool {
    let at = OPEN.with(|o| {
        let o = &mut *o.borrow_mut();
        let lane = o.lanes.last_mut()?;
        let (first, beneath) = (&o.first, lane.beneath);
        let mut found: Option<usize> = None;
        for run in node.runs().iter() {
            for (lo, hi) in lane.looked.gaps(run) {
                run.log.each_entered(lo, hi, |q| found = found.into_iter().chain(first.get(&q).copied().filter(|&at| at < beneath)).min());
            }
            lane.looked.lay(run);
        }
        found
    });
    at.inspect(|&at| end_lanes_beneath(at)).is_some()
}
