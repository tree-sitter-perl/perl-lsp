//! The one lowering from a value into the solver's store: a closed value
//! straight into a cell, a value holding passes still being solved into an
//! equation term over the system's unknowns. The inverse of `readback`,
//! with no text in between.

use crate::solver::graph::Beside;
use super::{Held, Kinds, ParametricType, Returns, Value};
use crate::solver::graph::{Guard, Keys, Name, On, PStep, Slot, Step, Store, N};
use crate::solver::keyed::Node;
use crate::solver::shared::{NodeMark, Shared};
use crate::solver::term::{self, Term, T};
use crate::util::stack::with_stack_headroom;
use crate::solver::HashMap;
use std::rc::Rc;
use std::sync::Arc;

type SharedSeq<K> = Shared<Held<K>>;
type SharedKeys<K> = super::SharedKeys<K>;

/// A value has no term: it holds this pass, which the system does not solve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unlowered(pub u32);

/// A system's equation as a value: the solver's term with each closed part
/// held as the engine's value. It keys the system memo (two systems that
/// lower alike are one key), and `Lower` makes the term from it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KTerm<K: Kinds> {
    /// A closed value.
    Value(Value<K>),
    /// One of the solver's own constants.
    Const(Const),
    /// An unknown of the system.
    X(u32),
    Read(Box<KTerm<K>>, Vec<Step>),
    Join(Vec<KTerm<K>>),
    Hash { form: u8, keys: Vec<(String, KTerm<K>)>, rest: Option<Box<(KTerm<K>, KTerm<K>)>>, made: bool },
    Seq { form: u8, slots: Vec<KTerm<K>>, rest: u32, made: bool },
    /// An object of the class the value says, and what it holds.
    Object(Box<Value<K>>, Box<KTerm<K>>),
    Extend(Box<KTerm<K>>, Vec<Step>, Box<KTerm<K>>),
    When(Box<KTerm<K>>, Guard, Box<KTerm<K>>),
    Settled(Box<KTerm<K>>, String, Box<KTerm<K>>),
}

/// As `Term`'s: each level hands its children to a stack with room.
impl<K: Kinds> Drop for KTerm<K> {
    fn drop(&mut self) {
        let mut kids: Vec<KTerm<K>> = Vec::new();
        match self {
            KTerm::Const(_) | KTerm::X(_) | KTerm::Value(_) => return,
            KTerm::Join(ts) => kids = std::mem::take(ts),
            KTerm::Hash { keys, rest, .. } => {
                kids.extend(std::mem::take(keys).into_iter().map(|(_, t)| t));
                if let Some(r) = rest.take() {
                    let (a, b) = *r;
                    kids.push(a);
                    kids.push(b);
                }
            }
            KTerm::Seq { slots, .. } => kids = std::mem::take(slots),
            KTerm::Read(b, _) | KTerm::Object(_, b) => kids.push(std::mem::replace(&mut **b, KTerm::X(0))),
            KTerm::Extend(b, _, v) | KTerm::When(b, _, v) | KTerm::Settled(b, _, v) => {
                kids.push(std::mem::replace(&mut **b, KTerm::X(0)));
                kids.push(std::mem::replace(&mut **v, KTerm::X(0)));
            }
        }
        with_stack_headroom(|| drop(kids));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Const {
    /// The top: a value nothing types.
    Unknown,
    /// What an operator a class overloads may give.
    Overload,
    /// A slot that may be absent.
    Hope,
    Undef,
    /// A write with no value typed.
    NoValue,
}

impl From<Beside> for Const {
    fn from(by: Beside) -> Const {
        match by {
            Beside::Overload => Const::Overload,
            Beside::Anything => Const::Unknown,
        }
    }
}

impl<K: Kinds> KTerm<K> {
    /// Whether a closed part holds a lazy right side, which the solver
    /// names by its number in this query's table (`lazy.rs`).
    pub fn holds_lazy(&self) -> bool {
        match self {
            KTerm::Value(t) => t.holds_lazy(),
            KTerm::Const(_) | KTerm::X(_) => false,
            KTerm::Read(b, _) | KTerm::Object(_, b) => b.holds_lazy(),
            KTerm::Join(ts) | KTerm::Seq { slots: ts, .. } => ts.iter().any(KTerm::holds_lazy),
            KTerm::Hash { keys, rest, .. } => keys.iter().any(|(_, t)| t.holds_lazy()) || rest.as_ref().is_some_and(|r| r.0.holds_lazy() || r.1.holds_lazy()),
            KTerm::Extend(b, _, v) | KTerm::When(b, _, v) | KTerm::Settled(b, _, v) => b.holds_lazy() || v.holds_lazy(),
        }
    }

    /// Whether the term runs a list operator (`graph::print_room`).
    pub fn runs_list_op(&self) -> bool {
        match self {
            KTerm::Value(_) | KTerm::Const(_) | KTerm::X(_) => false,
            KTerm::Read(b, path) => crate::solver::graph::runs_list_op(path) || b.runs_list_op(),
            KTerm::Object(_, b) => b.runs_list_op(),
            KTerm::Join(ts) | KTerm::Seq { slots: ts, .. } => ts.iter().any(KTerm::runs_list_op),
            KTerm::Hash { keys, rest, .. } => keys.iter().any(|(_, t)| t.runs_list_op()) || rest.as_ref().is_some_and(|r| r.0.runs_list_op() || r.1.runs_list_op()),
            KTerm::Extend(b, _, v) | KTerm::When(b, _, v) | KTerm::Settled(b, _, v) => b.runs_list_op() || v.runs_list_op(),
        }
    }

    pub fn join2(a: KTerm<K>, c: Const) -> KTerm<K> {
        KTerm::Join(vec![a, KTerm::Const(c)])
    }

    /// Type nodes the term holds, what a memo entry keyed by it holds: a
    /// shared list once within one closed value, and again in each other
    /// value or term that holds it (an over-count, never an under-count).
    pub fn nodes(&self) -> u64 {
        self.count(&|_| 1, &|t| {
            let mut n = 0u64;
            t.any_node(&mut |_| {
                n += 1;
                false
            });
            n
        })
    }

    /// What those nodes take in memory, an estimate.
    pub fn bytes(&self) -> usize {
        usize::try_from(self.nodes()).unwrap_or(usize::MAX).saturating_mul(size_of::<Value<K>>())
    }

    /// Type nodes the term is written out, a shared list wherever it stands:
    /// an unknown `x` is the `of(x)` nodes it stands for.
    pub fn printed_by(&self, of: &dyn Fn(u32) -> u64) -> u64 {
        self.count(of, &|t| printed_size(t) as u64)
    }

    /// The recursions the term's closed parts hold, each by its defs, with the
    /// names it goes by: what an answer may name its own recursions by, so
    /// two systems equal but for these have answers under other labels.
    pub fn recursion_names(&self, into: &mut std::collections::BTreeSet<(u64, u32, super::DefName<K>)>) {
        let into = std::cell::RefCell::new(into);
        self.count(&|_| 0, &|t| {
            t.any_node(&mut |n| {
                if let Value::Rec(r) = n {
                    into.borrow_mut().extend(r.names().map(|(i, n)| (r.defs().digest(), i, n.clone())));
                }
                false
            });
            0
        });
    }

    /// The recursions the term's closed parts hold, by their defs' digests.
    pub(super) fn recursions(&self, into: &mut std::collections::BTreeSet<u64>) {
        let into = std::cell::RefCell::new(into);
        self.count(&|_| 0, &|t| {
            t.any_node(&mut |n| {
                if let Value::Rec(r) = n {
                    into.borrow_mut().insert(r.defs().digest());
                }
                false
            });
            0
        });
    }

    /// Each unknown whose value flows into this term's, and whether it lands
    /// in a part of what the term builds. A guard's subject is only tested.
    pub(super) fn flows(&self, inside: bool, into: &mut Vec<(u32, bool)>) {
        with_stack_headroom(|| match self {
            KTerm::Value(_) | KTerm::Const(_) => {}
            KTerm::X(x) => into.push((*x, inside)),
            KTerm::Read(b, _) | KTerm::When(_, _, b) => b.flows(inside, into),
            KTerm::Join(ts) => ts.iter().for_each(|t| t.flows(inside, into)),
            KTerm::Hash { keys, rest, .. } => {
                keys.iter().for_each(|(_, t)| t.flows(true, into));
                if let Some(r) = rest {
                    r.0.flows(true, into);
                    r.1.flows(true, into);
                }
            }
            KTerm::Seq { slots, .. } => slots.iter().for_each(|t| t.flows(true, into)),
            KTerm::Object(_, b) => b.flows(true, into),
            KTerm::Extend(b, path, v) => {
                b.flows(inside, into);
                v.flows(inside || !path.is_empty(), into);
            }
            KTerm::Settled(b, _, v) => {
                b.flows(inside, into);
                v.flows(inside, into);
            }
        })
    }

    fn count(&self, of: &dyn Fn(u32) -> u64, value: &dyn Fn(&Value<K>) -> u64) -> u64 {
        with_stack_headroom(|| match self {
            KTerm::Value(t) => value(t),
            KTerm::Const(_) => 1,
            KTerm::X(x) => of(*x),
            KTerm::Read(b, _) | KTerm::Object(_, b) => 1 + b.count(of, value),
            KTerm::Join(ts) => 1 + ts.iter().map(|t| t.count(of, value)).fold(0, u64::saturating_add),
            KTerm::Hash { keys, rest, .. } => {
                1 + keys.iter().map(|(_, t)| t.count(of, value)).fold(0, u64::saturating_add) + rest.as_ref().map_or(0, |r| r.0.count(of, value) + r.1.count(of, value))
            }
            KTerm::Seq { slots, .. } => 1 + slots.iter().map(|t| t.count(of, value)).fold(0, u64::saturating_add),
            KTerm::Extend(b, _, v) | KTerm::When(b, _, v) | KTerm::Settled(b, _, v) => 1 + b.count(of, value) + v.count(of, value),
        })
    }
}

/// A list by its allocation, kind and form, and rest group (`Keyer::lists`), and
/// the recursion its references back are of, where it holds any.
type ListKey = (usize, u8, u32, usize);

/// The recursion whose shapes are being read: its allocation, and the
/// unknown its first shape is.
#[derive(Clone, Copy)]
struct Inside {
    defs: usize,
    first: u32,
}

/// A system's values as equation terms: each hold of a pass the system
/// solves becomes its unknown.
pub struct Keyer<'a, K: Kinds> {
    unknowns: &'a HashMap<u32, u32>,
    /// A pass the system does not solve is a name the value holds, not a
    /// hold it cannot lower (`Keyer::leaving_free`).
    free: bool,
    /// How often the values hold each list holding a pass, by its
    /// allocation (`Keyer::count_lists`): a list held in more than one place
    /// is an unknown of its own, its equation one of `shared_eqs`. A value
    /// is a graph of shared lists; spelled as a tree it is exponential.
    lists: HashMap<ListKey, (u32, Option<u32>)>,
    /// The first unknown a shared list may take, and the equations taken.
    next: u32,
    shared: Vec<KTerm<K>>,
    /// The first unknown of each recursion holding a pass met so far: its
    /// shapes are equations, each reference back the shape's unknown.
    recs: HashMap<usize, u32>,
    /// What each of those shapes is the value of (`Keyer::shape_names`).
    named: Vec<(u32, super::DefName<K>)>,
    inside: Option<Inside>,
    kinds: std::marker::PhantomData<K>,
}

/// The kind a recursion's shapes are counted as (`ListKey`).
const REC: u8 = 4;

impl<'a, K: Kinds> Keyer<'a, K> {
    /// A keyer for a system that closes every pass its values hold, which
    /// are counted (`count_lists`): a list held in more than one place takes
    /// an unknown from `first` on (past every pass of the system).
    pub fn sharing(unknowns: &'a HashMap<u32, u32>, first: u32) -> Keyer<'a, K> {
        Keyer { free: false, ..Keyer::leaving_free(unknowns, first) }
    }

    /// A keyer for a system that closes some passes inside values that hold
    /// others still open: those stay names, the values' own atoms.
    /// Shared lists take unknowns from `first` on (past every pass and
    /// holder of the system).
    pub fn leaving_free(unknowns: &'a HashMap<u32, u32>, first: u32) -> Keyer<'a, K> {
        Keyer { unknowns, free: true, lists: HashMap::default(), next: first, shared: Vec::new(), recs: HashMap::default(), named: Vec::new(), inside: None, kinds: std::marker::PhantomData }
    }

    /// The equations of the shared lists the values lowered named, the
    /// first of them unknown `first` (`leaving_free`).
    pub fn shared_eqs(&mut self) -> Vec<KTerm<K>> {
        std::mem::take(&mut self.shared)
    }

    /// The unknowns the shapes of a named recursion became, each with the
    /// name: the solve gives the recursion back as those unknowns' values,
    /// and nothing else says what they are the values of.
    pub fn shape_names(self) -> Vec<(u32, super::DefName<K>)> {
        self.named
    }

    /// An unknown of the system's own, and the place its equation goes
    /// ([`Self::is`]).
    pub fn own_unknown(&mut self) -> (KTerm<K>, usize) {
        self.shared.push(KTerm::Const(Const::Unknown));
        self.next += 1;
        (KTerm::X(self.next - 1), self.shared.len() - 1)
    }

    /// The equation of an unknown `own_unknown` made.
    pub fn is(&mut self, slot: usize, term: KTerm<K>) {
        self.shared[slot] = term;
    }

    /// Count the lists holding a pass that `values` hold, each list's
    /// parts once, as `tmpl` meets them.
    pub fn count_lists(&mut self, values: &[&Value<K>]) {
        for v in values {
            self.count(v);
        }
    }

    /// Whether `t` says all it is by itself: it holds no pass, and no
    /// reference back to the recursion being read.
    fn is_closed(&self, t: &Value<K>) -> bool {
        !t.holds_mark(NodeMark::Pass) && !(self.inside.is_some() && t.holds_mark(NodeMark::Back))
    }

    /// The recursion a list's references back are of; 0 where it holds none.
    fn around(&self, back: bool) -> usize {
        self.inside.filter(|_| back).map_or(0, |i| i.defs)
    }

    fn count(&mut self, t: &Value<K>) {
        use Value as I;
        if self.is_closed(t) {
            return;
        }
        with_stack_headroom(|| {
            let met = |p: &mut Self, key: ListKey| {
                let c = &mut p.lists.entry(key).or_insert((0, None)).0;
                *c += 1;
                *c == 1
            };
            match t {
                I::HashWithKeys { keys, rest, form, made } => {
                    if rest.is_some() || met(self, (keys.addr(), u8::from(*form) * 2 + 4 * u8::from(*made), 0, self.around(keys.holds_mark(NodeMark::Back)))) {
                        for (_, h) in keys.iter() {
                            if let Some(h) = h {
                                self.count(held_parts(h).1);
                            }
                        }
                        if let Some(r) = rest {
                            self.count(held_parts(&r.key).1);
                            self.count(held_parts(&r.value).1);
                        }
                    }
                }
                I::Sequence(q) => {
                    if met(self, (q.slots().addr(), u8::from(q.form) * 2 + 1 + 4 * u8::from(q.made), q.rest().len() as u32, self.around(q.slots().holds_mark(NodeMark::Back)))) {
                        for h in q.slots().iter() {
                            self.count(held_parts(h).1);
                        }
                    }
                }
                I::Union(arms) => arms.iter().for_each(|a| self.count(a)),
                I::Optional(x) | I::Hopefully(x) | I::Open(x, _) => self.count(x),
                I::Rec(r) => {
                    let defs = r.defs();
                    if met(self, (defs.addr(), REC, 0, 0)) {
                        let around = self.inside.replace(Inside { defs: defs.addr(), first: 0 });
                        defs.iter().for_each(|d| self.count(d));
                        self.inside = around;
                    }
                }
                _ => {}
            }
        })
    }

    /// A list held in more than one place is an unknown of its own,
    /// whose equation is the template; one held once is its template.
    fn list(&mut self, key: ListKey, make: impl FnOnce(&mut Self) -> Result<KTerm<K>, Unlowered>) -> Result<KTerm<K>, Unlowered> {
        let x = match self.lists.get_mut(&key) {
            Some((n, Some(x))) if *n > 1 => return Ok(KTerm::X(*x)),
            Some((n, x @ None)) if *n > 1 => {
                *x = Some(self.next);
                self.next += 1;
                self.next - 1
            }
            _ => return make(self),
        };
        let at = self.shared.len();
        self.shared.push(KTerm::Const(Const::Unknown));
        self.shared[at] = make(self)?;
        Ok(KTerm::X(x))
    }

    /// A value as an equation term: closed, a constant; else the join and
    /// the wrappers operators, any other constructor holding a pass a
    /// template.
    pub fn term(&mut self, t: &Value<K>) -> Result<KTerm<K>, Unlowered> {
        with_stack_headroom(|| self.term_node(t))
    }

    fn term_node(&mut self, t: &Value<K>) -> Result<KTerm<K>, Unlowered> {
        use Value as I;
        if !t.holds_mark(NodeMark::Pass) {
            return Ok(KTerm::Value(t.clone()));
        }
        Ok(match t {
            I::Pending { .. } => self.hold(t)?,
            I::Union(arms) => KTerm::Join(arms.iter().map(|a| self.term(a)).collect::<Result<_, _>>()?),
            I::Open(x, by) => KTerm::join2(self.term(x)?, (*by).into()),
            I::Hopefully(x) => KTerm::join2(self.term(x)?, Const::Hope),
            I::Optional(x) => KTerm::join2(self.term(x)?, Const::Undef),
            t => self.tmpl(t)?,
        })
    }

    /// A hold of a pass: its unknown.
    pub fn hold(&mut self, t: &Value<K>) -> Result<KTerm<K>, Unlowered> {
        let Value::Pending { pass } = t else { unreachable!("a hold is a Pending") };
        let x = self.unknowns.get(pass).copied();
        if x.is_none() && self.free {
            return Ok(KTerm::Value(t.clone()));
        }
        let x = x.ok_or(Unlowered(*pass))?;
        Ok(KTerm::X(x))
    }

    /// The recursion `r`, which holds a pass, as the unknown its root is:
    /// each of its shapes an equation, once however often it is held.
    fn recursion(&mut self, r: &super::Recursion<K>) -> Result<KTerm<K>, Unlowered> {
        let defs = r.defs();
        let first = match self.recs.get(&defs.addr()) {
            Some(&first) => first,
            None => {
                let first = self.next;
                self.recs.insert(defs.addr(), first);
                self.next += defs.len() as u32;
                let at = self.shared.len();
                self.shared.resize_with(at + defs.len(), || KTerm::Const(Const::Unknown));
                let around = self.inside.replace(Inside { defs: defs.addr(), first });
                for (i, d) in defs.iter().enumerate() {
                    self.shared[at + i] = self.tmpl(d)?;
                }
                self.inside = around;
                first
            }
        };
        for (i, name) in r.names() {
            let named = (first + i, name.clone());
            if !self.named.contains(&named) {
                self.named.push(named);
            }
        }
        Ok(KTerm::X(first + r.root()))
    }

    /// The equations of the recursion `defs`' shapes, the first of them
    /// unknown 0, and of the lists they share after them: for a system of
    /// nothing else (`leaving_free` from 0).
    pub fn shapes(mut self, defs: &Shared<Value<K>>) -> Result<Vec<KTerm<K>>, Unlowered> {
        self.next = defs.len() as u32;
        self.inside = Some(Inside { defs: defs.addr(), first: 0 });
        self.recs.insert(defs.addr(), 0);
        defs.iter().for_each(|d| self.count(d));
        let mut shapes = defs.iter().map(|d| self.tmpl(d)).collect::<Result<Vec<_>, _>>()?;
        shapes.append(&mut self.shared);
        Ok(shapes)
    }

    /// A value holding a pass as constructor terms.
    fn tmpl(&mut self, t: &Value<K>) -> Result<KTerm<K>, Unlowered> {
        with_stack_headroom(|| self.tmpl_node(t))
    }

    fn tmpl_node(&mut self, t: &Value<K>) -> Result<KTerm<K>, Unlowered> {
        use Value as I;
        if let I::Pending { .. } = t {
            return self.hold(t);
        }
        if self.is_closed(t) {
            return Ok(KTerm::Value(t.clone()));
        }
        let slot = |p: &mut Self, h: &Held<K>| -> Result<KTerm<K>, Unlowered> {
            let (hoped, t) = held_parts(h);
            let n = p.tmpl(t)?;
            Ok(match hoped {
                true => KTerm::join2(n, Const::Hope),
                // A slot proven present holds undef where its value turns
                // out to be missing.
                false => KTerm::Read(Box::new(n), vec![Step::P(PStep::Stored)]),
            })
        };
        Ok(match t {
            I::HashWithKeys { keys, rest, form, made } => {
                let hash = |p: &mut Self| -> Result<KTerm<K>, Unlowered> {
                    let mut ks = Vec::with_capacity(keys.len());
                    for (k, h) in keys.iter() {
                        let s = match h {
                            None => KTerm::Const(Const::Unknown),
                            Some(h) => slot(p, h)?,
                        };
                        ks.push((k.clone(), s));
                    }
                    let rest = match rest {
                        None => None,
                        Some(r) => Some(Box::new((slot(p, &r.key)?, slot(p, &r.value)?))),
                    };
                    Ok(KTerm::Hash { form: u8::from(*form), keys: ks, rest, made: *made })
                };
                match rest {
                    None => self.list((keys.addr(), u8::from(*form) * 2 + 4 * u8::from(*made), 0, self.around(keys.holds_mark(NodeMark::Back))), hash)?,
                    Some(_) => hash(self)?,
                }
            }
            I::Sequence(s) => {
                let rest = s.rest().len() as u32;
                self.list((s.slots().addr(), u8::from(s.form) * 2 + 1 + 4 * u8::from(s.made), rest, self.around(s.slots().holds_mark(NodeMark::Back))), |p| {
                    let slots = s.slots().iter().map(|h| slot(p, h)).collect::<Result<Vec<_>, _>>()?;
                    Ok(KTerm::Seq { form: u8::from(s.form), slots, rest, made: s.made })
                })?
            }
            I::Object { on, inside } => KTerm::Object(on.clone(), Box::new(slot(self, inside)?)),
            I::Optional(x) => KTerm::join2(self.tmpl(x)?, Const::Undef),
            I::Hopefully(x) => KTerm::join2(self.tmpl(x)?, Const::Hope),
            I::Open(x, by) => KTerm::join2(self.tmpl(x)?, (*by).into()),
            I::Union(arms) => KTerm::Join(arms.iter().map(|a| self.tmpl(a)).collect::<Result<_, _>>()?),
            I::Rec(r) => self.recursion(r)?,
            I::RecVar(i) => match self.inside {
                Some(inside) => KTerm::X(inside.first + i.get()),
                None => KTerm::Value(t.clone()),
            },
            // A constructor the solver has no rule for holds the pass as
            // nothing it can read: the value is the top. Its holds still
            // say whether the system can be solved at all.
            t => {
                self.check_holds(t)?;
                KTerm::Const(Const::Unknown)
            }
        })
    }

    /// The first hold under `t` the system cannot solve, met in the order
    /// the value's fields are spelled (a hash's keys before its rest).
    fn check_holds(&mut self, t: &Value<K>) -> Result<(), Unlowered> {
        use Value as I;
        if !t.holds_mark(NodeMark::Pass) {
            return Ok(());
        }
        with_stack_headroom(|| match t {
            I::Pending { .. } => self.hold(t).map(|_| ()),
            I::HashWithKeys { keys, rest, .. } => {
                for h in keys.iter().filter_map(|(_, h)| h.as_ref()) {
                    self.check_holds(h.term())?;
                }
                match rest {
                    Some(r) => {
                        self.check_holds(r.key.term())?;
                        self.check_holds(r.value.term())
                    }
                    None => Ok(()),
                }
            }
            I::Sequence(s) => s.slots().iter().try_for_each(|h| self.check_holds(h.term())),
            I::Union(arms) => arms.iter().try_for_each(|a| self.check_holds(a)),
            I::AllOf(facts) => facts.iter().try_for_each(|a| self.check_holds(a)),
            I::Parametric(ParametricType::Instance { args, .. }) => args.iter().try_for_each(|a| self.check_holds(a)),
            I::CodeRef { return_edge: Some(Returns::Stated(sig)) } => sig.parts.iter().try_for_each(|a| self.check_holds(a)),
            I::Optional(x) | I::Open(x, _) | I::Hopefully(x) | I::TypeConstraintOf(Some(x)) => self.check_holds(x),
            I::Branded { base, .. } => self.check_holds(base),
            I::Object { inside, .. } => self.check_holds(inside.term()),
            I::Rec(r) => r.defs().iter().try_for_each(|d| self.check_holds(d)),
            _ => Ok(()),
        })
    }
}

/// The cells named recursions' defs were laid into, with their names: a
/// set, in one order. Values share their parts, so the same names are met
/// down every path to them: a set two holders agree on is one allocation.
pub(super) struct CellNames<K: Kinds>(Option<Arc<Vec<(N, super::DefName<K>)>>>);

impl<K: Kinds> Clone for CellNames<K> {
    fn clone(&self) -> Self {
        CellNames(self.0.clone())
    }
}

impl<K: Kinds> Default for CellNames<K> {
    fn default() -> Self {
        CellNames(None)
    }
}

impl<K: Kinds> PartialEq for CellNames<K> {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (a, b) => a.is_none() && b.is_none(),
        }
    }
}

impl<K: Kinds> std::ops::Deref for CellNames<K> {
    type Target = [(N, super::DefName<K>)];
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().map_or(&[], |v| &v[..])
    }
}

impl<K: Kinds> CellNames<K> {
    fn of(mut names: Vec<(N, super::DefName<K>)>) -> Self {
        names.sort();
        names.dedup();
        CellNames((!names.is_empty()).then(|| Arc::new(names)))
    }

    fn add(&mut self, more: &CellNames<K>) {
        if more.is_empty() || self == more {
            return;
        }
        if self.is_empty() {
            *self = more.clone();
            return;
        }
        if more.iter().all(|x| self.binary_search(x).is_ok()) {
            return;
        }
        if self.iter().all(|x| more.binary_search(x).is_ok()) {
            *self = more.clone();
            return;
        }
        *self = CellNames::of(self.iter().chain(more.iter()).cloned().collect());
    }
}

/// The shared lists a store holds lowered: each once per recursion
/// environment, so a list held in many places (an unrolled iterate) is one
/// list there too. An entry holds its list, so the address it is keyed by
/// names that list for as long as the entry stands.
pub struct LowerMemo<K: Kinds> {
    slots: HashMap<(usize, Vec<N>), (SharedSeq<K>, Vec<Slot>, CellNames<K>)>,
    /// Each list a hash's keys are made of (`KeyedList`), so two hashes a
    /// write apart are lowered as far as they differ.
    keys: HashMap<(usize, Vec<N>), (SharedKeys<K>, Keys, CellNames<K>)>,
    /// The names of the recursions the question being lowered holds: what
    /// its answer names its own by. One question's alone (`Lower::with_memo`
    /// clears them), so no answer shows a name an earlier question brought.
    names: CellNames<K>,
    /// Each recursion lowered, by its defs' allocation: the cells its defs
    /// were laid into. A recursion's lowering reads only its own defs (a
    /// back-reference names its own recursion), so it is the same cells
    /// wherever it is met; the entry holds the defs, so the address names
    /// them for as long as it stands. The names are of the recursions its
    /// defs hold: two that share their defs may go by names of their own.
    recs: HashMap<usize, (Shared<Value<K>>, Vec<N>, CellNames<K>)>,
    /// Bytes the entries hold, an estimate (`LowerMemo::bytes`).
    bytes: u64,
}

impl<K: Kinds> LowerMemo<K> {
    /// Bytes the memo holds: per entry its key, the cells it answers with
    /// and the list it keeps alive, each list counted at its own entry (a
    /// list nested in another is lowered, and so entered, on its own). An
    /// entry may be all that keeps its list, so the store's cap counts it.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(super) fn names(&self) -> &CellNames<K> {
        &self.names
    }

    /// Whether a value lowered held a recursion with a name.
    pub fn met_names(&self) -> bool {
        !self.names.is_empty()
    }

    /// The values of `roots`, read back from the store the memo lowered
    /// into: every reader of a solve or a write reads here, so none can
    /// leave out a name. A recursion an answer holds is named by what built it
    /// (`names`), by the unknown a shape of it was (`shapes`), or as the values
    /// lowered named it.
    pub fn read_back(&self, store: &mut Store, roots: &[N], names: &super::named::Names<K>, shapes: &[(N, super::DefName<K>)]) -> Vec<Option<Value<K>>> {
        let held: Vec<(N, super::DefName<K>)> = shapes.iter().chain(self.names.iter()).cloned().collect();
        store.read_back(roots, &held, names)
    }

    fn keep(&mut self, held: usize) {
        self.bytes = self.bytes.saturating_add(held as u64);
    }

    fn keep_slots(&mut self, key: (usize, Vec<N>), list: &SharedSeq<K>, s: &[Slot], names: CellNames<K>) {
        use std::mem::size_of;
        self.keep(size_of::<N>() * key.1.len() + list.len() * (size_of::<Held<K>>() + size_of::<Slot>()) + size_of_val(&names[..]));
        self.slots.insert(key, (list.clone(), s.to_vec(), names));
    }

    fn keep_keys(&mut self, key: (usize, Vec<N>), list: &SharedKeys<K>, s: &Keys, names: CellNames<K>) {
        use std::mem::size_of;
        let own = match list.node() {
            Node::Items(l) => l.iter().map(|(k, _)| 2 * k.len()).sum::<usize>() + l.len() * (size_of::<(String, Option<Held<K>>)>() + size_of::<(Name, Slot)>()),
            Node::Below(l) => 2 * l.len() * size_of::<Node<(Name, Slot)>>(),
        };
        self.keep(size_of::<N>() * key.1.len() + own + size_of_val(&names[..]));
        self.keys.insert(key, (list.clone(), s.clone(), names));
    }

    fn keep_rec(&mut self, defs: &Shared<Value<K>>, holes: &[N], names: CellNames<K>) {
        use std::mem::size_of;
        self.keep(defs.len() * (size_of::<Value<K>>() + size_of::<N>()) + size_of_val(&names[..]));
        self.recs.insert(defs.addr(), (defs.clone(), holes.to_vec(), names));
    }

    /// Starts an entry: the names met from here on are its own. Hands back
    /// the ones met before it, for `entry_names`.
    fn enter(&mut self) -> CellNames<K> {
        std::mem::take(&mut self.names)
    }

    /// The names of the entry `enter` started, joined to those before it.
    fn entry_names(&mut self, before: CellNames<K>) -> CellNames<K> {
        let own = std::mem::replace(&mut self.names, before);
        self.names.add(&own);
        own
    }
}

impl<K: Kinds> Default for LowerMemo<K> {
    fn default() -> Self {
        LowerMemo { slots: HashMap::default(), keys: HashMap::default(), names: CellNames::default(), recs: HashMap::default(), bytes: 0 }
    }
}

/// One lowering into the solver's store: a system's, or a value store's
/// (`store::ValueStore`), whose memo outlives it.
pub struct Lower<'s, K: Kinds> {
    pub store: &'s mut Store,
    memo: LowerMemo<K>,
    /// A value had no spelling (`opaque_text`): what was lowered is not
    /// the value asked about.
    pub refused: bool,
}

impl<'s, K: Kinds> Lower<'s, K> {
    pub fn new(store: &'s mut Store) -> Lower<'s, K> {
        Lower::with_memo(store, LowerMemo::default())
    }

    /// A lowering into `store` that serves the lists `memo` already holds
    /// lowered there.
    pub fn with_memo(store: &'s mut Store, memo: LowerMemo<K>) -> Lower<'s, K> {
        let mut memo = memo;
        memo.names = CellNames::default();
        Lower { store, memo, refused: false }
    }

    /// The memo, for the next lowering into the same store. Its names are a
    /// set (`CellNames`): the read that follows takes each as a root.
    pub fn into_memo(self) -> LowerMemo<K> {
        self.memo
    }

    /// An equation's term, its closed parts as cells.
    pub fn term(&mut self, k: &KTerm<K>) -> T {
        with_stack_headroom(|| self.term_node(k))
    }

    fn term_node(&mut self, k: &KTerm<K>) -> T {
        match k {
            KTerm::Value(t) => term::val(self.closed(t)),
            KTerm::Const(c) => term::val(match c {
                Const::Unknown => self.store.unknown,
                Const::Overload => self.store.beside(Beside::Overload),
                Const::Hope => self.store.hope,
                Const::Undef => self.store.undef,
                Const::NoValue => self.store.novalue,
            }),
            KTerm::X(i) => term::x(*i),
            KTerm::Read(b, st) => Rc::new(Term::Read(self.term(b), st.clone())),
            KTerm::Join(ts) => term::join(ts.iter().map(|t| self.term(t)).collect()),
            KTerm::Hash { form, keys, rest, made } => {
                let keys = keys.iter().map(|(k, t)| (k.clone(), self.term(t))).collect();
                let rest = rest.as_ref().map(|r| (self.term(&r.0), self.term(&r.1)));
                Rc::new(Term::Hash { form: *form, keys, rest, made: *made })
            }
            KTerm::Seq { form, slots, rest, made } => {
                Rc::new(Term::Seq { form: *form, slots: slots.iter().map(|t| self.term(t)).collect(), rest: *rest, made: *made })
            }
            KTerm::Object(on, inside) => {
                let inside = self.term(inside);
                match self.on(on) {
                    Some(on) => Rc::new(Term::Object(on, inside)),
                    None => term::val(self.store.unknown),
                }
            }
            KTerm::Extend(b, p, v) => {
                let b = self.term(b);
                Rc::new(Term::Extend(b, p.clone(), self.term(v)))
            }
            KTerm::When(s, g, t) => {
                let s = self.term(s);
                Rc::new(Term::When(s, g.clone(), self.term(t)))
            }
            KTerm::Settled(b, own, to) => {
                let b = self.term(b);
                Rc::new(Term::Settled(b, own.clone(), self.term(to)))
            }
        }
    }

    /// What says an object's class, its value held where it is held whole.
    /// `None` where it has no spelling.
    fn on(&mut self, on: &Value<K>) -> Option<On> {
        if let Value::ClassName(c) = on {
            return Some(On::Class(c.named(|c| c.as_str().into())));
        }
        let Some(text) = opaque_text(on) else {
            self.refused = true;
            return None;
        };
        self.store.opaque_with(&text, || Arc::new(on.clone()));
        Some(On::Whole(text.into()))
    }

    /// A closed value as a cell.
    pub fn closed(&mut self, t: &Value<K>) -> N {
        self.closed_in(t, &[])
    }

    fn closed_in(&mut self, t: &Value<K>, env: &[N]) -> N {
        with_stack_headroom(|| self.closed_node(t, env))
    }

    fn closed_node(&mut self, t: &Value<K>, env: &[N]) -> N {
        use Value as I;
        match t {
            I::ClassName(c) => self.store.object(c),
            I::HashWithKeys { keys, rest, form, made } => {
                let ks = self.key_slots(keys, env);
                let rest = rest.as_ref().map(|r| (self.slot(&r.key, env), self.slot(&r.value, env)));
                self.store.closed_hash(u8::from(*form), ks, rest, *made)
            }
            I::Sequence(s) => {
                let slots = self.seq_slots(s.slots(), env);
                self.store.note_len(slots.len());
                self.store.closed_seq(u8::from(s.form), slots, s.rest().len() as u32, s.made)
            }
            I::Object { on, inside } => {
                let inside = self.slot(inside, env);
                match self.on(on) {
                    Some(on) => self.store.object_holding(on, inside),
                    None => self.store.unknown,
                }
            }
            I::Optional(x) => {
                let n = self.closed_in(x, env);
                let u = self.store.undef;
                self.store.join(&[n, u])
            }
            I::Hopefully(x) => {
                let n = self.closed_in(x, env);
                self.store.closed_hoped(n)
            }
            I::Open(x, by) => {
                let n = self.closed_in(x, env);
                let u = self.store.beside(*by);
                self.store.join(&[n, u])
            }
            I::Union(arms) => {
                let ns: Vec<N> = arms.iter().map(|a| self.closed_in(a, env)).collect();
                self.store.join(&ns)
            }
            I::Rec(r) => {
                let defs = r.defs();
                if let Some((_, holes, names)) = self.memo.recs.get(&defs.addr()) {
                    let holes = holes.clone();
                    self.memo.names.add(names);
                    return self.named(r, &holes);
                }
                let before = self.memo.enter();
                let start = self.store.next_node();
                let holes: Vec<N> = defs.iter().map(|_| self.store.hole()).collect();
                for (i, d) in defs.iter().enumerate() {
                    let n = self.closed_in(d, &holes);
                    self.store.fill_hole(holes[i], n);
                }
                self.store.seal(start);
                let names = self.memo.entry_names(before);
                self.memo.keep_rec(defs, &holes, names);
                self.named(r, &holes)
            }
            // a def's back-reference read outside its recursion names nothing
            // the store holds: the value is not closed
            I::RecVar(i) => match env.get(i.get() as usize) {
                Some(&n) => n,
                None => {
                    self.refused = true;
                    self.store.unknown
                }
            },
            t => match unit_name(t) {
                Some(u) => self.store.atom(u),
                None => match opaque_text(t) {
                    Some(a) => self.store.opaque_with(&a, || Arc::new(t.clone())),
                    None => {
                        self.refused = true;
                        self.store.unknown
                    }
                },
            },
        }
    }

    /// The cell of `r`, its defs laid into `holes`, each noted by the name
    /// `r` gives it.
    fn named(&mut self, r: &super::Recursion<K>, holes: &[N]) -> N {
        let named = holes.iter().enumerate().filter_map(|(i, &h)| Some((self.store.resolve(h), r.name_of(i as u32)?.clone())));
        let named = CellNames::of(named.collect());
        self.memo.names.add(&named);
        match holes.get(r.root() as usize) {
            Some(&h) => self.store.resolve(h),
            None => self.store.bottom,
        }
    }

    fn slot(&mut self, h: &Held<K>, env: &[N]) -> Slot {
        let (hoped, t) = held_parts(h);
        let n = self.closed_in(t, env);
        Slot { n: if hoped { self.store.closed_hoped(n) } else { n } }
    }

    fn seq_slots(&mut self, list: &SharedSeq<K>, env: &[N]) -> Vec<Slot> {
        let key = (list.addr(), env.to_vec());
        if let Some((_, s, names)) = self.memo.slots.get(&key) {
            let s = s.clone();
            self.memo.names.add(names);
            return s;
        }
        let before = self.memo.enter();
        let refused = std::mem::replace(&mut self.refused, false);
        let s: Vec<Slot> = list.iter().map(|h| self.slot(h, env)).collect();
        // a list that named something the store does not hold is no
        // lowering a later join may take whole
        let names = self.memo.entry_names(before);
        if !self.refused {
            self.memo.keep_slots(key, list, &s, names);
        }
        self.refused |= refused;
        s
    }

    fn key_slots(&mut self, list: &SharedKeys<K>, env: &[N]) -> Keys {
        let key = (list.addr(), env.to_vec());
        if let Some((_, s, names)) = self.memo.keys.get(&key) {
            let s = s.clone();
            self.memo.names.add(names);
            return s;
        }
        let before = self.memo.enter();
        let refused = std::mem::replace(&mut self.refused, false);
        let node = match list.node() {
            Node::Items(l) => {
                let item = |(k, h): &(String, Option<Held<K>>)| {
                    self.store.note_key(k);
                    let s = match h {
                        None => Slot { n: self.store.unknown },
                        Some(h) => self.slot(h, env),
                    };
                    (Name::from(k.as_str()), s)
                };
                Node::Items(Shared::new(l.iter().map(item).collect()))
            }
            Node::Below(l) => Node::below(l.iter().map(|k| self.key_slots(&SharedKeys::like(k.clone()), env).node().clone()).collect()),
        };
        let s = Keys::like(node);
        let names = self.memo.entry_names(before);
        if !self.refused {
            self.memo.keep_keys(key, list, &s, names);
        }
        self.refused |= refused;
        s
    }
}

/// Nodes `t` prints as a tree in the solver's spelling: heads,
/// slots and back-references, a shared list counted wherever it stands. A
/// list is sized once, however many values hold it (`Shared::printed`).
pub fn printed_size<K: Kinds>(t: &Value<K>) -> usize {
    fn held<K: Kinds>(h: &Held<K>) -> u64 {
        let (hoped, t) = held_parts(h);
        u64::from(hoped).saturating_add(go(t))
    }
    fn go<K: Kinds>(t: &Value<K>) -> u64 {
        use Value as I;
        1u64.saturating_add(with_stack_headroom(|| match t {
            I::HashWithKeys { keys, rest, .. } => {
                let rest = rest.as_ref().map_or(0, |r| held(&r.key).saturating_add(held(&r.value)));
                keys.printed(&|(_, h)| h.as_ref().map_or(0, held)).saturating_add(rest)
            }
            I::Sequence(s) => s.slots().printed(held),
            I::Optional(x) | I::Hopefully(x) | I::Open(x, _) => go(x),
            I::Union(arms) => arms.iter().map(go).fold(0, u64::saturating_add),
            I::Rec(r) => r.defs().printed(go),
            I::Object { inside, .. } => held(inside),
            _ => 0,
        }))
    }
    usize::try_from(go(t)).unwrap_or(usize::MAX)
}

/// Nodes `values` hold among them, equal lists counted once: what lowering
/// them lays and reading them back reads. Counted by what the lists hold, not
/// by which are one allocation, which is up to what was asked before.
pub fn held_size<'a, K: Kinds>(values: impl IntoIterator<Item = &'a Value<K>>) -> usize {
    fn held<K: Kinds>(h: &Held<K>, seen: &mut crate::solver::HashSet<u64>) -> usize {
        let (hoped, t) = held_parts(h);
        usize::from(hoped).saturating_add(go(t, seen))
    }
    fn go<K: Kinds>(t: &Value<K>, seen: &mut crate::solver::HashSet<u64>) -> usize {
        use Value as I;
        1usize.saturating_add(with_stack_headroom(|| match t {
            I::HashWithKeys { keys, rest, .. } => {
                let mut ks = 0usize;
                keys.each_unlike(seen, &mut |(_, h), seen| ks = ks.saturating_add(h.as_ref().map_or(0, |h| held(h, seen))));
                ks.saturating_add(rest.as_ref().map_or(0, |r| held(&r.key, seen).saturating_add(held(&r.value, seen))))
            }
            I::Sequence(s) if seen.insert(s.slots().digest()) => s.slots().iter().map(|h| held(h, seen)).fold(0, usize::saturating_add),
            I::Optional(x) | I::Hopefully(x) | I::Open(x, _) => go(x, seen),
            I::Union(arms) => arms.iter().map(|a| go(a, seen)).fold(0, usize::saturating_add),
            I::Object { inside, .. } => held(inside, seen),
            I::Rec(r) if seen.insert(r.defs().digest()) => r.defs().iter().map(|d| go(d, seen)).fold(0, usize::saturating_add),
            _ => 0,
        }))
    }
    let mut seen = Default::default();
    values.into_iter().map(|t| go(t, &mut seen)).fold(0, usize::saturating_add)
}

/// What those nodes take in memory, an estimate.
pub fn held_bytes<'a, K: Kinds>(values: impl IntoIterator<Item = &'a Value<K>>) -> usize {
    held_size(values).saturating_mul(size_of::<Value<K>>())
}

/// A slot's term and whether it is hoped for (a `Hopefully` term counts
/// as one, as the wire spells both alike).
fn held_parts<K: Kinds>(h: &Held<K>) -> (bool, &Value<K>) {
    match (h.is_hoped(), h.term()) {
        (true, t) => (true, t),
        (false, Value::Hopefully(x)) => (true, x),
        (false, t) => (false, t),
    }
}

/// The variants that are their name alone.
fn unit_name<K: Kinds>(t: &Value<K>) -> Option<&'static str> {
    use Value as I;
    Some(match t {
        I::HashRef => "HashRef",
        I::ArrayRef => "ArrayRef",
        I::Regexp => "Regexp",
        I::Numeric => "Numeric",
        I::String => "String",
        I::Undef => "Undef",
        I::Bool => "Bool",
        I::Unknown => "Unknown",
        I::Never => "Never",
        _ => return None,
    })
}

/// What a value the solver lowers can be told apart by where a call is
/// dispatched on it (`Guard::Is`, `Guard::Atom`).
pub enum Dispatched<'a, K: Kinds> {
    /// An object, by its class.
    Object(&'a crate::solver::object::ObjectOf),
    /// A value the solver holds as an atom (`opaque_text`), whole: what is
    /// inside it is no value the call is made on.
    Atom(&'a Value<K>),
}

/// Each class and atom `t` holds, walked as `Lower::closed` walks it: into
/// unions, wrappers, slots and recursions, never into an atom.
pub fn dispatched_in<'a, K: Kinds>(t: &'a Value<K>, f: &mut dyn FnMut(Dispatched<'a, K>)) {
    fn walk<'a, K: Kinds>(t: &'a Value<K>, f: &mut dyn FnMut(Dispatched<'a, K>), seen: &mut crate::solver::HashSet<usize>) {
        with_stack_headroom(|| walk_node(t, f, seen))
    }
    fn walk_node<'a, K: Kinds>(t: &'a Value<K>, f: &mut dyn FnMut(Dispatched<'a, K>), seen: &mut crate::solver::HashSet<usize>) {
        use Value as I;
        match t {
            I::ClassName(c) => f(Dispatched::Object(c)),
            I::Object { on, inside } => {
                walk(on, f, seen);
                walk(held_parts(inside).1, f, seen);
            }
            I::HashWithKeys { keys, rest, .. } => {
                keys.each_unseen(seen, &mut |(_, h), seen| {
                    if let Some(h) = h {
                        walk(held_parts(h).1, f, seen);
                    }
                });
                if let Some(r) = rest {
                    walk(held_parts(&r.key).1, f, seen);
                    walk(held_parts(&r.value).1, f, seen);
                }
            }
            I::Sequence(s) => {
                if seen.insert(s.slots().addr()) {
                    for h in s.slots().iter() {
                        walk(held_parts(h).1, f, seen);
                    }
                }
            }
            I::Optional(x) | I::Hopefully(x) | I::Open(x, _) => walk(x, f, seen),
            I::Union(arms) => arms.iter().for_each(|a| walk(a, f, seen)),
            I::Rec(r) => r.defs().iter().for_each(|d| walk(d, f, seen)),
            // A name: what it holds is reached through the name's equation.
            I::RecVar(_) | I::Pending { .. } => {}
            t if unit_name(t).is_some() => {}
            t => f(Dispatched::Atom(t)),
        }
    }
    walk(t, f, &mut Default::default())
}

/// The classes and atoms `t` itself may be, `named` taking each name it may
/// stand as: `dispatched_in` short of a container's parts, which are values
/// of their own and never the one a call or a read is made on.
pub fn dispatched_as<'a, K: Kinds>(t: &'a Value<K>, f: &mut dyn FnMut(Dispatched<'a, K>), named: &mut dyn FnMut(u32)) {
    use Value as I;
    match t {
        I::ClassName(c) => f(Dispatched::Object(c)),
        I::Object { on, .. } => dispatched_as(on, f, named),
        I::Optional(x) | I::Hopefully(x) | I::Open(x, _) => dispatched_as(x, f, named),
        I::Union(arms) => arms.iter().for_each(|a| dispatched_as(a, f, named)),
        // Every def, not the root alone: an arm may stand as another def.
        I::Rec(r) => r.defs().iter().for_each(|d| dispatched_as(d, f, named)),
        I::Pending { pass } => named(*pass),
        I::HashWithKeys { .. } | I::Sequence(_) | I::RecVar(_) => {}
        t if unit_name(t).is_some() => {}
        t => f(Dispatched::Atom(t)),
    }
}

/// One step from a container to a part of it, as far as it tells the parts
/// apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PartAt {
    Key(String),
    At(u32),
    /// Any of them, a map's keys among them.
    Any,
}

/// What of `t` stands at `path`: `found` takes each value there, or each
/// name `path` is still to be followed from, with what is left of it. A
/// recursion is handed over as it stands, whatever is left: its parts are
/// told apart by no step.
///
/// A step no arm can tell takes every part it may be: a key of a list, an
/// index of a map (a map spilled into a list), a place in a list of unknown
/// length. An arm that holds no parts (a class, an atom) has none here; what
/// a class answers for its members is a read's case, never a part.
pub fn held_at<'a, 'p, K: Kinds>(t: &'a Value<K>, path: &'p [PartAt], found: &mut dyn FnMut(&'a Value<K>, &'p [PartAt])) {
    use Value as I;
    let Some((step, below)) = path.split_first() else { return found(t, path) };
    match t {
        I::Pending { .. } | I::Rec(_) => found(t, path),
        I::Optional(x) | I::Hopefully(x) | I::Open(x, _) => held_at(x, path, found),
        I::Object { inside, .. } => held_at(held_parts(inside).1, path, found),
        I::Union(arms) => arms.iter().for_each(|a| held_at(a, path, found)),
        I::HashWithKeys { keys, rest, .. } => {
            let mut into = |h: &'a Held<K>| held_at(held_parts(h).1, below, found);
            match step {
                PartAt::Key(k) if keys.get(k).is_some() => keys.get(k).into_iter().filter_map(|(_, h)| h.as_ref()).for_each(&mut into),
                PartAt::Key(_) => rest.iter().for_each(|r| into(&r.value)),
                PartAt::At(_) | PartAt::Any => {
                    keys.iter().filter_map(|(_, h)| h.as_ref()).for_each(&mut into);
                    rest.iter().for_each(|r| {
                        into(&r.key);
                        into(&r.value);
                    });
                }
            }
        }
        I::Sequence(s) => {
            let at = match step {
                PartAt::At(i) if s.is_exact() => Some(*i as usize),
                _ => None,
            };
            for (_, h) in s.slots().iter().enumerate().filter(|(i, _)| at.is_none_or(|at| at == *i)) {
                held_at(held_parts(h).1, below, found);
            }
        }
        _ => {}
    }
}

/// A variant the solver holds as an atom, named by its whole serde form
/// with its shared lists written out, so two equal values name one atom.
/// `None` where the value has no serde form here (a lazy right side
/// outside a query).
pub fn opaque_text<K: Kinds>(t: &Value<K>) -> Option<String> {
    use crate::solver::ty;
    // A union of unknowns is lowered and sorted arm by arm, so a bare name is
    // spelled without the trip through its tree.
    if let Value::Pending { pass } = t {
        return Some(format!("{{\"Pending\":{{\"pass\":{pass}}}}}"));
    }
    serde_json::to_value(t).ok().and_then(|v| ty::expand_shared(&v)).map(|v| v.to_string())
}

