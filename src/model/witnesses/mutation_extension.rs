//! The mutation-extension pass: a write through a variable extends the
//! shape it lands in (`docs/adr/structural-shapes.md`).
//!
//! A write is a DELTA (`WitnessPayload::Extend`): the key it adds and the
//! value it writes. The shape a read sees is the value standing
//! at each write with that write's delta laid over it, folded when the place
//! is read (`ReducerRegistry::lower_extensions`) — never a copy of the grown
//! shape per write, which is N² keys for N writes to one hash.

use super::*;
use crate::model::file_analysis::{Held, KeyRest, KeyWrite, ListForm, Seq, WriteKey};

/// Push one `Extend` delta per `KeyWrite`, on the writes beside the place
/// it goes through (`PlaceWrites`). For each:
///
/// - unconditional static-key write → the key joins the shape it lands in,
///   its value the RHS expression (a write to an already-known key retypes
///   its value);
/// - dynamic key, syntactically conditional write, or a write whose scope
///   chain crosses a boundary before reaching the binding's scope (nested
///   block / closure — execution unknowable) → `widen`: the shape opens.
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
    key_writes: &[KeyWrite],
    bindings: &[(crate::model::file_analysis::Binding, ScopeId)],
) {
    debug_assert_eq!(bindings.len(), key_writes.len());
    for (w, (binding, home)) in key_writes.iter().zip(bindings) {
        let place = crate::model::file_analysis::Place::variable(binding.clone());
        // Climbing past the write's own scope means the write may not have
        // run by read time.
        let widen = w.conditional || *home != w.scope;
        let value = w.rhs_span.map(|s| WrittenValue { expr: WitnessAttachment::Expr(s), slot: w.rhs_slot });
        let source = WitnessSource::Builder("mutation_extension".into());
        // Zero-width at the write: invisible to reads before it.
        let span = Span { start: w.span.start, end: w.span.start };
        if let (WriteKey::Hash(slot), false) = (&w.key, w.path.is_empty()) {
            let ext = KeyExtension { hops: w.path.clone(), value: value.clone(), replaces: w.replaces, widen };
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
        let hops = std::iter::once(w.key.clone()).chain(w.path.iter().cloned()).collect();
        bag.push(Witness {
            attachment: WitnessAttachment::PlaceWrites(Box::new(place)),
            source,
            payload: WitnessPayload::Extend(KeyExtension { hops, value, replaces: w.replaces, widen }),
            span,
        });
    }
}

/// The sites of a place's witnesses other than its deltas, sorted for
/// the two questions `boundary` asks.
pub(super) struct SpanIndex {
    starts: Vec<Point>,
    region_ends: Vec<Point>,
}

impl SpanIndex {
    pub(super) fn of<'a>(others: impl Iterator<Item = &'a Witness>) -> Self {
        let mut starts = Vec::new();
        let mut region_ends = Vec::new();
        for w in others {
            starts.push(w.span.start);
            if w.span.start != w.span.end {
                region_ends.push(w.span.end);
            }
        }
        starts.sort();
        region_ends.sort();
        SpanIndex { starts, region_ends }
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

/// `shape` after a write through `hops` (outermost key first), in place: a
/// static key at the end joins the shape, its value `vtype`; a key on the
/// way extends that key's value; a dynamic or index key, or a write that may
/// not have run (`widen`), opens the shape it lands on. `false` when the
/// write says nothing new.
///
/// In place because the fold owns the shape it grows: a key list is copied
/// only while it is still shared with the value it started from, so N writes
/// copy it once, not N times.
pub(super) fn extend_in_place(
    shape: &mut InferredType,
    hops: &[WriteKey],
    vtype: Option<&InferredType>,
    replaces: bool,
    widen: bool,
) -> bool {
    let Some((first, rest)) = hops.split_first() else { return false };
    match shape {
        InferredType::HashWithKeys { keys, rest: key_rest, .. } => {
            let WriteKey::Hash(k) = first else { return open_shape(key_rest) };
            let Some(i) = keys.iter().position(|(name, _)| name == k) else {
                if widen {
                    return open_shape(key_rest);
                }
                // An open shape may already hold the key, so what lies below
                // it is not just this write's path.
                keys.to_mut().push((k.to_string(), vivify(rest, vtype, key_rest.is_some()).map(Held::new)));
                return true;
            };
            if rest.is_empty() {
                if widen {
                    return open_shape(key_rest);
                }
                if (vtype.is_none() && !replaces) || keys[i].1.as_ref().map(|held| held.open()).as_deref() == vtype {
                    return false;
                }
                keys.to_mut()[i].1 = vtype.cloned().map(Held::new);
                return true;
            }
            if keys[i].1.is_none() {
                return false;
            }
            // Grown where it stands: a chain of writes under one key copies
            // the inner list once, not once per write.
            let inner = keys.to_mut()[i].1.as_mut().expect("checked above");
            inner.edit(|inner| extend_in_place(inner, rest, vtype, replaces, widen))
        }
        // A tuple slot: only the sound moves, retyping an in-bounds slot or
        // appending at exactly `len`. A write past `len` leaves holes, so the
        // tuple degrades to `ArrayRef`. A tuple has no open flag to widen
        // into, so a conditional or dynamic write changes nothing.
        InferredType::Sequence(seq) => {
            // A write into a rest is the writes layer's; a tuple's own slots
            // move only while its length is exact.
            if !seq.is_exact() {
                return false;
            }
            let elems = seq.slots_mut();
            let WriteKey::Index(i) = first else { return false };
            if widen || *i < 0 {
                return false;
            }
            let i = *i as usize;
            if i > elems.len() {
                *shape = InferredType::ArrayRef;
                return true;
            }
            if !rest.is_empty() {
                if i == elems.len() {
                    elems.to_mut().push(Held::new(vivify(rest, vtype, false).unwrap_or(InferredType::Unknown)));
                    return true;
                }
                return elems.to_mut()[i].edit(|elem| extend_in_place(elem, rest, vtype, replaces, widen));
            }
            match (i.cmp(&elems.len()), vtype) {
                (std::cmp::Ordering::Less, None) if !replaces || *elems[i].open() == InferredType::Unknown => false,
                (std::cmp::Ordering::Less, None) => {
                    elems.to_mut()[i] = Held::new(InferredType::Unknown);
                    true
                }
                (std::cmp::Ordering::Less, Some(vt)) if *elems[i].open() == *vt => false,
                (std::cmp::Ordering::Less, Some(vt)) => {
                    elems.to_mut()[i] = Held::new(vt.clone());
                    true
                }
                (_, vt) => {
                    elems.to_mut().push(Held::new(vt.cloned().unwrap_or(InferredType::Unknown)));
                    true
                }
            }
        }
        _ => false,
    }
}

/// Give a shape a rest nothing types, if it has none.
fn open_shape(rest: &mut Option<KeyRest>) -> bool {
    if rest.is_some() {
        return false;
    }
    *rest = Some(KeyRest::unknown());
    true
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
pub(super) fn vivify(hops: &[WriteKey], vtype: Option<&InferredType>, open: bool) -> Option<InferredType> {
    use crate::model::file_analysis::SharedKeys;
    let Some((first, rest)) = hops.split_first() else { return vtype.cloned() };
    match first {
        WriteKey::Hash(k) => Some(InferredType::HashWithKeys {
            keys: SharedKeys::new(vec![(k.clone(), vivify(rest, vtype, open).map(Held::new))]),
            rest: open.then(KeyRest::unknown),
            form: ListForm::Ref,
        }),
        WriteKey::Index(0) => Some(InferredType::Sequence(Seq::tuple(
            vec![vivify(rest, vtype, open).unwrap_or(InferredType::Unknown)].into(),
            ListForm::Ref,
        ))),
        WriteKey::Index(i) if *i > 0 => Some(InferredType::ArrayRef),
        // A computed key still names the container it writes into.
        WriteKey::AnyKey => Some(InferredType::HashWithKeys {
            keys: SharedKeys::new(Vec::new()),
            rest: Some(KeyRest::unknown()),
            form: ListForm::Ref,
        }),
        WriteKey::AnyIndex => Some(InferredType::ArrayRef),
        WriteKey::Index(_) | WriteKey::Unknown => None,
    }
}
