//! The one readback from the solver's cells to values: each node built as it
//! stands, as its serde form builds it, with no other form in between.

use super::*;
use crate::solver::shared::Shared;

/// Reads a minimised graph (`graph::Writer`'s) into values. A node outside
/// any recursion reads alike wherever it stands, so it is read once and
/// every later meeting takes the same value, its lists shared. The print
/// budget is charged as the tree it spells, by the count a caller sizes it
/// with (`lower::printed_size`): a node read before is taken whole only
/// while the budget left covers what it spelled. A recursion's defs are read
/// once too, whichever of them a slot leads to.
pub(crate) struct Reader<'w, 'a, 'n, K: Kinds> {
    w: &'w Writer<'a>,
    names: &'n super::named::Names<'n, K>,
    named: super::named::Nodes<K>,
    /// Per node: its value (`None`: the engine has no spelling for it) and
    /// the budget its tree charged.
    read: std::cell::RefCell<crate::solver::HashMap<usize, (Option<Value<K>>, usize)>>,
    /// `read`, per list of a hash's keys: hashes made of the same lists read
    /// into values that are.
    keys: std::cell::RefCell<crate::solver::HashMap<usize, (Option<SharedKeys<K>>, usize)>>,
    /// Per recursion (strongly connected class), the defs it was first
    /// written with, and the recursion they make.
    entered: std::cell::RefCell<crate::solver::HashMap<usize, Rc<Entered<K>>>>,
    /// Whose names the values read are told by (`Names::asker`).
    asker: std::cell::Cell<usize>,
}

/// A recursion as the first slot into it made it.
struct Entered<K: Kinds> {
    defs: DefOrder,
    /// Read whole, with what its defs charged; empty while no slot had the
    /// budget for them.
    whole: std::cell::OnceCell<(Option<Recursion<K>>, usize)>,
}

use crate::solver::graph::{Arm, DefOrder, Keys, Slot, Writer};
use crate::solver::keyed::Node;
use std::rc::Rc;

impl<'w, 'a, 'n, K: Kinds> Reader<'w, 'a, 'n, K> {
    pub(crate) fn new(w: &'w Writer<'a>, names: &'n super::named::Names<'n, K>, named: super::named::Nodes<K>) -> Self {
        Reader { w, names, named, read: Default::default(), keys: Default::default(), entered: Default::default(), asker: Default::default() }
    }

    /// What is read next is for `asker`: what was read for another goes by
    /// other names.
    pub(crate) fn asked_by(&self, asker: usize) {
        if self.asker.replace(asker) != asker {
            self.read.borrow_mut().clear();
            self.keys.borrow_mut().clear();
            self.entered.borrow_mut().clear();
        }
    }

    /// A root's value: `None` for the bottom, `Some(None)` where the engine
    /// has no spelling for a node.
    pub(crate) fn top(&self, c: usize) -> Option<Option<Value<K>>> {
        if self.w.g[c].is_bottom() {
            return None;
        }
        self.w.left.set(self.w.budget);
        self.w.cut.set(false);
        Some(self.head(c, None))
    }

    fn take(&self) -> bool {
        let left = self.w.left.get();
        if left == 0 {
            self.w.cut.set(true);
            return false;
        }
        self.w.left.set(left - 1);
        true
    }

    /// The value of `c`, a slot into the recursion `ctx` holding its place
    /// there: inside one, a node reads by where it stands.
    fn head(&self, c: usize, ctx: Option<&DefOrder>) -> Option<Value<K>> {
        if ctx.is_some() {
            return self.head_fresh(c, ctx);
        }
        if let Some((v, cost)) = self.read.borrow().get(&c) {
            if *cost <= self.w.left.get() {
                self.w.left.set(self.w.left.get() - cost);
                return v.clone();
            }
        }
        let (before, cut_before) = (self.w.left.get(), self.w.cut.get());
        let v = self.head_fresh(c, None);
        if !cut_before && !self.w.cut.get() {
            self.read.borrow_mut().insert(c, (v.clone(), before - self.w.left.get()));
        }
        v
    }

    /// The node `c` where the print stops: nothing of its value, and still
    /// whether it may be missing. A key that may be absent, read as one that
    /// is there, would claim more than the value it stands for.
    fn past_budget(&self, c: usize) -> Value<K> {
        match self.w.may_be_missing(c) {
            true => Value::Hopefully(Box::new(Value::Unknown)),
            false => Value::Unknown,
        }
    }

    fn head_fresh(&self, c: usize, ctx: Option<&DefOrder>) -> Option<Value<K>> {
        if !self.take() {
            return Some(self.past_budget(c));
        }
        let v = &self.w.g[c];
        let mut arms: Vec<Value<K>> = Vec::with_capacity(v.arms.len());
        let mut spelled = true;
        for a in &v.arms {
            match self.arm(a, ctx) {
                Some(t) => arms.push(t),
                None => spelled = false,
            }
        }
        if !spelled {
            return None;
        }
        arms.sort_by(arm_order);
        arms.dedup_by(|a, b| arm_order(a, b).is_eq());
        let inner = match arms.len() {
            0 => None,
            1 => arms.pop(),
            _ => Some(Value::union_of(arms)),
        };
        // undef first, absence around it; the solver's top is `Unknown`, for
        // both stand for any value
        let t = match (v.open, v.abs.undef(), inner) {
            (Some(_), _, None) => Value::Unknown,
            (Some(by), true, Some(t)) => Value::Open(Box::new(Value::Optional(Box::new(t))), by),
            (Some(by), false, Some(t)) => Value::Open(Box::new(t), by),
            (None, true, None) => Value::Undef,
            (None, true, Some(t)) => Value::Optional(Box::new(t)),
            (None, false, None) => Value::Never,
            (None, false, Some(t)) => t,
        };
        Some(if v.abs.absent() { Value::Hopefully(Box::new(t)) } else { t })
    }

    fn slot(&self, s: Slot, ctx: Option<&DefOrder>) -> Option<Value<K>> {
        crate::util::stack::with_stack_headroom(|| self.slot_node(s, ctx))
    }

    fn slot_node(&self, s: Slot, ctx: Option<&DefOrder>) -> Option<Value<K>> {
        let n = s.n as usize;
        let w = self.w.base[n];
        let back = ctx.and_then(|d| d.of.get(&w));
        if back.is_none() && !self.w.cyclic[w] {
            return self.head(n, None);
        }
        // A head charges itself, so only a slot that prints a node of its
        // own is charged here: one node costs one, as `printed_size` counts.
        if !self.take() {
            return Some(self.past_budget(n));
        }
        let t = match back {
            Some(&at) => Value::RecVar(DefIndex::from_wire(at)),
            None => match self.recursion(w) {
                Some(r) => Value::Rec(r?),
                None => return Some(self.past_budget(n)),
            },
        };
        // The slot is what may be missing, never a def: a def is a class's
        // own node, and its maybe-missing twin is no member of the cycle.
        Some(if w != n { Value::Hopefully(Box::new(t)) } else { t })
    }

    // TODO(open-into-binder): openness has two spellings. A value stored into
    // itself and escaped reads `{ tail: (μT. {tail: T?}|…)? }` or
    // `μR. { tail: (R|…)? }`, and the closing graph picks by which path built
    // it. Rule: an open def's `|…` is written on the slots that hold the
    // recursion, as absence is.
    /// The recursion `w` stands in, read from `w`; `None` past the budget.
    /// One def order for each, from where the read first met it, so every
    /// slot into it holds the same recursion re-rooted.
    fn recursion(&self, w: usize) -> Option<Option<Recursion<K>>> {
        let comp = self.w.scc[w];
        let first = self.entered.borrow().get(&comp).cloned();
        let entered = first.unwrap_or_else(|| {
            let e = Rc::new(Entered { defs: self.w.defs_from(self.least_entry(w)), whole: Default::default() });
            self.entered.borrow_mut().insert(comp, Rc::clone(&e));
            e
        });
        let defs = &entered.defs;
        if defs.at.len() > self.w.left.get() {
            self.w.left.set(0);
            self.w.cut.set(true);
            return None;
        }
        let at = |r: Option<Recursion<K>>| Some(r.map(|r| Recursion { root: defs.of[&w], ..r }));
        if let Some((r, cost)) = entered.whole.get() {
            if *cost <= self.w.left.get() {
                self.w.left.set(self.w.left.get() - cost);
                return at(r.clone());
            }
        }
        let (before, cut_before) = (self.w.left.get(), self.w.cut.get());
        let read: Option<Vec<Value<K>>> = defs.at.iter().map(|&d| self.head(d, Some(defs))).collect();
        let r = read.map(|read| {
            debug_assert!(!read.iter().any(|d| matches!(d, Value::Hopefully(_))), "a def is never the one that may be missing");
            Recursion::named(read, |digest| self.names.of_defs(self.w, self.asker.get(), &defs.at, digest, &self.named))
        });
        if !cut_before && !self.w.cut.get() {
            let _ = entered.whole.set((r.clone(), before - self.w.left.get()));
        }
        at(r)
    }

    /// The member of `w`'s recursion its defs are read from: the one whose
    /// reading (the recursion rooted there, defs in `defs_from` order) is
    /// least. A minimised graph's members are unlike trees, so no two
    /// readings tie, and the def order depends on the recursion alone,
    /// never on the slot a read entered it by: every slot into it holds
    /// the same defs, and unfolding one gives the one another reads.
    fn least_entry(&self, w: usize) -> usize {
        let members = self.w.members_of(w);
        if members.at.len() < 2 {
            return w;
        }
        // readings are keys, not output: each reads on a budget of its own
        // (what is past it reads alike from every member), and charges
        // none of the print's
        let (left, cut) = (self.w.left.get(), self.w.cut.get());
        let keyed = |defs: &DefOrder, d: usize| self.head(d, Some(defs)).unwrap_or(Value::Unknown);
        // Only a member whose own head reads least (its slots into the
        // recursion read alike) can start the least reading: a long cycle
        // of unlike shapes has one, and its reading is the only one taken.
        let local: Vec<(Value<K>, usize)> = members
            .at
            .iter()
            .map(|&m| {
                self.w.left.set(self.w.budget);
                (alike_backs(keyed(&members, m)), m)
            })
            .collect();
        let least = local.iter().map(|(k, _)| k).min_by(|a, b| arm_order(a, b)).expect("a recursion has members");
        let starts: Vec<usize> = local.iter().filter(|(k, _)| arm_order(k, least).is_eq()).map(|(_, m)| *m).collect();
        let start = match starts[..] {
            [one] => one,
            _ => starts
                .into_iter()
                .map(|m| {
                    self.w.left.set(self.w.budget);
                    let defs = self.w.defs_from(m);
                    (defs.at.iter().map(|&d| keyed(&defs, d)).collect::<Vec<_>>(), m)
                })
                .min_by(|(a, m), (b, n)| {
                    let unlike = a.iter().zip(b).map(|(x, y)| arm_order(x, y)).find(|o| o.is_ne());
                    unlike.unwrap_or(a.len().cmp(&b.len())).then(m.cmp(n))
                })
                .map(|(_, m)| m)
                .expect("a recursion has members"),
        };
        self.w.left.set(left);
        self.w.cut.set(cut);
        start
    }

    fn held(&self, s: Slot, ctx: Option<&DefOrder>) -> Option<Held<K>> {
        Some(Held::from_wire(self.slot(s, ctx)?))
    }

    /// A hash's keys, list by list, each read once as a node is (`head`): but
    /// for those that lead back into the recursion `ctx`, read by where they
    /// stand in it.
    fn keys(&self, keys: &Keys, ctx: Option<&DefOrder>) -> Option<SharedKeys<K>> {
        let ctx = ctx.filter(|d| self.w.leads_into(keys, self.w.scc[d.at[0]]));
        if ctx.is_some() {
            return self.keys_fresh(keys, ctx);
        }
        if let Some((v, cost)) = self.keys.borrow().get(&keys.addr()) {
            if *cost <= self.w.left.get() {
                self.w.left.set(self.w.left.get() - cost);
                return v.clone();
            }
        }
        let (before, cut_before) = (self.w.left.get(), self.w.cut.get());
        let v = self.keys_fresh(keys, None);
        if !cut_before && !self.w.cut.get() {
            self.keys.borrow_mut().insert(keys.addr(), (v.clone(), before - self.w.left.get()));
        }
        v
    }

    fn keys_fresh(&self, keys: &Keys, ctx: Option<&DefOrder>) -> Option<SharedKeys<K>> {
        let node = match keys.node() {
            Node::Items(l) => {
                crate::util::ghost_stats::count_by("shape.keys.in_order", l.len() as u64);
                let item = |(k, s): &(_, Slot)| {
                    let h = match self.w.is_unknown(*s) && !self.w.cyclic[s.n as usize] {
                        true => None,
                        false => super::join::typed_part(self.held(*s, ctx)?),
                    };
                    Some((ToString::to_string(k), h))
                };
                l.iter().map(item).collect::<Option<Vec<_>>>().map(|l| Node::Items(Shared::new(l)))
            }
            Node::Below(l) => l.iter().map(|k| Some(self.keys(&Keys::like(k.clone()), ctx)?.node().clone())).collect::<Option<Vec<_>>>().map(Node::below),
        };
        node.map(SharedKeys::like)
    }

    /// An arm's value, charged what it spells: a list of anything and a hash
    /// of anything come out as one name (`ArrayRef`, `HashRef`), so as one
    /// node, whatever slots the solver held them by.
    fn arm(&self, a: &Arm, ctx: Option<&DefOrder>) -> Option<Value<K>> {
        let left = self.w.left.get();
        let v = self.arm_parts(a, ctx)?;
        if matches!(v, Value::HashRef | Value::ArrayRef) && !self.w.cut.get() {
            self.w.left.set(left);
        }
        Some(v)
    }

    fn arm_parts(&self, a: &Arm, ctx: Option<&DefOrder>) -> Option<Value<K>> {
        Some(match a {
            Arm::Atom(x) => match self.w.opaque.get(&**x) {
                Some(value) => value.as_ref()?.downcast_ref::<Value<K>>()?.clone(),
                None => unit(x)?,
            },
            Arm::Class(c) => Value::ClassName(c.named(|c| c.to_string())),
            Arm::Object { on, inside } => Value::object_with(self.arm_parts(&on.bare(), ctx)?, self.held(*inside, ctx)?),
            Arm::Hash { form, keys, rest, made } => {
                let keys = self.keys(keys, ctx)?;
                let rest = match rest {
                    Some((k, v)) => {
                        let key = self.held(*k, ctx)?;
                        Some(KeyRest { key, value: self.held(*v, ctx)? })
                    }
                    None => None,
                };
                let hash = Value::HashWithKeys { keys, rest, form: ListForm::try_from(*form).ok()?, made: *made };
                // the engine's canonical spelling of an untyped hash ref
                match matches!(hash, Value::HashWithKeys { form: ListForm::Ref, .. }) && hash.is_any_hash() {
                    true => Value::HashRef,
                    false => hash,
                }
            }
            Arm::Seq { form, slots, rest, made, .. } => {
                let held = slots.iter().map(|s| self.held(*s, ctx)).collect::<Option<Vec<_>>>()?;
                let seq = Seq::from_wire_parts(Shared::new(held), *rest, ListForm::try_from(*form).ok()?, *made);
                seq.into_value()
            }
            // `minimised` opens every location to its cell's arms
            Arm::Loc { hash, .. } => match hash {
                true => Value::HashRef,
                false => Value::ArrayRef,
            },
        })
    }
}

/// `t` with every back-reference one: a head's own shape, whichever member
/// of its recursion a slot leads to.
fn alike_backs<K: Kinds>(t: Value<K>) -> Value<K> {
    let one = |s: &Held<K>| matches!(s.term(), Value::RecVar(_)).then(|| Held::raw(Value::RecVar(DefIndex::from_wire(0))).hoped(s.is_hoped()));
    t.map_slots(&mut |s| one(s)).unwrap_or(t)
}

fn unit<K: Kinds>(u: &str) -> Option<Value<K>> {
    Some(match u {
        "HashRef" => Value::HashRef,
        "ArrayRef" => Value::ArrayRef,
        "Regexp" => Value::Regexp,
        "Numeric" => Value::Numeric,
        "String" => Value::String,
        "Undef" => Value::Undef,
        "Bool" => Value::Bool,
        "Unknown" => Value::Unknown,
        "Never" => Value::Never,
        _ => return None,
    })
}

/// The order a union's arms stand in, the printer's (`Ty`'s own: units by
/// name, classes, hashes, lists, then values held whole by spelling), read
/// off the values themselves.
pub(super) fn arm_order<K: Kinds>(a: &Value<K>, b: &Value<K>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn rank<K: Kinds>(t: &Value<K>) -> u8 {
        match t {
            Value::HashRef | Value::ArrayRef | Value::Regexp | Value::Numeric | Value::String | Value::Undef | Value::Bool | Value::Unknown | Value::Never => 0,
            Value::ClassName(_) => 1,
            Value::HashWithKeys { .. } => 2,
            Value::Sequence(_) => 3,
            Value::Optional(_) => 4,
            Value::Hopefully(_) => 5,
            Value::Open(_, _) => 6,
            Value::Union(_) => 7,
            Value::Rec(_) => 8,
            Value::RecVar(_) => 9,
            Value::Object { .. } => 11,
            _ => 10,
        }
    }
    fn unit_name<K: Kinds>(t: &Value<K>) -> &'static str {
        match t {
            Value::HashRef => "HashRef",
            Value::ArrayRef => "ArrayRef",
            Value::Regexp => "Regexp",
            Value::Numeric => "Numeric",
            Value::String => "String",
            Value::Undef => "Undef",
            Value::Bool => "Bool",
            Value::Unknown => "Unknown",
            _ => "Never",
        }
    }
    /// A slot as the printer spells it: `Hopefully(term)` when hoped.
    fn held<K: Kinds>(a: &Held<K>, b: &Held<K>) -> Ordering {
        match (a.is_hoped(), b.is_hoped()) {
            (true, true) | (false, false) => arm_order(a.term(), b.term()),
            (true, false) => hoped_vs(a.term(), b.term()),
            (false, true) => hoped_vs(b.term(), a.term()).reverse(),
        }
    }
    /// `Hopefully(x)` against `b`.
    fn hoped_vs<K: Kinds>(x: &Value<K>, b: &Value<K>) -> Ordering {
        match b {
            Value::Hopefully(y) => arm_order(x, y),
            b => 5.cmp(&rank(b)),
        }
    }
    // A container of anything goes where its bare spelling does, which is
    // what a person reads.
    let (bare_a, bare_b) = (a.made_of_anything(), b.made_of_anything());
    if bare_a.is_some() || bare_b.is_some() {
        return arm_order(bare_a.as_ref().unwrap_or(a), bare_b.as_ref().unwrap_or(b)).then_with(|| bare_a.is_some().cmp(&bare_b.is_some()));
    }
    let (ra, rb) = (rank(a), rank(b));
    if ra != rb {
        return ra.cmp(&rb);
    }
    match (a, b) {
        (Value::ClassName(x), Value::ClassName(y)) => x.cmp(y),
        (Value::HashWithKeys { keys: ka, rest: ra, form: fa, made: ma }, Value::HashWithKeys { keys: kb, rest: rb, form: fb, made: mb }) => (u8::from(*fa), !ma)
            .cmp(&(u8::from(*fb), !mb))
            .then_with(|| {
                for (x, y) in ka.iter().zip(kb.iter()) {
                    let o = x.0.cmp(&y.0).then_with(|| match (&x.1, &y.1) {
                        (None, None) => Ordering::Equal,
                        (None, Some(_)) => Ordering::Less,
                        (Some(_), None) => Ordering::Greater,
                        (Some(p), Some(q)) => held(p, q),
                    });
                    if o.is_ne() {
                        return o;
                    }
                }
                ka.len().cmp(&kb.len())
            })
            .then_with(|| match (ra, rb) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
                (Some(p), Some(q)) => held(&p.key, &q.key).then_with(|| held(&p.value, &q.value)),
            }),
        (Value::Sequence(x), Value::Sequence(y)) => u8::from(x.form)
            .cmp(&u8::from(y.form))
            .then_with(|| {
                for (p, q) in x.slots().iter().zip(y.slots().iter()) {
                    let o = held(p, q);
                    if o.is_ne() {
                        return o;
                    }
                }
                x.slots().len().cmp(&y.slots().len())
            })
            .then_with(|| x.rest().len().cmp(&y.rest().len())),
        (Value::Optional(x), Value::Optional(y)) | (Value::Hopefully(x), Value::Hopefully(y)) => arm_order(x, y),
        (Value::Open(x, a), Value::Open(y, b)) => arm_order(x, y).then(a.cmp(b)),
        (Value::Union(x), Value::Union(y)) => {
            for (p, q) in x.iter().zip(y.iter()) {
                let o = arm_order(p, q);
                if o.is_ne() {
                    return o;
                }
            }
            x.len().cmp(&y.len())
        }
        (Value::Rec(x), Value::Rec(y)) => {
            for (p, q) in x.defs().iter().zip(y.defs().iter()) {
                let o = arm_order(p, q);
                if o.is_ne() {
                    return o;
                }
            }
            x.defs().len().cmp(&y.defs().len()).then(x.root().cmp(&y.root()))
        }
        (Value::RecVar(x), Value::RecVar(y)) => x.get().cmp(&y.get()),
        (Value::Object { on: x, inside: p }, Value::Object { on: y, inside: q }) => arm_order(x, y).then_with(|| held(p, q)),
        _ if ra == 0 => unit_name(a).cmp(unit_name(b)),
        _ => super::lower::opaque_text(a).cmp(&super::lower::opaque_text(b)),
    }
}
