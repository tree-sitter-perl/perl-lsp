//! The one readback from the solver's closed value (`solver::ty::Ty`) to the
//! engine's value: each node built as it stands, as its serde form
//! builds it, with no text in between.

use super::*;
use crate::solver::shared::Shared;
use crate::solver::ty::Ty;

/// What names a recursion's def by the unknowns it is the value of.
pub type DefNameOf<'a, K> = &'a dyn Fn(&[u32]) -> Option<DefName<K>>;

impl<K: Kinds> Value<K> {
    /// The engine type the solver's value `t` spells, each recursion's defs
    /// named by `names` where it names them; `None` where the engine has
    /// no spelling for a node.
    pub fn from_solver(t: &Ty, names: Option<DefNameOf<'_, K>>) -> Option<Value<K>> {
        Some(match t {
            Ty::Unit(u) => match u.as_str() {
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
            },
            Ty::Class(c) => Value::ClassName(c.clone()),
            Ty::Hash { form, keys, rest } => Value::HashWithKeys {
                keys: SharedKeys::in_order(
                    keys.iter()
                        .map(|(k, v)| Some((k.clone(), match v { Some(v) => Some(held(v, names)?), None => None })))
                        .collect::<Option<Vec<_>>>()?,
                ),
                rest: match rest {
                    Some((k, v)) => Some(KeyRest { key: held(k, names)?, value: held(v, names)? }),
                    None => None,
                },
                form: ListForm::try_from(*form).ok()?,
            },
            Ty::Seq { form, slots, layout } => Seq::from_wire_parts(
                Shared::new(slots.iter().map(|s| held(s, names)).collect::<Option<Vec<_>>>()?),
                *layout,
                ListForm::try_from(*form).ok()?,
            )
            .into_value(),
            Ty::Optional(t) => Value::Optional(Box::new(Value::from_solver(t, names)?)),
            Ty::Hopefully(t) => Value::Hopefully(Box::new(Value::from_solver(t, names)?)),
            Ty::Open(t) => Value::Open(Box::new(Value::from_solver(t, names)?)),
            Ty::Union(arms) => Value::Union(UnionArms::of(arms.iter().map(|a| Value::from_solver(a, names)).collect::<Option<Vec<_>>>()?)),
            Ty::Rec { defs, root, of } => {
                let named: Vec<Option<DefName<K>>> = match names {
                    Some(name) => (0..defs.len())
                        .map(|i| of.0.get(i).and_then(|t| name(t)))
                        .collect(),
                    None => Vec::new(),
                };
                Value::Rec(Recursion::from_wire_parts(
                    defs.iter().map(|d| Value::from_solver(d, names)).collect::<Option<Vec<_>>>()?,
                    *root,
                    named,
                ))
            }
            Ty::Back(i) => Value::RecVar(DefIndex::from_wire(*i)),
            Ty::Other(o) => o.value.as_ref()?.downcast_ref::<Value<K>>()?.clone(),
        })
    }
}

fn held<K: Kinds>(t: &Ty, names: Option<DefNameOf<'_, K>>) -> Option<Held<K>> {
    Some(Held::from_wire(Value::from_solver(t, names)?))
}

/// Reads a minimised graph (`graph::Writer`'s) into values. A node outside
/// any recursion reads alike wherever it stands, so it is read once and
/// every later meeting takes the same value, its lists shared. The print
/// budget is charged as the tree it spells, by the count a caller sizes it
/// with (`lower::printed_size`): a node read before is taken whole only
/// while the budget left covers what it spelled. A recursion reads through the
/// printer (`Writer::slot`) and is spelled as `from_solver` spells it.
pub(crate) struct Reader<'w, 'a, 'n, K: Kinds> {
    w: &'w Writer<'a>,
    names: Option<DefNameOf<'n, K>>,
    /// Per node: its value (`None`: the engine has no spelling for it) and
    /// the budget its tree charged.
    read: std::cell::RefCell<crate::solver::HashMap<usize, (Option<Value<K>>, usize)>>,
}

use crate::solver::graph::{Arm, Slot, Writer};

impl<'w, 'a, 'n, K: Kinds> Reader<'w, 'a, 'n, K> {
    pub(crate) fn new(w: &'w Writer<'a>, names: Option<DefNameOf<'n, K>>) -> Self {
        Reader { w, names, read: Default::default() }
    }

    /// A root's value: `None` for the bottom, `Some(None)` where the engine
    /// has no spelling for a node.
    pub(crate) fn top(&self, c: usize) -> Option<Option<Value<K>>> {
        if self.w.g[c].is_bottom() {
            return None;
        }
        self.w.left.set(self.w.budget);
        self.w.cut.set(false);
        Some(self.head(c))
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

    fn head(&self, c: usize) -> Option<Value<K>> {
        if let Some((v, cost)) = self.read.borrow().get(&c) {
            if *cost <= self.w.left.get() {
                self.w.left.set(self.w.left.get() - cost);
                return v.clone();
            }
        }
        let (before, cut_before) = (self.w.left.get(), self.w.cut.get());
        let v = self.head_fresh(c);
        if !cut_before && !self.w.cut.get() {
            self.read.borrow_mut().insert(c, (v.clone(), before - self.w.left.get()));
        }
        v
    }

    /// `Writer::past_budget`, as a value.
    fn past_budget(&self, c: usize) -> Value<K> {
        match self.w.may_be_missing(c) {
            true => Value::Hopefully(Box::new(Value::Unknown)),
            false => Value::Unknown,
        }
    }

    fn head_fresh(&self, c: usize) -> Option<Value<K>> {
        if !self.take() {
            return Some(self.past_budget(c));
        }
        let v = &self.w.g[c];
        let mut arms: Vec<Value<K>> = Vec::with_capacity(v.arms.len());
        let mut spelled = true;
        for a in &v.arms {
            match self.arm(a) {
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
            _ => Some(Value::Union(UnionArms::of(arms))),
        };
        // undef first, absence around it (`Writer::head`); the top is the
        // engine's `Unknown` (`Ty::engine_top`)
        let t = match (v.open, v.abs.undef(), inner) {
            (true, _, None) => Value::Unknown,
            (true, _, Some(t)) => Value::Open(Box::new(t)),
            (false, true, None) => Value::Undef,
            (false, true, Some(t)) => Value::Optional(Box::new(t)),
            (false, false, None) => Value::Never,
            (false, false, Some(t)) => t,
        };
        Some(if v.abs.absent() { Value::Hopefully(Box::new(t)) } else { t })
    }

    fn slot(&self, s: Slot) -> Option<Value<K>> {
        crate::util::stack::with_stack_headroom(|| self.slot_node(s))
    }

    fn slot_node(&self, s: Slot) -> Option<Value<K>> {
        let n = s.n as usize;
        if self.w.cyclic[n] {
            let t = self.w.slot(s, None);
            return Value::from_solver(&t.hope_outermost().engine_top(), self.names);
        }
        self.head(n)
    }

    fn held(&self, s: Slot) -> Option<Held<K>> {
        Some(Held::from_wire(self.slot(s)?))
    }

    /// An arm's value, charged what it spells: a list of anything and a hash
    /// of anything come out as one name (`ArrayRef`, `HashRef`), so as one
    /// node, whatever slots the solver held them by.
    fn arm(&self, a: &Arm) -> Option<Value<K>> {
        let left = self.w.left.get();
        let v = self.arm_parts(a)?;
        if matches!(v, Value::HashRef | Value::ArrayRef) && !self.w.cut.get() {
            self.w.left.set(left);
        }
        Some(v)
    }

    fn arm_parts(&self, a: &Arm) -> Option<Value<K>> {
        Some(match a {
            Arm::Atom(x) => match self.w.opaque.get(&**x) {
                Some(value) => value.as_ref()?.downcast_ref::<Value<K>>()?.clone(),
                None => unit(x)?,
            },
            Arm::Class(c) => Value::ClassName(c.to_string()),
            Arm::Hash { form, keys, rest } => {
                let mut ks = Vec::with_capacity(keys.len());
                for (k, s) in keys {
                    let h = match self.w.is_unknown(*s) && !self.w.cyclic[s.n as usize] {
                        true => None,
                        false => Some(self.held(*s)?),
                    };
                    ks.push((k.to_string(), h));
                }
                let rest = match rest {
                    Some((k, v)) => {
                        let key = self.held(*k)?;
                        Some(KeyRest { key, value: self.held(*v)? })
                    }
                    None => None,
                };
                let hash = Value::HashWithKeys { keys: SharedKeys::in_order(ks), rest, form: ListForm::try_from(*form).ok()? };
                // the engine's canonical spelling of an untyped hash ref
                match matches!(hash, Value::HashWithKeys { form: ListForm::Ref, .. }) && hash.is_any_hash() {
                    true => Value::HashRef,
                    false => hash,
                }
            }
            Arm::Seq { form, slots, rest, suffix, .. } => {
                let held = slots.iter().map(|s| self.held(*s)).collect::<Option<Vec<_>>>()?;
                let seq = Seq::from_wire_parts(Shared::new(held), (*rest > 0).then_some((*rest, *suffix)), ListForm::try_from(*form).ok()?);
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
            Value::Open(_) => 6,
            Value::Union(_) => 7,
            Value::Rec(_) => 8,
            Value::RecVar(_) => 9,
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
    fn layout<K: Kinds>(s: &Seq<K>) -> Option<(u32, u32)> {
        (s.rest().len() != 0 || s.suffix().len() != 0).then_some((s.rest().len() as u32, s.suffix().len() as u32))
    }
    let (ra, rb) = (rank(a), rank(b));
    if ra != rb {
        return ra.cmp(&rb);
    }
    match (a, b) {
        (Value::ClassName(x), Value::ClassName(y)) => x.cmp(y),
        (Value::HashWithKeys { keys: ka, rest: ra, form: fa }, Value::HashWithKeys { keys: kb, rest: rb, form: fb }) => u8::from(*fa)
            .cmp(&u8::from(*fb))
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
            .then_with(|| layout(x).cmp(&layout(y))),
        (Value::Optional(x), Value::Optional(y)) | (Value::Hopefully(x), Value::Hopefully(y)) | (Value::Open(x), Value::Open(y)) => arm_order(x, y),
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
        _ if ra == 0 => unit_name(a).cmp(unit_name(b)),
        _ => super::lower::opaque_text(a).cmp(&super::lower::opaque_text(b)),
    }
}
