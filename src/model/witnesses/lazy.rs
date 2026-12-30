//! Lazy right sides (`docs/adr/lazy-right-sides.md`): a slot write's value
//! as a term, typed only when a read opens the slot.

use super::{ArgCount, CallArgs, CallDemand, ReadPoint, RightSides, WitnessAttachment};
use crate::model::file_analysis::InferredType;
use crate::solver::graph::Needs;

/// A slot write's right side under the binders of the query that laid it:
/// forcing it is the query the eager lay would have made, so a forced term
/// answers what laying eagerly would have. The binders travel with the term,
/// so a question asked under other binders lays another term.
#[derive(Debug, Clone, PartialEq)]
pub struct LazyRhs {
    /// The bag the write is in: only a chase over that bag, unchanged
    /// since, or over a copy the index has of its file, can force the term.
    pub bag: super::BagId,
    /// The file the bag is of, where its analysis knows it.
    pub file: Option<std::sync::Arc<std::path::Path>>,
    pub expr: WitnessAttachment,
    /// The element of the right side the slot takes (a list assignment's
    /// n-th value).
    pub slot: Option<u32>,
    pub point: Option<ReadPoint>,
    pub arity: ArgCount,
    pub demand: Option<CallDemand>,
    pub receiver: Option<InferredType>,
    pub args: CallArgs,
    /// The slot was handed to someone who may write to what it holds (an
    /// escape): the value is that of the right side, opened, once it is
    /// typed.
    pub opened: bool,
    /// The uses as a reference the slot has been past, a set as each is a
    /// meet: of what the right side types as, the values they die on are gone.
    pub admits: std::collections::BTreeSet<Needs>,
}

impl LazyRhs {
    /// What the term is told apart by, cheaply: everything but the
    /// arguments and the bag, which compare only on a tie.
    fn key(&self) -> (&WitnessAttachment, Option<u32>, Option<(tree_sitter::Point, Option<crate::model::file_analysis::Span>)>, ArgCount, Option<u8>, &Option<InferredType>, bool, &std::collections::BTreeSet<Needs>) {
        (
            &self.expr,
            self.slot,
            self.point.map(|p| (p.at, p.skips)),
            self.arity,
            self.demand.map(|d| d as u8),
            &self.receiver,
            self.opened,
            &self.admits,
        )
    }
}

impl Eq for LazyRhs {}

impl std::hash::Hash for LazyRhs {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Equal terms have equal keys, the opened mark aside: a term and the
        // same one opened stand at one place of a set (`RightSides`).
        (&self.expr, self.slot, self.point, self.arity, self.demand.map(|d| d as u8), &self.receiver, &self.args, &self.file, &self.admits).hash(state);
    }
}

impl PartialOrd for LazyRhs {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LazyRhs {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key()).then_with(|| self.args.cmp(&other.args)).then_with(|| self.bag.cmp(&other.bag))
    }
}

// A term never leaves the registry, so it is never stored. Inside a query
// the solver spells it (`file_analysis::opaque_text` reads the serde form) as an
// opaque atom: the term's number in this thread's table, which lives while
// a query does (`engine::Scope`), so a solved system hands the same term
// back. Anywhere else serializing one is a bug the encoder reports.
// A number is never handed out twice on a thread: the value stores a memo
// scope holds outlive the query, and an atom they keep must never name a
// later query's term.
#[cfg(test)]
thread_local! {
    /// The rows of the right sides typed on this thread, for a test that
    /// states which values a question looks at.
    pub(crate) static FORCED: std::cell::RefCell<std::collections::BTreeSet<usize>> = const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
}

thread_local! {
    static SPELLED: std::cell::RefCell<Spelled> = Default::default();
}

#[derive(Default)]
struct Spelled {
    depth: u32,
    /// The number of the first term in `terms`: every number below it
    /// named a term of a query that has closed.
    base: u64,
    terms: Vec<RightSides>,
    ids: std::collections::HashMap<RightSides, u64>,
}

/// A query opens: its terms may be spelled for the solver.
pub(crate) fn spelling_opens() {
    SPELLED.with(|s| s.borrow_mut().depth += 1);
}

/// A query closes; the outermost one forgets every term it spelled.
pub(crate) fn spelling_closes() {
    SPELLED.with(|s| {
        let mut s = s.borrow_mut();
        s.depth = s.depth.saturating_sub(1);
        if s.depth == 0 {
            s.base += s.terms.len() as u64;
            s.terms.clear();
            s.ids.clear();
        }
    });
}

impl serde::Serialize for RightSides {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        let id = SPELLED.with(|s| {
            let mut s = s.borrow_mut();
            if s.depth == 0 {
                return None;
            }
            if let Some(id) = s.ids.get(self) {
                return Some(*id);
            }
            let id = s.base + s.terms.len() as u64;
            s.terms.push(self.clone());
            s.ids.insert(self.clone(), id);
            Some(id)
        });
        match id {
            Some(id) => ser.serialize_u64(id),
            None => Err(serde::ser::Error::custom("a lazy right side never leaves the registry")),
        }
    }
}

impl<'de> serde::Deserialize<'de> for RightSides {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let id = <u64 as serde::Deserialize>::deserialize(de)?;
        SPELLED
            .with(|s| {
                let s = s.borrow();
                id.checked_sub(s.base).and_then(|i| s.terms.get(i as usize)).cloned()
            })
            .ok_or_else(|| serde::de::Error::custom("a lazy right side is never stored"))
    }
}
