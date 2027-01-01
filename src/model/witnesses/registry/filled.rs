//! What a callable declares it returns, with what that leaves out read off
//! what its body gives ([`ReturnExpr::Filled`], `docs/adr/declared-bounds.md`
//! §"Declared returns").

use super::super::reducers::{class_order, eval_return_expr, Handed, PassedArgs};
use super::super::solver::engine as eng;
use super::super::{ArgCount, ReturnExpr, WitnessBag};
use super::{hold_exit, QueryState, ReducerQuery, ReducerRegistry};
use crate::model::file_analysis::{ClassTable, EngineKinds, InferredType};
use crate::solver::value::questions::left_out::{FilledIn, FillsIn, TakesArguments};

/// Classes and objects as the query `q` reads them.
struct ByQuery<'a, 'q> {
    registry: &'a ReducerRegistry,
    bag: &'a WitnessBag,
    q: &'a ReducerQuery<'q>,
    state: &'a mut QueryState,
}

impl TakesArguments for ReducerQuery<'_> {
    fn takes_arguments(&self, class: &str) -> Option<bool> {
        let Some(ctx) = self.context else { return Some(false) };
        let takes = !ctx.template_params(class).is_empty();
        let elsewhere = ctx.index.holds_exits() && ctx.symbols.types_named(class).next().is_none();
        (takes || !elsewhere).then_some(takes)
    }
}

impl TakesArguments for ByQuery<'_, '_> {
    fn takes_arguments(&self, class: &str) -> Option<bool> {
        self.q.takes_arguments(class)
    }
}

impl FillsIn<EngineKinds> for ByQuery<'_, '_> {
    fn seen_as(&mut self, object: InferredType, class: &str) -> Option<InferredType> {
        self.registry.as_class(self.bag, self.q, self.state, object, class)
    }

    fn comes_round(&self, unknown: u32) -> bool {
        eng::frame_open(unknown)
    }
}

impl ReducerRegistry {
    /// `says`, what it leaves out read off `body`, which is read only where
    /// something is.
    #[inline(never)]
    pub(super) fn filled(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, says: InferredType, body: &ReturnExpr) -> InferredType {
        if !says.leaves_out(q) {
            return says;
        }
        let gives = match body {
            ReturnExpr::Of(att) => self.query_rec(bag, &q.derive(att), state).handed_on(),
            body => eval_return_expr(body, q),
        };
        self.filled_from(bag, q, state, says, gives)
    }

    /// `says`, what it leaves out read off `gives`. What only a reader with
    /// an index can tell is held as a question for it.
    pub(super) fn filled_from(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, says: InferredType, gives: Option<InferredType>) -> InferredType {
        let Some(gives) = gives else { return says };
        let gives = match says.clone().filled_in(&gives, class_order(q), &mut ByQuery { registry: self, bag, q, state }) {
            FilledIn::Settled(t) => return t,
            FilledIn::Waits(gives) => gives,
        };
        if !q.context.is_some_and(|ctx| ctx.index.holds_exits()) {
            return says;
        }
        let handed = Handed { demand: q.demand(), forwarded: false };
        hold_exit(q, eng::Question::fills(), None, PassedArgs::new(vec![says, gives]), ArgCount::Exactly(2), handed, None)
    }
}
