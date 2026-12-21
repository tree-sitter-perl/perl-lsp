//! The one lowering from the engine's `InferredType` into the solver: a
//! closed value straight into the solver's store, a value holding passes
//! still being solved into an equation term over the system's unknowns. The
//! inverse of `solver_readback`, with no text in between.

use super::recursion::Read;
use super::types::{Held, InferredType, NodeMark, ParametricType, SharedKeys, SharedSeq};
use crate::model::stack::with_stack_headroom;
use crate::model::witnesses::solver::graph::{Guard, Hop, NeedRep, NeedUndef, Needs, PStep, SlotAt, Slot, Step, Store, N};
use crate::model::witnesses::solver::term::{self, Term, T};
use std::collections::HashMap;
use std::rc::Rc;

/// Why a value has no term: a hold carrying its copy (`so_far`), or a pass
/// the system does not solve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unlowered {
    Copy,
    Foreign(u32),
}

/// A system's equation as a value: the solver's term with each closed part
/// held as the engine's value. It keys the system memo (two systems that
/// lower alike are one key), and `Lower` makes the term from it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KTerm {
    /// A closed value.
    Value(InferredType),
    /// One of the solver's own constants.
    Const(Const),
    /// An unknown of the system.
    X(u32),
    Read(Box<KTerm>, Vec<Step>),
    Join(Vec<KTerm>),
    Hash { form: u8, keys: Vec<(String, KTerm)>, rest: Option<Box<(KTerm, KTerm)>> },
    Seq { form: u8, slots: Vec<KTerm>, rest: u32, suffix: u32 },
    Extend(Box<KTerm>, Vec<Step>, Box<KTerm>),
    When(Box<KTerm>, Guard, Box<KTerm>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Const {
    /// The top: a value nothing types.
    Unknown,
    /// A slot that may be absent.
    Hope,
    Undef,
    /// A write with no value typed.
    NoValue,
}

impl KTerm {
    /// Whether a closed part holds a lazy right side, which the solver
    /// names by its number in this query's table (`lazy.rs`).
    pub fn holds_lazy(&self) -> bool {
        match self {
            KTerm::Value(t) => t.holds_lazy(),
            KTerm::Const(_) | KTerm::X(_) => false,
            KTerm::Read(b, _) => b.holds_lazy(),
            KTerm::Join(ts) | KTerm::Seq { slots: ts, .. } => ts.iter().any(KTerm::holds_lazy),
            KTerm::Hash { keys, rest, .. } => keys.iter().any(|(_, t)| t.holds_lazy()) || rest.as_ref().is_some_and(|r| r.0.holds_lazy() || r.1.holds_lazy()),
            KTerm::Extend(b, _, v) | KTerm::When(b, _, v) => b.holds_lazy() || v.holds_lazy(),
        }
    }

    pub fn join2(a: KTerm, c: Const) -> KTerm {
        KTerm::Join(vec![a, KTerm::Const(c)])
    }

    /// Type nodes the term holds, what a memo entry keyed by it holds: a
    /// shared list once within one closed value, and again in each other
    /// value or term that holds it (an over-count, never an under-count).
    pub fn nodes(&self) -> u64 {
        match self {
            KTerm::Value(t) => {
                let mut n = 0u64;
                t.any_node(&mut |_| {
                    n += 1;
                    false
                });
                n
            }
            KTerm::Const(_) | KTerm::X(_) => 1,
            KTerm::Read(b, _) => 1 + b.nodes(),
            KTerm::Join(ts) => 1 + ts.iter().map(KTerm::nodes).sum::<u64>(),
            KTerm::Hash { keys, rest, .. } => {
                1 + keys.iter().map(|(_, t)| t.nodes()).sum::<u64>() + rest.as_ref().map_or(0, |r| r.0.nodes() + r.1.nodes())
            }
            KTerm::Seq { slots, .. } => 1 + slots.iter().map(KTerm::nodes).sum::<u64>(),
            KTerm::Extend(b, _, v) | KTerm::When(b, _, v) => 1 + b.nodes() + v.nodes(),
        }
    }
}

/// A system's values as equation terms: each hold of a pass the system
/// solves becomes its unknown.
pub struct Keyer<'a> {
    unknowns: &'a HashMap<u32, u32>,
}

impl<'a> Keyer<'a> {
    pub fn new(unknowns: &'a HashMap<u32, u32>) -> Keyer<'a> {
        Keyer { unknowns }
    }

    /// A value as an equation term: closed, a constant; else the join and
    /// the wrappers operators, any other constructor holding a pass a
    /// template.
    pub fn term(&mut self, t: &InferredType) -> Result<KTerm, Unlowered> {
        use InferredType as I;
        if !t.holds_mark(NodeMark::Pass) {
            return Ok(KTerm::Value(t.clone()));
        }
        Ok(match t {
            I::Pending { .. } => self.hold(t)?,
            I::Union(arms) => KTerm::Join(arms.iter().map(|a| self.term(a)).collect::<Result<_, _>>()?),
            I::Open(x) => KTerm::join2(self.term(x)?, Const::Unknown),
            I::Hopefully(x) => KTerm::join2(self.term(x)?, Const::Hope),
            I::Optional(x) => KTerm::join2(self.term(x)?, Const::Undef),
            t => self.tmpl(t)?,
        })
    }

    /// A hold of a pass: its unknown, read through the part it holds.
    pub fn hold(&mut self, t: &InferredType) -> Result<KTerm, Unlowered> {
        let InferredType::Pending { pass, so_far, part } = t else { unreachable!("a hold is a Pending") };
        if so_far.is_some() {
            return Err(Unlowered::Copy);
        }
        let x = *self.unknowns.get(pass).ok_or(Unlowered::Foreign(*pass))?;
        Ok(match part.is_empty() {
            true => KTerm::X(x),
            false => KTerm::Read(Box::new(KTerm::X(x)), part.iter().map(read_step).collect()),
        })
    }

    /// A value holding a pass as constructor terms. A recursion holds no
    /// pass (it is settled from shapes no pass names, `any_node_marked_in`),
    /// so it is always a closed part.
    fn tmpl(&mut self, t: &InferredType) -> Result<KTerm, Unlowered> {
        with_stack_headroom(|| self.tmpl_node(t))
    }

    fn tmpl_node(&mut self, t: &InferredType) -> Result<KTerm, Unlowered> {
        use InferredType as I;
        if let I::Pending { .. } = t {
            return self.hold(t);
        }
        if !t.holds_mark(NodeMark::Pass) {
            return Ok(KTerm::Value(t.clone()));
        }
        let slot = |p: &mut Self, h: &Held| -> Result<KTerm, Unlowered> {
            let (hoped, t) = held_parts(h);
            let n = p.tmpl(t)?;
            Ok(match hoped {
                true => KTerm::join2(n, Const::Hope),
                false => n,
            })
        };
        Ok(match t {
            I::HashWithKeys { keys, rest, form } => {
                let mut ks = Vec::with_capacity(keys.len());
                for (k, h) in keys.iter() {
                    let s = match h {
                        None => KTerm::Const(Const::Unknown),
                        Some(h) => slot(self, h)?,
                    };
                    ks.push((k.clone(), s));
                }
                let rest = match rest {
                    None => None,
                    Some(r) => Some(Box::new((slot(self, &r.key)?, slot(self, &r.value)?))),
                };
                KTerm::Hash { form: u8::from(*form), keys: ks, rest }
            }
            I::Sequence(s) => {
                let slots = s.slots().iter().map(|h| slot(self, h)).collect::<Result<Vec<_>, _>>()?;
                let (rest, suffix) = layout(s.rest().len() as u32, s.suffix().len() as u32, slots.len());
                KTerm::Seq { form: u8::from(s.form), slots, rest, suffix }
            }
            I::Optional(x) => KTerm::join2(self.tmpl(x)?, Const::Undef),
            I::Hopefully(x) => KTerm::join2(self.tmpl(x)?, Const::Hope),
            I::Open(x) => KTerm::join2(self.tmpl(x)?, Const::Unknown),
            I::Union(arms) => KTerm::Join(arms.iter().map(|a| self.tmpl(a)).collect::<Result<_, _>>()?),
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
    fn check_holds(&mut self, t: &InferredType) -> Result<(), Unlowered> {
        use InferredType as I;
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
            I::Parametric(ParametricType::Instance { args, .. }) => args.iter().try_for_each(|a| self.check_holds(a)),
            I::Optional(x) | I::Open(x) | I::Hopefully(x) | I::TypeConstraintOf(Some(x)) => self.check_holds(x),
            I::Branded { base, .. } => self.check_holds(base),
            _ => Ok(()),
        })
    }
}

/// One system's lowering into the solver's store.
pub struct Lower<'s> {
    pub store: &'s mut Store,
    /// A shared list is lowered once per recursion environment: a list held
    /// in many places (an unrolled iterate) is one list here too.
    slots: HashMap<(usize, Vec<N>), Vec<Slot>>,
    keys: HashMap<(usize, Vec<N>), Vec<(String, Slot)>>,
    /// A value had no spelling (`opaque_text`): what was lowered is not
    /// the value asked about.
    pub refused: bool,
}

impl<'s> Lower<'s> {
    pub fn new(store: &'s mut Store) -> Lower<'s> {
        Lower { store, slots: HashMap::default(), keys: HashMap::default(), refused: false }
    }

    /// An equation's term, its closed parts as cells.
    pub fn term(&mut self, k: &KTerm) -> T {
        match k {
            KTerm::Value(t) => term::val(self.closed(t)),
            KTerm::Const(c) => term::val(match c {
                Const::Unknown => self.store.unknown,
                Const::Hope => self.store.hope,
                Const::Undef => self.store.undef,
                Const::NoValue => self.store.novalue,
            }),
            KTerm::X(i) => term::x(*i),
            KTerm::Read(b, st) => Rc::new(Term::Read(self.term(b), st.clone())),
            KTerm::Join(ts) => term::join(ts.iter().map(|t| self.term(t)).collect()),
            KTerm::Hash { form, keys, rest } => {
                let keys = keys.iter().map(|(k, t)| (k.clone(), self.term(t))).collect();
                let rest = rest.as_ref().map(|r| (self.term(&r.0), self.term(&r.1)));
                Rc::new(Term::Hash { form: *form, keys, rest })
            }
            KTerm::Seq { form, slots, rest, suffix } => {
                Rc::new(Term::Seq { form: *form, slots: slots.iter().map(|t| self.term(t)).collect(), rest: *rest, suffix: *suffix })
            }
            KTerm::Extend(b, p, v) => {
                let b = self.term(b);
                Rc::new(Term::Extend(b, p.clone(), self.term(v)))
            }
            KTerm::When(s, g, t) => {
                let s = self.term(s);
                Rc::new(Term::When(s, g.clone(), self.term(t)))
            }
        }
    }

    /// A closed value as a cell.
    pub fn closed(&mut self, t: &InferredType) -> N {
        self.closed_in(t, &[])
    }

    fn closed_in(&mut self, t: &InferredType, env: &[N]) -> N {
        with_stack_headroom(|| self.closed_node(t, env))
    }

    fn closed_node(&mut self, t: &InferredType, env: &[N]) -> N {
        use InferredType as I;
        match t {
            I::ClassName(c) => self.store.class(c),
            I::HashWithKeys { keys, rest, form } => {
                let ks = self.key_slots(keys, env);
                for (k, _) in &ks {
                    self.store.note_key(k);
                }
                let rest = rest.as_ref().map(|r| (self.slot(&r.key, env), self.slot(&r.value, env)));
                self.store.hash(u8::from(*form), ks, rest)
            }
            I::Sequence(s) => {
                let slots = self.seq_slots(s.slots(), env);
                self.store.note_len(slots.len());
                let (r, sf) = layout(s.rest().len() as u32, s.suffix().len() as u32, slots.len());
                self.store.seq(u8::from(s.form), slots, r, sf)
            }
            I::Optional(x) => {
                let n = self.closed_in(x, env);
                let u = self.store.undef;
                self.store.join(&[n, u])
            }
            I::Hopefully(x) => {
                let n = self.closed_in(x, env);
                let h = self.store.hope;
                self.store.join(&[n, h])
            }
            I::Open(x) => {
                let n = self.closed_in(x, env);
                let u = self.store.unknown;
                self.store.join(&[n, u])
            }
            I::Union(arms) => {
                let ns: Vec<N> = arms.iter().map(|a| self.closed_in(a, env)).collect();
                self.store.join(&ns)
            }
            I::Rec(r) => {
                // defs reach each other through RecVar: replayed, never memoised
                let start = self.store.next_node();
                let defs = r.defs();
                let holes: Vec<N> = defs.iter().map(|_| self.store.hole()).collect();
                for (i, d) in defs.iter().enumerate() {
                    let n = self.closed_in(d, &holes);
                    self.store.fill_hole(holes[i], n);
                }
                self.store.seal(start);
                match holes.get(r.root() as usize) {
                    Some(&h) => self.store.resolve(h),
                    None => self.store.bottom,
                }
            }
            I::RecVar(i) => env.get(i.get() as usize).copied().unwrap_or(self.store.unknown),
            t => match unit_name(t) {
                Some(u) => self.store.atom(u),
                None => match opaque_text(t) {
                    Some(a) => self.store.atom(&a),
                    None => {
                        self.refused = true;
                        self.store.unknown
                    }
                },
            },
        }
    }

    fn slot(&mut self, h: &Held, env: &[N]) -> Slot {
        let (hoped, t) = held_parts(h);
        let n = self.closed_in(t, env);
        Slot { n: if hoped { self.store.with_hope(n) } else { n } }
    }

    fn seq_slots(&mut self, list: &SharedSeq, env: &[N]) -> Vec<Slot> {
        let key = (list.addr(), env.to_vec());
        if let Some(s) = self.slots.get(&key) {
            return s.clone();
        }
        let s: Vec<Slot> = list.iter().map(|h| self.slot(h, env)).collect();
        self.slots.insert(key, s.clone());
        s
    }

    fn key_slots(&mut self, list: &SharedKeys, env: &[N]) -> Vec<(String, Slot)> {
        let key = (list.addr(), env.to_vec());
        if let Some(s) = self.keys.get(&key) {
            return s.clone();
        }
        let s: Vec<(String, Slot)> = list
            .iter()
            .map(|(k, h)| {
                let s = match h {
                    None => Slot { n: self.store.unknown },
                    Some(h) => self.slot(h, env),
                };
                (k.clone(), s)
            })
            .collect();
        self.keys.insert(key, s.clone());
        s
    }
}

/// Nodes `t` prints as a tree in the solver's spelling (`Ty::size`): heads,
/// slots and back-references, a shared list counted wherever it stands.
/// Linear in the value as held: a shared list is sized once.
pub fn printed_size(t: &InferredType) -> usize {
    fn go(t: &InferredType, lists: &mut HashMap<usize, usize>) -> usize {
        with_stack_headroom(|| go_node(t, lists))
    }
    fn go_node(t: &InferredType, lists: &mut HashMap<usize, usize>) -> usize {
        use InferredType as I;
        let held = |h: &Held, lists: &mut HashMap<usize, usize>| {
            let (hoped, t) = held_parts(h);
            usize::from(hoped) + go(t, lists)
        };
        1 + match t {
            I::HashWithKeys { keys, rest, .. } => {
                let ks = match lists.get(&keys.addr()) {
                    Some(n) => *n,
                    None => {
                        let n: usize = keys.iter().filter_map(|(_, h)| h.as_ref()).map(|h| held(h, lists)).fold(0, usize::saturating_add);
                        lists.insert(keys.addr(), n);
                        n
                    }
                };
                ks.saturating_add(rest.as_ref().map_or(0, |r| held(&r.key, lists).saturating_add(held(&r.value, lists))))
            }
            I::Sequence(s) => match lists.get(&s.slots().addr()) {
                Some(n) => *n,
                None => {
                    let n = s.slots().iter().map(|h| held(h, lists)).fold(0, usize::saturating_add);
                    lists.insert(s.slots().addr(), n);
                    n
                }
            },
            I::Optional(x) | I::Hopefully(x) | I::Open(x) => go(x, lists),
            I::Union(arms) => arms.iter().map(|a| go(a, lists)).fold(0, usize::saturating_add),
            I::Rec(r) => match lists.get(&r.defs().addr()) {
                Some(n) => *n,
                None => {
                    let n = r.defs().iter().map(|d| go(d, lists)).fold(0, usize::saturating_add);
                    lists.insert(r.defs().addr(), n);
                    n
                }
            },
            _ => 0,
        }
    }
    go(t, &mut HashMap::default())
}

/// A sequence's layout as the solver reads one: past its slots is exact.
fn layout(rest: u32, suffix: u32, len: usize) -> (u32, u32) {
    if rest > 0 && (rest + suffix) as usize <= len {
        (rest, suffix)
    } else {
        (0, 0)
    }
}

/// A slot's term and whether it is hoped for (a `Hopefully` term counts
/// as one, as the wire spells both alike).
fn held_parts(h: &Held) -> (bool, &InferredType) {
    match (h.is_hoped(), h.term()) {
        (true, t) => (true, t),
        (false, InferredType::Hopefully(x)) => (true, x),
        (false, t) => (false, t),
    }
}

fn read_step(r: &Read) -> Step {
    match r {
        Read::Key(k) => Step::EKey(k.clone()),
        Read::RestKey => Step::ERestKey,
        Read::RestValue => Step::ERestValue,
        Read::Slot(form, at) => Step::ESlot(
            u8::from(*form),
            match *at {
                super::recursion::SlotAt::Prefix(i) => SlotAt::Prefix(i),
                super::recursion::SlotAt::Rest { at, of } => SlotAt::Rest { at, of },
                super::recursion::SlotAt::Suffix { at, of } => SlotAt::Suffix { at, of },
            },
        ),
    }
}

/// The variants that are their name alone.
fn unit_name(t: &InferredType) -> Option<&'static str> {
    use InferredType as I;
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

/// A variant the solver holds as an atom, named by its whole serde form
/// with its shared lists written out, so two equal values name one atom.
// TODO(typed-opaque-atoms): an atom carries a typed value with a cached
// sort key instead of text the solver parses back (`graph.rs`
// `constructed`, `ref_tag`, `is_lazy`). Owner: the unification stack.
/// `None` where the value has no serde form here (a lazy right side
/// outside a query).
pub fn opaque_text(t: &InferredType) -> Option<String> {
    use crate::model::witnesses::solver::ty;
    serde_json::to_value(t).ok().and_then(|v| ty::expand_shared(&v).ok()).map(|v| v.to_string())
}

/// An engine write's hop as the solver lays it, and whether the solver has
/// a hop of its own for it: one it has none for is laid as a write of
/// anything (`Hop::Other`).
// TODO(solver-write-hops): spell `AnyEntry`, `Extend`, `Merge`, `Reorder`
// and `Default` in `graph.rs` `Hop` (as the registry's `extend_in_place`
// lays them) so the solver's systems lay them exactly too. Owner: the
// solver port thread.
pub fn write_hop(h: &super::WriteKey) -> (Hop, bool) {
    use super::WriteKey as W;
    let hop = match h {
        W::Hash(k) => Hop::Hash(k.clone()),
        W::Index(i) => Hop::Index(i64::from(*i)),
        W::Admits(n) => Hop::Admits(needs(n)),
        W::AnyKey => Hop::AnyKey,
        W::AnyIndex => Hop::AnyIndex,
        W::Unknown => Hop::Unknown,
        W::Append => Hop::Append,
        W::Prepend => Hop::Prepend,
        W::Shift => Hop::Shift,
        W::Pop => Hop::Pop,
        W::Insert => Hop::Insert,
        W::Clear => Hop::Clear,
        W::Remove => Hop::Remove,
        W::AnyEntry | W::Extend | W::Merge | W::Reorder | W::Default(_) => return (Hop::Other(format!("{h:?}")), false),
    };
    (hop, true)
}

/// An engine projection step as the solver reads it.
pub fn projection_step(s: &crate::model::witnesses::ProjectionStep) -> PStep {
    use crate::model::witnesses::{ProjectionStep as P, ScalarUse, Use};
    match s {
        P::HashKey(k) => PStep::HashKey(k.clone()),
        P::ArrayIndex(i) => PStep::ArrayIndex(i64::from(*i)),
        P::Slot(i) => PStep::Slot(*i),
        P::Admits(Use::Scalar(u)) => PStep::Scalar(
            match u {
                ScalarUse::String => "String",
                ScalarUse::Numeric => "Numeric",
                ScalarUse::Regexp => "Regexp",
            }
            .into(),
        ),
        P::Admits(Use::Ref(n)) => PStep::Admits(needs(n)),
        P::Deref { hash } => PStep::Deref(*hash),
        P::List(op) => PStep::List(*op),
        // TODO(typed-opaque-atoms): the step carries its own fields, and the
        // solver asks the engine for the tag instead of parsing them back
        // (`graph.rs` `ref_tag`). Owner: the unification stack.
        P::RefTag { .. } => PStep::RefTag(serde_json::to_string(s).unwrap_or_default()),
        P::Element => PStep::Element,
        P::Values => PStep::Values,
        P::Defined => PStep::Defined,
        P::Constructed => PStep::Constructed,
        P::ValueHop { .. } | P::Key | P::ParamOf { .. } | P::ConstrainedInner | P::Tail(_) | P::ElementOrKey | P::Splice => PStep::Other(format!("{s:?}")),
    }
}

fn needs(n: &crate::model::witnesses::UseNeeds) -> Needs {
    use crate::model::witnesses::{RefRep, UndefAtUse};
    Needs {
        rep: match n.rep {
            RefRep::Hash => NeedRep::Hash,
            RefRep::Array => NeedRep::Array,
            RefRep::Code => NeedRep::Code,
        },
        strings: n.strings,
        undef: match n.undef {
            UndefAtUse::Vivifies => NeedUndef::Vivifies,
            UndefAtUse::Stays => NeedUndef::Stays,
            UndefAtUse::Fails => NeedUndef::Fails,
        },
        objects: n.objects,
    }
}
