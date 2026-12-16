//! Lazy right sides (`docs/adr/lazy-right-sides.md`): a slot write's value
//! as a term, typed only when a read opens the slot.

use super::{CallArgs, CallDemand, ReadPoint, WitnessAttachment};
use crate::model::file_analysis::InferredType;

/// A slot write's right side under the binders of the query that laid it:
/// forcing it is the query the eager lay would have made, so a forced term
/// answers what laying eagerly would have. The binders travel with the term,
/// so a question asked under other binders lays another term.
#[derive(Debug, Clone, PartialEq)]
pub struct LazyRhs {
    /// The bag the write is in (its address and generation): only a chase
    /// over that bag, unchanged since, can force the term.
    pub bag: (usize, u64),
    pub expr: WitnessAttachment,
    /// The element of the right side the slot takes (a list assignment's
    /// n-th value).
    pub slot: Option<i32>,
    pub point: Option<ReadPoint>,
    pub arity: Option<u32>,
    pub demand: Option<CallDemand>,
    pub receiver: Option<InferredType>,
    pub args: CallArgs,
}

impl LazyRhs {
    /// What the term is told apart by, cheaply: everything but the
    /// arguments, which compare only on a tie.
    fn key(&self) -> ((usize, u64), &WitnessAttachment, Option<i32>, Option<(tree_sitter::Point, Option<crate::model::file_analysis::Span>)>, Option<u32>, Option<u8>, &Option<InferredType>) {
        (
            self.bag,
            &self.expr,
            self.slot,
            self.point.map(|p| (p.at, p.skips)),
            self.arity,
            self.demand.map(|d| d as u8),
            &self.receiver,
        )
    }
}

impl Eq for LazyRhs {}

impl std::hash::Hash for LazyRhs {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Equal terms have equal keys; the arguments only refine equality.
        self.key().hash(state);
    }
}

impl PartialOrd for LazyRhs {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LazyRhs {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key()).then_with(|| {
            if self.args == other.args {
                std::cmp::Ordering::Equal
            } else {
                format!("{:?}", self.args).cmp(&format!("{:?}", other.args))
            }
        })
    }
}

// A term never leaves the registry, so it is never stored: serializing one
// is a bug the encoder reports, never a value it writes.
impl serde::Serialize for LazyRhs {
    fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("a lazy right side never leaves the registry"))
    }
}

impl<'de> serde::Deserialize<'de> for LazyRhs {
    fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(serde::de::Error::custom("a lazy right side is never stored"))
    }
}
