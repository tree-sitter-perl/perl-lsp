//! The mutation-extension pass: a write through a variable extends the
//! shape it lands in (`docs/adr/structural-shapes.md`).
//!
//! A write is a DELTA (`WitnessPayload::Extend`): the key it adds and the
//! value it writes. The shape a read sees is the value standing
//! at each write with that write's delta laid over it, folded when the place
//! is read (`ReducerRegistry::lower_extensions`) — never a copy of the grown
//! shape per write, which is N² keys for N writes to one hash.

use super::*;
use crate::solver::shared::NodeMark;
use crate::model::file_analysis::{Held, KeyRest, KeyWrite, ListForm, Seq, WriteKey};

/// Push one `Extend` delta per `KeyWrite`, on the writes beside the place
/// it goes through (`PlaceWrites`): the hops it goes through and the value
/// it writes. A write made in a scope nested inside its binding's holds only
/// to that scope's end, as a rebind's fact does (`bind_variable_witness`);
/// past it, the join the CFG mints there (or the reset past a bare block)
/// says what the place holds.
///
/// Nothing here reads the bag: whether a shape stands at the write, and what
/// the value is, are the read's to ask, with the index. A nested write
/// through a hash key (`$self->{s}{k} = …`) is also filed under the slot's
/// `SlotWrites`, since the place may hold an object whose slot `s` every
/// method shares; the read of `Member{class, s, Holds}` takes it when the
/// place turns out to be a `class`.
///
/// `bindings[i]` is `key_writes[i]`'s variable binding and its home scope.
pub(crate) fn emit_mutation_extension_witnesses(
    bag: &mut WitnessBag,
    values: crate::model::file_analysis::NamespaceId,
    scopes: &[crate::model::file_analysis::Scope],
    key_writes: &[KeyWrite],
    bindings: &[(crate::model::file_analysis::Binding, ScopeId)],
    weak: bool,
) {
    debug_assert_eq!(bindings.len(), key_writes.len());
    for (w, (binding, home)) in key_writes.iter().zip(bindings) {
        let place = crate::model::file_analysis::Place::variable(binding.clone());
        let value = w.rhs.clone();
        let source = WitnessSource::Builder("mutation_extension".into());
        // Zero-width at the write: invisible to reads before it.
        // TODO(escape-own-read): an escape stands at the start of the read
        // that hands the value on, so that read sees it (`f(\%h)` passes
        // `%h` already opened). A returned value records no escape at all
        // (`Builder::is_returned_value`). Rule (Veesh 2026-12-15, "only after
        // it is handed on"): an escape holds from the end of its read. Moved
        // naively, a self-store (`$n->{tail} = $n`) closes its recursion
        // before the escape and reads narrower; land it with its own census.
        // Owner: the array-types stack.
        let span = Span { start: w.span.start, end: w.span.start };
        if let (WriteKey::Hash(slot), false) = (&w.key, w.path.is_empty()) {
            let ext = KeyExtension { hops: w.path.clone(), value: value.clone(), replaces: w.replaces, weak, written_by: w.written_by.clone().map(Box::new) };
            bag.push(Witness {
                attachment: WitnessAttachment::SlotWrites { space: values, name: slot.clone() },
                source: source.clone(),
                payload: WitnessPayload::SlotWrite {
                    receiver: WitnessAttachment::Place(Box::new(place.clone())),
                    value: SlotValue::Extends(ext),
                },
                span,
            });
        }
        // A write in a block nested in the variable's own holds to the
        // block's end, an escape too (whoever holds the reference may write
        // at any later point of it): the joins past the constructs holding
        // it carry it out, so a branch beside it never reads it. An escape
        // in another callable's body stands from its site on: the body runs
        // whenever it is called, and opens no more than the escape does.
        let hops: Vec<WriteKey> = std::iter::once(w.key.clone()).chain(w.path.iter().cloned()).collect();
        let in_body = || {
            crate::model::file_analysis::owning_callable(scopes, Some(w.scope)) != crate::model::file_analysis::owning_callable(scopes, Some(*home))
        };
        let held = match *home != w.scope && !(escapes(&hops, value.as_ref()) && in_body()) {
            true => Span { start: span.start, end: scopes[w.scope.0 as usize].span.end.max(span.start) },
            false => span,
        };
        bag.push(Witness {
            attachment: WitnessAttachment::PlaceWrites(Box::new(place)),
            source,
            payload: WitnessPayload::Extend(KeyExtension { hops, value, replaces: w.replaces, weak, written_by: w.written_by.clone().map(Box::new) }),
            span: held,
        });
    }
}

/// The sites of a place's witnesses other than its deltas, sorted for
/// the two questions `boundary` asks.
pub(super) struct SpanIndex {
    starts: Vec<Point>,
    region_ends: Vec<Point>,
    regions: Vec<(Point, Point)>,
}

impl SpanIndex {
    pub(super) fn of<'a>(others: impl Iterator<Item = &'a Witness>) -> Self {
        let mut starts = Vec::new();
        let mut region_ends = Vec::new();
        let mut regions = Vec::new();
        for w in others {
            starts.push(w.span.start);
            if w.span.start != w.span.end {
                region_ends.push(w.span.end);
                regions.push((w.span.start, w.span.end));
            }
        }
        starts.sort();
        region_ends.sort();
        SpanIndex { starts, region_ends, regions }
    }

    /// The last end, at or before `upto`, of a region holding at `at`: past
    /// it the value standing at `at` (a narrowing, a held write) is gone.
    pub(super) fn last_closed(&self, at: Point, upto: Point) -> Option<Point> {
        self.regions.iter().filter(|&&(s, e)| s <= at && at < e && e <= upto).map(|&(_, e)| e).max()
    }

    /// Did the value standing at the place move between two of its writes
    /// (`prev` < `at`) other than by the writes themselves? Some other
    /// witness opens in `(prev, at]`, or a region holding at `prev` ends
    /// before `at`. A region holding at both cannot: the write at `prev` is a
    /// point fact after the region opened, and the fold lets that outrank it.
    pub(super) fn boundary(&self, prev: Point, at: Point) -> bool {
        let opens = self.starts.partition_point(|p| *p <= prev) < self.starts.partition_point(|p| *p <= at);
        let closes = self.region_ends.partition_point(|p| *p < prev) < self.region_ends.partition_point(|p| *p < at);
        opens || closes
    }
}

/// `t` as a read out of a stored place gives it (an object's slot, a
/// package variable, a getter's default): whoever else holds the place may
/// have written to it, so each shape it may be is open, as past an escape
/// (`docs/adr/sequence-types.md` §Reads). A list's length is then a lower
/// bound and a hash's keys are some of its keys. Shallow, so a shape held
/// many times stays shared: a part read out of the open value is opened
/// where it is read (`InferredType::open_to_unseen_writes`).
// TODO(open-stored-rest): a list or map read out of storage whose rest is
// already typed (`Sequence<T…>`) keeps `T` closed, so `$self->{list}[3]`
// can be read as proof (`unresolved-method` on `->typo`). Rule: such a rest
// reads as `T|…` (open element, same layout); a μ value opens at its head
// level only, never deep, so sharing is kept. Owner: the array-types stack.
// TODO(closed-stored-reads): a stored place reads closed again once the
// whole program vouches for all four: every file that can name the class
// or a descendant is indexed and current; no writer uses a key it cannot
// name (`$self->{$k}`, `%$self = …`, dynamic parents); every escape of the
// stored value is followed (a write through a getter's result is a write on
// the slot); objects are made only by constructors in sight. Package
// variables: the same, over every file naming the variable. Owner: the
// whole-program epic.
pub(super) fn read_from_store(t: InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    opened(t, order)
}

/// Whether a place holding `t` lays its part writes over it: some value it
/// may be is a shape; a pass still being solved, which may become one (an
/// escape too: it opens what the pass settles to, so it goes into the pass);
/// or, when a write there adds to it (`adds`: one that is not an escape,
/// which only opens what it finds), nothing at all, which the write
/// vivifies. A value that may be anything (`x|…`) already holds what a write
/// vivifies from nothing, so its absence lays nothing. Upward-closed in the
/// join on meanings, where `x|…` is the top: a value that grew reads at
/// least what it read with the writes laid.
pub(crate) fn lays_writes(t: &InferredType, adds: impl Fn() -> bool) -> bool {
    let arms = t.receiver_arms();
    arms.iter().any(|a| written_as_shape(a).is_some() || a.is_pending())
        || ((t.may_be_absent() || t.receiver_is_open()) && adds())
}

/// The shape a write on `t` grows: a shape itself, or `ArrayRef`, the list
/// of anything (`[unknown…]`), or `HashRef`, the hash of anything, the join
/// takes it for. Written apart, it would
/// take less before a join took it in than after.
fn written_as_shape(t: &InferredType) -> Option<std::borrow::Cow<'_, InferredType>> {
    match t {
        t if t.is_shape() => Some(std::borrow::Cow::Borrowed(t)),
        InferredType::ArrayRef => Some(std::borrow::Cow::Owned(InferredType::Sequence(Seq::new(
            Vec::new(),
            vec![Held::new(InferredType::Unknown)],
            Vec::new(),
            ListForm::Ref,
        )))),
        InferredType::HashRef => Some(std::borrow::Cow::Owned(InferredType::HashWithKeys {
            keys: crate::model::file_analysis::SharedKeys::new(Vec::new()),
            rest: Some(KeyRest::unknown()),
            form: ListForm::Ref,
        })),
        _ => None,
    }
}

pub(crate) fn takes_writes(t: &InferredType) -> bool {
    match t {
        // A value nothing types may be undef, which a write vivifies.
        InferredType::Open(_) | InferredType::Unknown => true,
        InferredType::Union(arms) => arms.iter().any(takes_writes),
        // A write through no reference vivifies (`extend_in_place`).
        InferredType::Undef | InferredType::Optional(_) | InferredType::Hopefully(_) => true,
        // A name the solver holds takes the write as an aux unknown.
        InferredType::Pending { pass, so_far: None, part } if part.is_empty() => super::solver::engine::solves(*pass),
        t => written_as_shape(t).is_some(),
    }
}

/// `t` opened, as past an escape: whoever else may have written to it
/// wrote parts nothing here sees, so each shape it may be is open (a list's
/// length a lower bound, a hash's keys some of its keys). Shallow, so a
/// shape held many times stays shared.
pub(super) fn opened(mut t: InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    fn open(t: &mut InferredType, order: &dyn crate::model::file_analysis::TypeOrder) {
        match t {
            InferredType::Optional(inner) | InferredType::Hopefully(inner) => open(inner, order),
            t => {
                extend_in_place(t, &[WriteKey::Unknown], None, false, order);
            }
        }
    }
    open(&mut t, order);
    t
}

/// `shape` after a write through `hops` (outermost key first), in place
/// (`docs/adr/sequence-types.md` §Writes): a static key or index at the end
/// sets that key or slot to `vtype`; a key on the way extends that key's
/// value; an append extends an exact list's prefix and joins into a rest; a
/// computed key or index joins `vtype` into every value it may land on and
/// the rest it may grow; `shift` and `pop` drop the slot they take. `false`
/// when the write says nothing new. Whether the write ran is the CFG's: a
/// join past the construct holding it folds the paths.
///
/// In place because the fold owns the shape it grows: a key list is copied
/// only while it is still shared with the value it started from, so N writes
/// copy it once, not N times.
pub(crate) fn extend_in_place(shape: &mut InferredType, hops: &[WriteKey], vtype: Option<&InferredType>, replaces: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
    extend_in_place_typing(shape, hops, vtype, replaces, order, None)
}

/// `extend_in_place`, typing with `type_lazy` the right sides put off that
/// the write looks into, so the write lands on their values (the others
/// stay put off). Without it such a write keeps the registry's rule.
pub(crate) fn extend_in_place_typing(shape: &mut InferredType, hops: &[WriteKey], vtype: Option<&InferredType>, replaces: bool, order: &dyn crate::model::file_analysis::TypeOrder, type_lazy: Option<super::solver::engine::TypeLazy<'_>>) -> bool {
    // A value that never comes is never stored: the container the write
    // would leave needs it (composites are strict,
    // `InferredType::holds_never_part`), so nothing is left.
    if let Some(never) = vtype.filter(|v| v.is_never() && !hops.is_empty()) {
        let changed = !shape.is_never();
        *shape = never.clone();
        return changed;
    }
    // Entered from deep inside a query chase, and its own frame is large in
    // a debug build.
    let changed = crate::util::stack::with_stack_headroom(|| extend_on_stack(shape, hops, vtype, replaces, order, type_lazy));
    if changed {
        shape.settle_keys(order);
    }
    // What the write built is strict too: a reorder can move a slot that may
    // be missing to one proven present.
    if changed && shape.holds_never_part() {
        *shape = crate::model::file_analysis::join(shape, shape, order);
    }
    changed
}

/// Whether a write is an escape: it writes nothing named at its end, so it
/// only opens what it finds. It makes no key, element or container on its
/// way (a copy of a missing key is undef, which nothing shares), and leaves
/// an atom as it was (a write through a string is no write).
pub(crate) fn escapes<V>(hops: &[WriteKey], vtype: Option<V>) -> bool {
    vtype.is_none() && hops.last() == Some(&WriteKey::Unknown)
}

/// `old` joined with what a write through `hops` leaves on it: a write that
/// may land here, or on another position.
pub(crate) fn weakly_extended(old: &InferredType, hops: &[WriteKey], vtype: Option<&InferredType>, replaces: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    let mut grown = old.clone();
    if !extend_in_place(&mut grown, hops, vtype, replaces, order) {
        return grown;
    }
    crate::model::file_analysis::join(old, &grown, order)
}

/// Whether `t` names a pass, and every pass it names is an unknown the
/// solver holds bare (`InferredType::holds_solver_name`, at any depth).
pub(super) fn names_only_held(t: &InferredType) -> bool {
    t.names_a_pass() && !t.holds_mark(NodeMark::PassPart) && t.passes_named().into_iter().all(super::solver::engine::solves)
}

fn extend_on_stack(
    shape: &mut InferredType,
    hops: &[WriteKey],
    vtype: Option<&InferredType>,
    replaces: bool,
    order: &dyn crate::model::file_analysis::TypeOrder,
    mut type_lazy: Option<super::solver::engine::TypeLazy<'_>>,
) -> bool {
    use crate::model::file_analysis::join;
    let Some((first, rest)) = hops.split_first() else { return false };
    // A write on a value naming unknowns the solver holds is an operation
    // on them, and values it holds by name added to a list splice or are
    // one value as they solve, and so are the keys a list of pairs merges:
    // either way the write is a term the solver applies.
    let spliced = matches!(hops.last(), Some(WriteKey::Append | WriteKey::Prepend | WriteKey::Extend | WriteKey::Insert(_) | WriteKey::Merge))
        && vtype.is_some_and(InferredType::holds_solver_name)
        || matches!(hops.last(), Some(WriteKey::Merge)) && vtype.is_some_and(|t| t.key_places_wait(order));
    if spliced || names_only_held(shape) {
        *shape = super::solver::engine::mint_aux(
            shape.clone(),
            super::solver::engine::AuxOp::Extend { hops: hops.to_vec(), value: vtype.cloned(), replaces },
        );
        return true;
    }
    // A write on a value nothing names is the solver's write.
    use super::solver::engine::{write_closed, Closed};
    let (mut base, mut value) = (std::borrow::Cow::Borrowed(&*shape), vtype.map(std::borrow::Cow::Borrowed));
    loop {
        match write_closed(&base, hops, value.as_deref(), replaces, order) {
            Closed::Laid(t) => {
                let changed = t != *shape;
                *shape = t;
                return changed;
            }
            Closed::Lazy(names) => {
                // Each round types what the write looks into; one that
                // finds none of them leaves the write to the rule below.
                let Some(type_lazy) = type_lazy.as_mut() else {
                    crate::util::ghost_stats::count("extend.native_lazy");
                    break;
                };
                let mut typed = |x: &InferredType| super::solver::engine::lazy_named(x, &names).map(&mut **type_lazy);
                let b = base.rewrite_marked(NodeMark::Lazy, order, &mut typed, &mut |_| None);
                let v = value.as_ref().and_then(|v| v.rewrite_marked(NodeMark::Lazy, order, &mut typed, &mut |_| None));
                if b.is_none() && v.is_none() {
                    break;
                }
                if let Some(b) = b {
                    base = std::borrow::Cow::Owned(b);
                }
                if let Some(v) = v {
                    value = Some(std::borrow::Cow::Owned(v));
                }
            }
            Closed::Declined => break,
        }
    }
    // A value naming a pass the solver does not hold bare (one solved
    // inside another, a part of one) keeps the rules below.
    crate::util::ghost_stats::count("extend.native_pending");
    if let [WriteKey::Admits(needs)] = hops {
        let t = shape.admitted(*needs, order);
        let changed = t != *shape;
        *shape = t;
        return changed;
    }
    // What a write that may land on `old` leaves there.
    let any = |old: &InferredType| match vtype {
        Some(v) => join(old, v, order),
        None => InferredType::Unknown,
    };
    match shape {
        InferredType::HashWithKeys { keys, rest: key_rest, .. } => {
            let k = match first {
                WriteKey::Hash(k) => k,
                // A computed key may be any key, or a new one.
                WriteKey::AnyKey | WriteKey::AnyEntry if rest.is_empty() => {
                    // A key with no value holds one nothing names, and the write joins into it as into any other.
                    keys.each(|v| match v {
                        Some(held) => {
                            let mut held = held.clone();
                            held.map(|old| (any(old), ()));
                            Some(held)
                        }
                        None => Some(Held::new(any(&InferredType::Unknown))),
                    });
                    *key_rest = Some(match key_rest.take() {
                        Some(r) => KeyRest { key: Held::new(join(&r.key.open(), &InferredType::String, order)), value: Held::new(any(&r.value.open())) },
                        None => KeyRest { key: Held::new(InferredType::String), value: Held::new(vtype.cloned().unwrap_or(InferredType::Unknown)) },
                    });
                    return true;
                }
                // Any key may be the one taken out.
                WriteKey::AnyKey | WriteKey::AnyEntry if rest == [WriteKey::Remove] => {
                    return keys.each(|v| v.as_ref().map(|held| held.clone().hoped(true)));
                }
                WriteKey::Clear if rest.is_empty() => {
                    let changed = !keys.is_empty() || key_rest.is_some();
                    *keys = crate::model::file_analysis::SharedKeys::new(Vec::new());
                    *key_rest = None;
                    return changed;
                }
                // The order of a map's keys is no part of its shape.
                WriteKey::Reorder => return false,
                // Whoever holds the hash may store any key, or delete one:
                // every key it names may be missing and may hold anything
                // else as well (`a?: T|…`), and its rest reads `E|…` (a
                // closed shape opens one nothing types). A weak update to
                // every slot, so a larger hash never escapes narrower.
                WriteKey::Unknown if rest.is_empty() => {
                    let opened = keys.opened_once(0, order, &|items: &[(String, Option<Held>)], order: &dyn crate::model::file_analysis::TypeOrder| {
                        let mut changed = false;
                        let open: Vec<_> = items
                            .iter()
                            .map(|(k, v)| {
                                let v = match v {
                                    Some(held) => {
                                        let mut held = held.clone();
                                        changed |= held.map(|old| {
                                            let new = InferredType::hoped(join(old, &InferredType::Unknown, order));
                                            let changed = new != *old;
                                            (new, changed)
                                        });
                                        held
                                    }
                                    None => {
                                        changed = true;
                                        Held::new(InferredType::Unknown).hoped(true)
                                    }
                                };
                                (k.clone(), Some(v))
                            })
                            .collect();
                        changed.then_some(open)
                    });
                    let mut changed = false;
                    if let Some(open) = opened {
                        *keys = open;
                        changed = true;
                    }
                    match key_rest {
                        Some(r) => {
                            let key = join(&r.key.open(), &InferredType::Unknown, order);
                            let value = join(&r.value.open(), &InferredType::Unknown, order);
                            changed |= key != *r.key.open() || value != *r.value.open();
                            *r = KeyRest { key: Held::new(key), value: Held::new(value) };
                        }
                        None => {
                            *key_rest = Some(KeyRest::unknown());
                            changed = true;
                        }
                    }
                    return changed;
                }
                WriteKey::Default(k) if rest.is_empty() => {
                    if keys.held(k).is_some() {
                        return false;
                    }
                    // An open shape may hold the key already.
                    let v = vtype.cloned().unwrap_or(InferredType::Unknown);
                    let v = key_rest.as_ref().map_or(v.clone(), |r| join(&r.value.open(), &v, order));
                    keys.set(k.clone(), Some(Held::new(v)));
                    return true;
                }
                WriteKey::Merge if rest.is_empty() => {
                    // A merge never deletes a key, but one it cannot name
                    // may land on any key: each key it does not name takes
                    // what its unnamed keys hold too (anything, from a value
                    // that spreads no keys). A weak update, so a larger hash
                    // never reads narrower after the merge.
                    let (more, more_rest) = vtype.and_then(|v| v.spread_keys(order)).unwrap_or_else(|| (Vec::new(), Some(KeyRest::unknown())));
                    if let Some(unnamed) = &more_rest {
                        let unnamed = unnamed.value.open();
                        let landed: std::collections::HashSet<&str> = more.iter().map(|(name, _)| &name[..]).collect();
                        keys.each_named(|k, v| match v {
                            Some(held) if !landed.contains(k) => {
                                let mut held = held.clone();
                                held.map(|old| (join(old, &unnamed, order), ()));
                                Some(held)
                            }
                            v => v.clone(),
                        });
                    }
                    for (k, v) in more {
                        // A key the merged value only hopes for may not
                        // land: what stood there may still stand.
                        let v = match (keys.held(&k), v) {
                            (Some(None), Some(new)) if new.is_hoped() => None,
                            (Some(Some(old)), Some(new)) if new.is_hoped() => Some(Held::new(join(&old.open(), &new.open(), order)).hoped(old.is_hoped())),
                            (_, v) => v,
                        };
                        keys.set(k, v);
                    }
                    if let Some(more) = more_rest {
                        *key_rest = Some(match key_rest.take() {
                            Some(r) => KeyRest { key: Held::new(join(&r.key.open(), &more.key.open(), order)), value: Held::new(join(&r.value.open(), &more.value.open(), order)) },
                            None => more,
                        });
                    }
                    return true;
                }
                // A list write on a hash: where a list is a map it lands on
                // some key, as a computed key does; elsewhere it dies, so the
                // hash it found is all this arm leaves.
                WriteKey::Index(_) | WriteKey::AnyIndex | WriteKey::Append | WriteKey::Prepend | WriteKey::Insert(_) | WriteKey::Extend => {
                    if !order.holds(crate::model::file_analysis::Subsumption::ListIntoMap) {
                        return false;
                    }
                    let hops: Vec<WriteKey> = std::iter::once(WriteKey::AnyKey).chain(rest.iter().cloned()).collect();
                    return extend_in_place(shape, &hops, vtype, replaces, order);
                }
                WriteKey::Shift | WriteKey::Pop if !order.holds(crate::model::file_analysis::Subsumption::ListIntoMap) => return false,
                // A computed key with hops below: each key it names may be
                // the one written below, and any other may hold anything (as
                // the solver's write does).
                WriteKey::AnyKey | WriteKey::AnyEntry if escapes(rest, vtype) => {
                    let changed = keys.each(|v| {
                        let mut held = v.clone()?;
                        held.map(|old| (weakly_extended(old, rest, vtype, replaces, order), ()));
                        Some(held)
                    });
                    return extend_rest_value(key_rest, rest, vtype, replaces, order) || changed;
                }
                WriteKey::AnyKey | WriteKey::AnyEntry => {
                    keys.each(|v| v.as_ref().map(|held| Held::new(join(&held.open(), &InferredType::Unknown, order)).hoped(held.is_hoped())));
                    open_rest(key_rest, order);
                    return true;
                }
                // Nothing names a place to take out.
                WriteKey::Remove => return false,
                _ => return open_shape(key_rest),
            };
            if rest == [WriteKey::Remove] {
                return keys.remove(k);
            }
            let Some(at) = keys.held(k).cloned() else {
                // A removal makes no level.
                if WriteKey::removes(rest) {
                    return false;
                }
                // An escape makes no key: what the rest may hold under it is
                // what it may open.
                if escapes(rest, vtype) {
                    return extend_rest_value(key_rest, rest, vtype, replaces, order);
                }
                // An open shape may already hold the key, so what lies below
                // it is not just this write's path.
                keys.set(k.to_string(), vivify(rest, vtype, key_rest.is_some()).map(Held::new));
                return true;
            };
            if rest.is_empty() {
                if (vtype.is_none() && !replaces) || at.as_ref().map(|held| held.open()).as_deref() == vtype {
                    return false;
                }
                keys.set(k.to_string(), vtype.cloned().map(Held::new));
                return true;
            }
            let Some(mut inner) = at else { return false };
            let changed = inner.edit(|inner| extend_in_place(inner, rest, vtype, replaces, order));
            // A write that makes the level below a missing key makes the key
            // (the solver's `write_one`): `$h{b}{a} = 1` leaves `b` there.
            let made = inner.is_hoped() && vivify(rest, vtype, false).is_some();
            if made {
                inner = inner.hoped(false);
            }
            if changed || made {
                keys.set(k.to_string(), Some(inner));
            }
            changed || made
        }
        InferredType::Sequence(seq) => {
            // Where a list is a map, a key names one of its positions or
            // makes it a map with that key.
            if let (WriteKey::Hash(k), true) = (first, order.holds(crate::model::file_analysis::Subsumption::ListIntoMap)) {
                return match k.parse::<i32>() {
                    Ok(i) if i >= 0 => {
                        let hops: Vec<WriteKey> = std::iter::once(WriteKey::Index(i)).chain(rest.iter().cloned()).collect();
                        extend_in_place(shape, &hops, vtype, replaces, order)
                    }
                    _ => {
                        *shape = seq.as_keyed(order);
                        extend_in_place(shape, hops, vtype, replaces, order);
                        true
                    }
                };
            }
            // A slot taken out leaves the others at positions and a length
            // no longer known, and undef where one was (the solver's rule).
            if rest == [WriteKey::Remove] && matches!(first, WriteKey::Index(_) | WriteKey::AnyIndex | WriteKey::AnyEntry) {
                let at = match first {
                    WriteKey::Index(i) => u32::try_from(*i).unwrap_or(0),
                    _ => 0,
                };
                return extend_in_place(shape, &[WriteKey::Insert(at)], Some(&InferredType::Undef), false, order);
            }
            if !rest.is_empty() {
                // A position nothing names, with hops below: every slot may
                // be the one written below, or the write lands past the end
                // and makes an element (an escape makes none), as the
                // solver's write does.
                if matches!(first, WriteKey::AnyIndex | WriteKey::AnyEntry) {
                    if !seq.slots().is_empty() {
                        for slot in seq.slots_mut().to_mut().iter_mut() {
                            slot.map(|old| (weakly_extended(old, rest, vtype, replaces, order), ()));
                        }
                    }
                    if let Some(made) = vivify(rest, vtype, false) {
                        join_into_unknown_positions(seq, Some(&made), order, true);
                    }
                    return true;
                }
                // A write below a slot: only a slot whose position is known.
                let WriteKey::Index(i) = first else { return false };
                let (p, exact) = (seq.prefix().len(), seq.is_exact());
                let at = match usize::try_from(*i) {
                    Ok(i) if i < p => i,
                    Ok(_) if escapes(rest, vtype) || WriteKey::removes(rest) => return false,
                    Ok(i) if exact && i == p => {
                        seq.slots_mut().to_mut().push(Held::new(vivify(rest, vtype, false).unwrap_or(InferredType::Unknown)));
                        return true;
                    }
                    _ => return false,
                };
                return seq.slots_mut().to_mut()[at].edit(|elem| extend_in_place(elem, rest, vtype, replaces, order));
            }
            // The values a list edit adds, as a list reads them.
            let values = |v: Option<&InferredType>| -> InferredType {
                let v = v.cloned().unwrap_or(InferredType::Unknown);
                match v.dereferenced(false) {
                    Some(list) => list,
                    None => v,
                }
            };
            let mut as_values = seq.clone();
            as_values.form = ListForm::Values;
            match first {
                WriteKey::Prepend => {
                    grown(shape, vec![vtype.cloned().unwrap_or(InferredType::Unknown), InferredType::Sequence(as_values)], order)
                }
                WriteKey::Extend => extend_in_place(shape, &[WriteKey::Append], Some(&values(vtype)), replaces, order),
                WriteKey::Insert(at) => {
                    let stays = seq.prefix().len().min(*at as usize);
                    let added = vtype.map(|v| {
                        let list = values(Some(v));
                        list.spread(order).map_or(list, |s| s.any_element(order).unwrap_or(InferredType::Unknown))
                    });
                    let after: Vec<InferredType> = seq.slots()[stays..].iter().map(|h| h.open().into_owned()).chain(added).collect();
                    if after.is_empty() {
                        return false;
                    }
                    let one = crate::model::file_analysis::join_all(&after, order).unwrap_or(InferredType::Unknown);
                    *seq = Seq::new(seq.slots()[..stays].to_vec(), vec![Held::new(one)], Vec::new(), seq.form);
                    true
                }
                WriteKey::Clear => {
                    let changed = !seq.slots().is_empty();
                    *seq = Seq::tuple(Vec::<Held>::new().into(), seq.form);
                    changed
                }
                WriteKey::Reorder => {
                    let one = Held::new(as_values.any_element(order).unwrap_or(InferredType::Unknown));
                    let each = |hs: &[Held]| vec![one.clone(); hs.len()];
                    let sorted = Seq::new(each(seq.prefix()), each(seq.rest()), each(seq.suffix()), seq.form);
                    let changed = sorted != *seq;
                    *seq = sorted;
                    changed
                }
                // Where a list is a map, a merge makes it the map.
                WriteKey::Merge if order.holds(crate::model::file_analysis::Subsumption::ListIntoMap) => {
                    *shape = seq.as_keyed(order);
                    extend_in_place(shape, hops, vtype, replaces, order);
                    true
                }
                // Laid on the place itself, above.
                WriteKey::Merge | WriteKey::Default(_) | WriteKey::Admits(_) | WriteKey::Remove => false,
                WriteKey::Append => {
                    let v = vtype.cloned().unwrap_or(InferredType::Unknown);
                    if seq.is_exact() {
                        return grown(shape, vec![InferredType::Sequence(as_values), v], order);
                    }
                    *seq = {
                        let v = v.spread(order).map_or(v, |s| s.any_element(order).unwrap_or(InferredType::Unknown));
                        let joined: Vec<InferredType> = seq.rest().iter().chain(seq.suffix()).map(|h| h.open().into_owned()).chain([v]).collect();
                        let one = crate::model::file_analysis::join_all(&joined, order).unwrap_or(InferredType::Unknown);
                        Seq::new(seq.prefix().to_vec(), vec![Held::new(one)], Vec::new(), seq.form)
                    };
                    true
                }
                WriteKey::Shift => {
                    if !seq.prefix().is_empty() {
                        *seq = seq.tail(1, order);
                        return true;
                    }
                    // Off the front of a repeating group, whichever slot
                    // starts the list: every rotation of the group.
                    if seq.is_exact() || (seq.rest().len() == 1 && seq.suffix().is_empty()) {
                        return false;
                    }
                    *seq = one_group(seq, seq.prefix().len(), order);
                    true
                }
                WriteKey::Pop => {
                    let n = seq.slots().len();
                    if seq.is_exact() && n > 0 {
                        *seq = Seq::tuple(seq.slots()[..n - 1].to_vec().into(), seq.form);
                        return true;
                    }
                    // Off the end of an open list, whatever its length: the
                    // last slot it surely has may be the one taken, and the
                    // slot before a repeating group's end may be any of it.
                    let p = seq.prefix().len();
                    if seq.is_exact() || (p == 0 && seq.rest().len() == 1 && seq.suffix().is_empty()) {
                        return false;
                    }
                    *seq = one_group(seq, p.saturating_sub(1), order);
                    true
                }
                WriteKey::Index(i) => {
                    let (p, exact, n) = (seq.prefix().len(), seq.is_exact(), seq.slots().len());
                    let set = |slot: &mut Held| match vtype {
                        Some(v) if *slot.open() == *v => false,
                        Some(v) => {
                            *slot = Held::new(v.clone());
                            true
                        }
                        None if !replaces || *slot.open() == InferredType::Unknown => false,
                        None => {
                            *slot = Held::new(InferredType::Unknown);
                            true
                        }
                    };
                    match usize::try_from(*i) {
                        Ok(i) if i < p => set(&mut seq.slots_mut().to_mut()[i]),
                        // One past an exact list's end appends.
                        Ok(i) if exact && i == n => {
                            seq.slots_mut().to_mut().push(Held::new(vtype.cloned().unwrap_or(InferredType::Unknown)));
                            true
                        }
                        // Past the end leaves holes: every slot it held stays,
                        // and the tail repeats the value and the undef padding
                        // (`my @a = (1, 'x'); $a[5] = 'z'` is
                        // `[Numeric, String, (Undef|String)…]`).
                        Ok(_) if exact => {
                            let tail = join(&vtype.cloned().unwrap_or(InferredType::Unknown), &InferredType::Undef, order);
                            *seq = Seq::new(seq.slots().to_vec(), vec![Held::new(tail)], Vec::new(), seq.form);
                            true
                        }
                        // A negative index counts from an exact list's end.
                        Err(_) if exact && (i.unsigned_abs() as usize) <= n => set(&mut seq.slots_mut().to_mut()[n - i.unsigned_abs() as usize]),
                        // From the end of an open list: a suffix slot, else
                        // any slot of the group or (the group empty) of the
                        // prefix's tail.
                        Err(_) if !exact => {
                            let (m, sf, r) = (i.unsigned_abs() as usize, seq.suffix().len(), seq.rest().len());
                            if m <= sf {
                                return set(&mut seq.slots_mut().to_mut()[n - m]);
                            }
                            let v = vtype.cloned().unwrap_or(InferredType::Unknown);
                            let slots = seq.slots_mut().to_mut();
                            for slot in &mut slots[p.saturating_sub(m - sf)..p + r] {
                                slot.map(|old| (join(old, &v, order), ()));
                            }
                            true
                        }
                        // From the end, past an exact list's start: perl dies
                        // ("Modification of non-creatable array value"), so
                        // the list it found is all this arm leaves.
                        Err(_) => false,
                        // Past an open list's prefix: a list shorter than the
                        // index is padded with undef up to it.
                        Ok(i) if !exact && i > p => {
                            let padded = join(&vtype.cloned().unwrap_or(InferredType::Unknown), &InferredType::Undef, order);
                            join_into_unknown_positions(seq, Some(&padded), order, false)
                        }
                        // Anywhere a rest makes unknown: every slot it may be.
                        _ => join_into_unknown_positions(seq, vtype, order, false),
                    }
                }
                WriteKey::AnyIndex | WriteKey::AnyEntry => join_into_unknown_positions(seq, vtype, order, true),
                // Whoever holds the list may add to it, or store anything
                // at any position: every slot reads `T|…` and the list
                // takes any length past its known start, as a write at a
                // position nothing names does. A weak update to every
                // slot, so a larger list never escapes narrower. It stays a
                // shape, as an escaped hash does, so a read takes it over
                // the closed list it grew from.
                WriteKey::Unknown if rest.is_empty() => escape_list(seq, order),
                WriteKey::Hash(_) | WriteKey::AnyKey | WriteKey::Unknown => false,
            }
        }
        InferredType::ArrayRef | InferredType::HashRef => {
            let start = written_as_shape(shape).expect("a container of anything").into_owned();
            let mut grown = start.clone();
            // A write that leaves a container of anything as it was leaves the
            // value as it was written.
            let changed = extend_in_place(&mut grown, hops, vtype, replaces, order) && grown != start;
            if changed {
                *shape = grown;
            }
            changed
        }
        // A write lands on whichever value the place holds: each arm grows,
        // and the untyped part, which may be undef, holds what the write
        // vivifies (`$x->{k} = 1` on an untyped `$x` reads `{ k: N }|…`), as
        // the solver's write does.
        InferredType::Open(_) | InferredType::Unknown => {
            let mut grown = shape.clone();
            if let InferredType::Open(inner) = &mut grown {
                extend_in_place(inner, hops, vtype, replaces, order);
            }
            if let Some(made) = vivify(hops, vtype, false) {
                grown = join(&grown, &made, order);
            }
            let changed = grown != *shape;
            *shape = grown;
            changed
        }
        // A part of a pass still being solved grows from what it is so far.
        // A write on a frame still being solved is a term the solver
        // applies: an aux unknown the holder holds by name.
        InferredType::Pending { pass, so_far: None, part } if part.is_empty() && super::solver::engine::solves(*pass) => {
            *shape = super::solver::engine::mint_aux(
                shape.clone(),
                super::solver::engine::AuxOp::Extend { hops: hops.to_vec(), value: vtype.cloned(), replaces },
            );
            true
        }
        InferredType::Pending { pass, so_far: None, .. } => {
            crate::model::file_analysis::asked_unsolved(*pass);
            false
        }
        InferredType::Pending { so_far: Some(_), .. } => {
            let mut grown = shape.so_far(order).into_owned();
            let changed = extend_in_place(&mut grown, hops, vtype, replaces, order);
            if changed {
                *shape = grown;
            }
            changed
        }
        // A write onto values one of which the solver holds by name is one
        // term over the whole join (a write distributes over the join), not
        // one per arm.
        InferredType::Union(arms) if arms.iter().any(|a| matches!(a, InferredType::Pending { pass, so_far: None, part } if part.is_empty() && super::solver::engine::solves(*pass))) => {
            *shape = super::solver::engine::mint_aux(
                shape.clone(),
                super::solver::engine::AuxOp::Extend { hops: hops.to_vec(), value: vtype.cloned(), replaces },
            );
            true
        }
        InferredType::Union(arms) => {
            let mut changed = false;
            let grown: Vec<InferredType> = arms
                .iter()
                .map(|arm| {
                    let mut arm = arm.clone();
                    changed |= extend_in_place(&mut arm, hops, vtype, replaces, order);
                    arm
                })
                .collect();
            if changed {
                *shape = crate::model::file_analysis::join_all(&grown, order).unwrap_or(InferredType::Unknown);
            }
            changed
        }
        // A write through no reference (undef, or nothing there) makes the
        // container its first hop names, closed: nothing else stood there.
        // Only a read of such a deref sees the empty container instead.
        // TODO(write-through-undef-var): a variable whose only value is
        // `undef` (`my $r; push @$r, 'x'`) reaches its writes as the rep
        // its own deref demands (`ArrayRef`), never as `Undef`, so `$r`
        // answers `ArrayRef`, not `Sequence<String>`. Rule: a deref's
        // demanded rep is a fact about the deref, not a value the place
        // holds (owner: the solver port thread).
        InferredType::Undef => match vivify(hops, vtype, false) {
            Some(made) => {
                *shape = made;
                true
            }
            None => false,
        },
        InferredType::Optional(inner) | InferredType::Hopefully(inner) => {
            let mut grown = (**inner).clone();
            let changed = extend_in_place(&mut grown, hops, vtype, replaces, order);
            match vivify(hops, vtype, false) {
                Some(made) => {
                    *shape = join(&grown, &made, order);
                    true
                }
                None if changed => {
                    **inner = grown;
                    true
                }
                None => false,
            }
        }
        _ => false,
    }
}

/// An append onto the whole value of a loop head still being solved. The
/// append runs once per pass, so the head holds the list it entered with
/// followed by any number of what is appended: the least solution of
/// `x = e | x ++ v` is `e ++ v*` (and of `x = e | v ++ x`, `v* ++ e`). An
/// exact list keeps its slots and takes the added values as a rest, where
/// the plain write lengthens the tuple by one each round. `false` (nothing
/// done) for any other write or value, which the plain write then takes.
pub(crate) fn append_on_head(
    shape: &mut InferredType,
    hops: &[WriteKey],
    vtype: Option<&InferredType>,
    order: &dyn crate::model::file_analysis::TypeOrder,
) -> bool {
    let (extend, front) = match hops {
        [WriteKey::Append] => (false, false),
        [WriteKey::Extend] => (true, false),
        [WriteKey::Prepend] => (false, true),
        _ => return false,
    };
    let InferredType::Sequence(seq) = shape else { return false };
    if !seq.is_exact() {
        return false;
    }
    let v = vtype.cloned().unwrap_or(InferredType::Unknown);
    let v = match (extend, v.dereferenced(false)) {
        (true, Some(list)) => list,
        _ => v,
    };
    // A value the solver holds by name is the plain write's term.
    if v.holds_solver_name() {
        return false;
    }
    let elem = match v.spread(order) {
        // Adding nothing leaves the head as it entered.
        Some(s) if s.is_exact() && s.slots().is_empty() => return false,
        Some(s) => s.any_element(order).unwrap_or(InferredType::Unknown),
        None => v,
    };
    let entered = seq.slots().to_vec();
    *seq = match front {
        false => Seq::new(entered, vec![Held::new(elem)], Vec::new(), seq.form),
        true => Seq::new(Vec::new(), vec![Held::new(elem)], entered, seq.form),
    };
    true
}

/// The list `shape`, holding `entries` one after the other: an end edit's
/// values beside those it had.
fn grown(shape: &mut InferredType, entries: Vec<InferredType>, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
    let InferredType::Sequence(seq) = &*shape else { return false };
    *shape = InferredType::listed(entries.into_iter().map(InferredType::entry).collect(), seq.form, order);
    true
}

/// A write to a position the list can't place: it joins into every slot it
/// may be (past the prefix, or every slot for a computed index, which may
/// also grow the list).
fn join_into_unknown_positions(
    seq: &mut Seq,
    vtype: Option<&InferredType>,
    order: &dyn crate::model::file_analysis::TypeOrder,
    anywhere: bool,
) -> bool {
    use crate::model::file_analysis::join;
    let v = vtype.cloned().unwrap_or(InferredType::Unknown);
    // A write past what a repeating group surely holds may leave the list
    // at any length, which a group longer than one slot does not cover.
    if !seq.is_exact() && (seq.rest().len() > 1 || !seq.suffix().is_empty()) {
        *seq = one_group(seq, seq.prefix().len(), order);
    }
    let p = if anywhere { 0 } else { seq.prefix().len() };
    let slots: Vec<Held> = seq.slots().iter().enumerate().map(|(i, h)| if i < p { h.clone() } else { Held::new(join(&h.open(), &v, order)) }).collect();
    let (r, s) = (seq.rest().len(), seq.suffix().len());
    let n = slots.len();
    *seq = if seq.is_exact() {
        // A computed index may land one past the end and grow it.
        Seq::new(slots, vec![Held::new(v)], Vec::new(), seq.form)
    } else {
        Seq::new(slots[..n - r - s].to_vec(), slots[n - r - s..n - s].to_vec(), slots[n - s..].to_vec(), seq.form)
    };
    true
}

/// `seq` as an escape leaves it: [`join_into_unknown_positions`] of a
/// write of anything anywhere, kept once per slot allocation and layout
/// ([`Shared::opened_once`](crate::model::file_analysis::Shared::opened_once)),
/// as a stored list is opened by every read of it.
fn escape_list(seq: &mut Seq, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
    if !seq.is_exact() && (seq.rest().len() > 1 || !seq.suffix().is_empty()) {
        *seq = one_group(seq, seq.prefix().len(), order);
    }
    let (r, s) = (seq.rest().len() as u32, seq.suffix().len() as u32);
    let opened = seq.slots().opened_once((u64::from(r) << 32) | u64::from(s), order, |slots, order| {
        let mut open: Vec<Held> = slots.iter().map(|h| Held::new(crate::model::file_analysis::join(&h.open(), &InferredType::Unknown, order))).collect();
        if r == 0 {
            // A computed index may land one past the end and grow it.
            open.push(Held::new(InferredType::Unknown));
        }
        Some(open)
    });
    let open = opened.expect("an escape opens a list");
    *seq = match r {
        0 => Seq::laid_out(open, 1, 0, seq.form),
        _ => Seq::laid_out(open, r, s, seq.form),
    };
    true
}

/// `seq` (open) with its first `keep` slots, at most its prefix, and one
/// repeating slot holding every slot after them: it covers every length
/// from `keep` on, so it holds whatever `seq` held at a length a write moved.
fn one_group(seq: &Seq, keep: usize, order: &dyn crate::model::file_analysis::TypeOrder) -> Seq {
    debug_assert!(!seq.is_exact() && keep <= seq.prefix().len());
    let tail: Vec<InferredType> = seq.slots()[keep..].iter().map(|h| h.open().into_owned()).collect();
    let one = crate::model::file_analysis::join_all(&tail, order).expect("an open list's group has a slot");
    Seq::new(seq.slots()[..keep].to_vec(), vec![Held::new(one)], Vec::new(), seq.form)
}

/// Give a shape a rest nothing types, if it has none.
/// `rest`'s value weakly extended by a write through `hops`, the rest kept
/// where there is none: what an escape through a key the rest may hold opens.
fn extend_rest_value(rest: &mut Option<KeyRest>, hops: &[WriteKey], vtype: Option<&InferredType>, replaces: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
    let Some(r) = rest else { return false };
    let new = weakly_extended(&r.value.open(), hops, vtype, replaces, order);
    if new == *r.value.open() {
        return false;
    }
    r.value = Held::new(new);
    true
}

/// `rest` as a write nothing names below it leaves it: any key, holding
/// anything as well.
fn open_rest(rest: &mut Option<KeyRest>, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
    use crate::model::file_analysis::join;
    let new = match rest.as_ref() {
        Some(r) => KeyRest { key: Held::new(join(&r.key.open(), &InferredType::Unknown, order)), value: Held::new(join(&r.value.open(), &InferredType::Unknown, order)) },
        None => KeyRest::unknown(),
    };
    let changed = rest.as_ref() != Some(&new);
    *rest = Some(new);
    changed
}

fn open_shape(rest: &mut Option<KeyRest>) -> bool {
    if rest.is_some() {
        return false;
    }
    *rest = Some(KeyRest::unknown());
    true
}

/// The keys a write goes under, where it names every one of them.
pub(crate) fn named_keys(hops: &[WriteKey]) -> Option<Vec<&str>> {
    let keys = hops.iter().map(|h| if let WriteKey::Hash(k) = h { Some(k.as_str()) } else { None });
    keys.collect::<Option<Vec<_>>>().filter(|ks| !ks.is_empty())
}

/// The writes to a class's slot. They run in any order and any number of
/// times, as a loop's body does, so the slot is one unknown over its own name
/// and lays them all (`AuxOp::Relay`): one that grows what another left (a push
/// onto the slot's list) settles where the unknown does. None is laid before
/// that: write by write, each base would hold every write before it.
#[derive(Default)]
pub(super) struct SlotWrites<'w> {
    /// They are a set, so one already in it adds nothing: every copy out of a
    /// slot escapes it, which is one write per reader.
    had: super::QuerySet<(&'w [WriteKey], Option<InferredType>)>,
    /// The container each makes where nothing is there, as Perl does: some
    /// object of the class may hold nothing yet, whatever other writes leave.
    /// Made only where no other write is known, the slot would shrink as
    /// another write's object settles (Lean: `Gate.alone_not_mono`).
    made: Vec<InferredType>,
    /// Some write makes one under a named key: the solver makes those, all of
    /// them as one hash (`engine::lay_writes`).
    named: bool,
    /// The writes to lay, and where the last of them stands.
    writes: Vec<(Vec<WriteKey>, Option<InferredType>)>,
    last: Option<usize>,
}

impl<'w> SlotWrites<'w> {
    /// `value` written through `hops`, by the edit at `at`.
    pub(super) fn add(&mut self, hops: &'w [WriteKey], value: Option<InferredType>, at: usize) {
        if !self.had.insert((hops, value.clone())) {
            crate::util::ghost_stats::count("slot_writes.same");
            return;
        }
        match hops.first() {
            Some(WriteKey::Hash(_)) => self.named = self.named || vivify(hops, value.as_ref(), true).is_some(),
            _ => self.made.extend(vivify(hops, value.as_ref(), true)),
        }
        self.writes.push((hops.to_vec(), value));
        self.last = Some(at);
    }

    /// Whether the solver finds a place for some write where nothing stands.
    pub(super) fn makes_a_named_key(&self) -> bool {
        self.named
    }

    /// The slot over `base`, what else stands in it, as an unknown still to be
    /// solved, and where its last write stands. `None`: no write, or none that
    /// finds a place.
    pub(super) fn laid_on(mut self, base: Option<&InferredType>, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<(InferredType, usize)> {
        use crate::model::file_analysis::{join, join_all};
        let last = self.last?;
        // By halves: one at a time, each join goes over the keys of every one
        // before it.
        while self.made.len() > 1 {
            self.made = self.made.chunks(2).filter_map(|two| join_all(two, order)).collect();
        }
        let slot = match (self.made.pop(), base) {
            (Some(made), Some(base)) => join(&made, base, order),
            (Some(made), None) => made,
            (None, Some(base)) => base.clone(),
            (None, None) => return None,
        };
        Some((super::solver::engine::mint_aux(slot, super::solver::engine::AuxOp::Relay { writes: self.writes }), last))
    }
}

/// The value a write autovivifies below a missing key, as Perl does: a
/// closed shape holding just the written path, typed from the RHS at the
/// leaf. A missing array autovivifies as a tuple only at index 0, the one
/// slot a fresh array can be written at without holes (a slot the RHS can't
/// type is `Unknown`, since a tuple has no untyped slot); at a later index
/// it is an `ArrayRef`, which says nothing about elements. `open` opens
/// every vivified hash: the write may land on a value that already stood.
/// TODO(element-typed-array): a tuple is only right while nothing else
/// writes the array; these writes move to an element-typed array when the
/// lattice has one.
pub(crate) fn vivify(hops: &[WriteKey], vtype: Option<&InferredType>, open: bool) -> Option<InferredType> {
    use crate::model::file_analysis::SharedKeys;
    if escapes(hops, vtype) || WriteKey::removes(hops) {
        return None;
    }
    let Some((first, rest)) = hops.split_first() else { return vtype.cloned() };
    match first {
        WriteKey::Hash(k) => Some(InferredType::HashWithKeys {
            keys: SharedKeys::in_order(vec![(k.clone(), vivify(rest, vtype, open).map(Held::new))]),
            rest: open.then(KeyRest::unknown),
            form: ListForm::Ref,
        }),
        WriteKey::Index(0) => Some(InferredType::Sequence(Seq::tuple(
            vec![vivify(rest, vtype, open).unwrap_or(InferredType::Unknown)].into(),
            ListForm::Ref,
        ))),
        // Holes before the slot: a list of what it holds.
        WriteKey::Index(i) if *i > 0 => Some(list_holding(vivify(rest, vtype, open))),
        // A computed key still names the container it writes into, and
        // the one entry it made, as a computed key into a hash with no rest
        // makes its rest.
        WriteKey::AnyKey => Some(InferredType::HashWithKeys {
            keys: SharedKeys::new(Vec::new()),
            rest: Some(match open {
                true => KeyRest::unknown(),
                false => KeyRest {
                    key: Held::new(InferredType::String),
                    value: Held::new(vivify(rest, vtype, false).unwrap_or(InferredType::Unknown)),
                },
            }),
            form: ListForm::Ref,
        }),
        WriteKey::AnyIndex => Some(list_holding(vivify(rest, vtype, open))),
        // A push or unshift onto nothing is a list of what it added.
        WriteKey::Append | WriteKey::Prepend => {
            let v = vtype.cloned().unwrap_or(InferredType::Unknown);
            // How many values one the solver holds by name gives is its
            // solved value's to say: the push is a term of its system.
            if v.holds_solver_name() {
                let none = InferredType::Sequence(Seq::tuple(Vec::<InferredType>::new().into(), ListForm::Ref));
                let push = super::solver::engine::AuxOp::Extend { hops: vec![WriteKey::Append], value: Some(v), replaces: false };
                return Some(super::solver::engine::mint_aux(none, push));
            }
            Some(InferredType::listed(vec![v.entry()], ListForm::Ref, &crate::model::file_analysis::Unordered))
        }
        // A shift, pop or clear of nothing makes the list it edits, empty.
        WriteKey::Shift | WriteKey::Pop | WriteKey::Clear => Some(InferredType::Sequence(Seq::tuple(Vec::<InferredType>::new().into(), ListForm::Ref))),
        // Nothing there is what the use makes of undef.
        WriteKey::Admits(needs) if rest.is_empty() => Some(InferredType::Undef.admitted(*needs, &crate::model::file_analysis::Unordered)).filter(|t| !t.is_never()),
        WriteKey::Admits(_) => None,
        // A computed subscript names no kind of container, and an edit of
        // a list or map that is not there makes nothing.
        WriteKey::Index(_)
        | WriteKey::Unknown
        | WriteKey::AnyEntry
        | WriteKey::Extend
        | WriteKey::Insert(_)
        | WriteKey::Merge
        | WriteKey::Reorder
        | WriteKey::Default(_)
        | WriteKey::Remove => None,
    }
}

/// A list of `elem` at no known position; `ArrayRef` when nothing types it.
fn list_holding(elem: Option<InferredType>) -> InferredType {
    match elem {
        Some(e) if e.is_known() => InferredType::list_of(e, ListForm::Ref),
        _ => InferredType::ArrayRef,
    }
}
