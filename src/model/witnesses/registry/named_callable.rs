//! A call of a value that holds no callable of its own but names one: an
//! object, a function's name in a string, a list of an object and a
//! method's name (`docs/adr/calls-are-invokes.md`).

use super::super::reducers::{class_order, Handed, PassedArgs};
use super::super::{ArgCount, Callee, Lookup, WitnessBag};
use super::{QueryState, ReducerQuery, ReducerRegistry};
use crate::model::conventions::{called_member, split_qualified};
use crate::model::file_analysis::{InferredType, SymKind};
use crate::solver::value::questions::named_callables::Names;
use tree_sitter::Point;

impl ReducerRegistry {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_named(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        called: &InferredType,
        args: PassedArgs,
        arity: ArgCount,
        demand: Handed,
    ) -> Option<InferredType> {
        let ctx = q.context?;
        let names = &ctx.pack.names;
        let member = |name: &str, lookup| Callee::Method { name: name.to_string(), lookup, constructs: false, beside: false };
        let site = Point::new(0, 0);
        if called.is_object() {
            let callee = member(names.called_object.as_deref()?, Lookup::Receiver);
            return self.dispatch_on_each(bag, q, state, site, &callee, Some(called.clone()), args, arity, demand);
        }
        if names.called_name.is_none() {
            return None;
        }
        match called.names_callable(class_order(q), &mut |part| self.force_top(bag, q.context, state, part))? {
            Names::Spelled(text) => {
                let callee = match called_member(&text, names) {
                    Some((class, method)) => member(method, Lookup::Named(class.to_string())),
                    None => {
                        let (package, leaf) = split_qualified(&text, names);
                        let here = ctx.symbols.named_in(leaf, package).find(|s| s.kind == SymKind::Sub).map(|s| s.id);
                        Callee::Function { local: here, name: text, member_of: None, constructs: None, fallback: None, beside: false }
                    }
                };
                self.dispatch_invoke(bag, q, state, site, &callee, None, args, arity, demand).answer()
            }
            Names::MethodOf { on, method } => self.dispatch_spelled(bag, q, state, &method, Some(on), None, args, arity, demand),
        }
    }

    /// The call of each method `method` may spell, on `on`; a callable in its
    /// place is run as it stands.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_spelled(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        method: &InferredType,
        on: Option<InferredType>,
        writer: Option<&str>,
        args: PassedArgs,
        arity: ArgCount,
        demand: Handed,
    ) -> Option<InferredType> {
        if !method.receiver_arms().iter().any(|a| a.written_text().is_some()) {
            return self.call_value(bag, q, state, method, on, args, arity, demand);
        }
        let on = on.map(InferredType::into_invocant);
        method.dispatch_over_arms(class_order(q), |arm| {
            let named = Callee::spelled(arm.written_text()?, writer)?;
            self.dispatch_on_each(bag, q, state, Point::new(0, 0), &named, on.clone(), args.clone(), arity, demand)
        })
    }
}
