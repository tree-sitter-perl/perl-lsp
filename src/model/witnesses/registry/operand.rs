//! What a value read to compute with is: finished, or still waited for.
//!
//! A value the solver holds by name (`InferredType::Pending`) has no shape
//! yet. Asked "are you a hash" it can only say no, where the answer is "not
//! yet", and what it would have brought is lost (`bless { @_ }, $class`, read
//! with no caller in hand). So an operand is handed out as one of the two,
//! and whoever wants its shape says what it does with each
//! (`docs/adr/stored-equations.md` §A value still waited for; Lean
//! `HalfKnown.lean`: `fill_then`, `early_shape_wrong`).

use std::sync::Arc;

use super::super::reducers::ReducedValue;
use super::super::solver::engine::{self, AuxOp};
use super::super::types::Ends;
use crate::model::file_analysis::InferredType;

/// What a chase answered. The engine asks itself for every value it computes
/// with, and any of them may still be waited for, so the answer comes back
/// sealed: whoever wants its shape opens it as an [`Operand`] and says what
/// it does with each case, and whoever only passes it on says that.
#[must_use]
pub(in crate::model::witnesses) struct Read(Arc<ReducedValue>);

impl Read {
    pub(super) fn of(v: Arc<ReducedValue>) -> Read {
        Read(v)
    }

    /// The value, to look at.
    pub(super) fn operand(&self) -> Option<Operand> {
        self.handed_on().map(Operand::of)
    }

    /// The value, to pass on as it is ([`Operand::handed_on`]).
    pub(super) fn handed_on(&self) -> Option<InferredType> {
        match &*self.0 {
            ReducedValue::Type(t) => Some(t.clone()),
            ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// How what was asked about ends.
    pub(super) fn ends(&self) -> Option<Ends> {
        match &*self.0 {
            ReducedValue::Effects(e) => Some(*e),
            ReducedValue::Type(_) | ReducedValue::None => None,
        }
    }

    /// The answer as it was filed: for a frame that answers with it, or that
    /// keeps it. Nothing is read off its shape but the names it holds.
    pub(in crate::model::witnesses) fn filed(self) -> Arc<ReducedValue> {
        self.0
    }
}

pub(super) enum Operand {
    /// What the value itself is, is settled. A part of it may still be
    /// waited for.
    Known(InferredType),
    Waits(Waiting),
}

/// A value that is, or may be, one the solver still holds by name.
pub(super) struct Waiting(InferredType);

impl Operand {
    pub(super) fn of(t: InferredType) -> Operand {
        match engine::may_be_unsolved(&t) {
            true => Operand::Waits(Waiting(t)),
            false => Operand::Known(t),
        }
    }

    /// The value to hand on as it is: to a call it is passed to, a term it is
    /// part of, or a read that holds itself (`read_step`). Whoever takes it so
    /// reads nothing off its shape.
    pub(super) fn handed_on(self) -> InferredType {
        match self {
            Operand::Known(t) | Operand::Waits(Waiting(t)) => t,
        }
    }
}

impl Waiting {
    /// `on` with this value among what `op` waits for: done once both are
    /// known, on the finished value.
    pub(super) fn then(self, on: InferredType, op: impl FnOnce(InferredType) -> AuxOp) -> InferredType {
        engine::mint_aux(on, op(self.0))
    }

    /// The arms known now: what the value may be, whatever else it turns out
    /// to be.
    pub(super) fn known_arms(&self) -> impl Iterator<Item = &InferredType> {
        self.0.receiver_arms().into_iter().filter(|a| !a.is_pending())
    }

    /// Whether an open system of this query holds it: an operation on it is
    /// a term of that system.
    pub(super) fn is_solved_here(&self) -> bool {
        self.0.receiver_arms().iter().any(|a| a.without_hope().is_pending() && a.passes_named().into_iter().any(engine::solves))
    }

    pub(super) fn term(&self) -> &InferredType {
        &self.0
    }
}
