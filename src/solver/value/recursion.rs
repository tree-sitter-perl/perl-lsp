//! Shapes that hold themselves (`docs/adr/structural-shapes.md` §Shapes
//! that recur).
//!
//! A value is a head (its constructor, or a union of them) over [`Held`]s.
//! A slot that lies on a cycle holds a [`Recursion`]: the cycle's shapes,
//! each written once, referring to each other by index. Every recursion is
//! minimal (no two of its shapes are the same value) and written in one
//! order, so two values are the same type exactly when they are equal.

use super::join::{as_one_join, join_all_traced_by, join_traced, Widening};
use super::*;
use crate::solver::order::TypeOrder;
use crate::solver::shared::Shared;
use crate::solver::value as v;
use crate::solver::HashMap;
use std::collections::BTreeMap;



/// Add `name` to `names`, a shape's names by their text: one text is one
/// name however many sites said it, and keeps a site only while they agree
/// — the text a label writes never depends on which site was seen first.
fn add_name<K: Kinds>(names: &mut Vec<v::DefName<K>>, name: &v::DefName<K>) {
    match names.iter_mut().find(|n| n.name == name.name) {
        Some(known) if known.site != name.site => known.site = None,
        Some(_) => {}
        None => names.push(name.clone()),
    }
}


impl Read {
    /// What the slot holds in `t`, over each value `t` may be. A value
    /// that has grown since the slot was read may hold it elsewhere: a key
    /// in its rest, a list slot wherever its layout merged it.
    fn of<K: Kinds>(&self, t: &Value<K>, order: &dyn TypeOrder) -> Option<Value<K>> {
        use Value as T;
        let value = |h: &v::Held<K>| h.open().into_owned();
        match (t, self) {
            (T::Union(arms), _) => {
                let read: Vec<Value<K>> = arms.iter().filter_map(|a| self.of(a, order)).collect();
                super::join::join_all(&read, order)
            }
            (T::Optional(t) | T::Open(t) | T::Hopefully(t), _) => self.of(t, order),
            (T::HashWithKeys { keys, rest, .. }, Read::Key(k)) => match keys.iter().find(|(name, _)| name == k) {
                Some((_, v)) => v.as_ref().map(value),
                None => rest.as_ref().map(|r| value(&r.value)),
            },
            (T::HashWithKeys { rest, .. }, Read::RestKey) => rest.as_ref().map(|r| value(&r.key)),
            (T::HashWithKeys { rest, .. }, Read::RestValue) => rest.as_ref().map(|r| value(&r.value)),
            (T::Sequence(seq), Read::Slot(form, at)) if seq.form == *form => seq.slot_at(*at, order),
            _ => None,
        }
    }
}

/// What the chase of one open pass has asked of the pass's value: whether
/// its answer is an equation the solver can take (`round_opaque`).
#[derive(Default)]
struct Asked {
    /// A read found the pass with no value yet, and read nothing known: a
    /// round that hands one out answers otherwise.
    unsolved: bool,
}

thread_local! {
    static ASKED: std::cell::RefCell<HashMap<u32, Asked>> = std::cell::RefCell::new(HashMap::default());
    static ROUNDS_BEGUN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A round of `pass` begins: what is asked of its value is logged from
/// here. Answers the round's mark, which `round_asked` takes back.
pub fn round_begins(pass: u32) -> u64 {
    let round = ROUNDS_BEGUN.with(|r| {
        r.set(r.get() + 1);
        r.get()
    });
    ASKED.with(|a| a.borrow_mut().insert(pass, Asked::default()));
    round
}

/// `pass` has closed: nothing asks of it again.
pub fn pass_ends(pass: u32) {
    ASKED.with(|a| a.borrow_mut().remove(&pass));
}

fn asked(pass: u32, note: impl FnOnce(&mut Asked)) {
    ASKED.with(|a| {
        if let Some(asked) = a.borrow_mut().get_mut(&pass) {
            note(asked);
        }
    });
}

/// A read of `pass` that found it with no value yet.
pub fn asked_unsolved(pass: u32) {
    asked_unsolved_at(pass, "other");
}

/// `asked_unsolved`, counted by the read that met the name (`site`).
pub fn asked_unsolved_at(pass: u32, site: &str) {
    crate::util::ghost_stats::count(&format!("solver.unsolved.{site}"));
    asked(pass, |a| a.unsolved = true);
}

/// Why the round marked `round` of `pass` is no equation the solver can
/// take whole: a reader found the pass with no value and read nothing
/// (an operation with no term). `None`: every operation on the
/// pass's name is in the answer as a term.
pub fn round_opaque(pass: u32, round: u64) -> Option<&'static str> {
    ASKED.with(|a| {
        let a = a.borrow();
        let Some(asked) = a.get(&pass) else {
            return Some("log_gone");
        };
        // A later round of the same pass (a loop head's rounds) logs over
        // the first: the log is of the chase that made the value at hand.
        let _ = round;
        match () {
            _ if asked.unsolved => Some("unsolved"),
            _ => None,
        }
    })
}

impl<K: Kinds> Value<K> {
    /// This value, the answer so far of `pass` (or the part of it `part`
    /// reads), as a read into the pass sees it: its head, each slot that
    /// holds a shape held as that slot of the pass. What the reader does
    /// with a slot (copies it out, holds it deeper, spreads it into a
    /// list) is then done to a part of the pass, which the pass closes
    /// over; a bare copy would be held a level deeper every pass, and no
    /// two passes would agree. A slot's copy is opened the same way when
    /// it is read in turn.
    fn opened_as(&self, pass: u32, part: &[Read]) -> Value<K> {
        self.opened(pass, part, true)
    }

    fn opened(&self, pass: u32, part: &[Read], copies: bool) -> Value<K> {
        use Value as T;
        fn shaped<K: Kinds>(t: &Value<K>) -> bool {
            match t {
                T::HashWithKeys { .. } | T::Sequence(_) => true,
                T::Union(arms) => arms.iter().any(shaped),
                T::Optional(t) | T::Open(t) | T::Hopefully(t) => shaped(t),
                _ => false,
            }
        }
        let named = |h: &v::Held<K>, read: Read| -> v::Held<K> {
            let copy = h.open();
            if !shaped(&copy) {
                return h.clone();
            }
            let part = part.iter().cloned().chain([read]).collect();
            v::Held::new(T::Pending { pass, so_far: copies.then(|| Box::new(copy.into_owned())), part }).hoped(h.is_hoped())
        };
        match self {
            T::HashWithKeys { keys, rest, form } => T::HashWithKeys {
                keys: keys.iter().map(|(k, v)| (k.clone(), v.as_ref().map(|h| named(h, Read::Key(k.clone()))))).collect(),
                rest: rest.as_ref().map(|r| v::KeyRest { key: named(&r.key, Read::RestKey), value: named(&r.value, Read::RestValue) }),
                form: *form,
            },
            T::Sequence(seq) => {
                let (p, r, x) = seq.layout();
                let slots: Vec<v::Held<K>> = seq
                    .slots()
                    .iter()
                    .enumerate()
                    .map(|(i, h)| {
                        let at = match i {
                            i if i < p => SlotAt::Prefix(i as u32),
                            i if i < p + r => SlotAt::Rest { at: (i - p) as u32, of: r as u32 },
                            i => SlotAt::Suffix { at: (i - p - r) as u32, of: x as u32 },
                        };
                        named(h, Read::Slot(seq.form, at))
                    })
                    .collect();
                seq.with_slots(slots.into())
            }
            T::Union(arms) => T::Union(v::UnionArms::of(arms.iter().map(|a| a.opened(pass, part, copies)).collect())),
            T::Optional(t) => T::Optional(Box::new(t.opened(pass, part, copies))),
            T::Open(t) => T::Open(Box::new(t.opened(pass, part, copies))),
            T::Hopefully(t) => T::Hopefully(Box::new(t.opened(pass, part, copies))),
            t => t.clone(),
        }
    }
}


impl<K: Kinds> v::Recursion<K> {
    pub(crate) fn defs(&self) -> &Shared<Value<K>> {
        &self.defs
    }

    pub(crate) fn root(&self) -> u32 {
        self.root
    }

    /// What the def at `i` is the value of, where the pass that closed it
    /// knew one.
    pub(crate) fn name_of(&self, i: u32) -> Option<&v::DefName<K>> {
        self.names.get(i)
    }

    /// The shape at the root, each slot that refers into the cycle holding
    /// the cycle read from there: one level, which is all a read needs.
    pub(super) fn open(&self) -> Value<K> {
        let def = &self.defs[self.root as usize];
        def.map_slots(&mut |s| match s.term() {
            Value::RecVar(i) => Some(
                v::Held::raw(Value::Rec(v::Recursion {
                    defs: self.defs.clone(),
                    root: i.get(),
                    names: self.names.clone(),
                }))
                .hoped(s.is_hoped()),
            ),
            _ => None,
        })
        .unwrap_or_else(|| def.clone())
    }

    /// Is `value` this recursion opened?
    fn opens_to(&self, value: &Value<K>) -> bool {
        let def = &self.defs[self.root as usize];
        if std::mem::discriminant(def) != std::mem::discriminant(value) {
            return false;
        }
        if let (Value::HashWithKeys { keys: a, .. }, Value::HashWithKeys { keys: b, .. }) = (def, value) {
            if a.len() != b.len() {
                return false;
            }
        }
        self.open() == *value
    }
}

impl<K: Kinds> Value<K> {
    /// A recursion's root shape, one level read (`Recursion::open`); `None`
    /// for any value that is no recursion.
    pub fn unrolled(&self) -> Option<Value<K>> {
        match self {
            Value::Rec(r) => Some(r.open()),
            _ => None,
        }
    }
}

impl<K: Kinds> Value<K> {
    /// Each slot of this value's head, in the order [`Self::map_slots`]
    /// rebuilds them.
    pub(super) fn for_each_slot<'a>(&'a self, f: &mut dyn FnMut(&'a v::Held<K>)) {
        use Value as T;
        match self {
            T::HashWithKeys { keys, rest, .. } => {
                keys.iter().filter_map(|(_, v)| v.as_ref()).for_each(|s| f(s));
                if let Some(r) = rest {
                    f(&r.key);
                    f(&r.value);
                }
            }
            T::Sequence(seq) => seq.slots().iter().for_each(|s| f(s)),
            T::Union(arms) => arms.iter().for_each(|a| a.for_each_slot(f)),
            T::Optional(t) | T::Open(t) | T::Hopefully(t) | T::TypeConstraintOf(Some(t)) => {
                t.for_each_slot(f)
            }
            T::Branded { base, .. } => base.for_each_slot(f),
            T::Parametric(v::ParametricType::Instance { args, .. }) => args.iter().for_each(|a| a.for_each_slot(f)),
            _ => {}
        }
    }

    /// This value with each slot of its head replaced by what `f` answers
    /// (`None` keeps it); `None` when every slot was kept.
    pub(super) fn map_slots(&self, f: &mut dyn FnMut(&v::Held<K>) -> Option<v::Held<K>>) -> Option<Value<K>> {
        use Value as T;
        fn all<K: Kinds>(ts: &[Value<K>], f: &mut dyn FnMut(&v::Held<K>) -> Option<v::Held<K>>) -> Option<Vec<Value<K>>> {
            let new: Vec<Option<Value<K>>> = ts.iter().map(|t| t.map_slots(f)).collect();
            new.iter().any(Option::is_some).then(|| ts.iter().zip(new).map(|(t, n)| n.unwrap_or_else(|| t.clone())).collect())
        }
        match self {
            T::HashWithKeys { keys, rest, form } => {
                let new: Vec<Option<v::Held<K>>> = keys.iter().map(|(_, v)| v.as_ref().and_then(|s| f(s))).collect();
                let new_rest = rest.as_ref().map(|r| (f(&r.key), f(&r.value)));
                let rest_changed = new_rest.as_ref().is_some_and(|(k, v)| k.is_some() || v.is_some());
                (rest_changed || new.iter().any(Option::is_some)).then(|| T::HashWithKeys {
                    keys: keys.iter().zip(new).map(|((k, v), n)| (k.clone(), n.or_else(|| v.clone()))).collect(),
                    rest: rest.as_ref().zip(new_rest).map(|(r, (k, v))| v::KeyRest {
                        key: k.unwrap_or_else(|| r.key.clone()),
                        value: v.unwrap_or_else(|| r.value.clone()),
                    }),
                    form: *form,
                })
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                let new: Vec<Option<v::Held<K>>> = elems.iter().map(|s| f(s)).collect();
                new.iter().any(Option::is_some).then(|| {
                    seq.with_slots(elems.iter().zip(new).map(|(s, n)| n.unwrap_or_else(|| s.clone())).collect())
                })
            }
            T::Union(arms) => all(arms, f).map(|arms| T::Union(v::UnionArms::of(arms))),
            T::Optional(t) => t.map_slots(f).map(|t| T::Optional(Box::new(t))),
            T::Hopefully(t) => t.map_slots(f).map(|t| T::Hopefully(Box::new(t))),
            T::Open(t) => t.map_slots(f).map(|t| T::Open(Box::new(t))),
            T::TypeConstraintOf(Some(t)) => t.map_slots(f).map(|t| T::TypeConstraintOf(Some(Box::new(t)))),
            T::Branded { base, marks } => {
                base.map_slots(f).map(|base| T::Branded { base: Box::new(base), marks: marks.clone() })
            }
            T::Parametric(v::ParametricType::Instance { base, args }) => {
                all(args, f).map(|args| T::Parametric(v::ParametricType::Instance { base: base.clone(), args }))
            }
            _ => None,
        }
    }

    /// Is this the value of a pass still being solved, and nothing else?
    pub fn is_pending(&self) -> bool {
        matches!(self, Value::Pending { .. })
    }

    /// Does this stand for a value nothing has answered yet: one still being
    /// solved, or a right side nobody has typed? What it answers may be an
    /// arm already there, so it is no arm of its own and no width counts it.
    /// The join that puts its answer in its place counts that answer.
    pub fn is_to_come(&self) -> bool {
        matches!(self, Value::Pending { .. } | Value::Lazy(_))
    }

    /// Does any part of this value name a pass (`Pending`)? No answer that
    /// leaves a query does.
    pub fn names_a_pass(&self) -> bool {
        self.holds_mark(crate::solver::shared::NodeMark::Pass)
    }

    /// The passes this value names, each once.
    pub fn passes_named(&self) -> Vec<u32> {
        let mut passes = Vec::new();
        self.any_node_marked(crate::solver::shared::NodeMark::Pass, &mut |t| {
            if let Value::Pending { pass, .. } = t {
                if !passes.contains(pass) {
                    passes.push(*pass);
                }
            }
            false
        });
        passes
    }

    /// What a read into this value reads: a pass's value as far as the pass
    /// has solved it, beside whatever else the value may be; any other
    /// value as it is. A pass not yet solved at all reads as nothing known.
    pub fn so_far(&self, order: &dyn TypeOrder) -> std::borrow::Cow<'_, Value<K>> {
        use std::borrow::Cow;
        match self {
            Value::Pending { pass, so_far: Some(t), part } => {
                Cow::Owned(t.opened_as(*pass, part))
            }
            Value::Pending { pass, so_far: None, .. } => {
                asked_unsolved_at(*pass, "so_far");
                Cow::Owned(Value::Unknown)
            }
            Value::Union(arms) if arms.iter().any(Value::is_pending) => {
                let read: Vec<Value<K>> = arms.iter().map(|a| a.so_far(order).into_owned()).collect();
                Cow::Owned(super::join::join_all(&read, order).unwrap_or(Value::Unknown))
            }
            Value::Optional(inner) => match inner.so_far(order) {
                Cow::Owned(t) => Cow::Owned(super::join::join(&t, &Value::Undef, order)),
                Cow::Borrowed(_) => Cow::Borrowed(self),
            },
            Value::Open(inner) => match inner.so_far(order) {
                Cow::Owned(t) => Cow::Owned(super::join::join(&t, &Value::Unknown, order)),
                Cow::Borrowed(_) => Cow::Borrowed(self),
            },
            Value::Hopefully(inner) => match inner.so_far(order) {
                Cow::Owned(t) => Cow::Owned(Value::hoped(t)),
                Cow::Borrowed(_) => Cow::Borrowed(self),
            },
            t => Cow::Borrowed(t),
        }
    }

    /// What a write can grow this value from: a pass as far as it is
    /// solved, and a pass not solved at all as no value standing there.
    /// `None` when nothing stands.
    pub fn standing(self, order: &dyn TypeOrder) -> Option<Value<K>> {
        match self {
            // A pass solved inside another stands on what the outer one holds so far.
            Value::Pending { pass, so_far: Some(t), part } => {
                t.opened_as(pass, &part).standing(order)
            }
            // A name the solver holds stands for itself: what a write does
            // to it is an operation on the unknown (an aux).
            Value::Pending { pass, so_far: None, ref part } if part.is_empty() && K::solver_holds(pass) => Some(self),
            Value::Pending { pass, so_far: None, .. } => {
                asked_unsolved_at(pass, "standing");
                None
            }
            Value::Union(arms) if arms.iter().any(Value::is_pending) => {
                let read: Vec<Value<K>> = arms.0.into_iter().filter_map(|a| a.standing(order)).collect();
                super::join::join_all(&read, order)
            }
            t => Some(t),
        }
    }

    /// The passes among the values this may be, each by its name alone:
    /// what a value grown from [`Self::standing`] still may be. The grown
    /// shape holds a copy of each pass's answer so far, and a copy says
    /// nothing of the pass: without the name beside it, the next pass holds
    /// that copy one level deeper and no two passes agree. A name the
    /// solver holds stands as itself ([`Self::standing`]): the write is an
    /// operation on it, so the name is not beside the grown shape too (it
    /// would read the place as maybe never written).
    pub fn passes_standing(&self) -> Option<Value<K>> {
        let named = |t: &Value<K>| match t {
            Value::Pending { pass, so_far: None, part } if part.is_empty() && K::solver_holds(*pass) => None,
            Value::Pending { pass, part, .. } => Some(Value::Pending { pass: *pass, so_far: None, part: part.clone() }),
            _ => None,
        };
        match self {
            Value::Union(arms) => {
                let mut passes: Vec<Value<K>> = arms.iter().filter_map(named).collect();
                passes.sort();
                passes.dedup();
                match passes.len() {
                    0 => None,
                    1 => passes.pop(),
                    _ => Some(Value::Union(v::UnionArms::of(passes))),
                }
            }
            t => named(t),
        }
    }

    /// A frame still being solved, held by name with no copy of its value:
    /// what an operation on it must leave to the solver.
    pub fn is_unsolved_name(&self) -> bool {
        matches!(self, Value::Pending { so_far: None, part, .. } if part.is_empty())
    }

    /// [`Self::so_far`], owned.
    pub fn into_so_far(self, order: &dyn TypeOrder) -> Value<K> {
        match self.so_far(order) {
            std::borrow::Cow::Owned(t) => t,
            std::borrow::Cow::Borrowed(_) => self,
        }
    }

    /// The value of the pass `pass`, as far as it is solved (`so_far`): what
    /// the pass hands the cycle that comes back round to it. What holds it
    /// holds the pass by name; what reads into it reads `so_far`.
    pub fn pending(pass: u32, so_far: Option<Value<K>>) -> Value<K> {
        Value::Pending { pass, so_far: so_far.map(Box::new), part: Vec::new() }
    }

    /// This value, an answer made while `pass` held another value, as it
    /// is made while the pass holds `so_far`, where what was asked of the
    /// two is the same (`round_asked`): each whole hold of the pass with
    /// its value carries this one.
    pub fn reseeded(&self, pass: u32, so_far: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
        self.rewrite(
            order,
            &mut |t| match t {
                Value::Pending { pass: p, so_far: Some(_), part } if *p == pass && part.is_empty() => {
                    Some(Value::pending(pass, Some(so_far.clone())))
                }
                _ => None,
            },
            &mut |_| None,
        )
        .unwrap_or_else(|| self.clone())
    }

    /// This value without the pass `pass` among the values it may be: a
    /// pass's own answer says nothing of itself (`μN. A | N` is `μN. A`).
    /// `None` when it was only that.
    pub fn without_pass(&self, pass: u32) -> Option<Value<K>> {
        let own = |t: &Value<K>| matches!(t, Value::Pending { pass: p, part, .. } if *p == pass && part.is_empty());
        match self {
            t if own(t) => None,
            Value::Union(arms) if arms.iter().any(own) => {
                let mut rest: Vec<Value<K>> = arms.iter().filter(|a| !own(a)).cloned().collect();
                match rest.len() {
                    0 => None,
                    1 => rest.pop(),
                    _ => Some(Value::Union(v::UnionArms::of(rest))),
                }
            }
            Value::Optional(inner) => Some(
                inner
                    .without_pass(pass)
                    .map_or(Value::Undef, |t| Value::Optional(Box::new(t))),
            ),
            Value::Open(inner) => Some(
                inner
                    .without_pass(pass)
                    .map_or(Value::Unknown, |t| Value::Open(Box::new(t))),
            ),
            Value::Hopefully(inner) => inner.without_pass(pass).map(Value::hoped),
            t => Some(t.clone()),
        }
    }

    /// A value about to be held: a pass among the values it may be is held
    /// by name, not as the pass has solved it so far. A part of one keeps
    /// its copy (`InferredType::Pending`).
    fn held(self) -> Value<K> {
        fn seeded<K: Kinds>(t: &Value<K>) -> bool {
            match t {
                Value::Pending { so_far, part, .. } => so_far.is_some() && part.is_empty(),
                Value::Union(arms) => arms.iter().any(seeded),
                Value::Optional(t) | Value::Open(t) | Value::Hopefully(t) => {
                    seeded(t)
                }
                _ => false,
            }
        }
        if !seeded(&self) {
            return self;
        }
        match self {
            Value::Pending { pass, part, .. } if part.is_empty() => Value::Pending { pass, so_far: None, part },
            Value::Union(arms) => {
                let mut arms: Vec<Value<K>> = arms.0.into_iter().map(Value::held).collect();
                arms.sort();
                arms.dedup();
                Value::Union(v::UnionArms::of(arms))
            }
            Value::Optional(t) => Value::Optional(Box::new(t.held())),
            Value::Open(t) => Value::Open(Box::new(t.held())),
            Value::Hopefully(t) => Value::Hopefully(Box::new(t.held())),
            t => t,
        }
    }
}

/// `value` as a slot holds it. Its own slots are canonical already, so the
/// one thing left to notice is a value that is a recursion it holds, opened:
/// a slot of the cycle read one level out is the cycle again, and holds it
/// by the same recursion. Only a recursion held directly can be that: a
/// value on a cycle is held as its recursion wherever it is held.
pub(super) fn fold<K: Kinds>(value: Value<K>) -> v::Held<K> {
    let value = value.held();
    let mut found = None;
    value.for_each_slot(&mut |s| {
        if found.is_some() {
            return;
        }
        if let Value::Rec(r) = s.term() {
            found = (0..r.defs.len() as u32)
                .map(|root| v::Recursion { defs: r.defs.clone(), root, names: r.names.clone() })
                .find(|r| r.opens_to(&value));
        }
    });
    v::Held::raw(found.map_or(value, Value::Rec))
}


/// `passes` closed and `holders` read with them closed, in the asker's
/// value store (`ValueStore::close`); `None` where the store cannot.
fn close_in_store<K: Kinds>(
    passes: &[(u32, Option<&Value<K>>)],
    holders: &[&Value<K>],
    names: &[Option<v::DefName<K>>],
    order: &dyn TypeOrder,
) -> Option<(Vec<Option<Value<K>>>, Vec<Option<Value<K>>>)> {
    if in_skeleton_join::<K>() {
        return None;
    }
    let inputs: Vec<&Value<K>> = passes.iter().filter_map(|p| p.1).chain(holders.iter().copied()).collect();
    // A spent budget closes over what nothing names: the query is
    // answering open, and no name of a pass may outlive it.
    if crate::util::query_budget::spent().is_some() {
        return Some((passes.iter().map(|_| Some(Value::Unknown)).collect(), holders.iter().map(|_| Some(Value::Unknown)).collect()));
    }
    let budget = inputs.iter().map(|v| super::lower::printed_size(*v)).fold(crate::solver::graph::PRINT_BUDGET, usize::saturating_add);
    let got = super::join::in_value_stores::<K, _>(|stores| stores.close(passes, holders, names, order, budget));
    super::store::charge(&inputs, None);
    got
}

/// A slot of a skeleton: the graph node the slot leads to, or the join of
/// two the skeleton join asked for (`PAIR`).
const NODE: u32 = 1 << 31;
const PAIR: u32 = NODE | 1 << 30;

/// The value of a pass that answered nothing, as a node of the graph: no
/// value at all, which no slot holds and no join gains from.
fn nothing<K: Kinds>() -> Value<K> {
    Value::Pending { pass: u32::MAX, so_far: None, part: Vec::new() }
}

fn placeholder<K: Kinds>(pass: u32) -> v::Held<K> {
    v::Held::raw(placeholder_value(pass))
}

fn placeholder_value<K: Kinds>(pass: u32) -> Value<K> {
    Value::Pending { pass, so_far: None, part: Vec::new() }
}

fn placeholder_of<K: Kinds>(s: &v::Held<K>) -> Option<u32> {
    placeholder_in(s.term())
}

/// Whether `t` stands for a node of a skeleton join.
pub(super) fn is_placeholder<K: Kinds>(t: &Value<K>) -> bool {
    placeholder_in(t).is_some()
}

fn placeholder_in<K: Kinds>(t: &Value<K>) -> Option<u32> {
    match t {
        Value::Pending { pass, .. } if pass & NODE != 0 && *pass != u32::MAX => Some(*pass),
        _ => None,
    }
}

/// The join of two graph nodes met as values: a read of a skeleton joins
/// the slots it reads (`Graph::expand_node`), and their join is a node of
/// the graph, as it is where two slots join (`join_held`). `None` outside
/// a skeleton join, or for any other pair.
pub(super) fn join_placeholders<K: Kinds>(a: &Value<K>, b: &Value<K>, order: &dyn TypeOrder) -> Option<Value<K>> {
    // One part of one pass, copied twice, is that part with either copy.
    if let (
        Value::Pending { pass, so_far: Some(x), part },
        Value::Pending { pass: other, so_far: Some(y), part: other_part },
    ) = (a, b)
    {
        return (pass == other && part == other_part && !part.is_empty()).then(|| Value::Pending {
            pass: *pass,
            so_far: Some(Box::new(super::join::join(x, y, order))),
            part: part.clone(),
        });
    }
    let (a, b) = (placeholder_in(a)?, placeholder_in(b)?);
    with_pairs::<K, _>(|pairs| {
        let mut pairs = pairs.borrow_mut();
        let pairs = pairs.as_mut()?;
        charge_pair::<K>();
        pairs.push(Pair::Nodes(a, b));
        Some(placeholder_value(PAIR | (pairs.len() as u32 - 1)))
    })
}

/// A join a skeleton join asked for: of two nodes, or of a node and a value
/// the lattice supplied itself (a list's index type joined into a hash's
/// rest key, the unknown rest of a shape that had none). Left as the
/// lattice's own join, the second is a value holding a node's placeholder,
/// which no slot reads as a node and which leaves the graph in the answer.
enum Pair<K: Kinds> {
    Nodes(u32, u32),
    Value(u32, Value<K>),
}

/// One skeleton pair: a unit of the query's work, and its bytes.
fn charge_pair<K: Kinds>() {
    crate::util::query_budget::charge(crate::util::query_budget::Cost { work: 1, bytes: std::mem::size_of::<Pair<K>>() as u64 });
}

/// The slot pairs the skeleton join under way on this thread has been
/// asked to join.
struct Pairs<K: Kinds>(std::cell::RefCell<Option<Vec<Pair<K>>>>);

impl<K: Kinds> Default for Pairs<K> {
    fn default() -> Self {
        Pairs(std::cell::RefCell::new(None))
    }
}

/// A skeleton join is under way on this thread: the values its joins meet
/// hold the graph's node placeholders (`placeholder_value`).
pub(super) fn in_skeleton_join<K: Kinds>() -> bool {
    with_pairs::<K, _>(|pairs| pairs.borrow().is_some())
}

fn with_pairs<K: Kinds, R>(f: impl FnOnce(&std::cell::RefCell<Option<Vec<Pair<K>>>>) -> R) -> R {
    f(&crate::solver::value::thread_scratch::<Pairs<K>>().0)
}

/// The join of what two slots hold. Two values that hold no recursion join
/// as their values do. Where one is a recursion the join is solved on the
/// graph of both (`Graph`): joining them by reading meets the same pair
/// again beneath itself, and never ends.
pub(super) fn join_slots<K: Kinds>(
    x: &v::Held<K>,
    y: &v::Held<K>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> v::Held<K> {
    crate::util::stack::with_stack_headroom(|| join_held(x, y, order, trace))
}

fn join_held<K: Kinds>(x: &v::Held<K>, y: &v::Held<K>, order: &dyn TypeOrder, trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>)) -> v::Held<K> {
    if x == y {
        return x.clone();
    }
    if let (Some(a), Some(b)) = (placeholder_of(x), placeholder_of(y)) {
        return with_pairs::<K, _>(|pairs| {
            let mut pairs = pairs.borrow_mut();
            let pairs = pairs.as_mut().expect("skeletons are joined by the graph that made them");
            charge_pair::<K>();
            pairs.push(Pair::Nodes(a, b));
            placeholder(PAIR | (pairs.len() as u32 - 1)).hoped(x.is_hoped() || y.is_hoped())
        });
    }
    let one_node = match (placeholder_of(x), placeholder_of(y)) {
        (Some(node), None) => Some((node, y)),
        (None, Some(node)) => Some((node, x)),
        _ => None,
    };
    if let Some((node, value)) = one_node {
        let pair = with_pairs::<K, _>(|pairs| {
            let mut pairs = pairs.borrow_mut();
            let pairs = pairs.as_mut()?;
            charge_pair::<K>();
            pairs.push(Pair::Value(node, value.term().clone()));
            Some(placeholder(PAIR | (pairs.len() as u32 - 1)).hoped(x.is_hoped() || y.is_hoped()))
        });
        if let Some(pair) = pair {
            return pair;
        }
    }
    if matches!(x.term(), Value::Rec(_)) || matches!(y.term(), Value::Rec(_)) {
        let mut g = Graph::new(order, trace);
        let (a, b) = (g.term_node(x.term(), None), g.term_node(y.term(), None));
        let joined = g.join_node(vec![a, b]);
        // A spent budget settles nothing: the slot holds what nothing names.
        let Some(settled) = g.settle(&[joined]) else {
            return v::Held::new(Value::Unknown).hoped(x.is_hoped() || y.is_hoped());
        };
        let class = settled.class[joined];
        // Folded as any value a slot takes is: the join of a recursion with
        // a value that adds nothing to it is that recursion, opened.
        return fold(Readback::new(&g, &settled).term(class)).hoped(x.is_hoped() || y.is_hoped());
    }
    // The mark is the slot's, joined apart from what the slot holds: read
    // back off the joined value it would be lost wherever that value
    // carries none (an unknown one, an open one, one that may be undef).
    v::Held::new(join_traced(x.term(), y.term(), order, trace)).hoped(x.is_hoped() || y.is_hoped())
}

/// What a closing pass's values are the values of: its answer, and each of
/// its holders by its place in the holders.
#[derive(Default)]
pub struct Naming<K: Kinds> {
    pub answer: Option<v::DefName<K>>,
    pub holders: Vec<Option<v::DefName<K>>>,
}

/// What a pass that has closed settled on, and what held its name.
pub struct Closed<K: Kinds> {
    /// The pass's value: `None` when it answered nothing but itself.
    pub value: Option<Value<K>>,
    /// Each holder, its holds of the pass now the value; `None` for one
    /// that was only the pass, where the pass answered nothing.
    pub holders: Vec<Option<Value<K>>>,
}

/// Close the pass `pass` over its answer `body` (`None`: the pass answered
/// nothing) and over every value in `holders` that names it. Each name is
/// the pass's value, so the answer is the recursion its own holds make, and
/// a holder holds that recursion; all of them are settled on one graph, so
/// what they share is walked once.
///
/// `names` says what the answer and each holder are the values of, where
/// the asker knows (`Naming`): a shape of the recursion they settle into
/// is named by them.
pub fn close_pass<K: Kinds>(
    pass: u32,
    body: Option<&Value<K>>,
    holders: &[&Value<K>],
    names: &Naming<K>,
    order: &dyn TypeOrder,
) -> Closed<K> {
    // A body that does not hold its own name makes no recursion. A holder
    // that holds the name only among the values it may be (`A | N`) then
    // takes the body in its place by the lattice's join, with no graph to
    // settle; one that holds it inside a slot is read on the graph.
    if !body.is_some_and(|b| b.passes_named().contains(&pass)) {
        let at_head = holders
            .iter()
            .map(|h| match h.without_pass(pass) {
                None => Some(body.cloned()),
                Some(rest) if rest.passes_named().contains(&pass) => None,
                Some(rest) => Some(Some(match body {
                    Some(b) => super::join::join(&rest, b, order),
                    None => rest,
                })),
            })
            .collect::<Option<Vec<_>>>();
        if let Some(holders) = at_head {
            return Closed { value: body.cloned(), holders };
        }
    }
    {
        let mut names_all = vec![names.answer.clone()];
        names_all.extend(names.holders.iter().cloned());
        names_all.resize(holders.len() + 1, None);
        if let Some((mut value, holders)) = close_in_store(&[(pass, body)], holders, &names_all, order) {
            return Closed { value: value.pop().flatten(), holders };
        }
    }
    let mut ignore = |_: &dyn Fn() -> Widening<K>| {};
    let mut g = Graph::new(order, &mut ignore);
    let root = match body {
        Some(body) => g.push(Source::Term(body.clone(), None)),
        None => g.push(Source::Term(nothing(), None)),
    };
    g.env.insert(pass, root);
    g.name(root, names.answer.as_ref());
    let held: Vec<usize> = holders.iter().map(|h| g.term_node(h, None)).collect();
    for (&h, name) in held.iter().zip(&names.holders) {
        g.name(h, name.as_ref());
    }
    let mut roots = vec![root];
    roots.extend(&held);
    // A spent budget closes the pass over what nothing names: the query is
    // answering open, and no name of the pass may outlive it.
    let Some(settled) = g.settle(&roots) else {
        return Closed { value: Some(Value::Unknown), holders: vec![Some(Value::Unknown); held.len()] };
    };
    let mut read = Readback::new(&g, &settled);
    let value = Some(read.value(settled.class[root])).filter(|t| *t != nothing());
    let holders = held.iter().map(|&h| Some(read.value(settled.class[h])).filter(|t| *t != nothing())).collect();
    Closed { value, holders }
}

/// Close several passes at once: every holder is read once, in one system,
/// instead of once per pass it holds. The batch is a system, each pass
/// equal to its body: a body may name another pass of the batch (a
/// reader's value for one unknown holding another it closes in the same
/// round), and both the store and the graph read such a name as that
/// pass, whatever order the batch is written in.
pub fn close_passes<K: Kinds>(passes: &[(u32, Option<Value<K>>)], holders: &[&Value<K>], names: &Naming<K>, order: &dyn TypeOrder) -> Vec<Option<Value<K>>> {
    {
        let ps: Vec<(u32, Option<&Value<K>>)> = passes.iter().map(|(p, b)| (*p, b.as_ref())).collect();
        let mut names_all = vec![None; passes.len()];
        names_all.extend(names.holders.iter().cloned());
        names_all.resize(passes.len() + holders.len(), None);
        if let Some((_, holders)) = close_in_store(&ps, holders, &names_all, order) {
            return holders;
        }
    }
    let mut ignore = |_: &dyn Fn() -> Widening<K>| {};
    let mut g = Graph::new(order, &mut ignore);
    let mut roots = Vec::new();
    for (pass, body) in passes {
        let node = g.push(Source::Term(body.clone().unwrap_or_else(nothing), None));
        g.env.insert(*pass, node);
        roots.push(node);
    }
    let held: Vec<usize> = holders.iter().map(|h| g.term_node(h, None)).collect();
    for (&h, name) in held.iter().zip(&names.holders) {
        g.name(h, name.as_ref());
    }
    roots.extend(&held);
    let Some(settled) = g.settle(&roots) else {
        return vec![Some(Value::Unknown); held.len()];
    };
    let mut read = Readback::new(&g, &settled);
    held.iter().map(|&h| Some(read.value(settled.class[h])).filter(|t| *t != nothing())).collect()
}

/// The canonical recursion of each def of `defs`, which a rewrite changed:
/// two of its shapes may now be the same value, and the arms of a union it
/// left gathered are joined under `order`.
pub(super) fn recanon<K: Kinds>(defs: &Shared<Value<K>>, of: &v::Recursion<K>, order: &dyn TypeOrder) -> Vec<Value<K>> {
    let mut ignore = |_: &dyn Fn() -> Widening<K>| {};
    let mut g = Graph::new(order, &mut ignore);
    g.gathered = true;
    g.def_names.insert(defs.addr(), of.names.clone());
    let roots: Vec<usize> = (0..defs.len() as u32).map(|i| g.def_node(defs, i)).collect();
    let Some(settled) = g.settle(&roots) else {
        return vec![Value::Unknown; roots.len()];
    };
    let mut read = Readback::new(&g, &settled);
    roots.iter().map(|&r| read.term(settled.class[r])).collect()
}

#[derive(Clone)]
enum Source<K: Kinds> {
    /// A value a slot holds, inside the recursion whose defs it may refer to.
    Term(Value<K>, Option<Shared<Value<K>>>),
    Def(Shared<Value<K>>, u32),
    /// The join of other nodes.
    Join(Vec<usize>),
    /// What a read takes from a node.
    Read(usize, Read),
}

/// The copies the readers of one part took, joined, and the copies that
/// join was found to leave as it stood. A slot that holds a copy is met
/// once per path to it, and joining two whole values is the dearest step a
/// graph takes: a copy that changed nothing changes nothing again while the
/// join stands, so it is joined in once. Found by making the join, never
/// assumed, since a join does not always absorb what went into it; and
/// compared as written, since equality leaves a recursion's names out and
/// the join may carry them over.
struct Copies<K: Kinds> {
    joined: Value<K>,
    /// `joined` as written, once a copy has been compared against it.
    written: Option<Vec<u8>>,
    absorbed: Vec<Vec<u8>>,
}

impl<K: Kinds> Copies<K> {
    fn of(copy: &Value<K>) -> Copies<K> {
        Copies { joined: copy.clone(), written: None, absorbed: Vec::new() }
    }

    fn take(&mut self, copy: &Value<K>, order: &dyn TypeOrder) {
        // The join of a value with itself is that value, as it stands.
        if self.joined == *copy {
            return;
        }
        let copy_written = bincode::serialize(copy).ok();
        if copy_written.as_ref().is_some_and(|c| self.absorbed.contains(c)) {
            return;
        }
        let joined = super::join::join(&self.joined, copy, order);
        if self.written.is_none() {
            self.written = bincode::serialize(&self.joined).ok();
        }
        let now = bincode::serialize(&joined).ok();
        match (copy_written, &now) {
            (Some(copy), Some(_)) if now == self.written => self.absorbed.push(copy),
            _ => *self = Copies { joined, written: now, absorbed: Vec::new() },
        }
    }
}

struct Node<K: Kinds> {
    source: Source<K>,
    /// The node's head, each slot a placeholder for the node it leads to;
    /// an atom's is the value itself.
    skel: Option<Value<K>>,
    /// An atom's skeleton, once a join has read into it. Made once: a slot
    /// that lies in the value itself (a hash's rest) lies somewhere new in
    /// every copy of it, so each skeleton made would lead to nodes of its
    /// own, and every join the atom is met in would be a join of new nodes.
    opened: Option<Value<K>>,
    /// A value with no recursion in it: never read into unless joined.
    atom: bool,
    expanding: bool,
    /// What the node is the value of, where something said.
    names: Vec<v::DefName<K>>,
}

/// The values under settlement as a graph: a node per shape, an edge per
/// slot. A name a pass is closing over is the node of its answer, so a hold
/// of the name is an edge back to it; a recursion is the nodes of its defs.
/// Settling finds the nodes that are the same value (the coarsest partition
/// no slot tells apart), and reading back writes each remaining cycle as one
/// [`Recursion`].
struct Graph<'o, 't, K: Kinds> {
    order: &'o dyn TypeOrder,
    trace: &'t mut dyn FnMut(&dyn Fn() -> Widening<K>),
    nodes: Vec<Node<K>>,
    /// By the recursion a term stands in and the term's address: one node
    /// however many paths lead to the list that holds it.
    terms: HashMap<(usize, usize), usize>,
    defs: HashMap<(usize, u32), usize>,
    /// The node of each value that holds no recursion (`value_node`).
    atoms: HashMap<Value<K>, usize>,
    /// The defs that stand for each recursion met, by its own defs
    /// (`standing_for`), and each recursion that stands, by how it is
    /// written.
    same_as: HashMap<usize, Shared<Value<K>>>,
    written: HashMap<Vec<u8>, Shared<Value<K>>>,
    joins: HashMap<Vec<usize>, usize>,
    reads: HashMap<(usize, Read), usize>,
    /// What each read's reader took, as far as its pass was solved then.
    copies: HashMap<usize, Copies<K>>,
    /// Every value a skeleton was made of. `terms` knows a slot by where
    /// its term lies, and a copy's rest slots lie in the copy: freed, the
    /// next value to lie there would be taken for the same node.
    kept: Vec<Value<K>>,
    /// The passes being closed over, each the node of its value.
    env: HashMap<u32, usize>,
    /// Lists found to hold a recursion or a closing pass, or none.
    recursive: HashMap<usize, bool>,
    /// Each recursion's names, by its defs.
    def_names: HashMap<usize, v::DefNames<K>>,
    /// The terms may hold arms a rewrite gathered and nothing joined
    /// (`recanon`): each such value's head is the join of theirs. Every
    /// other caller's values are joined already.
    gathered: bool,
}

struct Settled<K: Kinds> {
    /// Each reached node's class; nodes of one class are the same value.
    class: Vec<u32>,
    /// A node of each class.
    rep: Vec<usize>,
    /// The classes each class's slots lead to.
    kids: Vec<Vec<u32>>,
    /// Each class's label, ranked by the label's own order.
    label: Vec<u32>,
    /// What each class is the value of: the one name its nodes were given,
    /// and none where they were given none or several.
    name: Vec<Option<v::DefName<K>>>,
}

impl<'o, 't, K: Kinds> Graph<'o, 't, K> {
    fn new(order: &'o dyn TypeOrder, trace: &'t mut dyn FnMut(&dyn Fn() -> Widening<K>)) -> Self {
        Graph {
            gathered: false,
            order,
            trace,
            nodes: Vec::new(),
            terms: Default::default(),
            defs: Default::default(),
            atoms: Default::default(),
            same_as: Default::default(),
            written: Default::default(),
            joins: Default::default(),
            reads: Default::default(),
            copies: Default::default(),
            kept: Vec::new(),
            env: Default::default(),
            recursive: Default::default(),
            def_names: Default::default(),
        }
    }

    fn push(&mut self, source: Source<K>) -> usize {
        crate::util::query_budget::charge(crate::util::query_budget::Cost { work: 1, bytes: std::mem::size_of::<Node<K>>() as u64 });
        self.nodes.push(Node { source, skel: None, opened: None, atom: false, expanding: false, names: Vec::new() });
        self.nodes.len() - 1
    }

    /// Say what node `id` is the value of.
    fn name(&mut self, id: usize, name: Option<&v::DefName<K>>) {
        if let Some(name) = name {
            add_name(&mut self.nodes[id].names, name);
        }
    }

    fn term_node(&mut self, term: &Value<K>, ctx: Option<&Shared<Value<K>>>) -> usize {
        if let Some(node) = self.closing(term) {
            return node;
        }
        match term {
            Value::Rec(r) => {
                let defs = self.standing_for(r);
                self.def_node(&defs, r.root)
            }
            Value::RecVar(i) => {
                let defs = ctx.expect("a back-reference stands inside its recursion").clone();
                self.def_node(&defs, i.get())
            }
            _ => {
                let key = (ctx.map_or(0, Shared::addr), term as *const Value<K> as usize);
                if let Some(&id) = self.terms.get(&key) {
                    return id;
                }
                let id = self.value_node(term, ctx);
                self.terms.insert(key, id);
                id
            }
        }
    }

    /// The node of `value`, met where no node is known yet. A value that
    /// holds no recursion is one value wherever it lies, so one node: two
    /// joins that meet it at two places are then joins of the same members,
    /// and one node solved once. A value that holds a recursion is known
    /// only by where it lies: equality leaves a recursion's names out, and
    /// which of two equal values a slot leads to says whose names the
    /// answer is written by.
    fn value_node(&mut self, value: &Value<K>, ctx: Option<&Shared<Value<K>>>) -> usize {
        if self.is_recursive(value) {
            return self.push(Source::Term(value.clone(), ctx.cloned()));
        }
        if let Some(&id) = self.atoms.get(value) {
            return id;
        }
        let id = self.push(Source::Term(value.clone(), None));
        self.atoms.insert(value.clone(), id);
        id
    }

    /// The defs whose nodes are `r`'s: those of the first recursion met
    /// that is written as `r` is. Each pass that settles a cycle writes it
    /// into a list of its own, so the values a join meets hold the same
    /// recursion many times over; left as nodes apart, every set of them is
    /// a join of its own, and the sets multiply with the copies. Compared
    /// as written, since that says the names as well, a nested recursion's
    /// among them: two that agree are the same shapes under the same names,
    /// so it makes no difference whose nodes a slot leads to.
    fn standing_for(&mut self, r: &v::Recursion<K>) -> Shared<Value<K>> {
        let at = r.defs.addr();
        if let Some(defs) = self.same_as.get(&at) {
            return defs.clone();
        }
        let names = self.def_names.entry(at).or_insert_with(|| r.names.clone());
        let defs = match bincode::serialize(&(&r.defs, &*names)) {
            Ok(written) => self.written.entry(written).or_insert_with(|| r.defs.clone()).clone(),
            Err(_) => r.defs.clone(),
        };
        self.same_as.insert(at, defs.clone());
        defs
    }

    fn def_node(&mut self, defs: &Shared<Value<K>>, i: u32) -> usize {
        let key = (defs.addr(), i);
        if let Some(&id) = self.defs.get(&key) {
            return id;
        }
        let id = self.push(Source::Def(defs.clone(), i));
        self.defs.insert(key, id);
        let name = self.def_names.get(&defs.addr()).and_then(|n| n.get(i)).cloned();
        self.name(id, name.as_ref());
        id
    }

    /// The node of the join of `members`: of every node they are themselves
    /// joins of, so one set of values has one join.
    fn join_node(&mut self, members: Vec<usize>) -> usize {
        let mut flat = Vec::new();
        for m in members {
            match &self.nodes[m].source {
                Source::Join(ms) => flat.extend(ms.iter().copied()),
                _ => flat.push(m),
            }
        }
        flat.sort_unstable();
        flat.dedup();
        if let [only] = flat[..] {
            return only;
        }
        if let Some(&id) = self.joins.get(&flat) {
            return id;
        }
        let id = self.push(Source::Join(flat.clone()));
        self.joins.insert(flat, id);
        id
    }

    /// Is `pass` the name of a node of this graph: a pass being closed
    /// over, or a slot of a skeleton?
    fn closes(&self, pass: u32) -> bool {
        self.env.contains_key(&pass) || (pass & NODE != 0 && pass != u32::MAX)
    }

    /// The node a name leads to: the closing pass's value, or the part of
    /// it the name's reads take. The reader's copy is not that part's
    /// value: joined in, each pass's answer would hold the one before.
    fn closing(&mut self, t: &Value<K>) -> Option<usize> {
        let Value::Pending { pass, part, so_far } = t else { return None };
        if let Some(p) = placeholder_in(t) {
            debug_assert!(p & PAIR != PAIR, "a pair is made a node before it is read as one");
            return Some((p & !NODE) as usize);
        }
        let mut node = *self.env.get(pass)?;
        for read in part {
            node = self.read_node(node, read);
        }
        if let (false, Some(copy)) = (part.is_empty(), so_far) {
            let order = self.order;
            self.copies.entry(node).and_modify(|held| held.take(copy, order)).or_insert_with(|| Copies::of(copy));
        }
        Some(node)
    }

    fn read_node(&mut self, of: usize, read: &Read) -> usize {
        let key = (of, read.clone());
        if let Some(&id) = self.reads.get(&key) {
            return id;
        }
        let id = self.push(Source::Read(of, read.clone()));
        self.reads.insert(key, id);
        id
    }

    /// Does `v` hold a recursion, or a pass being closed over, at any depth?
    fn is_recursive(&mut self, v: &Value<K>) -> bool {
        crate::util::stack::with_stack_headroom(|| self.holds_a_recursion(v))
    }

    fn holds_a_recursion(&mut self, v: &Value<K>) -> bool {
        use Value as T;
        match v {
            T::Rec(_) | T::RecVar(_) => true,
            T::Pending { pass, so_far, .. } => {
                self.closes(*pass) || so_far.as_deref().is_some_and(|t| self.is_recursive(t))
            }
            T::HashWithKeys { keys, rest, .. } => {
                if rest.as_ref().is_some_and(|r| self.is_recursive(r.key.term()) || self.is_recursive(r.value.term())) {
                    return true;
                }
                if let Some(&known) = self.recursive.get(&keys.addr()) {
                    return known;
                }
                let found = keys.iter().filter_map(|(_, v)| v.as_ref()).any(|s| self.is_recursive(s.term()));
                self.recursive.insert(keys.addr(), found);
                found
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                if let Some(&known) = self.recursive.get(&elems.addr()) {
                    return known;
                }
                let found = elems.iter().any(|s| self.is_recursive(s.term()));
                self.recursive.insert(elems.addr(), found);
                found
            }
            T::Union(arms) => arms.iter().any(|t| self.is_recursive(t)),
            T::Optional(t) | T::Open(t) | T::Hopefully(t) | T::TypeConstraintOf(Some(t)) => {
                self.is_recursive(t)
            }
            T::Branded { base, .. } => self.is_recursive(base),
            T::Parametric(v::ParametricType::Instance { args, .. }) => args.iter().any(|t| self.is_recursive(t)),
            _ => false,
        }
    }

    /// `v` without the closing passes among the values it may be, and the
    /// nodes of those passes: such an arm is the pass's whole value beside
    /// the others, joined in once the pass's own head is known.
    fn without_closing(&mut self, v: &Value<K>, through: &mut Vec<usize>) -> Option<Value<K>> {
        use Value as T;
        match v {
            T::Pending { .. } => match self.closing(v) {
                Some(node) => {
                    through.push(node);
                    None
                }
                None => Some(v.clone()),
            },
            T::Union(arms) => {
                let mut rest: Vec<Value<K>> = arms.iter().filter_map(|a| self.without_closing(a, through)).collect();
                match rest.len() {
                    0 => None,
                    1 => rest.pop(),
                    _ => Some(T::Union(v::UnionArms::of(rest))),
                }
            }
            T::Optional(t) => Some(
                self.without_closing(t, through)
                    .map_or(T::Undef, |t| T::Optional(Box::new(t))),
            ),
            T::Open(t) => Some(
                self.without_closing(t, through)
                    .map_or(T::Unknown, |t| T::Open(Box::new(t))),
            ),
            T::Hopefully(t) => self.without_closing(t, through).map(Value::hoped),
            T::Branded { base, marks } => self
                .without_closing(base, through)
                .map(|b| Value::branded(b, marks.clone())),
            t => Some(t.clone()),
        }
    }

    fn closes_in_head(&self, v: &Value<K>) -> bool {
        use Value as T;
        match v {
            T::Pending { pass, .. } => self.closes(*pass),
            T::Union(arms) => arms.iter().any(|a| self.closes_in_head(a)),
            T::Optional(t) | T::Open(t) | T::Hopefully(t) => self.closes_in_head(t),
            T::Branded { base, .. } => self.closes_in_head(base),
            _ => false,
        }
    }

    /// `v` with each slot a placeholder for the node it leads to.
    fn skeleton(&mut self, v: &Value<K>, ctx: Option<&Shared<Value<K>>>) -> Value<K> {
        v.map_slots(&mut |s| {
            Some(placeholder(NODE | self.term_node(s.term(), ctx) as u32).hoped(s.is_hoped()))
        })
        .unwrap_or_else(|| v.clone())
    }

    /// The skeleton of `v`, which the graph keeps (`Graph::kept`).
    fn skeleton_of(&mut self, v: Value<K>, ctx: Option<&Shared<Value<K>>>) -> Value<K> {
        let skel = self.skeleton(&v, ctx);
        self.kept.push(v);
        skel
    }

    /// The skeleton of a node already expanded; an atom's is made here,
    /// since only a join reads into one.
    fn open_skel(&mut self, id: usize) -> Option<Value<K>> {
        if let Some(opened) = &self.nodes[id].opened {
            return Some(opened.clone());
        }
        let skel = self.nodes[id].skel.clone().filter(|skel| *skel != nothing())?;
        if !self.nodes[id].atom {
            return Some(skel);
        }
        let opened = self.skeleton_of(skel, None);
        self.nodes[id].opened = Some(opened.clone());
        Some(opened)
    }

    /// The join of skeletons: the lattice's own join of the heads, the
    /// slots it would have joined left as nodes of this graph. One join of
    /// them all (`as_one_join`), so a node's head is the same whatever
    /// order its members stand in.
    fn join_skels(&mut self, heads: Vec<Value<K>>) -> Option<Value<K>> {
        // The join is where a settlement grows without end; once the budget
        // is spent a node's head is nothing, and `settle` gives up.
        if crate::util::query_budget::spent().is_some() {
            return None;
        }
        let (first, rest) = heads.split_first()?;
        if rest.is_empty() {
            return Some(first.clone());
        }
        let outer = with_pairs::<K, _>(|p| p.replace(Some(Vec::new())));
        let joined = as_one_join(self.order, self.trace, |trace| {
            rest.iter().fold(first.clone(), |acc, head| join_traced(&acc, head, self.order, trace))
        });
        let pairs = with_pairs::<K, _>(|p| p.replace(outer)).expect("set above");
        Some(self.without_pairs(joined, &pairs))
    }

    fn expand(&mut self, id: usize) {
        if self.nodes[id].skel.is_some() || self.nodes[id].expanding {
            return;
        }
        crate::util::stack::with_stack_headroom(|| self.expand_node(id))
    }

    fn expand_node(&mut self, id: usize) {
        self.nodes[id].expanding = true;
        let source = match self.nodes[id].source.clone() {
            Source::Def(defs, i) => Source::Term(defs[i as usize].clone(), Some(defs)),
            source => source,
        };
        let (skel, atom) = match source {
            Source::Term(v, ctx) => self.expand_term(v, ctx),
            Source::Def(..) => unreachable!("read as its term above"),
            // The read the reader made of the answer so far, made of the
            // answer: its slots are this graph's nodes, so what it answers
            // is a term over them.
            Source::Read(of, read) => {
                debug_assert!(!self.waits(id), "a part that waits on a head is not read before the head is made");
                self.expand(of);
                let read_of = self.open_skel(of).and_then(|skel| {
                    let order = self.order;
                    let outer = with_pairs::<K, _>(|p| p.replace(Some(Vec::new())));
                    let got = read.of(&skel, order);
                    let pairs = with_pairs::<K, _>(|p| p.replace(outer)).expect("set above");
                    Some(self.without_pairs(got?, &pairs))
                });
                match read_of {
                    Some(v) => self.expand_term(v, None),
                    None => (nothing(), false),
                }
            }
            Source::Join(members) => {
                for &m in &members {
                    if !self.waits(m) {
                        self.expand(m);
                    }
                }
                if members.iter().all(|&m| self.nodes[m].atom) {
                    let values: Vec<Value<K>> = members.iter().filter_map(|&m| self.nodes[m].skel.clone()).collect();
                    let joined = join_all_traced_by(&values, self.order, self.trace).expect("a join has members");
                    (joined, true)
                } else {
                    let heads: Vec<Value<K>> = members.iter().filter_map(|&m| self.head_of(m)).collect();
                    (self.join_skels(heads).unwrap_or_else(nothing), false)
                }
            }
        };
        let node = &mut self.nodes[id];
        node.skel = Some(skel);
        node.atom = atom;
        node.expanding = false;
    }

    /// The head of each value `v` may be.
    fn arm_heads(&mut self, v: Value<K>, ctx: Option<&Shared<Value<K>>>, heads: &mut Vec<Value<K>>) {
        match v {
            Value::Union(arms) => arms.0.into_iter().for_each(|a| self.arm_heads(a, ctx, heads)),
            Value::Optional(t) => {
                self.arm_heads(*t, ctx, heads);
                heads.push(Value::Undef);
            }
            Value::Open(t) => {
                self.arm_heads(*t, ctx, heads);
                heads.push(Value::Unknown);
            }
            v => heads.push(self.skeleton_of(v, ctx)),
        }
    }

    fn expand_term(&mut self, v: Value<K>, ctx: Option<Shared<Value<K>>>) -> (Value<K>, bool) {
        if !self.closes_in_head(&v) {
            return match self.is_recursive(&v) {
                true if self.gathered => {
                    let mut heads = Vec::new();
                    self.arm_heads(v, ctx.as_ref(), &mut heads);
                    (self.join_skels(heads).unwrap_or_else(nothing), false)
                }
                true => (self.skeleton_of(v, ctx.as_ref()), false),
                false => (v, true),
            };
        }
        let mut through = Vec::new();
        let rest = self.without_closing(&v, &mut through);
        self.kept.push(v);
        let mut heads: Vec<Value<K>> = rest.map(|rest| self.skeleton_of(rest, ctx.as_ref())).into_iter().collect();
        heads.extend(through.into_iter().filter_map(|node| self.head_of(node)));
        (self.join_skels(heads).unwrap_or_else(nothing), false)
    }

    /// Is `id` a part of a head still being made, at any depth of reads?
    /// It has nothing to read until that head is known.
    fn waits(&self, id: usize) -> bool {
        let mut at = id;
        while let (None, Source::Read(of, _)) = (&self.nodes[at].skel, &self.nodes[at].source) {
            if self.nodes[*of].expanding {
                return true;
            }
            at = *of;
        }
        false
    }

    /// The head `id` adds to a value it is among the values of. A part of a
    /// value that is itself among the values that value may be
    /// (`$n = $n->{prev}` round a loop, `$n = $n->{a}{b}`) waits on the head
    /// it adds to: there it is the reader's copy, and the pass runs again
    /// while that grows. The part's own node is left to read the finished
    /// head, so it is one value whichever of the two the walk came to
    /// first. A node reached again through nothing but its own arms adds
    /// nothing to itself.
    fn head_of(&mut self, id: usize) -> Option<Value<K>> {
        if self.waits(id) {
            return self.copy_skel(id);
        }
        self.expand(id);
        self.open_skel(id)
    }

    /// The head of the copy the reader of `read` took. The copy is set
    /// aside meanwhile: a copy that leads back to its own read adds
    /// nothing to itself.
    fn copy_skel(&mut self, read: usize) -> Option<Value<K>> {
        let copy = self.copies.remove(&read)?;
        let (skel, atom) = self.expand_term(copy.joined.clone(), None);
        self.copies.insert(read, copy);
        (skel != nothing()).then(|| if atom { self.skeleton_of(skel, None) } else { skel })
    }

    /// `v` with each join of two nodes a skeleton join asked for the node
    /// of that join.
    fn without_pairs(&mut self, v: Value<K>, pairs: &[Pair<K>]) -> Value<K> {
        if pairs.is_empty() {
            return v;
        }
        fn members<K: Kinds>(p: u32, pairs: &[Pair<K>], g: &mut Graph<'_, '_, K>, out: &mut Vec<usize>) {
            if p & PAIR != PAIR {
                return out.push((p & !NODE) as usize);
            }
            match &pairs[(p & !PAIR) as usize] {
                Pair::Nodes(a, b) => {
                    members(*a, pairs, g, out);
                    members(*b, pairs, g, out);
                }
                Pair::Value(a, value) => {
                    members(*a, pairs, g, out);
                    out.push(g.value_node(value, None));
                }
            }
        }
        let node = |p: u32, g: &mut Self| {
            let mut of = Vec::new();
            members(p, pairs, g, &mut of);
            NODE | g.join_node(of) as u32
        };
        // A read answers a slot's own value, so a pair may stand among the
        // values at the head as well as in a slot.
        fn at_head<K: Kinds>(v: &Value<K>, f: &mut dyn FnMut(u32) -> u32) -> Value<K> {
            use Value as T;
            match v {
                T::Pending { .. } => match placeholder_in(v) {
                    Some(p) if p & PAIR == PAIR => placeholder_value(f(p)),
                    _ => v.clone(),
                },
                T::Union(arms) => T::Union(v::UnionArms::of(arms.iter().map(|a| at_head(a, f)).collect())),
                T::Optional(t) => T::Optional(Box::new(at_head(t, f))),
                T::Open(t) => T::Open(Box::new(at_head(t, f))),
                T::Hopefully(t) => T::Hopefully(Box::new(at_head(t, f))),
                t => t.clone(),
            }
        }
        let v = at_head(&v, &mut |p| node(p, self));
        v.map_slots(&mut |s| match placeholder_of(s) {
            Some(p) if p & PAIR == PAIR => Some(placeholder(node(p, self)).hoped(s.is_hoped())),
            _ => None,
        })
        .unwrap_or(v)
    }

    fn kids_of(&self, id: usize) -> Vec<usize> {
        let mut kids = Vec::new();
        if !self.nodes[id].atom {
            if let Some(skel) = &self.nodes[id].skel {
                skel.for_each_slot(&mut |s| kids.extend(placeholder_of(s).map(|p| (p & !NODE) as usize)));
            }
        }
        kids
    }

    /// Expand everything `roots` reach and partition it into the values it
    /// is: nodes start together by their heads and split while some slot
    /// leads them to different classes, which ends at the coarsest partition
    /// under which every class is one value.
    fn settle(&mut self, roots: &[usize]) -> Option<Settled<K>> {
        let mut live = Vec::new();
        let mut reached = vec![false; self.nodes.len()];
        let mut todo: Vec<usize> = roots.to_vec();
        let mut kids: HashMap<usize, Vec<usize>> = Default::default();
        while let Some(id) = todo.pop() {
            if crate::util::query_budget::spent().is_some() {
                return None;
            }
            if reached.get(id).copied().unwrap_or(false) {
                continue;
            }
            self.expand(id);
            reached.resize(self.nodes.len(), false);
            reached[id] = true;
            live.push(id);
            let k = self.kids_of(id);
            todo.extend(k.iter().copied());
            kids.insert(id, k);
        }
        // The last `expand` may have spent the budget, leaving a head the
        // join gave up on: nothing settles from it.
        if crate::util::query_budget::spent().is_some() {
            return None;
        }
        let blank = v::Held::raw(Value::Unknown);
        let mut labels: BTreeMap<Value<K>, u32> = BTreeMap::new();
        let mut class = vec![u32::MAX; self.nodes.len()];
        for &id in &live {
            let skel = self.nodes[id].skel.as_ref().expect("expanded");
            let label = match self.nodes[id].atom {
                true => skel.clone(),
                // A slot's mark is part of its head: two shapes that differ
                // only in which slots are hoped for are two shapes.
                false => skel
                    .map_slots(&mut |s| Some(blank.clone().hoped(s.is_hoped())))
                    .unwrap_or_else(|| skel.clone()),
            };
            let next = labels.len() as u32;
            class[id] = *labels.entry(label).or_insert(next);
        }
        let rank: HashMap<u32, u32> =
            labels.values().enumerate().map(|(rank, &id)| (id, rank as u32)).collect();
        let label_of: HashMap<usize, u32> = live.iter().map(|&id| (id, rank[&class[id]])).collect();
        let mut count = labels.len();
        loop {
            let mut next: HashMap<(u32, Vec<u32>), u32> = Default::default();
            let mut refined = class.clone();
            for &id in &live {
                let sig = (class[id], kids[&id].iter().map(|&k| class[k]).collect::<Vec<u32>>());
                let n = next.len() as u32;
                refined[id] = *next.entry(sig).or_insert(n);
            }
            class = refined;
            if next.len() == count {
                break;
            }
            count = next.len();
        }
        let mut rep = vec![usize::MAX; count];
        for &id in &live {
            let c = class[id] as usize;
            if rep[c] == usize::MAX {
                rep[c] = id;
            }
        }
        let class_kids = rep.iter().map(|id| kids[id].iter().map(|&k| class[k]).collect()).collect();
        let label = rep.iter().map(|id| label_of[id]).collect();
        let mut names: Vec<Vec<v::DefName<K>>> = vec![Vec::new(); count];
        for &id in &live {
            for n in &self.nodes[id].names {
                add_name(&mut names[class[id] as usize], n);
            }
        }
        let name = names.into_iter().map(|mut n| if n.len() == 1 { n.pop() } else { None }).collect();
        Some(Settled { class, rep, kids: class_kids, label, name })
    }
}

/// The settled graph written back as values.
/// The bytes a read-back keeps for each node it builds: the value and the
/// copy its memo holds.
const fn read_back_node_bytes<K: Kinds>() -> u64 {
    2 * std::mem::size_of::<Value<K>>() as u64
}
/// And for each slot of one: the slot and the value it boxes.
const fn read_back_slot_bytes<K: Kinds>() -> u64 {
    (std::mem::size_of::<v::Held<K>>() + std::mem::size_of::<Value<K>>()) as u64
}

struct Readback<'g, 'o, 't, K: Kinds> {
    g: &'g Graph<'o, 't, K>,
    s: &'g Settled<K>,
    /// The cycle each class lies on; classes on none have one of their own.
    scc: Vec<u32>,
    cyclic: Vec<bool>,
    terms: Vec<Option<Value<K>>>,
    /// Each cycle's recursion: its defs, and where each class stands in them.
    recursions: HashMap<u32, (Shared<Value<K>>, HashMap<u32, u32>, v::DefNames<K>)>,
}

impl<'g, 'o, 't, K: Kinds> Readback<'g, 'o, 't, K> {
    fn new(g: &'g Graph<'o, 't, K>, s: &'g Settled<K>) -> Self {
        let n = s.rep.len();
        // Tarjan's components, iteratively: a chain of shapes is as deep as
        // its source is long.
        let mut index = vec![u32::MAX; n];
        let mut low = vec![0u32; n];
        let mut on_stack = vec![false; n];
        let mut scc = vec![u32::MAX; n];
        let mut stack: Vec<u32> = Vec::new();
        let mut next = 0u32;
        let mut sccs = 0u32;
        let mut sizes: Vec<u32> = Vec::new();
        for start in 0..n as u32 {
            if index[start as usize] != u32::MAX {
                continue;
            }
            let mut work: Vec<(u32, usize)> = vec![(start, 0)];
            while let Some(&mut (v, ref mut at)) = work.last_mut() {
                let vi = v as usize;
                if *at == 0 {
                    index[vi] = next;
                    low[vi] = next;
                    next += 1;
                    stack.push(v);
                    on_stack[vi] = true;
                }
                if let Some(&w) = s.kids[vi].get(*at) {
                    *at += 1;
                    let wi = w as usize;
                    if index[wi] == u32::MAX {
                        work.push((w, 0));
                    } else if on_stack[wi] {
                        low[vi] = low[vi].min(index[wi]);
                    }
                    continue;
                }
                work.pop();
                if let Some(&(parent, _)) = work.last() {
                    low[parent as usize] = low[parent as usize].min(low[vi]);
                }
                if low[vi] == index[vi] {
                    let mut size = 0;
                    loop {
                        let w = stack.pop().expect("the component's root is on the stack");
                        on_stack[w as usize] = false;
                        scc[w as usize] = sccs;
                        size += 1;
                        if w == v {
                            break;
                        }
                    }
                    sizes.push(size);
                    sccs += 1;
                }
            }
        }
        let cyclic = (0..n).map(|c| sizes[scc[c] as usize] > 1 || s.kids[c].contains(&(c as u32))).collect();
        Readback { g, s, scc, cyclic, terms: vec![None; n], recursions: Default::default() }
    }

    fn skel(&self, class: u32) -> &'g Value<K> {
        self.g.nodes[self.s.rep[class as usize]].skel.as_ref().expect("expanded")
    }

    fn is_atom(&self, class: u32) -> bool {
        self.g.nodes[self.s.rep[class as usize]].atom
    }

    /// The class's head over what its slots hold.
    fn filled(&mut self, class: u32, hold: &mut dyn FnMut(&mut Self, u32) -> Value<K>) -> Value<K> {
        // A read-back value is built whole, a node per class per path the
        // graph's sharing does not cover: charged as it is built.
        crate::util::query_budget::charge_bytes(read_back_node_bytes::<K>() + read_back_slot_bytes::<K>() * self.s.kids[class as usize].len() as u64);
        let skel = self.skel(class);
        let mut kids = self.s.kids[class as usize].iter();
        let filled = skel.map_slots(&mut |s| {
            placeholder_of(s)?;
            let kid = *kids.next().expect("a kid per slot");
            // A pass that answered nothing: a slot nothing types.
            Some(
                v::Held::raw(
                    Some(hold(self, kid))
                        .filter(|t| *t != nothing())
                        .unwrap_or(Value::Unknown),
                )
                .hoped(s.is_hoped()),
            )
        });
        tidy(filled.unwrap_or_else(|| skel.clone()))
    }

    /// What a slot that leads to `class` holds.
    fn term(&mut self, class: u32) -> Value<K> {
        if let Some(t) = &self.terms[class as usize] {
            return t.clone();
        }
        let t = crate::util::stack::with_stack_headroom(|| {
            if self.is_atom(class) {
                self.skel(class).clone()
            } else if self.cyclic[class as usize] {
                let (defs, at, names) = self.recursion(self.scc[class as usize]);
                Value::Rec(v::Recursion { defs, root: at[&class], names })
            } else {
                self.filled(class, &mut |r, kid| r.term(kid))
            }
        });
        self.terms[class as usize] = Some(t.clone());
        t
    }

    /// `class` as a value of its own: its head, its slots holding terms.
    fn value(&mut self, class: u32) -> Value<K> {
        match self.is_atom(class) {
            true => self.skel(class).clone(),
            false => self.filled(class, &mut |r, kid| r.term(kid)),
        }
    }

    /// The recursion of the cycle `scc`. Its defs stand in the order a
    /// breadth-first reading from one of them meets them, and the one read
    /// from is the one whose reading is least: no two shapes of a minimal
    /// cycle read alike, so the order depends on the cycle alone, never on
    /// which shape a value reached it by.
    fn recursion(&mut self, scc: u32) -> (Shared<Value<K>>, HashMap<u32, u32>, v::DefNames<K>) {
        if let Some(known) = self.recursions.get(&scc) {
            return known.clone();
        }
        let members: Vec<u32> = (0..self.s.rep.len() as u32).filter(|&c| self.scc[c as usize] == scc).collect();
        // What the cycle's slots hold outside it, ranked by the value.
        let mut outside: Vec<u32> =
            members.iter().flat_map(|&c| self.s.kids[c as usize].iter().copied()).filter(|&k| self.scc[k as usize] != scc).collect();
        outside.sort_unstable();
        outside.dedup();
        let mut by_value: Vec<(Value<K>, u32)> = outside.iter().map(|&k| (self.term(k), k)).collect();
        by_value.sort();
        let rank: HashMap<u32, u32> =
            by_value.iter().enumerate().map(|(rank, (_, k))| (*k, rank as u32)).collect();
        let reading = |from: u32| -> (Vec<u32>, Vec<u32>) {
            let mut order = vec![from];
            let mut at: HashMap<u32, u32> = Default::default();
            at.insert(from, 0);
            let mut key = Vec::new();
            let mut i = 0;
            while i < order.len() {
                let c = order[i];
                key.push(self.s.label[c as usize]);
                for &k in &self.s.kids[c as usize] {
                    key.push(match rank.get(&k) {
                        Some(&outside) => outside * 2 + 1,
                        None => {
                            let next = order.len() as u32;
                            let pos = *at.entry(k).or_insert(next);
                            if pos == next {
                                order.push(k);
                            }
                            pos * 2
                        }
                    });
                }
                i += 1;
            }
            (key, order)
        };
        // Only a shape whose own head and outside slots read least can
        // start the least reading.
        let local = |c: u32| -> (u32, Vec<u32>) {
            (self.s.label[c as usize], self.s.kids[c as usize].iter().map(|k| rank.get(k).map_or(0, |r| r + 1)).collect())
        };
        let least = members.iter().map(|&c| local(c)).min().expect("a cycle has a shape");
        let (_, order) = members
            .iter()
            .filter(|&&c| local(c) == least)
            .map(|&c| reading(c))
            .min()
            .expect("the least shape is a shape");
        let at: HashMap<u32, u32> = order.iter().enumerate().map(|(i, &c)| (c, i as u32)).collect();
        let defs: Shared<Value<K>> = order
            .iter()
            .map(|&c| {
                self.filled(c, &mut |r, kid| match at.get(&kid) {
                    Some(&i) => Value::RecVar(DefIndex::from_wire(i)),
                    None => r.term(kid),
                })
            })
            .collect();
        let names = v::DefNames::of(order.iter().map(|&c| self.s.name[c as usize].clone()).collect());
        self.recursions.insert(scc, (defs.clone(), at.clone(), names.clone()));
        (defs, at, names)
    }
}

/// Unions in `t`'s head in the order their arms sort by: a skeleton's arms
/// were sorted by placeholders.
fn tidy<K: Kinds>(t: Value<K>) -> Value<K> {
    use Value as T;
    match t {
        T::Union(arms) => {
            let mut arms: Vec<Value<K>> = arms.0.into_iter().map(tidy).collect();
            arms.sort();
            arms.dedup();
            match arms.len() {
                1 => arms.remove(0),
                _ => T::Union(v::UnionArms::of(arms)),
            }
        }
        T::Optional(t) => T::Optional(Box::new(tidy(*t))),
        T::Open(t) => T::Open(Box::new(tidy(*t))),
        T::Hopefully(t) => T::Hopefully(Box::new(tidy(*t))),
        t => t,
    }
}
