//! The object a constructor nobody wrote makes: a core `class`'s, a `has`
//! framework's (`docs/adr/object-insides.md` §A constructor nobody wrote).

use super::*;

impl ReducerRegistry {
    /// What a slot starts as, `from` the default its declaration writes.
    pub(super) fn fill_value(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, from: &WitnessAttachment) -> Option<InferredType> {
        let read = self.query_rec(bag, &q.derive(from).at(None).with_arity(ArgCount::NoCall).with_demand(None), state);
        match &*read {
            // Every object starts with it, and code that holds the object may
            // add to it since.
            ReducedValue::Type(t) => Some(super::super::read_from_store(t.clone(), class_order(q))),
            ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// What the object a method runs on holds in `slot`, where the call says
    /// more of it than its class (`InferredType::Object`), or will: a row is
    /// read with its object left open. A closure is called for itself, on no
    /// object, or on some other's.
    pub(super) fn held_by_the_object(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, slot: &WitnessAttachment) -> Option<InferredType> {
        let WitnessAttachment::Member { space, name, aspect: MemberAspect::Holds, .. } = slot else { return None };
        if *space != super::super::reducers::member_spaces(q).values {
            return None;
        }
        let callable = q.keyed().args.bound_in(bag).and_then(|sid| q.context?.symbols.get(sid.0 as usize));
        if callable.is_some_and(|s| s.flags.contains(crate::model::file_analysis::SymbolFlags::ANONYMOUS)) {
            return None;
        }
        let object = q.args().object().or(q.receiver().as_ref()).filter(|o| o.inside().is_some() || super::super::solver::engine::may_be_unsolved(o)).cloned()?;
        self.read_step(bag, q, state, object, &ProjectionStep::HashKey(name.clone()))
    }

    /// What a constructor called on `on` answers, `body` being what the one
    /// that runs says. A body whose answer nothing types the rest of may
    /// return an object of the class it was called on, whatever else it may
    /// return: that class goes in beside what is known, marked as supposed
    /// (`docs/adr/exact-classes.md` §The class a constructor was called on).
    /// It goes in at every call, one the body makes itself included, and
    /// where the answer is still being solved, once it is (Lean
    /// `HalfKnown.lean`: `fill_late`, `fill_mono`). Where no file writes a
    /// constructor the object is of that class and no other.
    pub(super) fn constructed_on(&self, bag: &WitnessBag, q: &ReducerQuery, on: InferredType, body: Option<InferredType>, unseen: bool) -> InferredType {
        let written = |ctx: &BagContext| {
            // Code a plugin states declares no class: the file it is said of
            // is the one that may write the constructor.
            let (bag, ctx) = ctx.stands_in.unwrap_or((bag, ctx));
            on.class_name().is_some_and(|class| parts_or_written(bag, q, ctx, &on, class).1)
        };
        let body = match body {
            Some(body) => body,
            None if unseen || q.context.is_some_and(written) => InferredType::Unknown,
            None => return on,
        };
        let class = on.supposed(class_order(q));
        let class = match super::super::solver::engine::may_be_unsolved(&body) && !super::super::Holds::Untyped.may_hold(&body) {
            true => {
                use super::super::solver::engine as eng;
                eng::mint_aux(body.clone(), eng::AuxOp::When { holds: super::super::Holds::Untyped, value: class })
            }
            false if super::super::Holds::Untyped.may_hold(&body) => class,
            false => return body,
        };
        crate::model::file_analysis::join(&body, &class, class_order(q))
    }

    /// The object made by a constructor nobody wrote: each class it is of has
    /// its slots filled from what the call passes under their names, or from
    /// their defaults, parents first (`WitnessPayload::Constructs`). `None`
    /// where nothing is known of any slot, or another constructor may run.
    #[inline(never)]
    pub(super) fn constructed(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState) -> Option<InferredType> {
        use super::super::reducers::PassedArgs;
        use crate::model::file_analysis::{Held, KeyRest, ListForm, SharedKeys};
        let ctx = q.context.filter(|_| !q.identity())?;
        // The files of the object's other classes are the reader's to find.
        if ctx.index.answering().is_none() && ctx.index.holds_exits() {
            return Some(hold_asked(super::super::solver::engine::Question::Constructed, q, None));
        }
        let on = q.receiver().clone()?;
        let class = on.class_name()?.to_string();
        let given = Passed::by_name(q)?;
        let (parts, written) = parts_or_written(bag, q, ctx, &on, &class);
        if written || parts.iter().any(|p| p.states.rewrites) {
            return None;
        }
        crate::util::ghost_stats::count("object.made");
        let mut keys: std::collections::BTreeMap<String, Option<Held>> = Default::default();
        let object = |keys: &std::collections::BTreeMap<String, Option<Held>>| {
            let keys = SharedKeys::new(keys.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
            InferredType::object_with(on.clone(), Held::new(InferredType::HashWithKeys { keys, rest: Some(KeyRest::unknown()), form: ListForm::Ref }))
        };
        let space = super::super::reducers::member_spaces(q).values;
        for part in parts.iter().rev() {
            for fill in &part.states.fills {
                let otherwise = |state: &mut QueryState| {
                    let att = match &fill.otherwise.as_ref()?.from {
                        super::super::FillFrom::Value(value) => value.clone(),
                        super::super::FillFrom::Method(name) => WitnessAttachment::returns_of(class.clone(), name.clone()),
                    };
                    let mut ask = |held: Option<InferredType>| {
                        let args = CallArgs::passed_args(PassedArgs::default().on(&held, &Some(on.clone())), ArgCount::Exactly(0));
                        let mut ask = |bag: &WitnessBag, q: ReducerQuery| {
                            let q = q.with_receiver(Some(on.clone())).with_args(args.clone());
                            state.push_effect(Some(&q));
                            let value = self.fill_value(bag, &q, state, &att);
                            let effect = state.pop_effect(Some(&q));
                            (value, effect.reads.contains(super::super::Binders::ARGS) || !effect.cuts.is_empty())
                        };
                        Some(match &part.file {
                            None => ask(bag, q.derive(q.attachment)),
                            Some(file) => {
                                let there = file.bag_context_reading(super::super::IndexReads::new(Some(ctx.index.answering()?)));
                                ask(&file.witnesses, ReducerQuery::new(q.attachment, Some(&there)))
                            }
                        })
                    };
                    // Most defaults never look at the object they are for.
                    // Handing each the slots filled before it would copy them
                    // all for every slot, so only one that looked gets them.
                    match ask(None)? {
                        (value, false) => value,
                        (_, true) => {
                            crate::util::ghost_stats::count("object.asked_by_default");
                            ask(Some(object(&keys)))?.0
                        }
                    }
                };
                let value = match (fill.key.as_ref().map(|k| given.under(k)), fill.otherwise.as_ref().map(|o| o.over)) {
                    (None | Some(Argued::Nothing), _) => otherwise(state),
                    (Some(Argued::Value(t)), over) => match over.is_some_and(|over| match super::Operand::of(t.clone()) {
                        super::Operand::Known(t) => stands_in_for(over, &t),
                        // It may turn out to be one the default is for.
                        super::Operand::Waits(_) => over != super::super::FillsOver::Absent,
                    }) {
                        false => Some(t),
                        true => {
                            let other = otherwise(state).unwrap_or(InferredType::Unknown);
                            Some(t.without_undef().map_or(other.clone(), |t| crate::model::file_analysis::join(&t, &other, class_order(q))))
                        }
                    },
                    // Left out, nothing fills it.
                    (Some(Argued::Maybe(t)), None) => Some(InferredType::hoped(t)),
                    (Some(Argued::Maybe(t)), _) => {
                        let other = otherwise(state).unwrap_or(InferredType::Unknown);
                        Some(crate::model::file_analysis::join(&t, &other, class_order(q)))
                    }
                };
                let slot = WitnessAttachment::holds_of(part.class.clone(), space, fill.slot.clone());
                match value.and_then(|t| settable_as(part.file.as_ref().map_or(bag, |f| &f.witnesses).has_setter(&slot), t, class_order(q))) {
                    Some(t) => _ = keys.insert(fill.slot.clone(), Some(Held::new(t))),
                    None => _ = keys.remove(&fill.slot),
                }
            }
        }
        // A slot the code of one of its classes replaces is the class's.
        let named = SharedKeys::new(keys.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        for part in &parts {
            let (of, scopes) = match &part.file {
                Some(file) => (&file.witnesses, &file.scopes),
                None => (bag, ctx.scopes),
            };
            keys.retain(|name, _| !of.replaced_later(scopes, name));
        }
        if let Some(idx) = ctx.index.answering() {
            for class in classes_run_on(ctx, &on, &class) {
                for (file, names) in files_naming(idx, &class, &named) {
                    keys.retain(|name, _| !(names.contains(name) && file.witnesses.replaced_later(&file.scopes, name)));
                }
            }
        }
        if keys.is_empty() {
            return None;
        }
        crate::util::ghost_stats::count("object.kept");
        Some(object(&keys))
    }
}

/// Each class's part of the constructor of an object `on`, and whether a
/// class writes a `new` of its own, which then runs in their place.
fn parts_or_written(bag: &WitnessBag, q: &ReducerQuery, ctx: &BagContext, on: &InferredType, class: &str) -> (Vec<ClassPart>, bool) {
    let mut parts: Vec<ClassPart> = Vec::new();
    let mut runners: Vec<String> = Vec::new();
    let mut unwritten: Vec<String> = Vec::new();
    for class in classes_run_on(ctx, on, class) {
        let found = constructor_parts(bag, ctx, &class);
        if found.is_empty() {
            unwritten.push(class);
        }
        runners.extend(found.iter().filter_map(|p| p.states.runner.clone()));
        parts.extend(found);
    }
    let runs_another = |class: &String| {
        let new = WitnessAttachment::returns_of(class.clone(), crate::model::conventions::CONSTRUCTOR);
        !runners.iter().any(|r| r == class || class_order(q).ancestry(r).isa(class)) && class_defines(bag, ctx, &new)
    };
    let written = unwritten.iter().any(runs_another);
    (parts, written)
}

/// One class's part of a constructor nobody wrote, and the file that states
/// it, where that is not the asker's.
struct ClassPart {
    class: String,
    states: super::super::Constructs,
    file: Option<std::sync::Arc<crate::model::file_analysis::FileAnalysis>>,
}

/// What the declarations of `class` have its constructor do, by every file
/// that declares it.
fn constructor_parts(bag: &WitnessBag, ctx: &BagContext, class: &str) -> Vec<ClassPart> {
    let new = WitnessAttachment::returns_of(class, crate::model::conventions::CONSTRUCTOR);
    let stated = |bag: &WitnessBag| {
        let states = bag.iter_attachment(&new).filter_map(|w| match &w.payload {
            WitnessPayload::Constructs(c) => Some((**c).clone()),
            _ => None,
        });
        states.collect::<Vec<_>>()
    };
    let here = stated(bag);
    if let (false, _) | (_, None) = (here.is_empty(), ctx.index.answering()) {
        return here.into_iter().map(|states| ClassPart { class: class.to_string(), states, file: None }).collect();
    }
    let mut out = Vec::new();
    for (_, cached) in super::session::visible_declarers(ctx.index.answering().expect("checked"), class).each() {
        let file = ctx.index.answering().expect("checked").bag_present(cached);
        out.extend(stated(&file.witnesses).into_iter().map(|states| ClassPart { class: class.to_string(), states, file: Some(file.clone()) }));
    }
    out
}

/// The arguments of a call read as names and their values (`x => 1, y => 2`),
/// or as the one hash that holds them.
struct Passed(Vec<(String, Option<crate::model::file_analysis::Held>)>, Option<crate::model::file_analysis::KeyRest>);

/// What a call passes under a name.
enum Argued {
    Value(InferredType),
    /// This, or nothing at all.
    Maybe(InferredType),
    Nothing,
}

impl Passed {
    fn by_name(q: &ReducerQuery) -> Option<Passed> {
        let order = class_order(q);
        let list = passed_after(q, None, &[]);
        let one = match &list {
            InferredType::Sequence(s) if s.is_exact() => match &s.slots()[..] {
                [one] => Some(one.open().into_owned()),
                _ => None,
            },
            _ => None,
        };
        let (keys, rest) = one.as_ref().unwrap_or(&list).spread_keys(order)?;
        Some(Passed(keys, rest))
    }

    fn under(&self, name: &str) -> Argued {
        match (self.0.iter().find(|(k, _)| k == name), &self.1) {
            (Some((_, t)), _) => match t.as_ref().map_or(InferredType::Unknown, |t| t.open().into_owned()) {
                InferredType::Hopefully(t) => Argued::Maybe(*t),
                t => Argued::Value(t),
            },
            (None, None) => Argued::Nothing,
            (None, Some(rest)) => Argued::Maybe(rest.value.open().into_owned()),
        }
    }
}

/// Whether a default for `over` may be taken in place of an argument `t`.
fn stands_in_for(over: super::super::FillsOver, t: &InferredType) -> bool {
    match over {
        super::super::FillsOver::Absent => false,
        super::super::FillsOver::Undef => !t.is_known() || t.may_be_undef(),
        // An object or a reference is true; any other value may be false.
        super::super::FillsOver::False => !t.is_known() || t.may_be_undef() || !(t.class_name().is_some() || t.is_hash_shaped() || t.is_array_shaped() || matches!(t, InferredType::CodeRef { .. })),
    }
}
