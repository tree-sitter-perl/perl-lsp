//! Reading a list: an index, any element, the keys, a tail, how many values
//! it gives where a list is read, and what a list of entries measures to
//! (`docs/adr/sequence-types.md` §Reads).

use super::types::merge_seqs;
use super::{join, join_all, Held, InferredType, KeyRest, ListForm, ListValues, Seq, SharedKeys, SharedSeq, Subsumption, TypeOrder, Unordered};
use crate::model::witnesses::{RefRep, ScalarUse, UndefAtUse, Use, UseNeeds};

fn value(h: &Held) -> InferredType {
    h.open().into_owned()
}

/// A slot's value as an element of a list someone holds: the list is there,
/// so a slot it may lack is no question for the one reading what it holds.
fn present(h: &Held) -> InferredType {
    h.open().without_hope().clone()
}

impl Seq {
    /// What index `i` reads. A prefix slot is proven, an index the rest may
    /// hold is hoped for, and an index past an exact tuple's end is undef.
    /// A negative index counts from the end: a suffix slot is proven, and
    /// past the suffix the read reaches the rest group and every prefix slot
    /// that end could land on.
    pub fn element_at(&self, i: i32, order: &dyn TypeOrder) -> InferredType {
        if self.is_exact() {
            let n = self.slots().len() as i64;
            let idx = if i < 0 { n + i as i64 } else { i as i64 };
            return if idx < 0 || idx >= n { InferredType::Undef } else { value(&self.slots()[idx as usize]) };
        }
        let (p, r, x) = (self.prefix(), self.rest(), self.suffix());
        let (pl, rl, xl) = (p.len() as i64, r.len() as i64, x.len() as i64);
        let mut reach: Vec<InferredType> = Vec::new();
        if i >= 0 {
            let i = i as i64;
            if i < pl {
                return value(&p[i as usize]);
            }
            let off = i - pl;
            reach.push(present(&r[(off % rl) as usize]));
            // Suffix slot `j` sits `j` past some whole number of groups.
            reach.extend(x.iter().enumerate().filter(|(j, _)| (off - *j as i64) >= 0 && (off - *j as i64) % rl == 0).map(|(_, h)| present(h)));
        } else {
            let k = -(i as i64);
            if k <= xl {
                return value(&x[(xl - k) as usize]);
            }
            let back = k - xl;
            reach.push(present(&r[(rl - 1 - (back - 1) % rl) as usize]));
            // Prefix slot `j` sits `pl - j` before the rest, past some whole
            // number of groups.
            reach.extend(
                p.iter()
                    .enumerate()
                    .filter(|(j, _)| {
                        let d = back - (pl - *j as i64);
                        d >= 0 && d % rl == 0
                    })
                    .map(|(_, h)| present(h)),
            );
        }
        InferredType::hoped(join_all(&reach, order).unwrap_or(InferredType::Unknown))
    }

    /// Any of the values it holds: the join of every slot.
    pub fn any_element(&self, order: &dyn TypeOrder) -> Option<InferredType> {
        self.slots().joined_once(order, |slots, order| join_all(&slots.iter().map(present).collect::<Vec<_>>(), order))
    }

    /// The list from index `n` on (`my ($a, @rest) = …`). Past the prefix
    /// the tail starts somewhere in the rest, how far in unknown, so one
    /// slot holds anything the rest or the suffix may.
    pub fn tail(&self, n: usize, order: &dyn TypeOrder) -> Seq {
        if self.is_exact() {
            let slots: Vec<Held> = self.slots().iter().skip(n).cloned().collect();
            return Seq::tuple(SharedSeq::new(slots), self.form);
        }
        let p = self.prefix();
        if n <= p.len() {
            return Seq::new(p[n..].to_vec(), self.rest().to_vec(), self.suffix().to_vec(), self.form);
        }
        let all: Vec<InferredType> = self.rest().iter().chain(self.suffix()).map(present).collect();
        Seq::new(Vec::new(), vec![Held::new(join_all(&all, order).unwrap_or(InferredType::Unknown))], Vec::new(), self.form)
    }

    /// This list as the keyed shape its positions make, where a list is a
    /// map (`Subsumption::ListIntoMap`): each prefix slot under its index,
    /// and the rest and the suffix, whose positions are not known, a rest
    /// of (integer, any of their values).
    pub fn as_keyed(&self, order: &dyn TypeOrder) -> InferredType {
        let keys = self.prefix().iter().enumerate().map(|(i, h)| (i.to_string(), Some(h.clone()))).collect::<Vec<_>>();
        let rest = (!self.is_exact()).then(|| {
            let values: Vec<InferredType> = self.rest().iter().chain(self.suffix()).map(present).collect();
            KeyRest { key: Held::new(InferredType::Numeric), value: Held::new(join_all(&values, order).unwrap_or(InferredType::Unknown)) }
        });
        InferredType::HashWithKeys { keys: SharedKeys::in_order(keys), rest, form: self.form }
    }

    /// How many values this gives where a list is read: a reference is one.
    fn values_given(&self) -> ListValues {
        if self.form == ListForm::Ref {
            return ListValues::Exactly(1);
        }
        if self.is_exact() {
            return ListValues::Exactly(self.slots().len() as u32);
        }
        let fixed = self.prefix().len() + self.suffix().len();
        if fixed % 2 == 0 && self.rest().len() % 2 == 0 {
            ListValues::Even
        } else {
            ListValues::Any
        }
    }

    /// The value a read of the slot at `at` gives, where `at` was a place
    /// in a list this one has since grown from: a place that no longer
    /// stands alone reads every slot it may have merged into.
    pub(super) fn slot_at(&self, at: super::recursion::SlotAt, order: &dyn TypeOrder) -> Option<InferredType> {
        use super::recursion::SlotAt;
        let (p, r, x) = (self.prefix(), self.rest(), self.suffix());
        let beyond = |from: &[Held]| join_all(&from.iter().chain(x).map(value).collect::<Vec<_>>(), order);
        match at {
            SlotAt::Prefix(i) => match p.get(i as usize) {
                Some(h) => Some(value(h)),
                None => beyond(r),
            },
            SlotAt::Rest { at, of } if r.len() == of as usize => Some(value(&r[at as usize])),
            SlotAt::Rest { .. } => join_all(&r.iter().map(value).collect::<Vec<_>>(), order),
            SlotAt::Suffix { at, of } if x.len() == of as usize => Some(value(&x[at as usize])),
            SlotAt::Suffix { .. } => beyond(r),
        }
    }

    /// The list `entries` give where each is read as the values it gives
    /// (`return (1, @rows)`, `[$x, f()]`): a list of values splices in, a
    /// hash its pairs, anything else is one value. After a list of unknown
    /// length the entries are a suffix; after two, one rest slot holds
    /// anything between them. A list a spread made is computed, and past
    /// `COMPUTED_SLOTS` positions its slots fold into a rest. An entry of a
    /// list written out reaches here through `InferredType::as_entry`, so
    /// one nothing types counts as one value only where its syntax gives one.
    pub fn measured(entries: Vec<InferredType>, form: ListForm, order: &dyn TypeOrder) -> Seq {
        // A free binder (a stored system's receiver or argument n) is one
        // value: the call measured its places before binding them.
        let free = |t: &InferredType| matches!(t, InferredType::Pending { pass, so_far: None, part } if part.is_empty() && crate::model::witnesses::solver::engine::is_free(*pass));
        Seq::measure(entries, form, order, &|_, t| !free(t))
    }

    /// The values a call passes, each entry one place as the call counted
    /// it: a value the solver still holds by name is one value, since the
    /// syntax of its place gave one, up to `lists_from`, the first place
    /// that may give a list nothing has measured yet (`PassedArgs`).
    pub fn measured_places(entries: Vec<InferredType>, lists_from: Option<usize>, form: ListForm, order: &dyn TypeOrder) -> Seq {
        Seq::measure(entries, form, order, &|i, _| lists_from.is_some_and(|n| i >= n))
    }

    /// `measured`, a value the solver holds by name taken for a list of any
    /// length where `held_list` says it may be one, else for one value.
    fn measure(entries: Vec<InferredType>, form: ListForm, order: &dyn TypeOrder, held_list: &dyn Fn(usize, &InferredType) -> bool) -> Seq {
        let mut prefix: Vec<Held> = Vec::new();
        let mut rest: Vec<Held> = Vec::new();
        let mut suffix: Vec<Held> = Vec::new();
        let mut spliced = false;
        for (i, t) in entries.into_iter().enumerate() {
            // A value the solver still holds by name may be a list of any
            // length: a caller that can hold the list as a term builds it
            // with `InferredType::listed`, every other reads it so.
            let held = t.holds_solver_name();
            let t = match held && held_list(i, &t) {
                true => InferredType::list_of(InferredType::Unknown, ListForm::Values),
                false => t,
            };
            let one = held && !matches!(t, InferredType::Sequence(_));
            let Some(s) = (!one).then(|| t.spread(order)).flatten() else {
                (if rest.is_empty() { &mut prefix } else { &mut suffix }).push(Held::new(t));
                continue;
            };
            spliced = true;
            (if rest.is_empty() { &mut prefix } else { &mut suffix }).extend(s.prefix().iter().cloned());
            if s.is_exact() {
                continue;
            }
            if rest.is_empty() {
                rest = s.rest().to_vec();
            } else {
                let all: Vec<InferredType> = rest.iter().chain(&suffix).chain(s.rest()).map(present).collect();
                rest = vec![Held::new(join_all(&all, order).unwrap_or(InferredType::Unknown))];
                suffix.clear();
            }
            suffix.extend(s.suffix().iter().cloned());
        }
        // A list made of others is computed: past its room it keeps a rest
        // (pick 7). A written one keeps every slot.
        let seq = Seq::new(prefix, rest, suffix, form);
        if spliced {
            seq.capped(order)
        } else {
            seq
        }
    }
}

impl InferredType {
    /// The values this gives where a list is read, when it gives other than
    /// one: a list of values, or a hash's pairs (a key and any of its
    /// values, as many pairs as it has keys when every key is proven, else
    /// a rest of pairs).
    pub(crate) fn spread(&self, order: &dyn TypeOrder) -> Option<Seq> {
        match self {
            InferredType::Sequence(s) if s.form == ListForm::Values => Some(s.clone()),
            InferredType::HashWithKeys { keys, rest, form: ListForm::Values } => {
                let values: Vec<InferredType> = keys
                    .iter()
                    .map(|(_, v)| v.as_ref().map_or(InferredType::Unknown, present))
                    .chain(rest.iter().map(|r| present(&r.value)))
                    .collect();
                let key = rest.as_ref().map_or(InferredType::String, |r| join(&InferredType::String, &present(&r.key), order));
                let pair = [Held::new(key), Held::new(join_all(&values, order).unwrap_or(InferredType::Unknown))];
                let proven = rest.is_none() && keys.iter().all(|(_, v)| !v.as_ref().is_some_and(Held::is_hoped));
                Some(if proven {
                    Seq::tuple(SharedSeq::new(keys.iter().flat_map(|_| pair.iter().cloned()).collect()), ListForm::Values)
                } else {
                    Seq::new(Vec::new(), pair.to_vec(), Vec::new(), ListForm::Values)
                })
            }
            // A spread reads the list, and a read into a pass still being
            // solved reads it as far as it is solved: a pass among the
            // values this may be gives the values it has so far, and one
            // not solved at all any number of values, as its other reads
            // read it top (`so_far`). Taken for one value, the list's
            // values would be held in a slot by the pass's name; taken for
            // none, the read would depend on whether an earlier query had
            // solved the pass.
            InferredType::Pending { so_far: Some(_), .. } => self.so_far().spread(order),
            // a list that may be absent or undef: `@{undef}` gives no values
            // (or dies, under strict), never an undef value
            InferredType::Hopefully(inner) | InferredType::Optional(inner) => {
                let s = inner.spread(order)?;
                let none = Seq::tuple(SharedSeq::new(Vec::new()), ListForm::Values);
                Some(match merge_seqs(&[&s, &none], order, &mut |_| {}) {
                    InferredType::Sequence(m) => m,
                    _ => Seq::new(Vec::new(), vec![Held::new(InferredType::Unknown)], Vec::new(), ListForm::Values),
                })
            }
            // A list beside `…` is that list or another of any length.
            InferredType::Open(known) => {
                let s = known.spread(order)?;
                let any = Seq::new(Vec::new(), vec![Held::new(InferredType::Unknown)], Vec::new(), ListForm::Values);
                Some(match merge_seqs(&[&s, &any], order, &mut |_| {}) {
                    InferredType::Sequence(m) => m,
                    _ => any,
                })
            }
            InferredType::Pending { pass, so_far: None, .. } => {
                super::recursion::asked_unsolved_at(*pass, "spread");
                Some(Seq::new(Vec::new(), vec![Held::new(InferredType::Unknown)], Vec::new(), ListForm::Values))
            }
            InferredType::Union(arms) => {
                // the arms that are lists splice; the rest are one value
                // together, as they would be alone
                let mut spreads: Vec<Seq> = Vec::new();
                let mut ones: Vec<&InferredType> = Vec::new();
                for a in arms.iter() {
                    match a.spread(order) {
                        Some(s) => spreads.push(s),
                        None => ones.push(a),
                    }
                }
                if spreads.is_empty() {
                    return None;
                }
                if !ones.is_empty() {
                    let ones: Vec<InferredType> = ones.into_iter().cloned().collect();
                    let one = join_all(&ones, order).unwrap_or(InferredType::Unknown);
                    spreads.push(Seq::tuple(SharedSeq::new(vec![Held::new(one)]), ListForm::Values));
                }
                let refs: Vec<&Seq> = spreads.iter().collect();
                Some(match merge_seqs(&refs, order, &mut |_| {}) {
                    InferredType::Sequence(s) => s,
                    _ => Seq::new(Vec::new(), vec![Held::new(InferredType::Unknown)], Vec::new(), ListForm::Values),
                })
            }
            _ => None,
        }
    }

    /// Whether this is, or has as an arm, a value the solver holds bare
    /// by name: how many values it gives is known only once it is solved.
    pub(crate) fn holds_solver_name(&self) -> bool {
        let held = |a: &InferredType| matches!(a, InferredType::Pending { pass, so_far: None, part } if part.is_empty() && crate::model::witnesses::solver::engine::solves(*pass));
        match self {
            InferredType::Union(arms) => arms.iter().any(held),
            InferredType::Optional(inner) | InferredType::Open(inner) | InferredType::Hopefully(inner) => inner.holds_solver_name(),
            t => held(t),
        }
    }

    /// The list `entries` give, read as values (`Seq::measured`). From the
    /// first entry the solver holds by name on, each entry is a push onto
    /// the list so far, a term its system solves (an `Extend` aux), so the
    /// entry splices or is one value as its solved value says.
    pub fn listed(entries: Vec<InferredType>, form: ListForm, order: &dyn TypeOrder) -> InferredType {
        let Some(first) = entries.iter().position(InferredType::holds_solver_name) else {
            return InferredType::Sequence(Seq::measured(entries, form, order));
        };
        let mut entries = entries;
        let pushed = entries.split_off(first);
        let mut list = InferredType::Sequence(Seq::measured(entries, form, order));
        for e in pushed {
            list = crate::model::witnesses::solver::engine::mint_aux(
                list,
                crate::model::witnesses::solver::engine::AuxOp::Extend { hops: vec![super::WriteKey::Append], value: Some(e), replaces: false },
            );
        }
        list
    }

    /// What an entry of a list written out gives, `self` being what its
    /// value reads (`Unknown` where nothing types it): an entry whose syntax
    /// can give a list (`EntryGives::List`) and that nothing types is a list
    /// of unknown length, so no position after it is known. A typed entry
    /// gives what its type gives.
    pub fn as_entry(self, gives: super::EntryGives) -> InferredType {
        match (self, gives) {
            (InferredType::Unknown, super::EntryGives::List) => {
                InferredType::Sequence(Seq::new(Vec::new(), vec![Held::new(InferredType::Unknown)], Vec::new(), ListForm::Values))
            }
            (t, _) => t,
        }
    }

    /// How many values this gives where a list is read (a call among a
    /// call's arguments): a list of values its length, a hash twice its
    /// keys, a list or hash of unknown length some number (an even one for
    /// pairs), and anything else one value.
    pub fn list_values(&self) -> ListValues {
        match self {
            InferredType::Union(arms) => {
                let mut counts = arms.iter().map(InferredType::list_values);
                let first = counts.next().unwrap_or(ListValues::Exactly(1));
                counts.fold(first, |a, b| match (a, b) {
                    _ if a == b => a,
                    (ListValues::Any, _) | (_, ListValues::Any) => ListValues::Any,
                    _ if [a, b].iter().all(|c| matches!(c, ListValues::Even) || matches!(c, ListValues::Exactly(n) if n % 2 == 0)) => {
                        ListValues::Even
                    }
                    _ => ListValues::Any,
                })
            }
            InferredType::Hopefully(inner) => inner.list_values(),
            other => other.spread(&Unordered).map_or(ListValues::Exactly(1), |s| s.values_given()),
        }
    }

    /// What `->[i]` reads off this value (`Seq::element_at`); through a list
    /// that may be absent, a value that may be. `None` for a value that is
    /// no list, or a slot nothing types.
    pub fn element(&self, i: i32, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            InferredType::Sequence(seq) => Some(seq.element_at(i, order)).filter(InferredType::is_known),
            InferredType::Hopefully(inner) => inner.element(i, order).map(InferredType::hoped),
            _ => None,
        }
    }

    /// The `n`-th value a list assignment takes of this (`ProjectionStep::Slot`):
    /// a list's `n`-th, and any other value is a one-value list.
    pub fn slot(&self, n: u32, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            InferredType::Hopefully(inner) => inner.slot(n, order).map(InferredType::hoped),
            InferredType::Unknown => None,
            t => match t.spread(order) {
                Some(seq) => InferredType::Sequence(seq).element(n as i32, order),
                None if n == 0 => Some(t.clone()),
                None => Some(InferredType::Undef),
            },
        }
    }

    /// The list from index `n` on, for a value that is a list.
    pub fn tail(&self, n: usize, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            InferredType::Sequence(seq) => Some(InferredType::Sequence(seq.tail(n, order))),
            InferredType::ArrayRef => Some(InferredType::ArrayRef),
            InferredType::Hopefully(inner) => inner.tail(n, order).map(InferredType::hoped),
            _ => None,
        }
    }
}

impl InferredType {
    /// Any of the values a collection holds, as an iteration reads them: a
    /// list's slots, a keyed shape's values. A class value answers by its
    /// language's iteration protocol, which the registry reads.
    pub fn any_element(&self, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            InferredType::Sequence(seq) => seq.any_element(order),
            // A shape whose keys are all its keys joins as its key list,
            // kept on the list (`Shared::joined_once`).
            InferredType::HashWithKeys { keys, rest: None, .. } => keys.joined_once(order, |keys, order| {
                join_all(&keys.iter().map(|(_, v)| v.as_ref().map_or(InferredType::Unknown, present)).collect::<Vec<_>>(), order)
            }),
            InferredType::HashWithKeys { keys, rest, .. } => {
                let values: Vec<InferredType> = keys
                    .iter()
                    .map(|(_, v)| v.as_ref().map_or(InferredType::Unknown, present))
                    .chain(rest.iter().map(|r| present(&r.value)))
                    .collect();
                join_all(&values, order)
            }
            InferredType::Hopefully(inner) => inner.any_element(order),
            // A collection beside `…` may hold anything more.
            InferredType::Open(known) if known.is_collection() => {
                Some(known.any_element(order).map_or(InferredType::Unknown, |e| join(&e, &InferredType::Unknown, order)))
            }
            _ => None,
        }
    }

    fn is_collection(&self) -> bool {
        matches!(self.without_hope(), InferredType::Sequence(_) | InferredType::HashWithKeys { .. })
    }

    /// Any of a collection's keys: a list's are its positions, a keyed
    /// shape's are strings or its rest's key.
    pub fn any_key(&self, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            InferredType::Sequence(_) => Some(InferredType::Numeric),
            InferredType::HashWithKeys { rest, .. } => {
                Some(rest.as_ref().map_or(InferredType::String, |r| join(&InferredType::String, &present(&r.key), order)))
            }
            InferredType::Hopefully(inner) => inner.any_key(order),
            _ => None,
        }
    }
}

impl InferredType {
    /// The keys a spread of this value merges into a keyed shape, and the
    /// rest it adds: a keyed shape's own; a list's positions where a list
    /// is a map; elsewhere a list's pairs, keys at its even positions and
    /// values at its odd ones, by name unknown. `None` for a value that
    /// says nothing of its keys.
    pub fn spread_keys(&self, order: &dyn TypeOrder) -> Option<(Vec<(String, Option<Held>)>, Option<KeyRest>)> {
        match self.without_hope() {
            InferredType::HashWithKeys { keys, rest, .. } => Some((keys.to_vec(), rest.clone())),
            // Beside `…` every known key may be missing and any other there.
            InferredType::Open(known) => {
                let (keys, _) = known.spread_keys(order)?;
                let hoped = keys.into_iter().map(|(k, v)| (k, Some(Held::new(InferredType::hoped(v.as_ref().map_or(InferredType::Unknown, present)))))).collect();
                Some((hoped, Some(KeyRest { key: Held::new(InferredType::Unknown), value: Held::new(InferredType::Unknown) })))
            }
            InferredType::Sequence(seq) if order.holds(Subsumption::ListIntoMap) => seq.as_keyed(order).spread_keys(order),
            InferredType::Sequence(seq) => {
                let slots: Vec<InferredType> = seq.slots().iter().map(present).collect();
                let pairs = seq.is_exact() && slots.len() % 2 == 0;
                let (keys, values): (Vec<InferredType>, Vec<InferredType>) = match pairs {
                    true => (slots.iter().step_by(2).cloned().collect(), slots.iter().skip(1).step_by(2).cloned().collect()),
                    false => (slots.clone(), slots),
                };
                if keys.is_empty() {
                    return Some((Vec::new(), None));
                }
                let join = |ts: &[InferredType]| Held::new(join_all(ts, order).unwrap_or(InferredType::Unknown));
                Some((Vec::new(), Some(KeyRest { key: join(&keys), value: join(&values) })))
            }
            _ => None,
        }
    }

    /// The values a spread gives where it stands in a literal: a list's
    /// slots as written, a map's values at no known position, any other
    /// value (a class a protocol iterates) values nothing counts.
    pub fn splice(&self, order: &dyn TypeOrder) -> InferredType {
        let values = |rest: Vec<InferredType>| {
            let one = join_all(&rest, order).unwrap_or(InferredType::Unknown);
            InferredType::Sequence(Seq::new(Vec::new(), vec![Held::new(one)], Vec::new(), ListForm::Values))
        };
        match self.without_hope() {
            InferredType::Sequence(seq) => {
                let mut seq = seq.clone();
                seq.form = ListForm::Values;
                InferredType::Sequence(seq)
            }
            InferredType::HashWithKeys { .. } => values(self.any_element(order).into_iter().collect()),
            _ => values(Vec::new()),
        }
    }

    /// What an entry of a concatenation gives (R's `c(xs, 4)`): a
    /// collection's values, any other known value as one.
    pub fn concatenated(&self, order: &dyn TypeOrder) -> InferredType {
        match self.without_hope() {
            InferredType::Sequence(_) | InferredType::HashWithKeys { .. } | InferredType::Unknown => self.splice(order),
            one => InferredType::Sequence(Seq::tuple(SharedSeq::new(vec![Held::new(one.clone())]), ListForm::Values)),
        }
    }

    /// The reference `\@a` / `\%h` takes to a container read as this: the
    /// same list or keyed shape, held by reference. `None` for a value that
    /// is not the container the reference takes.
    pub fn referenced(&self, hash: bool) -> Option<InferredType> {
        match self {
            InferredType::Sequence(seq) if !hash => {
                let mut seq = seq.clone();
                seq.form = ListForm::Ref;
                Some(InferredType::Sequence(seq))
            }
            InferredType::HashWithKeys { keys, rest, .. } if hash => {
                Some(InferredType::HashWithKeys { keys: keys.clone(), rest: rest.clone(), form: ListForm::Ref })
            }
            InferredType::Open(inner) => inner.referenced(hash).map(|t| InferredType::Open(Box::new(t))),
            // A reference taken to a pass still being solved holds the
            // container as far as it is solved, as a spread reads it.
            InferredType::Pending { so_far: Some(_), .. } => self.so_far().referenced(hash),
            InferredType::Pending { pass, so_far: None, .. } => {
                super::recursion::asked_unsolved_at(*pass, "referenced");
                None
            }
            _ => None,
        }
    }

    /// The container a reference to this holds, read whole (`@$r`, or
    /// `hash`, `%$r`): the same list or keyed shape, by value.
    pub fn dereferenced(&self, hash: bool) -> Option<InferredType> {
        match self {
            InferredType::Sequence(seq) if !hash => {
                let mut seq = seq.clone();
                seq.form = ListForm::Values;
                Some(InferredType::Sequence(seq))
            }
            InferredType::HashWithKeys { keys, rest, .. } if hash => {
                Some(InferredType::HashWithKeys { keys: keys.clone(), rest: rest.clone(), form: ListForm::Values })
            }
            // A bare reference holds a container of any length and values.
            InferredType::ArrayRef if !hash => {
                Some(InferredType::Sequence(Seq::new(Vec::new(), vec![Held::new(InferredType::Unknown)], Vec::new(), ListForm::Values)))
            }
            InferredType::HashRef if hash => Some(InferredType::HashWithKeys {
                keys: SharedKeys::in_order(vec![]),
                rest: Some(KeyRest { key: Held::new(InferredType::Unknown), value: Held::new(InferredType::Unknown) }),
                form: ListForm::Values,
            }),
            InferredType::Open(inner) => inner.dereferenced(hash).map(|t| InferredType::Open(Box::new(t))),
            InferredType::Hopefully(inner) => inner.dereferenced(hash).map(InferredType::hoped),
            _ => None,
        }
    }

    /// The container `@$r` / `%$r` reads where `$r` holds no reference
    /// (undef, or not there at all): an rvalue deref of nothing is the
    /// empty list or hash. A write through it autovivifies instead, so
    /// only the read takes this.
    pub fn empty_container(hash: bool) -> InferredType {
        match hash {
            true => InferredType::HashWithKeys { keys: SharedKeys::in_order(vec![]), rest: None, form: ListForm::Values },
            false => InferredType::Sequence(Seq::new(vec![], vec![], vec![], ListForm::Values)),
        }
    }

    /// What a use as a reference leaves of this past the use
    /// (`ProjectionStep::Admits`): each arm the use admits, an undef or
    /// absent value as the use makes it, and nothing of the arms it dies on;
    /// [`InferredType::Never`] when it dies on every one. A meet, so it is
    /// monotone and idempotent; the solver's `PStep::Admits` reads the same.
    /// What nothing names becomes the reference the use takes, unless a
    /// string may name a package variable there.
    pub fn admitted(&self, needs: UseNeeds, order: &dyn TypeOrder) -> InferredType {
        self.admitted_by(needs, order, &mut |t| t.clone())
    }

    /// [`Self::admitted`], with `held` answering for the value of a pass
    /// still being solved (an arm the solver meets once it closes).
    pub fn admitted_by(&self, needs: UseNeeds, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        use InferredType as T;
        let bare = || match needs.rep {
            RefRep::Hash => T::HashRef,
            RefRep::Array => T::ArrayRef,
            RefRep::Code => T::CodeRef { return_edge: None },
        };
        let unset = || match (needs.undef, needs.rep) {
            (UndefAtUse::Vivifies, RefRep::Hash) => T::HashWithKeys { keys: SharedKeys::in_order(vec![]), rest: None, form: ListForm::Ref },
            (UndefAtUse::Vivifies, RefRep::Array) => T::Sequence(Seq::new(vec![], vec![], vec![], ListForm::Ref)),
            (UndefAtUse::Vivifies, RefRep::Code) | (UndefAtUse::Fails, _) => T::Never,
            (UndefAtUse::Stays, _) => T::Undef,
        };
        let meet = |kept: bool| if kept { self.clone() } else { T::Never };
        let join2 = |a: T, b: T| join(&a, &b, order);
        match self {
            T::Unknown if needs.strings => T::Unknown,
            T::Unknown => bare(),
            T::Open(known) => join2(known.admitted_by(needs, order, held), T::Unknown.admitted(needs, order)),
            T::Hopefully(inner) if needs.undef == UndefAtUse::Stays => T::hoped(inner.admitted_by(needs, order, held)),
            T::Hopefully(inner) | T::Optional(inner) => join2(inner.admitted_by(needs, order, held), unset()),
            T::Undef => unset(),
            T::Union(arms) => arms.iter().fold(T::Never, |acc, a| join2(acc, a.admitted_by(needs, order, held))),
            T::HashRef => meet(needs.rep == RefRep::Hash),
            T::ArrayRef => meet(needs.rep == RefRep::Array),
            T::CodeRef { .. } => meet(needs.rep == RefRep::Code),
            T::HashWithKeys { form: ListForm::Ref, .. } => meet(needs.rep == RefRep::Hash),
            T::Sequence(seq) if seq.form == ListForm::Ref => meet(needs.rep == RefRep::Array),
            // A container by value is no scalar a use could hold.
            T::HashWithKeys { form: ListForm::Values, .. } | T::Sequence(_) => self.clone(),
            T::ClassName(_) | T::FirstParam { .. } | T::Parametric(_) | T::TypeConstraintOf(_) => meet(needs.objects),
            T::String | T::Numeric | T::Bool | T::RefTagOf { .. } => meet(needs.strings),
            // A compiled pattern is a blessed scalar: no container is in it.
            T::Regexp => T::Never,
            T::Never => T::Never,
            T::Pending { .. } => held(self),
            // Held values, lazy sides and marked values say nothing yet of
            // their arms: they stand.
            T::Rec(_) | T::RecVar(_) | T::Lazy(_) | T::Branded { .. } => self.clone(),
        }
    }

    /// What a use leaves of the value (`Use`): as a reference, the arms it
    /// admits ([`Self::admitted`]); in a scalar context, every arm, with the
    /// part nothing types named by the context.
    pub fn used(&self, by: Use, order: &dyn TypeOrder) -> InferredType {
        self.used_by(by, order, &mut |t| t.clone())
    }

    /// [`Self::used`], with `held` answering for a value the solver still
    /// holds by name.
    pub fn used_by(&self, by: Use, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        match by {
            Use::Ref(needs) => self.admitted_by(needs, order, held),
            Use::Scalar(s) => self.used_in_scalar(s, order, held),
        }
    }

    /// Whether the value is open (`X|…`) is what a scalar use reads, so a
    /// value naming a pass still being solved, or a join holding one, is
    /// `held` whole: the solver settles whether it is open.
    fn used_in_scalar(&self, s: ScalarUse, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        use InferredType as T;
        let made = || T::Open(Box::new(s.made()));
        let names_a_pass = |t: &T| match t {
            T::Pending { .. } => true,
            T::Union(arms) => arms.iter().any(|a| matches!(a, T::Pending { .. })),
            _ => false,
        };
        match self {
            T::Hopefully(inner) | T::Optional(inner) if names_a_pass(inner) => held(self),
            t if names_a_pass(t) => held(self),
            T::Unknown => made(),
            T::Open(known) if **known == T::Unknown => made(),
            T::Open(known) => join(known, &made(), order),
            // Whether the value may be absent or undef is beside its arms:
            // the use names the untyped part under it.
            T::Hopefully(inner) => T::hoped(inner.used_in_scalar(s, order, held)),
            T::Optional(inner) => join(&T::Undef, &inner.used_in_scalar(s, order, held), order),
            _ => self.clone(),
        }
    }

    /// What a pass of a loop binds where a map iterates its keys: a map's
    /// key, any other container's element.
    pub fn any_entry(&self, order: &dyn TypeOrder) -> Option<InferredType> {
        match self.without_hope() {
            InferredType::HashWithKeys { .. } | InferredType::HashRef => self.any_key(order),
            _ => self.any_element(order),
        }
    }
}

/// The containers a declaration states (`ArrayRef[Int]`, `list[int]`,
/// `tuple[int, str]`, `dict[str, int]`, `Dict[a => Int]`).
impl InferredType {
    /// A list of any length, each value `elem`.
    pub fn list_of(elem: InferredType, form: ListForm) -> InferredType {
        InferredType::Sequence(Seq::new(vec![], vec![Held::new(elem)], vec![], form))
    }

    /// A list of exactly these values, in order, then (with `rest`) any
    /// number of `rest`.
    pub fn tuple_of(slots: Vec<InferredType>, rest: Option<InferredType>, form: ListForm) -> InferredType {
        let rest = rest.into_iter().map(Held::new).collect();
        InferredType::Sequence(Seq::new(slots.into_iter().map(Held::new).collect(), rest, vec![], form))
    }

    /// A tuple as a declaration spells it, entry by entry: a list of
    /// values among them splices in (`Tuple[Int, Slurpy[ArrayRef[Str]]]`),
    /// and from the first entry that may be absent (`Optional[Str]`) on, the
    /// entries are one rest — a slot that may be missing is a rest's.
    pub fn declared_tuple(entries: Vec<InferredType>, form: ListForm) -> InferredType {
        let order = &Unordered;
        let Some(first_hoped) = entries.iter().position(|t| matches!(t, InferredType::Hopefully(_))) else {
            return InferredType::Sequence(Seq::measured(entries, form, order));
        };
        let mut entries = entries;
        let optional: Vec<InferredType> = entries
            .split_off(first_hoped)
            .into_iter()
            .map(|t| match t {
                InferredType::Hopefully(inner) => *inner,
                t => match t.spread(order) {
                    Some(s) => s.any_element(order).unwrap_or(InferredType::Unknown),
                    None => t,
                },
            })
            .collect();
        let rest = join_all(&optional, order).unwrap_or(InferredType::Unknown);
        entries.push(InferredType::Sequence(Seq::new(vec![], vec![Held::new(rest)], vec![], ListForm::Values)));
        InferredType::Sequence(Seq::measured(entries, form, order))
    }

    /// A map from `key` to `value`, no key named.
    pub fn map_of(key: InferredType, value: InferredType, form: ListForm) -> InferredType {
        InferredType::HashWithKeys {
            keys: SharedKeys::new(vec![]),
            rest: Some(KeyRest { key: Held::new(key), value: Held::new(value) }),
            form,
        }
    }

    /// A shape of these keys (a key whose value may be absent states
    /// `Hopefully<T>`), then (with `rest`) any other key of that value.
    pub fn shape_of(keys: Vec<(String, InferredType)>, rest: Option<(InferredType, InferredType)>, form: ListForm) -> InferredType {
        let keys: Vec<_> = keys.into_iter().map(|(k, v)| (k, Some(Held::new(v)))).collect();
        InferredType::HashWithKeys {
            keys: SharedKeys::in_order(keys),
            rest: rest.map(|(k, v)| KeyRest { key: Held::new(k), value: Held::new(v) }),
            form,
        }
    }
}

/// How many slots a list made from other lists keeps by position before
/// the rest takes them (pick 7): a written literal keeps every slot, a
/// computed one this many.
pub const COMPUTED_SLOTS: usize = 64;

/// The list operators (`map`, `grep`, `sort`, `reverse`) and views (`keys`,
/// `values`, `each`), each over a list of values.
impl Seq {
    /// A computed list past `COMPUTED_SLOTS` positions, its slots folded
    /// into one rest.
    pub fn capped(self, order: &dyn TypeOrder) -> Seq {
        if self.slots().len() <= COMPUTED_SLOTS {
            return self;
        }
        let all: Vec<InferredType> = self.slots().iter().map(present).collect();
        Seq::new(Vec::new(), vec![Held::new(join_all(&all, order).unwrap_or(InferredType::Unknown))], Vec::new(), self.form)
    }

    /// `map`: each element gives what one pass of the block gives, so a
    /// pass of k values over n elements makes k×n slots, and over a list of
    /// unknown length a rest group of k. A pass of unknown length leaves
    /// one rest slot holding any of its values.
    pub fn mapped(&self, pass: &Seq, order: &dyn TypeOrder) -> Seq {
        if self.is_exact() && self.slots().is_empty() {
            return Seq::tuple(SharedSeq::new(Vec::new()), ListForm::Values);
        }
        if !pass.is_exact() {
            let all: Vec<InferredType> = pass.slots().iter().map(present).collect();
            return Seq::new(Vec::new(), vec![Held::new(join_all(&all, order).unwrap_or(InferredType::Unknown))], Vec::new(), ListForm::Values);
        }
        let times = |n: usize| -> Vec<Held> { (0..n).flat_map(|_| pass.slots().iter().cloned()).collect() };
        let rest = if self.is_exact() { Vec::new() } else { pass.slots().to_vec() };
        Seq::new(times(self.prefix().len()), rest, times(self.suffix().len()), ListForm::Values).capped(order)
    }

    /// `grep`: any of the elements, how many unknown.
    pub fn grepped(&self, order: &dyn TypeOrder) -> Seq {
        if self.is_exact() && self.slots().is_empty() {
            return Seq::tuple(SharedSeq::new(Vec::new()), ListForm::Values);
        }
        let one = self.any_element(order).unwrap_or(InferredType::Unknown);
        Seq::new(Vec::new(), vec![Held::new(one)], Vec::new(), ListForm::Values)
    }

    /// `sort`: as many values, each any of the elements.
    pub fn sorted(&self, order: &dyn TypeOrder) -> Seq {
        let one = Held::new(self.any_element(order).unwrap_or(InferredType::Unknown));
        let each = |hs: &[Held]| -> Vec<Held> { hs.iter().map(|_| one.clone()).collect() };
        Seq::new(each(self.prefix()), each(self.rest()), each(self.suffix()), ListForm::Values)
    }

    /// `(LIST) x N`: the list's slots `times` over, capped; where the
    /// count is not written (`times` is `None`) or the list's own length is
    /// not known, any of its values, how many unknown.
    pub fn repeated(&self, times: Option<u32>, order: &dyn TypeOrder) -> Seq {
        match times {
            Some(0) => Seq::tuple(SharedSeq::new(Vec::new()), ListForm::Values),
            Some(n) if self.is_exact() && self.slots().len().saturating_mul(n as usize) <= COMPUTED_SLOTS => {
                let slots: Vec<Held> = (0..n).flat_map(|_| self.slots().iter().cloned()).collect();
                Seq::tuple(SharedSeq::new(slots), ListForm::Values)
            }
            _ if self.is_exact() && self.slots().is_empty() => Seq::tuple(SharedSeq::new(Vec::new()), ListForm::Values),
            _ => {
                let one = self.any_element(order).unwrap_or(InferredType::Unknown);
                Seq::new(Vec::new(), vec![Held::new(one)], Vec::new(), ListForm::Values)
            }
        }
    }

    /// `reverse`: the positions back to front.
    pub fn reversed(&self) -> Seq {
        let back = |hs: &[Held]| -> Vec<Held> { hs.iter().rev().cloned().collect() };
        Seq::new(back(self.suffix()), back(self.rest()), back(self.prefix()), ListForm::Values)
    }
}

impl InferredType {
    /// The list a list operator or view makes of this value, where this is
    /// what it is given; `None` where this says nothing of what it holds.
    pub fn list_op(&self, op: ListOp, pass: Option<&InferredType>, order: &dyn TypeOrder) -> Option<InferredType> {
        // `T|…` is `T ⊔ Unknown`: the operator applies to each, and what it
        // makes of the unknown is a list too.
        if let InferredType::Open(known) = self.without_hope() {
            let made = known.list_op(op, pass, order)?;
            let of_unknown = InferredType::Unknown.list_op(op, pass, order)?;
            return Some(join(&made, &of_unknown, order));
        }
        // A list op makes a list whatever it is given: of a value that says
        // nothing of what it holds, a list of any length of unknowns.
        let values = || match self.without_hope() {
            InferredType::Unknown => Some(Seq::new(Vec::new(), vec![Held::new(InferredType::Unknown)], Vec::new(), ListForm::Values)),
            other => other.spread(order),
        };
        let seq = match op {
            ListOp::Map => {
                let pass = pass?;
                let pass = pass.spread(order).unwrap_or_else(|| Seq::tuple(SharedSeq::new(vec![Held::new(pass.clone())]), ListForm::Values));
                values()?.mapped(&pass, order)
            }
            ListOp::Grep => values()?.grepped(order),
            ListOp::Sort => values()?.sorted(order),
            ListOp::Reverse => values()?.reversed(),
            // `(VALUE) x N` repeats a list of one; an operand some path
            // leaves untyped may be a list of any length, so it says nothing.
            ListOp::Repeat(times) => match values() {
                Some(seq) => seq,
                None if self.is_open() => return None,
                None => Seq::tuple(SharedSeq::new(vec![Held::new(self.clone())]), ListForm::Values),
            }
            .repeated(times, order),
            ListOp::Keys | ListOp::Values => self.view(op == ListOp::Keys, order)?,
            ListOp::Each => {
                let key = self.view(true, order)?.any_element(order).unwrap_or(InferredType::Unknown);
                let value = self.view(false, order)?.any_element(order).unwrap_or(InferredType::Unknown);
                Seq::tuple(SharedSeq::new(vec![Held::new(key), Held::new(value)]), ListForm::Values)
            }
        };
        Some(InferredType::Sequence(seq))
    }

    /// [`ProjectionStep::List`](crate::model::witnesses::ProjectionStep::List)
    /// on this value: the list op, where `map`'s base is the pair
    /// `[list, pass]`.
    pub fn list_step(&self, op: ListOp, order: &dyn TypeOrder) -> Option<InferredType> {
        match op {
            ListOp::Map => {
                let InferredType::Sequence(pair) = self.without_hope() else { return InferredType::Unknown.list_op(op, Some(&InferredType::Unknown), order) };
                let [list, pass] = &pair.slots()[..] else { return InferredType::Unknown.list_op(op, Some(&InferredType::Unknown), order) };
                present(list).list_op(op, Some(&present(pass)), order)
            }
            _ => self.list_op(op, None, order),
        }
    }

    /// `keys` / `values` of a container read whole (`keys %h`, `values
    /// @$r`): one slot per entry where every entry is proven, each any of
    /// the keys or values, since the order is the container's own; else a
    /// rest of them. A list's keys are its positions.
    fn view(&self, keys: bool, order: &dyn TypeOrder) -> Option<Seq> {
        let (n, one) = match self.without_hope() {
            InferredType::HashWithKeys { keys: known, rest, .. } => {
                let proven = rest.is_none() && known.iter().all(|(_, v)| !v.as_ref().is_some_and(Held::is_hoped));
                let one = if keys { self.any_key(order) } else { self.any_element(order) };
                (proven.then_some(known.len()), one)
            }
            InferredType::Sequence(seq) => {
                let one = if keys { Some(InferredType::Numeric) } else { seq.any_element(order) };
                (seq.is_exact().then(|| seq.slots().len()), one)
            }
            InferredType::Unknown => (None, None),
            _ => return None,
        };
        let one = Held::new(one.unwrap_or(InferredType::Unknown));
        Some(match n {
            Some(n) => Seq::tuple(SharedSeq::new(vec![one; n]), ListForm::Values),
            None => Seq::new(Vec::new(), vec![one], Vec::new(), ListForm::Values),
        })
    }
}

/// A list operator or view: what `Composite::Transform` applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum ListOp {
    Map,
    Grep,
    Sort,
    Reverse,
    Keys,
    Values,
    Each,
    /// `(LIST) x N`, with `N` where it is written as a number.
    Repeat(Option<u32>),
}
