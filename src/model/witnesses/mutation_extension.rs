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
/// join past the construct holding it folds the paths. The solver's write
/// lays it (`engine::write_closed`), or holds it as a term where a value it
/// has not solved is part of it.
pub(crate) fn extend_in_place(shape: &mut InferredType, hops: &[WriteKey], vtype: Option<&InferredType>, replaces: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
    extend_in_place_typing(shape, hops, vtype, replaces, order, None)
}

/// `extend_in_place`, typing with `type_lazy` the right sides put off that
/// the write looks into, so the write lands on their values (the others
/// stay put off).
pub(crate) fn extend_in_place_typing(shape: &mut InferredType, hops: &[WriteKey], vtype: Option<&InferredType>, replaces: bool, order: &dyn crate::model::file_analysis::TypeOrder, mut type_lazy: Option<super::solver::engine::TypeLazy<'_>>) -> bool {
    use super::solver::engine::{lazy_named, mint_aux, write_closed, AuxOp, Closed};
    if hops.is_empty() {
        return false;
    }
    // A value that never comes is never stored: the container the write
    // would leave needs it (composites are strict,
    // `InferredType::holds_never_part`), so nothing is left.
    if let Some(never) = vtype.filter(|v| v.is_never()) {
        let changed = !shape.is_never();
        *shape = never.clone();
        return changed;
    }
    let (mut base, mut value) = (std::borrow::Cow::Borrowed(&*shape), vtype.map(std::borrow::Cow::Borrowed));
    let laid = loop {
        // A write on or of a value naming unknowns the solver holds is an
        // operation on them: one term, however many arms the value has (a
        // write distributes over the join). A right side typed below may be
        // the first to name one.
        if base.names_a_pass() || value.as_deref().is_some_and(InferredType::names_a_pass) {
            let (base, value) = (base.into_owned(), value.map(std::borrow::Cow::into_owned));
            *shape = mint_aux(base, AuxOp::Extend { hops: hops.to_vec(), value, replaces });
            return true;
        }
        let names = match write_closed(&base, hops, value.as_deref(), replaces, order) {
            Closed::Laid(t) => break Some(t),
            Closed::Declined => break None,
            Closed::Lazy(names) => names,
        };
        let Some(type_lazy) = type_lazy.as_mut() else { break None };
        // Each round types what the write looks into.
        let mut typed = |x: &InferredType| lazy_named(x, &names).map(&mut **type_lazy);
        let b = base.rewrite_marked(NodeMark::Lazy, order, &mut typed, &mut |_| None);
        let v = value.as_ref().and_then(|v| v.rewrite_marked(NodeMark::Lazy, order, &mut typed, &mut |_| None));
        if b.is_none() && v.is_none() {
            break None;
        }
        base = b.map_or(base, std::borrow::Cow::Owned);
        value = v.map(std::borrow::Cow::Owned).or(value);
    };
    // A write the solver could not take whole (a value past what it prints)
    // leaves what stood, or anything: nothing it did is under that.
    let laid = laid.unwrap_or_else(|| {
        crate::util::ghost_stats::count("extend.untold");
        crate::model::file_analysis::join(shape, &InferredType::Unknown, order)
    });
    let changed = laid != *shape;
    *shape = laid;
    changed
}

/// Whether a write is an escape: it writes nothing named at its end, so it
/// only opens what it finds. It makes no key, element or container on its
/// way (a copy of a missing key is undef, which nothing shares), and leaves
/// an atom as it was (a write through a string is no write).
pub(crate) fn escapes<V>(hops: &[WriteKey], vtype: Option<V>) -> bool {
    vtype.is_none() && hops.last() == Some(&WriteKey::Unknown)
}

/// Whether `t` names a pass, and every pass it names is an unknown the
/// solver holds bare (`InferredType::holds_solver_name`, at any depth).
pub(super) fn names_only_held(t: &InferredType) -> bool {
    t.names_a_pass() && !t.holds_mark(NodeMark::PassPart) && t.passes_named().into_iter().all(super::solver::engine::solves)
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
