//! Shapes that hold themselves (`docs/adr/structural-shapes.md` §Shapes
//! that recur).
//!
//! A value is a head (its constructor, or a union of them) over [`Held`]s.
//! A slot that lies on a cycle holds a [`Recursion`]: the cycle's shapes,
//! each written once, referring to each other by index. Every recursion is
//! minimal (no two of its shapes are the same value) and written in one
//! order, so two values are the same type exactly when they are equal.

use super::*;
use crate::solver::order::{TypeOrder, Unordered};
use crate::solver::shared::Shared;
use crate::solver::HashMap;
use crate::solver::value as v;

thread_local! {
    /// Each open pass, and whether a read found it with no value yet and read
    /// nothing known: then its answer is no equation the solver can take
    /// (`pass_opaque`).
    static UNSOLVED: std::cell::RefCell<HashMap<u32, bool>> = std::cell::RefCell::new(HashMap::default());
}

/// The chase of `pass` begins: what is asked of its value is logged from
/// here.
pub fn pass_begins(pass: u32) {
    UNSOLVED.with(|a| a.borrow_mut().insert(pass, false));
}

/// `pass` has closed: nothing asks of it again.
pub fn pass_ends(pass: u32) {
    UNSOLVED.with(|a| a.borrow_mut().remove(&pass));
}

/// A read of `pass` that found it with no value yet, counted by the read that met the name (`site`).
pub fn asked_unsolved_at(pass: u32, site: &str) {
    crate::util::ghost_stats::count(&format!("solver.unsolved.{site}"));
    UNSOLVED.with(|a| {
        if let Some(unsolved) = a.borrow_mut().get_mut(&pass) {
            *unsolved = true;
        }
    });
}

/// Why the chase of `pass` is no equation the solver can take whole: a
/// reader found the pass with no value and read nothing (an operation with
/// no term). `None`: every operation on the pass's name is in the answer as
/// a term.
pub fn pass_opaque(pass: u32) -> Option<&'static str> {
    UNSOLVED.with(|a| match a.borrow().get(&pass) {
        None => Some("no_log"),
        Some(true) => Some("unsolved"),
        Some(false) => None,
    })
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

    /// The defs that have a name, each by its place.
    pub(crate) fn names(&self) -> impl Iterator<Item = (u32, &v::DefName<K>)> {
        (0..self.defs.len() as u32).filter_map(|i| Some((i, self.name_of(i)?)))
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
            T::AllOf(facts) => facts.iter().for_each(|a| a.for_each_slot(f)),
            T::Optional(t) | T::Open(t, _) | T::Hopefully(t) | T::TypeConstraintOf(Some(t)) => {
                t.for_each_slot(f)
            }
            T::Branded { base, .. } => base.for_each_slot(f),
            T::Object { inside, .. } => f(inside),
            T::Parametric(v::ParametricType::Instance { args, .. }) => args.iter().for_each(|a| a.for_each_slot(f)),
            T::CodeRef { return_edge: Some(v::Returns::Stated(sig)) } => sig.parts.iter().for_each(|a| a.for_each_slot(f)),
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
            T::HashWithKeys { keys, rest, form, made } => {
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
                    made: *made,
                })
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                let new: Vec<Option<v::Held<K>>> = elems.iter().map(|s| f(s)).collect();
                new.iter().any(Option::is_some).then(|| {
                    seq.with_slots(elems.iter().zip(new).map(|(s, n)| n.unwrap_or_else(|| s.clone())).collect())
                })
            }
            T::Union(arms) => all(arms, f).map(|arms| T::union_of(arms)),
            T::AllOf(facts) => all(facts, f).and_then(|facts| T::all_of_rewritten(facts, &Unordered)),
            T::Optional(t) => t.map_slots(f).map(|t| T::Optional(Box::new(t))),
            T::Hopefully(t) => t.map_slots(f).map(|t| T::Hopefully(Box::new(t))),
            T::Open(t, by) => t.map_slots(f).map(|t| T::Open(Box::new(t), *by)),
            T::TypeConstraintOf(Some(t)) => t.map_slots(f).map(|t| T::TypeConstraintOf(Some(Box::new(t)))),
            T::Branded { base, marks } => {
                base.map_slots(f).map(|base| T::Branded { base: Box::new(base), marks: marks.clone() })
            }
            T::Object { on, inside } => f(inside).map(|inside| T::object_with((**on).clone(), inside)),
            T::Parametric(v::ParametricType::Instance { base, args }) => {
                all(args, f).map(|args| T::Parametric(v::ParametricType::Instance { base: base.clone(), args }))
            }
            T::CodeRef { return_edge: Some(v::Returns::Stated(sig)) } => {
                all(&sig.parts, f).map(|parts| T::callable_type(parts, sig.form.clone()))
            }
            _ => None,
        }
    }

    /// Is this the value of a pass still being solved, and nothing else?
    pub fn is_pending(&self) -> bool {
        matches!(self, Value::Pending { .. })
    }

    /// Does this stand for a value nothing has answered yet: one still being
    /// solved, a right side nobody has typed, or a part a question left out? What it answers may be an
    /// arm already there, so it is no arm of its own and no width counts it.
    /// The join that puts its answer in its place counts that answer.
    pub fn is_to_come(&self) -> bool {
        matches!(self, Value::Pending { .. } | Value::Lazy(_)) || super::focus::stands_in(self)
    }

    /// Does any part of this value name a pass (`Pending`)? No answer that
    /// leaves a query does.
    pub fn names_a_pass(&self) -> bool {
        self.holds_mark(crate::solver::shared::NodeMark::Pass)
    }

    /// The passes this value names, each once.
    pub fn passes_named(&self) -> Vec<u32> {
        let mut passes = Vec::new();
        crate::solver::shared::HoldsMark::name_passes(self, &mut passes);
        passes
    }

    /// What a read into this value reads: anything where it is a pass still
    /// being solved, beside whatever else the value may be; any other value
    /// as it is.
    pub fn top_where_unsolved(&self, order: &dyn TypeOrder) -> std::borrow::Cow<'_, Value<K>> {
        use std::borrow::Cow;
        match self {
            Value::Pending { pass } => {
                asked_unsolved_at(*pass, "read_as_top");
                Cow::Owned(Value::Unknown)
            }
            Value::Union(arms) if arms.iter().any(Value::is_pending) => {
                let read: Vec<Value<K>> = arms.iter().map(|a| a.top_where_unsolved(order).into_owned()).collect();
                Cow::Owned(super::join::join_all(&read, order).unwrap_or(Value::Unknown))
            }
            Value::Optional(inner) => match inner.top_where_unsolved(order) {
                Cow::Owned(t) => Cow::Owned(super::join::join(&t, &Value::Undef, order)),
                Cow::Borrowed(_) => Cow::Borrowed(self),
            },
            Value::Open(inner, by) => match inner.top_where_unsolved(order) {
                Cow::Owned(t) => Cow::Owned(Value::with_beside(t, *by, Value::Unknown, order)),
                Cow::Borrowed(_) => Cow::Borrowed(self),
            },
            Value::Hopefully(inner) => match inner.top_where_unsolved(order) {
                Cow::Owned(t) => Cow::Owned(Value::hoped(t)),
                Cow::Borrowed(_) => Cow::Borrowed(self),
            },
            t => Cow::Borrowed(t),
        }
    }

    /// What a write can grow this value from: a pass the solver does not
    /// hold is no value standing there. `None` when nothing stands.
    pub fn standing(self, order: &dyn TypeOrder) -> Option<Value<K>> {
        match self {
            // A name the solver holds stands for itself: what a write does
            // to it is an operation on the unknown (an aux).
            Value::Pending { pass } if K::solver_holds(pass) => Some(self),
            Value::Pending { pass } => {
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

    /// What a cut counts this arm of a union as (`graph::kinds`).
    pub fn counts_as(&self) -> crate::solver::graph::CountsAs {
        use crate::solver::graph::CountsAs;
        match self {
            v if v.is_to_come() => CountsAs::Nothing,
            Value::Sequence(seq) => CountsAs::List(seq.form.into()),
            Value::ArrayRef => CountsAs::List(super::ListForm::Ref.into()),
            Value::RefTagOf { .. } | Value::Text(_) => CountsAs::Tag,
            v if v.facts().iter().any(|f| f.object_of().is_some()) => CountsAs::Object,
            _ => CountsAs::Itself,
        }
    }

    /// The passes among the values this may be that [`Self::standing`] left
    /// out: what a value grown from it still may be. A name the solver holds
    /// stands as itself: the write is an operation on it, so the name is not
    /// beside the grown shape too (it would read the place as maybe never
    /// written).
    pub fn passes_standing(&self) -> Option<Value<K>> {
        let named = |t: &Value<K>| match t {
            Value::Pending { pass } if !K::solver_holds(*pass) => Some(t.clone()),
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
                    _ => Some(Value::union_of(passes)),
                }
            }
            t => named(t),
        }
    }

    /// [`Self::top_where_unsolved`], owned.
    pub fn into_top_where_unsolved(self, order: &dyn TypeOrder) -> Value<K> {
        match self.top_where_unsolved(order) {
            std::borrow::Cow::Owned(t) => t,
            std::borrow::Cow::Borrowed(_) => self,
        }
    }

    /// The value of the pass `pass`, by its name.
    pub fn pending(pass: u32) -> Value<K> {
        Value::Pending { pass }
    }

    /// This value without the pass `pass` among the values it may be: a
    /// pass's own answer says nothing of itself (`μN. A | N` is `μN. A`).
    /// `None` when it was only that.
    pub fn without_pass(&self, pass: u32) -> Option<Value<K>> {
        let own = |t: &Value<K>| matches!(t, Value::Pending { pass: p } if *p == pass);
        match self {
            t if own(t) => None,
            Value::Union(arms) if arms.iter().any(own) => {
                let mut rest: Vec<Value<K>> = arms.iter().filter(|a| !own(a)).cloned().collect();
                match rest.len() {
                    0 => None,
                    1 => rest.pop(),
                    _ => Some(Value::union_of(rest)),
                }
            }
            Value::Optional(inner) => Some(
                inner
                    .without_pass(pass)
                    .map_or(Value::Undef, |t| Value::Optional(Box::new(t))),
            ),
            Value::Open(inner, by) => Some(
                inner
                    .without_pass(pass)
                    .map_or(Value::Unknown, |t| Value::Open(Box::new(t), *by)),
            ),
            Value::Hopefully(inner) => inner.without_pass(pass).map(Value::hoped),
            t => Some(t.clone()),
        }
    }

}

/// `value` as a slot holds it. Its own slots are canonical already, so the
/// one thing left to notice is a value that is a recursion it holds, opened:
/// a slot of the cycle read one level out is the cycle again, and holds it
/// by the same recursion. Only a recursion held directly can be that: a
/// value on a cycle is held as its recursion wherever it is held.
pub(super) fn fold<K: Kinds>(value: Value<K>) -> v::Held<K> {
    let mut found = None;
    // Many slots may hold one recursion, at a root each: all of its roots are
    // tried where it is first met.
    let mut tried = crate::solver::HashSet::default();
    value.for_each_slot(&mut |s| {
        if found.is_some() {
            return;
        }
        if let Value::Rec(r) = s.term() {
            if !tried.insert(r.defs.digest()) {
                return;
            }
            found = (0..r.defs.len() as u32)
                .map(|root| v::Recursion { defs: r.defs.clone(), root, names: r.names.clone() })
                .find(|r| r.opens_to(&value));
        }
    });
    v::Held::raw(found.map_or(value, Value::Rec))
}

/// `passes` closed and `holders` read with them closed, in the asker's value
/// store (`ValueStore::close`). What the store cannot tell is the top, and
/// so is all a spent budget leaves: the query is answering open, and no name
/// of a pass may outlive it.
fn close_in_store<K: Kinds>(
    passes: &[(u32, Option<&Value<K>>)],
    holders: &[&Value<K>],
    names: &[Option<v::DefName<K>>],
    order: &dyn TypeOrder,
) -> (Vec<Option<Value<K>>>, Vec<Option<Value<K>>>) {
    let top = || (vec![Some(Value::Unknown); passes.len()], vec![Some(Value::Unknown); holders.len()]);
    if crate::util::query_budget::spent().is_some() {
        return top();
    }
    let inputs: Vec<&Value<K>> = passes.iter().filter_map(|p| p.1).chain(holders.iter().copied()).collect();
    let budget = print_budget(&inputs);
    let got = K::with_value_stores(|stores| stores.close(passes, holders, names, order, budget));
    super::store::charge(&inputs, None);
    got.unwrap_or_else(|| {
        crate::util::ghost_stats::count("close.untold");
        top()
    })
}

fn print_budget<K: Kinds>(inputs: &[&Value<K>]) -> usize {
    inputs.iter().map(|v| super::lower::printed_size(*v)).fold(super::join::JOIN_ROOM, usize::saturating_add)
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
/// a holder holds that recursion; all of them are one system, so what they
/// share is laid once.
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
    let mut names_all = vec![names.answer.clone()];
    names_all.extend(names.holders.iter().cloned());
    names_all.resize(holders.len() + 1, None);
    let (mut value, holders) = close_in_store(&[(pass, body)], holders, &names_all, order);
    Closed { value: value.pop().flatten(), holders }
}

/// Close several passes at once: every holder is read once, in one system,
/// instead of once per pass it holds. The batch is a system, each pass
/// equal to its body: a body may name another pass of the batch (a
/// reader's value for one unknown holding another it closes in the same
/// round), and the store reads such a name as that
/// pass, whatever order the batch is written in.
pub fn close_passes<K: Kinds>(passes: &[(u32, Option<Value<K>>)], holders: &[&Value<K>], names: &Naming<K>, order: &dyn TypeOrder) -> Vec<Option<Value<K>>> {
    let passes: Vec<(u32, Option<&Value<K>>)> = passes.iter().map(|(p, b)| (*p, b.as_ref())).collect();
    let mut names_all = vec![None; passes.len()];
    names_all.extend(names.holders.iter().cloned());
    names_all.resize(passes.len() + holders.len(), None);
    close_in_store(&passes, holders, &names_all, order).1
}

/// Each def of `defs`, `of`'s as a rewrite left them, as a slot holds it
/// (`ValueStore::resettled`).
pub(super) fn resettled<K: Kinds>(defs: &Shared<Value<K>>, of: &v::Recursion<K>, order: &dyn TypeOrder) -> Vec<v::Held<K>> {
    let names: Vec<Option<v::DefName<K>>> = (0..defs.len() as u32).map(|i| of.name_of(i).cloned()).collect();
    let all: Vec<&Value<K>> = defs.iter().collect();
    let budget = print_budget(&all);
    let got = K::with_value_stores(|stores| stores.resettled(defs, &names, order, budget));
    super::store::charge(&all, None);
    match got {
        Some(shapes) => shapes.into_iter().map(|t| v::Held::new(t.unwrap_or(Value::Never))).collect(),
        None => {
            crate::util::ghost_stats::count("close.untold");
            vec![v::Held::new(Value::Unknown); defs.len()]
        }
    }
}
