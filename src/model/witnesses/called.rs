//! What a call asks. A method may have others run in its place (`around`), so
//! the name a call gives is not yet what answers it. `Called` is the answer to
//! that lookup, and a question carries a call's arguments or their count only
//! once it holds one (`ReducerQuery::of_call`, `ReducerQuery::calling`): the
//! compiler refuses a call that did not say whether it is wrapped
//! (`docs/adr/calls-are-invokes.md`).

use super::*;

/// The callable a call runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Called(WitnessAttachment);

impl Called {
    /// What a call of `named` runs: the method with everything that wraps it
    /// on, where something does, else `named`.
    pub(crate) fn looked_up(bag: &WitnessBag, ctx: Option<&BagContext>, named: WitnessAttachment) -> Called {
        match registry::runs_wrapped(bag, ctx, &named) {
            Some((class, name)) => Called(WitnessAttachment::beneath(class, name, 0)),
            None => Called(named),
        }
    }

    /// `looked_up`, of a call a fact states and a reader in another file may
    /// ask: with the index withheld, what wraps it is left to that reader.
    pub(super) fn stated(bag: &WitnessBag, ctx: Option<&BagContext>, named: WitnessAttachment) -> Called {
        match &named {
            WitnessAttachment::Member { owner, name, aspect: MemberAspect::Returns, .. } if ctx.is_some_and(|c| c.index.holds_exits()) => {
                Called(WitnessAttachment::beneath(owner.clone(), name.clone(), 0))
            }
            _ => Called::looked_up(bag, ctx, named),
        }
    }

    /// `declared` itself, whatever wraps it: for a reader of what that one
    /// body gives, never for a call the source makes.
    pub(crate) fn unwrapped(declared: WitnessAttachment) -> Called {
        Called(declared)
    }

    pub(super) fn into_attachment(self) -> WitnessAttachment {
        self.0
    }

    pub(crate) fn attachment(&self) -> &WitnessAttachment {
        &self.0
    }

    /// Where to ask how the call ends; `None` for a wrapped one, which may
    /// end any way.
    // TODO(wrapped-ends): a call of a wrapped method ends as the callable run
    // in its place does, with each call of the original it is handed ending as
    // what is beneath.
    pub(super) fn ends(&self) -> Option<WitnessAttachment> {
        match &self.0 {
            WitnessAttachment::Symbol(sid) => Some(WitnessAttachment::SymbolEffects(*sid)),
            WitnessAttachment::Member { owner, name, aspect: MemberAspect::Returns, .. } => Some(WitnessAttachment::effects_of(owner.clone(), name.clone())),
            _ => None,
        }
    }
}
