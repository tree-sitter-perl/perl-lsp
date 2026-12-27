//! The single shared query entrypoints: scope-chain walk + reducer
//! dispatch live here and nowhere else.

use super::*;

// ---- Single shared query entrypoints ----
//
// Both the in-builder return fold and `FileAnalysis`'s public queries go
// through these helpers, so the scope-chain walk + reducer dispatch
// lives in exactly one place.

/// Canonical query for "what does this sub return?". Handles local subs
/// (resolved via the `symbols` table to a `Symbol` attachment) and
/// imported / cross-file subs (resolved through
/// `BagContext.module_index`'s exporter index → recurse into the cached
/// module's bag). Callers don't branch on "is this local". `written_in`:
/// the package the call is written in, which says whose `sub_name` it is;
/// `None` where only the name is known.
pub fn query_sub_return_type(
    bag: &WitnessBag,
    symbols: &crate::model::file_analysis::SymbolTable,
    sub_name: &str,
    written_in: Option<&str>,
    arity_hint: ArgCount,
    receiver: Option<InferredType>,
    context: Option<&BagContext>,
) -> Option<InferredType> {
    let reg = ReducerRegistry::with_defaults();
    // What the package the call is written in has the name from: its own
    // sub, then what declares it for the package, and a namesake of another
    // package here only where nothing says.
    let own = written_in.and_then(|package| symbols.qualified_callables(sub_name, package).next());
    let declared = || {
        let ctx = context.filter(|c| c.index.answering().is_some())?;
        let (owner, remote) = ctx.declarer_of(written_in?, sub_name)?;
        let att = WitnessAttachment::returns_of(owner, remote);
        let q = ReducerQuery::new(&att, context)
            .with_arity(arity_hint)
            .with_receiver(receiver.clone())
            .with_args(crate::model::witnesses::CallArgs::passed(Vec::new(), arity_hint));
        Some(match reg.query(bag, &q) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::Effects(_) | ReducedValue::None => None,
        })
    };
    if own.is_none() {
        if let Some(answer) = declared() {
            return answer;
        }
    }
    let local_sym = own.or_else(|| symbols.callables_named(sub_name).next());
    // `ReturnExprReducer` picks up any arity-discriminated `UnionOnArgs` on
    // the matching sym.
    if let Some(sym) = local_sym {
        let att = WitnessAttachment::Symbol(sym.id);
        let q = ReducerQuery::new(&att, context)
            .with_arity(arity_hint)
            .with_receiver(receiver.clone())
            .with_args(crate::model::witnesses::CallArgs::passed(Vec::new(), arity_hint));
        match reg.query(bag, &q) {
            ReducedValue::Type(t) => return Some(t),
            ReducedValue::Effects(_) | ReducedValue::None => {}
        }
        // Cross-symbol dispatch within the sym's class (Mojo::Base
        // getter+writer share a name; at arity=1 the writer's answer is
        // required). `Member{owner, name}` carries every per-arity
        // arm synthesis published.
        if let Some(class) = sym.package.as_ref() {
            // Default receiver for class-keyed lookup: when the caller
            // didn't pass one, fall back to `ClassName(class)` — the Mojo
            // writer's `Receiver` then evaluates to the fluent return,
            // matching what `$obj->writer()` would produce. A supplied
            // receiver passes through.
            let att = WitnessAttachment::returns_of(class.clone(), sub_name.to_string());
            //
            // The default stands in for a receiver; no call passed it, so it
            // binds no argument window (`$obj` of a plain `sub` is no
            // `ClassName(class)` for being asked about by name), and what it
            // stands for is the first value the call counted.
            let (args, arity_hint) = match receiver {
                Some(_) => (crate::model::witnesses::CallArgs::passed(Vec::new(), arity_hint), arity_hint),
                None => (crate::model::witnesses::CallArgs::default(), arity_hint.after_first()),
            };
            let effective_receiver = receiver
                .clone()
                .or_else(|| Some(InferredType::ClassName(class.clone())));
            let q = ReducerQuery::new(&att, context)
                .with_arity(arity_hint)
                .with_receiver(effective_receiver)
                .with_args(args);
            match reg.query(bag, &q) {
                ReducedValue::Type(t) => return Some(t),
                ReducedValue::Effects(_) | ReducedValue::None => {}
            }
        }
    }
    // Cross-file: the package that declares it, else the exporters, then a
    // pack's include closure — the same ladder an unresolved call walks.
    let ctx = context?;
    if let Some(answer) = own.and_then(|_| declared()) {
        return answer;
    }
    let ask = super::registry::FreeAsk::Returns { constructs: None };
    let mut state = QueryState::new(ctx.index.lookup().map(super::session::AsOf::now));
    let t = reg.free_name_cross_file(ctx, &[sub_name], &ask, arity_hint, super::reducers::Handed { demand: None, forwarded: false }, receiver, &super::reducers::PassedArgs::default(), &mut state);
    state.answer_type(t, &crate::model::file_analysis::Unordered, "FreeName")
}

/// How the thing `attachment` names ends — a callable's `SymbolEffects` or
/// a class's `Member{.., Effects}`. Never empty-for-unknown: an attachment
/// nothing answers is no evidence, the top (`Ends::all()`).
pub fn query_ends(bag: &WitnessBag, attachment: &WitnessAttachment, context: Option<&BagContext>) -> Ends {
    debug_assert!(attachment.asks_effects(), "an effect query asks an effect attachment");
    let q = ReducerQuery::new(attachment, context);
    match ReducerRegistry::with_defaults().query(bag, &q) {
        ReducedValue::Effects(e) => e,
        ReducedValue::Type(_) | ReducedValue::None => Ends::all(),
    }
}

/// How evaluating the expression at `attachment` (`Expr(span)` /
/// `Expression(ref)`) ends: what it states of itself, and for a call, how
/// the definitions it runs end. No evidence is the top.
pub fn query_expr_ends(bag: &WitnessBag, attachment: &WitnessAttachment, context: Option<&BagContext>) -> Ends {
    let q = ReducerQuery::new(attachment, context);
    let mut state = QueryState::new(context.and_then(|ctx| ctx.index.lookup()).map(super::session::AsOf::now));
    let ends = ReducerRegistry::with_defaults().expr_ends(bag, &q, &mut state, attachment, super::registry::EndsAsk::Ends);
    match state.cut_short() {
        true => {
            super::registry::note_cut(attachment);
            Ends::all()
        }
        false => ends.unwrap_or(Ends::all()),
    }
}

/// The type the declaration bounding `att` states, its alias edge chased:
/// what the binding is declared to take, whatever it holds later. `None`
/// when no declaration bounds it.
pub fn query_declared_bound(bag: &WitnessBag, ctx: &BagContext, att: &WitnessAttachment) -> Option<InferredType> {
    let ty = bag.bounds_of(att).find_map(|w| match &w.payload {
        WitnessPayload::Bound { ty, evidence: Evidence::Declared(_), .. } => Some(ty),
        _ => None,
    })?;
    let edge = match ty {
        BoundType::Type(BagType(t)) => return Some(t.clone()),
        BoundType::Edge(edge) => edge,
    };
    let q = ReducerQuery::new(edge, Some(ctx));
    match ReducerRegistry::with_defaults().query(bag, &q) {
        ReducedValue::Type(t) => Some(t),
        ReducedValue::Effects(_) | ReducedValue::None => None,
    }
}

/// What `place` holds at `point`. The place names its storage, so there
/// is no chain to walk.
pub fn query_place_type(
    bag: &WitnessBag,
    ctx: &BagContext,
    place: &crate::model::file_analysis::Place,
    point: ReadPoint,
    reads: Reads,
) -> Option<InferredType> {
    query_place_value(bag, ctx, place, point, reads)
        .map(|t| t.name_invocants(ctx))
        // No value where emptiness is no proof is no answer, unless the
        // name is bound to nothing there: reading that dies.
        .filter(|t| !t.is_never() || ctx.iteration.empty_is_proof || bag.unbound_at(&WitnessAttachment::Place(Box::new(place.clone())), point))
}

/// What the argument array `args` holds first at `point` when its sub is
/// called on `object`: the object while nothing has moved the front, and
/// whatever each `shift`, `splice`, `unshift` or write before `point` leaves
/// there.
pub fn query_front_argument(
    bag: &WitnessBag,
    ctx: &BagContext,
    args: &crate::model::file_analysis::Binding,
    object: InferredType,
    point: ReadPoint,
) -> Option<InferredType> {
    let crate::model::file_analysis::Binding::Arguments(callable) = args else { return None };
    let owner = ctx.scopes.get(callable.0 as usize)?.owner?;
    let att = WitnessAttachment::Place(Box::new(crate::model::file_analysis::Place::variable(args.clone())));
    let q = ReducerQuery::new(&att, Some(ctx))
        .at(Some(point))
        .with_receiver(Some(object))
        .with_args(super::reducers::CallArgs::passed(Vec::new(), ArgCount::AtLeast(0)));
    let q = q.entering(bag, owner)?;
    match ReducerRegistry::with_defaults().query(bag, &q) {
        ReducedValue::Type(t) => t.element(0, ctx),
        ReducedValue::Effects(_) | ReducedValue::None => None,
    }
}

/// `query_place_type` with each method invocant it holds left as the
/// invocant (`FirstParam`): the object some caller will pass, which only a
/// caller can name. For a reader judging the value as a proof, to which the
/// class the package guesses is no proof.
pub fn query_place_value(
    bag: &WitnessBag,
    ctx: &BagContext,
    place: &crate::model::file_analysis::Place,
    point: ReadPoint,
    reads: Reads,
) -> Option<InferredType> {
    if place.path.is_empty() {
        return query_variable_place_value(bag, ctx, place, point, reads);
    }
    let att = WitnessAttachment::Place(Box::new(place.clone()));
    let q = ReducerQuery::new(&att, Some(ctx))
        .at(Some(point));
    match ReducerRegistry::with_defaults().query_value(bag, &q, reads) {
        ReducedValue::Type(t) => Some(t),
        ReducedValue::Effects(_) | ReducedValue::None => None,
    }
}

fn query_variable_place_value(
    bag: &WitnessBag,
    ctx: &BagContext,
    place: &crate::model::file_analysis::Place,
    point: ReadPoint,
    reads: Reads,
) -> Option<InferredType> {
    let reg = ReducerRegistry::with_defaults();
    let mut state = QueryState::new(ctx.index.lookup().map(super::session::AsOf::now));
    let t = reg.query_variable_part(bag, ctx, place, Some(point), None, reads, &mut state);
    state
        .answer_type(t, &crate::model::file_analysis::Unordered, "Variable")
        .map(|t| reg.force_leaving(bag, Some(ctx), &mut state, t, reads))
        .map(|t| state.leaving(t))
}
