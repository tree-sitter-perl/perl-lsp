//! Reading a list: an index, any element, the keys, a tail, how many values
//! it gives where a list is read, and what a list of entries measures to
//! (`docs/adr/sequence-types.md` §Reads).

use crate::solver::graph::Maker;
use crate::solver::graph::{KindTest, Pairs};
use super::join::{join, join_all, one_list, Lengths, ListValues, Texts};
use super::*;
use crate::solver::graph::Stride;
use crate::solver::order::{Subsumption, TypeOrder, Unordered};
use crate::solver::value as v;

fn value<K: Kinds>(h: &v::Held<K>) -> Value<K> {
    h.open().into_owned()
}

/// A slot's value as an element of a list someone holds: the list is there,
/// so a slot it may lack is no question for the one reading what it holds.
fn present<K: Kinds>(h: &v::Held<K>) -> Value<K> {
    h.open().without_hope().clone()
}

impl<K: Kinds> v::Seq<K> {
    /// What index `i` reads. A prefix slot is proven, an index the rest may
    /// hold is hoped for, and an index past an exact tuple's end is undef.
    /// A negative index counts from the end: it reaches the rest group and every
    /// prefix slot that end could land on.
    pub fn element_at(&self, i: i32, order: &dyn TypeOrder) -> Value<K> {
        if self.is_exact() {
            let n = self.slots().len() as i64;
            let idx = if i < 0 { n + i as i64 } else { i as i64 };
            return if idx < 0 || idx >= n { Value::Undef } else { value(&self.slots()[idx as usize]) };
        }
        let (p, r) = (self.prefix(), self.rest());
        let (pl, rl) = (p.len() as i64, r.len() as i64);
        let mut reach: Vec<Value<K>> = Vec::new();
        if i >= 0 {
            let i = i as i64;
            if i < pl {
                return value(&p[i as usize]);
            }
            reach.push(present(&r[((i - pl) % rl) as usize]));
        } else {
            let back = -(i as i64);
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
        Value::hoped(join_all(&reach, order).unwrap_or(Value::Unknown))
    }

    /// Any of the values it holds: the join of every slot.
    pub fn any_element(&self, order: &dyn TypeOrder) -> Option<Value<K>> {
        self.slots().joined_once(order, |slots, order| join_all(&slots.iter().map(present).collect::<Vec<_>>(), order))
    }

    /// The list from index `n` on (`my ($a, @rest) = …`). Past the prefix
    /// the tail starts somewhere in the rest, how far in unknown, so one
    /// slot holds anything the rest may.
    pub fn tail(&self, n: usize, order: &dyn TypeOrder) -> v::Seq<K> {
        if self.is_exact() {
            let slots: Vec<v::Held<K>> = self.slots().iter().skip(n).cloned().collect();
            return v::Seq::tuple(v::SharedSeq::new(slots), self.form);
        }
        let p = self.prefix();
        if n <= p.len() {
            return v::Seq::new(p[n..].to_vec(), self.rest().to_vec(), self.form, true);
        }
        let all: Vec<Value<K>> = self.rest().iter().map(|h| h.open().into_owned()).collect();
        v::Seq::new(Vec::new(), vec![v::Held::new(join_all(&all, order).unwrap_or(Value::Unknown))], self.form, true)
    }

    /// This list as the keyed shape its positions make, where a list is a
    /// map (`Subsumption::ListIntoMap`): each prefix slot under its index,
    /// and the rest, whose positions are not known, a rest of (integer, any
    /// of its values).
    pub fn as_keyed(&self, order: &dyn TypeOrder) -> Value<K> {
        let keys = self.prefix().iter().enumerate().map(|(i, h)| (i.to_string(), Some(h.clone()))).collect::<Vec<_>>();
        let rest = (!self.is_exact()).then(|| {
            let values: Vec<Value<K>> = self.rest().iter().map(present).collect();
            v::KeyRest { key: v::Held::new(Value::Numeric), value: v::Held::new(join_all(&values, order).unwrap_or(Value::Unknown)) }
        });
        Value::HashWithKeys { keys: v::SharedKeys::in_order(keys), rest, form: self.form, made: self.made }
    }

    /// How many values this gives where a list is read: a reference is one.
    fn values_given(&self) -> ListValues {
        if self.form == ListForm::Ref {
            return ListValues::Exactly(1);
        }
        if self.is_exact() {
            return ListValues::Exactly(self.slots().len() as u32);
        }
        if self.prefix().len() % 2 == 0 && self.rest().len() % 2 == 0 {
            ListValues::Even
        } else {
            ListValues::Any
        }
    }
}

impl<K: Kinds> Value<K> {
    /// The values this gives where a list is read, when it gives other than
    /// one: a list of values, or a hash's pairs (a key and any of its
    /// values, as many pairs as it has keys when every key is proven, else
    /// a rest of pairs).
    pub(crate) fn spread(&self, order: &dyn TypeOrder) -> Option<v::Seq<K>> {
        match self {
            // the values are a list of their own, whoever held what they are of
            Value::Sequence(s) if s.form == ListForm::Values => Some(v::Seq { made: true, ..s.clone() }),
            Value::HashWithKeys { keys, rest, form: ListForm::Values, .. } => {
                let values: Vec<Value<K>> = keys
                    .iter()
                    .map(|(_, v)| v.as_ref().map_or(Value::Unknown, present))
                    .chain(rest.iter().map(|r| present(&r.value)))
                    .collect();
                let key = rest.as_ref().map_or(Value::String, |r| join(&Value::String, &present(&r.key), order));
                let pair = [v::Held::new(key), v::Held::new(join_all(&values, order).unwrap_or(Value::Unknown))];
                let proven = rest.is_none() && keys.iter().all(|(_, v)| !v.as_ref().is_some_and(v::Held::is_hoped));
                Some(if proven {
                    v::Seq::tuple(v::SharedSeq::new(keys.iter().flat_map(|_| pair.iter().cloned()).collect()), ListForm::Values)
                } else {
                    v::Seq::new(Vec::new(), pair.to_vec(), ListForm::Values, true)
                })
            }
            // a list that may be absent gives no values there; one that may be
            // undef gives that one value (`@{undef}`, which gives none, is
            // `dereferenced`'s)
            Value::Hopefully(inner) | Value::Optional(inner) => {
                let s = inner.spread(order)?;
                let without = match self {
                    Value::Optional(_) => vec![v::Held::new(Value::Undef)],
                    _ => Vec::new(),
                };
                let without = v::Seq::tuple(v::SharedSeq::new(without), ListForm::Values);
                Some(one_list(vec![s, without], order))
            }
            // A list beside `…` is that list or another of any length.
            Value::Open(known, _) => {
                let s = known.spread(order)?;
                let any = v::Seq::new(Vec::new(), vec![v::Held::new(Value::Unknown)], ListForm::Values, true);
                Some(one_list(vec![s, any], order))
            }
            // A pass still being solved gives any number of values, as its
            // other reads read it top (`top_where_unsolved`). Taken for one
            // value, the list's would be held in a slot by the pass's name.
            Value::Pending { pass } => {
                super::recursion::asked_unsolved_at(*pass, "spread");
                Some(v::Seq::new(Vec::new(), vec![v::Held::new(Value::Unknown)], ListForm::Values, true))
            }
            Value::Union(arms) => {
                // the arms that are lists splice; the rest are one value
                // together, as they would be alone
                let mut spreads: Vec<v::Seq<K>> = Vec::new();
                let mut ones: Vec<&Value<K>> = Vec::new();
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
                    let ones: Vec<Value<K>> = ones.into_iter().cloned().collect();
                    let one = join_all(&ones, order).unwrap_or(Value::Unknown);
                    spreads.push(v::Seq::tuple(v::SharedSeq::new(vec![v::Held::new(one)]), ListForm::Values));
                }
                Some(one_list(spreads, order))
            }
            _ => None,
        }
    }

    /// Whether this is, or has as an arm, a value the solver holds bare
    /// by name: how many values it gives is known only once it is solved.
    pub(crate) fn holds_solver_name(&self) -> bool {
        let held = |a: &Value<K>| matches!(a, Value::Pending { pass } if K::solver_holds(*pass));
        match self {
            Value::Union(arms) => arms.iter().any(held),
            Value::Optional(inner) | Value::Open(inner, _) | Value::Hopefully(inner) => inner.holds_solver_name(),
            t => held(t),
        }
    }

    /// How many values this gives where a list is read (a call among a
    /// call's arguments): a list of values its length, a hash twice its
    /// keys, a list or hash of unknown length some number (an even one for
    /// pairs), and anything else one value.
    pub fn list_values(&self) -> ListValues {
        match self {
            Value::Union(arms) => {
                let mut counts = arms.iter().map(Value::list_values);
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
            Value::Hopefully(inner) => inner.list_values(),
            other => other.spread(&Unordered).map_or(ListValues::Exactly(1), |s| s.values_given()),
        }
    }

    /// Whether this may be a list of a length `lengths` lets through: only a
    /// list whose values are counted says it is not.
    pub fn may_have_length(&self, lengths: Lengths) -> bool {
        match self {
            Value::Never => false,
            Value::Union(arms) => arms.iter().any(|a| a.may_have_length(lengths)),
            Value::Sequence(s) if s.form == ListForm::Values => {
                lengths.may_admit(s.prefix().len() as u32, !s.is_exact())
            }
            _ => true,
        }
    }

    /// Whether this, read as a string, may be a text `texts` lets through:
    /// only a value whose texts are all known says it is not.
    pub fn may_be_text(&self, texts: &Texts) -> bool {
        match self {
            Value::Never => false,
            Value::Undef => texts.admits(""),
            Value::Text(said) => texts.admits(said),
            // Its texts, or the classes the operand's objects are of, which
            // leave out that it may be `undef`, where the string is `''`. An
            // invocant's class is a guess until a call names it.
            t @ Value::RefTagOf { names: Some(named), .. } => match t.spelled_class() {
                Some(c) => c.receiver_is_open() || c.names_invocant() || texts.admits_a_class() || texts.admits(""),
                None => named.may_be_text(texts),
            },
            Value::Optional(t) | Value::Hopefully(t) => texts.admits("") || t.may_be_text(texts),
            Value::Union(arms) => arms.iter().any(|a| a.may_be_text(texts)),
            _ => true,
        }
    }

    /// The kinds of value this one arm may be; every one of them where
    /// nothing says.
    pub fn kinds(&self) -> crate::solver::graph::Kinds {
        use crate::solver::graph::Kinds;
        match self {
            Value::HashRef | Value::ArrayRef | Value::HashWithKeys { .. } | Value::Sequence(_) => Kinds::ARRAY,
            Value::String | Value::Text(_) | Value::RefTagOf { .. } => Kinds::STRING,
            Value::Numeric => Kinds::NUMBER,
            Value::Bool => Kinds::BOOL,
            // A callable may be a name or a pair of them.
            Value::CodeRef { .. } => Kinds::OBJECT | Kinds::STRING | Kinds::ARRAY,
            // A class type is its objects and its name alike.
            Value::ClassName(_) | Value::AllOf(_) | Value::Object { .. } | Value::FirstParam { .. } | Value::Parametric(_) | Value::TypeConstraintOf(_) => Kinds::OBJECT | Kinds::STRING,
            _ => Kinds::all(),
        }
    }

    /// Whether this may have come out of `test` as it says: only a value
    /// whose kinds are all known says it did not.
    pub fn may_come_out(&self, test: KindTest) -> bool {
        match self {
            Value::Never => false,
            Value::Undef => test.stands_of_null(),
            Value::Optional(t) | Value::Hopefully(t) => test.stands_of_null() || t.may_come_out(test),
            Value::Union(arms) => arms.iter().any(|a| a.may_come_out(test)),
            t => test.may_stand(t.kinds()),
        }
    }

    /// What `->[i]` reads off this value (`Seq::element_at`); through a list
    /// that may be absent, a value that may be. `None` for a value that is
    /// no list, or a slot nothing types.
    pub fn element(&self, i: i32, order: &dyn TypeOrder) -> Option<Value<K>> {
        match self {
            Value::Sequence(seq) => Some(seq.element_at(i, order)).filter(Value::is_known),
            Value::Hopefully(inner) => inner.element(i, order).map(Value::hoped),
            t if t.is_string() && order.holds(Subsumption::StringIntoLetters) => Some(Value::String),
            _ => None,
        }
    }

    /// The `n`-th value a list assignment takes of this (`ProjectionStep::Slot`):
    /// a list's `n`-th, and any other value is a one-value list.
    pub fn slot(&self, n: u32, order: &dyn TypeOrder) -> Option<Value<K>> {
        match self {
            Value::Hopefully(inner) => inner.slot(n, order).map(Value::hoped),
            Value::Unknown => None,
            t => Value::Sequence(t.values(order)).element(n as i32, order),
        }
    }

    /// The values this gives where a list is read, whatever it is: any value
    /// that gives no other number of them is a list of one, and one nothing
    /// types may be any list (`ProjectionStep::Values`).
    pub fn values(&self, order: &dyn TypeOrder) -> v::Seq<K> {
        let any = || v::Seq::new(Vec::new(), vec![v::Held::new(Value::Unknown)], ListForm::Values, true);
        if let Some(list) = self.spread(order) {
            return list;
        }
        match self {
            Value::Unknown => any(),
            Value::Open(known, _) => one_list(vec![known.values(order), any()], order),
            one => v::Seq::tuple(v::SharedSeq::new(vec![v::Held::new(one.clone().stored())]), ListForm::Values),
        }
    }
}

impl<K: Kinds> Value<K> {
    /// Any of the values a collection holds, as an iteration reads them: a
    /// list's slots, a keyed shape's values. A class value answers by its
    /// language's iteration protocol, which the registry reads.
    pub fn any_element(&self, order: &dyn TypeOrder) -> Option<Value<K>> {
        match self {
            Value::Sequence(seq) => seq.any_element(order),
            // A shape whose keys are all its keys joins as its key list,
            // kept on the list (`Shared::joined_once`).
            Value::HashWithKeys { keys, rest: None, .. } => keys.joined_once(order, |keys, order| {
                join_all(&keys.iter().map(|(_, v)| v.as_ref().map_or(Value::Unknown, present)).collect::<Vec<_>>(), order)
            }),
            Value::HashWithKeys { keys, rest, .. } => {
                let values: Vec<Value<K>> = keys
                    .iter()
                    .map(|(_, v)| v.as_ref().map_or(Value::Unknown, present))
                    .chain(rest.iter().map(|r| present(&r.value)))
                    .collect();
                join_all(&values, order)
            }
            Value::Hopefully(inner) => inner.any_element(order),
            // A collection beside `…` may hold anything more.
            Value::Open(known, _) if known.is_collection() => {
                Some(known.any_element(order).map_or(Value::Unknown, |e| join(&e, &Value::Unknown, order)))
            }
            _ => None,
        }
    }

    /// Any of the values a list takes this for (`ProjectionStep::ListElement`):
    /// a list's values, a hash's pairs, any other value itself. Of `every`
    /// names taking that many a pass, those the name `at` binds; where the
    /// list may end inside the last pass, hoped.
    pub fn listed_element(&self, at: u32, every: u32, order: &dyn TypeOrder) -> Option<Value<K>> {
        let stride = Stride { at: at as usize, every: every as usize };
        let Some(list) = self.spread(order) else {
            return if at == 0 { Some(self.clone()) } else { Some(Value::Undef) };
        };
        if every == 1 {
            return list.any_element(order);
        }
        let (n, rest) = (list.slots().len(), list.rest().len());
        let taken: Vec<Value<K>> =
            list.slots().iter().enumerate().filter(|(i, _)| stride.takes(n, rest, *i)).map(|(_, s)| present(s)).collect();
        match (join_all(&taken, order), stride.runs_out(n, rest)) {
            (Some(t), true) => Some(Value::hoped(t)),
            (None, true) => Some(Value::Undef),
            (t, false) => t,
        }
    }

    fn is_collection(&self) -> bool {
        matches!(self.without_hope(), Value::Sequence(_) | Value::HashWithKeys { .. })
    }

    /// Any of a collection's keys: a list's are its positions, a keyed
    /// shape's are strings or its rest's key.
    pub fn any_key(&self, order: &dyn TypeOrder) -> Option<Value<K>> {
        match self {
            Value::Sequence(_) => Some(Value::Numeric),
            Value::HashWithKeys { rest, .. } => {
                Some(rest.as_ref().map_or(Value::String, |r| join(&Value::String, &present(&r.key), order)))
            }
            Value::Hopefully(inner) => inner.any_key(order),
            _ => None,
        }
    }
}

impl<K: Kinds> Value<K> {
    /// The keys a spread of this value merges into a keyed shape, and the
    /// rest it adds: a keyed shape's own; a list's positions where a list
    /// is a map; elsewhere a list's pairs, keys at its even positions and
    /// values at its odd ones, by name where a key says its text. `None`
    /// for a value that says nothing of its keys.
    pub fn spread_keys(&self, order: &dyn TypeOrder) -> Option<(Vec<(String, Option<v::Held<K>>)>, Option<v::KeyRest<K>>)> {
        match self.without_hope() {
            Value::HashWithKeys { keys, rest, .. } => Some((keys.to_vec(), rest.clone())),
            // Beside `…` every known key may be missing and any other there.
            Value::Open(known, _) => {
                let (keys, _) = known.spread_keys(order)?;
                let hoped = keys.into_iter().map(|(k, v)| (k, Some(v::Held::new(Value::hoped(v.as_ref().map_or(Value::Unknown, present)))))).collect();
                Some((hoped, Some(v::KeyRest { key: v::Held::new(Value::Unknown), value: v::Held::new(Value::Unknown) })))
            }
            Value::Sequence(seq) if order.holds(Subsumption::ListIntoMap) => seq.as_keyed(order).spread_keys(order),
            Value::Sequence(seq) => {
                let slots: Vec<Value<K>> = seq.slots().iter().map(present).collect();
                let said = |at: usize| seq.slots()[at].term().written_text().map(str::to_string);
                let Pairs { named, keys, values } = Pairs::of(slots.len(), seq.rest().len(), said);
                let named = named.into_iter().map(|(k, at)| (k, &slots[at]));
                if keys.is_empty() {
                    return Some((named.map(|(k, t)| (k, Some(v::Held::new(t.clone())))).collect(), None));
                }
                let every = |at: Vec<usize>| join_all(&at.into_iter().map(|i| slots[i].clone()).collect::<Vec<_>>(), order).unwrap_or(Value::Unknown);
                // A key nothing names may be any of the named ones.
                let (key, unnamed) = (every(keys), every(values));
                let named = named.map(|(k, t)| (k, Some(v::Held::new(join(t, &unnamed, order))))).collect();
                Some((named, Some(v::KeyRest { key: v::Held::new(key), value: v::Held::new(unnamed) })))
            }
            _ => None,
        }
    }

    /// The values a spread gives where it stands in a literal: a list's
    /// slots as written, a map's values at no known position, any other
    /// value (a class a protocol iterates) values nothing counts.
    pub fn splice(&self, order: &dyn TypeOrder) -> Value<K> {
        let values = |rest: Vec<Value<K>>| {
            let one = join_all(&rest, order).unwrap_or(Value::Unknown);
            Value::Sequence(v::Seq::new(Vec::new(), vec![v::Held::new(one)], ListForm::Values, true))
        };
        match self.without_hope() {
            Value::Sequence(seq) => {
                let mut seq = seq.clone();
                (seq.form, seq.made) = (ListForm::Values, true);
                Value::Sequence(seq)
            }
            Value::HashWithKeys { .. } => values(self.any_element(order).into_iter().collect()),
            _ => values(Vec::new()),
        }
    }

    /// What an entry of a concatenation gives (R's `c(xs, 4)`): a
    /// collection's values, any other known value as one.
    pub fn concatenated(&self, order: &dyn TypeOrder) -> Value<K> {
        match self.without_hope() {
            Value::Sequence(_) | Value::HashWithKeys { .. } | Value::Unknown => self.splice(order),
            one => Value::Sequence(v::Seq::tuple(v::SharedSeq::new(vec![v::Held::new(one.clone())]), ListForm::Values)),
        }
    }

    /// The reference `\@a` / `\%h` takes to a container read as this: the
    /// same list or keyed shape, held by reference. `None` for a value that
    /// is not the container the reference takes: its reference is `bare`.
    pub fn referenced(&self, hash: bool, by: Maker, order: &dyn TypeOrder) -> Option<Value<K>> {
        match self {
            Value::Sequence(seq) if !hash => {
                let mut seq = seq.clone();
                seq.form = ListForm::Ref;
                seq.made = by.says(seq.made);
                Some(seq.into_value())
            }
            Value::HashWithKeys { keys, rest, made, .. } if hash => {
                Some(Value::HashWithKeys { keys: keys.clone(), rest: rest.clone(), form: ListForm::Ref, made: by.says(*made) })
            }
            // Whatever else the container may hold, the reference is one to a
            // container of its kind (the solver's `referenced`).
            Value::Open(inner, _) | Value::Optional(inner) | Value::Hopefully(inner) => inner.referenced(hash, by, order).map(|t| super::join::join(&t, &Self::bare_reference(hash, by), order)),
            Value::Union(_) => self.join_over_arms(order, |a| Some(a.referenced(hash, by, order).unwrap_or_else(|| Self::bare_reference(hash, by)))),
            // A container never made has no reference taken to it.
            Value::Never => Some(Value::Never),
            Value::Pending { pass } => {
                super::recursion::asked_unsolved_at(*pass, "referenced");
                None
            }
            _ => None,
        }
    }

    /// A reference to a container nothing is known of but who made it.
    pub fn bare_reference(hash: bool, by: Maker) -> Value<K> {
        match (hash, by.says(false)) {
            (true, false) => Value::HashRef,
            (false, false) => Value::ArrayRef,
            (true, true) => Self::anything_in(true, ListForm::Ref, true),
            (false, true) => Self::anything_in(false, ListForm::Ref, true),
        }
    }

    /// A container of any length and values.
    fn anything_in(hash: bool, form: ListForm, made: bool) -> Value<K> {
        let any = || v::Held::new(Value::Unknown);
        match hash {
            true => Value::HashWithKeys { keys: v::SharedKeys::in_order(vec![]), rest: Some(v::KeyRest { key: any(), value: any() }), form, made },
            false => Value::Sequence(v::Seq::new(Vec::new(), vec![any()], form, made)),
        }
    }

    /// The container a reference to this holds, read whole (`@$r`, or
    /// `hash`, `%$r`): the same list or keyed shape, by value.
    pub fn dereferenced(&self, hash: bool) -> Option<Value<K>> {
        match self {
            Value::Sequence(seq) if !hash => {
                let mut seq = seq.clone();
                seq.form = ListForm::Values;
                Some(Value::Sequence(seq))
            }
            Value::HashWithKeys { keys, rest, made, .. } if hash => {
                Some(Value::HashWithKeys { keys: keys.clone(), rest: rest.clone(), form: ListForm::Values, made: *made })
            }
            // A bare reference holds a container of any length and values.
            Value::ArrayRef if !hash => Some(Self::anything_in(false, ListForm::Values, false)),
            Value::HashRef if hash => Some(Self::anything_in(true, ListForm::Values, false)),
            Value::Open(inner, by) => inner.dereferenced(hash).map(|t| Value::Open(Box::new(t), *by)),
            Value::Hopefully(inner) => inner.dereferenced(hash).map(Value::hoped),
            _ => None,
        }
    }

    /// What a subscript reaches through this outside `strict refs`, where it
    /// may be a string (a number is one): the container a string names is out
    /// of sight, and every other arm is itself. `None` where no arm names one.
    pub fn named_container(&self, order: &dyn TypeOrder) -> Option<Value<K>> {
        let names = |t: &Value<K>| t.is_string() || matches!(t, Value::Numeric | Value::Bool);
        if !self.receiver_arms().iter().any(|t| names(t)) {
            return None;
        }
        let others = self.join_over_arms(order, |t| (!names(t)).then(|| t.clone()));
        Some(others.map_or(Value::Unknown, |t| super::join::join(&t, &Value::Unknown, order)))
    }

    /// An array or hash that holds nothing: a reference to a fresh one, or
    /// what `@$r` / `%$r` reads where `$r` holds no reference (undef, or not
    /// there at all). A write through that autovivifies instead, so only the
    /// read takes it.
    pub fn empty_container(hash: bool, form: ListForm) -> Value<K> {
        match hash {
            true => Value::HashWithKeys { keys: v::SharedKeys::in_order(vec![]), rest: None, form, made: true },
            false => Value::Sequence(v::Seq::new(vec![], vec![], form, true)),
        }
    }

    /// Whether it is a list or map with nothing in it.
    pub fn holds_no_entry(&self) -> bool {
        match self.without_hope().bare() {
            Value::Sequence(s) => s.slots().is_empty() && s.rest().is_empty(),
            Value::HashWithKeys { keys, rest: None, .. } => keys.is_empty(),
            _ => false,
        }
    }

    /// What a pass of a loop binds where a map iterates its keys: a map's
    /// key, any other container's element.
    pub fn any_entry(&self, order: &dyn TypeOrder) -> Option<Value<K>> {
        match self.without_hope() {
            Value::HashWithKeys { .. } | Value::HashRef => self.any_key(order),
            _ => self.any_element(order),
        }
    }
}

/// The containers a declaration states (`ArrayRef[Int]`, `list[int]`,
/// `tuple[int, str]`, `dict[str, int]`, `Dict[a => Int]`).
impl<K: Kinds> Value<K> {
    /// A list of any length, each value `elem`. A declaration says what a
    /// container holds, not that nobody blessed it, unless it names every
    /// slot.
    pub fn list_of(elem: Value<K>, form: ListForm) -> Value<K> {
        v::Seq::new(vec![], vec![v::Held::new(elem)], form, false).into_value()
    }

    /// A list of exactly these values, in order, then (with `rest`) any
    /// number of `rest`.
    pub fn tuple_of(slots: Vec<Value<K>>, rest: Option<Value<K>>, form: ListForm) -> Value<K> {
        let made = rest.is_none();
        let rest = rest.into_iter().map(v::Held::new).collect();
        Value::Sequence(v::Seq::new(slots.into_iter().map(v::Held::new).collect(), rest, form, made))
    }

    /// A map from `key` to `value`, no key named.
    pub fn map_of(key: Value<K>, value: Value<K>, form: ListForm) -> Value<K> {
        Value::HashWithKeys {
            keys: v::SharedKeys::new(vec![]),
            rest: Some(v::KeyRest { key: v::Held::new(key), value: v::Held::new(value) }),
            form,
            made: false,
        }
    }

    /// A shape of these keys (a key whose value may be absent states
    /// `Hopefully<T>`), then (with `rest`) any other key of that value.
    pub fn shape_of(keys: Vec<(String, Value<K>)>, rest: Option<(Value<K>, Value<K>)>, form: ListForm) -> Value<K> {
        let keys: Vec<_> = keys.into_iter().map(|(k, v)| (k, Some(v::Held::new(v)))).collect();
        Value::HashWithKeys {
            keys: v::SharedKeys::in_order(keys),
            made: rest.is_none(),
            rest: rest.map(|(k, v)| v::KeyRest { key: v::Held::new(k), value: v::Held::new(v) }),
            form,
        }
    }
}

