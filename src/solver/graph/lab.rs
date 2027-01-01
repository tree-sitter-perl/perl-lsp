//! The store read and compared from outside a solve: what the law tests and
//! the lab documents (`ir`) hand in as TYPEs and wire JSON, and the order
//! by meaning they check answers with. Built only with the tests.

use super::*;
use crate::solver::ty::Ty;

/// Rules for a solve that holds no engine values (a lab document, a law):
/// it builds nothing on an atom, spells no tag, and reads no spelling.
pub struct NoRules;

impl EngineRules for NoRules {
    fn new_object(&self, _: &crate::solver::ty::OpaqueValue) -> Option<(Vec<Made>, bool)> {
        None
    }
    fn invocants(&self, _: &crate::solver::ty::OpaqueValue) -> Option<(Vec<Made>, bool)> {
        None
    }
    fn ref_tag(&self, _: &[TagArm<'_>], _: bool, _: bool, _: bool, _: &crate::solver::ty::Opaque) -> Option<crate::solver::ty::Opaque> {
        None
    }
    fn tag(&self, _: &crate::solver::ty::OpaqueValue) -> Option<TagFacts> {
        None
    }
    fn tags_joined(&self, _: &crate::solver::ty::OpaqueValue, _: &crate::solver::ty::OpaqueValue) -> Option<crate::solver::ty::Opaque> {
        None
    }
    fn code_ref(&self) -> crate::solver::ty::Opaque {
        crate::solver::ty::Opaque::spelled("CodeRef".into())
    }
    fn kind(&self, _: &crate::solver::ty::OpaqueValue) -> WholeKind {
        WholeKind::Other
    }
    fn invocant_class(&self, _: &crate::solver::ty::OpaqueValue) -> Option<String> {
        None
    }
    fn names_invocant_of(&self, _: &crate::solver::ty::OpaqueValue, _: &str) -> bool {
        false
    }
    fn is_lazy(&self, _: &crate::solver::ty::OpaqueValue) -> bool {
        false
    }
    fn lazy_past(&self, _: &crate::solver::ty::OpaqueValue, _: crate::solver::graph::LazyUse) -> Option<crate::solver::ty::Opaque> {
        None
    }
    fn read_spelled(&self, _: &str) -> Option<crate::solver::ty::OpaqueValue> {
        None
    }
    fn objects_of(&self, _: &crate::solver::ty::OpaqueValue) -> Vec<crate::solver::object::ObjectOf> {
        Vec::new()
    }
    fn says_its_class(&self, _: &crate::solver::ty::OpaqueValue) -> bool {
        false
    }
    fn is_placeholder(&self, _: &crate::solver::ty::OpaqueValue) -> bool {
        false
    }

    fn text_of(&self, _: &crate::solver::ty::OpaqueValue) -> Option<String> {
        None
    }

    fn text(&self, _: &str) -> Option<crate::solver::ty::Opaque> {
        None
    }
    fn may_be_text(&self, _: &crate::solver::ty::OpaqueValue, _: &crate::solver::value::join::Texts) -> bool {
        true
    }
}

impl Abs {
    pub fn le(self, o: Abs) -> bool {
        (!self.absent() || o.absent()) && (!self.undef() || o.undef())
    }
}

/// `Store::from_wire`'s shared-list state: per outermost shared list its
/// numbered `Def`s, and each `Ref`'d list converted once per environment.
struct Wire<'a> {
    tables: Vec<Vec<&'a serde_json::Value>>,
    memo: HashMap<(usize, u64, Vec<N>, WireKind), WireConv>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum WireKind {
    Tys,
    Slots,
    Keys,
}

#[derive(Clone)]
enum WireConv {
    Tys(Vec<N>),
    Slots(Vec<Slot>),
    Keys(Vec<(String, Slot)>),
}

impl Store {
    pub fn new(engine: &'static dyn EngineRules) -> Store {
        Store::with_config(SolveConfig::new(engine))
    }

    /// The value of `n` once everything made so far is settled (laws, `le`,
    /// the printer).
    pub fn force(&mut self, n: N) -> Val {
        crate::util::stack::with_stack_headroom(|| self.force_node(n))
    }

    fn force_node(&mut self, n: N) -> Val {
        self.settle();
        self.core.val(&self.vals, n)
    }

    /// Force everything the roots reach, widen, drop bottoms (constructors
    /// are strict in an unsolved bottom), move a slot's hope onto the slot,
    /// minimise (bisimulation), and write each root as a TYPE.
    pub fn finalize(&mut self, roots: &[N]) -> Vec<Option<Ty>> {
        let (rep, cls, never_roots) = self.minimised(roots, true);
        let w = Writer::new(&rep, self.cfg.print_budget, &self.opaque);
        let mut cut = vec![];
        let out: Vec<Option<Ty>> = cls
            .iter()
            .zip(never_roots)
            .enumerate()
            .map(|(i, (&c, never))| {
                let t = w.top(c).or_else(|| never.then(|| Ty::Unit("Never".into())));
                if w.cut.get() {
                    cut.push(i);
                }
                t
            })
            .collect();
        self.stats.print_cut += cut.len() as u64;
        self.stats.cut_roots.extend(cut);
        out
    }

    /// The kinds of a value (Top: past every count). A join never lowers it
    /// (law "kinds monotone"), which the Top cap's associativity rests on.
    pub fn kinds(&mut self, n: N) -> usize {
        let v = self.force(n);
        if v.top { usize::MAX } else { self.core.kinds_of(&v.arms) }
    }
}

impl Core {
    /// A value held whole: its atom, its value kept by its spelling. A lab
    /// document's atom, which has only its spelling, is read by the rules.
    pub fn opaque(&mut self, o: &crate::solver::ty::Opaque) -> N {
        self.keep_opaque(o);
        self.atom(&o.text)
    }

    /// A hash over slots whose values exist (a write's result, a constant),
    /// one the code made where it has no rest.
    pub fn hash(&mut self, form: u8, keys: Vec<(String, Slot)>, rest: Option<(Slot, Slot)>) -> N {
        let made = rest.is_none();
        let arm = Self::hash_arm(form, keys.into_iter().map(|(k, s)| (k.into(), s)).collect(), rest, made);
        self.done(Val { arms: Arms::one(arm), ..Val::default() })
    }

    /// A list over slots whose values exist, one the code made where its
    /// length is known.
    pub fn seq(&mut self, form: u8, slots: Vec<Slot>, rest: u32) -> N {
        let arm = Arm::seq(form, slots, rest, rest == 0);
        let arm = self.cut_open(arm);
        self.done(Val { arms: Arms::one(arm), ..Val::default() })
    }

    pub fn from_ty(&mut self, t: &Ty) -> N {
        self.from_ty_in(t, &[])
    }

    fn from_ty_in(&mut self, t: &Ty, env: &[N]) -> N {
        match t {
            Ty::Unit(u) => self.atom(u),
            // a method invocant (`FirstParam`) stays itself: which class it
            // is is the asker's to settle (`registry::settle_self`), and
            // a frame keyed by its receiver's class hands it on unsettled
            Ty::Other(o) => self.opaque(o),
            Ty::Class(c) => self.object(c),
            Ty::Object { on, inside } => {
                let on = match &**on {
                    Ty::Other(o) => {
                        self.opaque(o);
                        On::Whole(o.text.as_str().into())
                    }
                    Ty::Class(c) => On::Class(c.named(|c| Name::from(c))),
                    on => unreachable!("an object of no class: {on}"),
                };
                let inside = self.slot_of(inside, env);
                self.object_holding(on, inside)
            }
            Ty::Hash { form, keys, rest, made } => {
                for (k, _) in keys {
                    self.note_key(k);
                }
                let keys: Vec<(String, Slot)> = keys
                    .iter()
                    .map(|(k, v)| {
                        let s = match v {
                            None => Slot { n: self.unknown },
                            Some(v) => self.slot_of(v, env),
                        };
                        (k.clone(), s)
                    })
                    .collect();
                let rest = rest.as_ref().map(|(k, v)| (self.slot_of(k, env), self.slot_of(v, env)));
                let arm = Self::hash_arm(*form, keys.into_iter().map(|(k, s)| (k.into(), s)).collect(), rest, *made);
                self.done(Val { arms: Arms::one(arm), ..Val::default() })
            }
            Ty::Seq { form, slots, rest, made } => {
                self.note_len(slots.len());
                let slots = slots.iter().map(|s| self.slot_of(s, env)).collect();
                let arm = self.cut_open(Arm::seq(*form, slots, *rest, *made));
                self.done(Val { arms: Arms::one(arm), ..Val::default() })
            }
            Ty::Optional(x) => {
                let n = self.from_ty_in(x, env);
                let u = self.undef;
                self.join(&[n, u])
            }
            Ty::Hopefully(x) => {
                let n = self.from_ty_in(x, env);
                let h = self.hope;
                self.join(&[n, h])
            }
            Ty::Open(x, by) => {
                let n = self.from_ty_in(x, env);
                let u = self.beside(*by);
                self.join(&[n, u])
            }
            Ty::Union(xs) => {
                let ns: Vec<N> = xs.iter().map(|x| self.from_ty_in(x, env)).collect();
                self.join(&ns)
            }
            Ty::Rec { defs, root, .. } => {
                let key = (defs.clone(), env.to_vec());
                let holes = match self.rec_memo.get(&key) {
                    Some(holes) => holes.clone(),
                    None => {
                        let start = self.ops.len() as N;
                        let holes: Vec<N> = defs.iter().map(|_| self.hole()).collect();
                        for (i, d) in defs.iter().enumerate() {
                            let n = self.from_ty_in(d, &holes);
                            self.fill_hole(holes[i], n);
                        }
                        self.seal(start);
                        self.rec_memo.insert(key, holes.clone());
                        holes
                    }
                };
                holes.get(*root as usize).map(|&h| self.resolve(h)).unwrap_or(self.bottom)
            }
            Ty::Back(i) => env.get(*i as usize).copied().unwrap_or(self.unknown),
        }
    }

    fn slot_of(&mut self, t: &Ty, env: &[N]) -> Slot {
        match t {
            Ty::Hopefully(x) => {
                let n = self.from_ty_in(x, env);
                Slot { n: self.with_hope(n) }
            }
            _ => Slot { n: self.from_ty_in(t, env) },
        }
    }

    /// `from_ty` straight off the engine's wire JSON, its shared lists
    /// (`{"Def": [..]}` / `{"Ref": n}`) kept shared: a list named by a `Ref`
    /// is converted once per recursion environment. `Ty::parse` expands
    /// them first, and an unrolled iterate expands to thousands of times
    /// its printed size (a 14 MB answer past 4 GB in `le`).
    pub fn from_wire(&mut self, v: &serde_json::Value) -> N {
        let mut w = Wire { tables: vec![], memo: HashMap::default() };
        self.wire_ty(v, &[], &mut w, 0)
    }

    fn wire_ty<'a>(&mut self, v: &'a serde_json::Value, env: &[N], w: &mut Wire<'a>, depth: u32) -> N {
        use serde_json::Value;
        let Value::Object(m) = v else {
            return match crate::solver::ty::Ty::from_json(v) {
                Ok(t) => self.from_ty_in(&t, env),
                Err(_) => self.unknown,
            };
        };
        if m.len() != 1 {
            return self.from_ty_in(&Ty::Other(crate::solver::ty::Opaque::spelled(v.to_string())), env);
        }
        let (k, x) = m.iter().next().unwrap();
        match k.as_str() {
            "HashWithKeys" => {
                let form = x["form"].as_u64().unwrap_or(0) as u8;
                let keys: Vec<(String, Slot)> = match self.wire_list(&x["keys"], env, w, depth, WireKind::Keys) {
                    WireConv::Keys(k) => k,
                    _ => unreachable!(),
                };
                for (k, _) in &keys {
                    self.note_key(k);
                }
                let rest = match &x["rest"] {
                    Value::Null => None,
                    r => {
                        let a = self.wire_slot(&r["key"], env, w, depth);
                        let b = self.wire_slot(&r["value"], env, w, depth);
                        Some((a, b))
                    }
                };
                self.hash(form, keys, rest)
            }
            "Sequence" => {
                let form = x["form"].as_u64().unwrap_or(0) as u8;
                let slots: Vec<Slot> = match self.wire_list(&x["slots"], env, w, depth, WireKind::Slots) {
                    WireConv::Slots(s) => s,
                    _ => unreachable!(),
                };
                self.note_len(slots.len());
                let rest = crate::solver::ty::rest_of(x, slots.len()).expect("a list on the wire");
                self.seq(form, slots, rest)
            }
            "Open" => {
                let (known, by) = crate::solver::ty::beside(x);
                let n = self.wire_ty(known, env, w, depth);
                let u = self.beside(by);
                self.join(&[n, u])
            }
            "Optional" | "Hopefully" => {
                let n = self.wire_ty(x, env, w, depth);
                let o = match k.as_str() {
                    "Optional" => self.undef,
                    _ => self.hope,
                };
                self.join(&[n, o])
            }
            "Union" => {
                let ns: Vec<N> = match self.wire_list(x, env, w, depth, WireKind::Tys) {
                    WireConv::Tys(n) => n,
                    _ => unreachable!(),
                };
                self.join(&ns)
            }
            "Rec" => {
                // defs reach each other through RecVar: replayed, never memoised
                let start = self.ops.len() as N;
                let items = self.wire_items(&x["defs"], w, depth);
                let holes: Vec<N> = items.iter().map(|_| self.hole()).collect();
                for (i, (d, dd)) in items.iter().enumerate() {
                    let n = self.wire_ty(d, &holes, w, *dd);
                    self.fill_hole(holes[i], n);
                }
                self.seal(start);
                holes.get(x["root"].as_u64().unwrap_or(0) as usize).map(|&h| self.resolve(h)).unwrap_or(self.bottom)
            }
            "RecVar" => env.get(x.as_u64().unwrap_or(0) as usize).copied().unwrap_or(self.unknown),
            // an opaque variant compares by its expanded JSON, as `Ty::parse` makes it
            _ => match crate::solver::ty::Ty::parse(v).or_else(|_| crate::solver::ty::Ty::from_json(v)) {
                Ok(t) => self.from_ty_in(&t, env),
                Err(_) => self.unknown,
            },
        }
    }

    fn wire_slot<'a>(&mut self, v: &'a serde_json::Value, env: &[N], w: &mut Wire<'a>, depth: u32) -> Slot {
        match v.as_object().filter(|m| m.len() == 1).and_then(|m| m.get("Hopefully")) {
            Some(x) => {
                let n = self.wire_ty(x, env, w, depth);
                Slot { n: self.with_hope(n) }
            }
            None => Slot { n: self.wire_ty(v, env, w, depth) },
        }
    }

    /// A list's items, each with the shared depth it is read at. A `Def`
    /// starts a table at depth 0 and is numbered (post-order) inside one;
    /// a `Ref` replays the list it names without numbering it again.
    fn wire_items<'a>(&mut self, v: &'a serde_json::Value, w: &mut Wire<'a>, depth: u32) -> Vec<(&'a serde_json::Value, u32)> {
        if let Some(m) = v.as_object().filter(|m| m.len() == 1) {
            if let Some(serde_json::Value::Array(a)) = m.get("Def") {
                // an outermost shared list numbers every Def inside it once,
                // post-order (as the expander does); conversion never numbers
                if depth == 0 {
                    w.tables.push(vec![]);
                    for x in a {
                        self.wire_number(x, w);
                    }
                }
                return a.iter().map(|x| (x, depth + 1)).collect();
            }
            if let Some(n) = m.get("Ref").and_then(|n| n.as_u64()) {
                let d = w.tables.last().and_then(|t| t.get(n as usize)).copied().expect("a shared Ref after its Def");
                let a = d["Def"].as_array().unwrap();
                return a.iter().map(|x| (x, depth.max(1))).collect();
            }
        }
        v.as_array().map(|a| a.iter().map(|x| (x, depth)).collect()).unwrap_or_default()
    }

    /// Number every `Def` below `v` (post-order) without converting it.
    fn wire_number<'a>(&mut self, v: &'a serde_json::Value, w: &mut Wire<'a>) {
        use serde_json::Value;
        match v {
            Value::Object(m) if m.len() == 1 && m.get("Def").is_some_and(|d| d.is_array()) => {
                for x in m["Def"].as_array().unwrap() {
                    self.wire_number(x, w);
                }
                w.tables.last_mut().unwrap().push(v);
            }
            Value::Object(m) => m.values().for_each(|x| self.wire_number(x, w)),
            Value::Array(a) => a.iter().for_each(|x| self.wire_number(x, w)),
            _ => {}
        }
    }

    fn wire_list<'a>(&mut self, v: &'a serde_json::Value, env: &[N], w: &mut Wire<'a>, depth: u32, kind: WireKind) -> WireConv {
        let memo_key = v.as_object().and_then(|m| m.get("Ref")).and_then(|n| n.as_u64()).map(|n| (w.tables.len(), n, env.to_vec(), kind));
        if let Some(c) = memo_key.as_ref().and_then(|k| w.memo.get(k)) {
            return c.clone();
        }
        let items = self.wire_items(v, w, depth);
        let conv = match kind {
            WireKind::Tys => WireConv::Tys(items.iter().map(|(x, d)| self.wire_ty(x, env, w, *d)).collect()),
            WireKind::Slots => WireConv::Slots(items.iter().map(|(x, d)| self.wire_slot(x, env, w, *d)).collect()),
            WireKind::Keys => WireConv::Keys(
                items
                    .iter()
                    .map(|(kv, d)| {
                        let kv = kv.as_array().expect("a key pair");
                        let name = kv[0].as_str().unwrap_or_default().to_string();
                        let s = if kv[1].is_null() { Slot { n: self.unknown } } else { self.wire_slot(&kv[1], env, w, *d) };
                        (name, s)
                    })
                    .collect(),
            ),
        };
        if let Some(k) = memo_key {
            w.memo.insert(k, conv.clone());
        }
        conv
    }
}

// ---------- meaning order ----------

/// The pairs `le` assumes, with a trail to take back a failed branch.
#[derive(Default)]
struct Assumed {
    set: HashSet<(N, N)>,
    trail: Vec<(N, N)>,
}

impl Assumed {
    fn insert(&mut self, p: (N, N)) -> bool {
        let fresh = self.set.insert(p);
        if fresh {
            self.trail.push(p);
        }
        fresh
    }
    fn mark(&self) -> usize {
        self.trail.len()
    }
    fn undo(&mut self, mark: usize) {
        for p in self.trail.drain(mark..) {
            self.set.remove(&p);
        }
    }
}

impl Store {
    /// `a <= b` by what the values mean: every value `a` denotes is one `b`
    /// denotes. Coinductive (a pair met again is assumed to hold). Sound,
    /// not complete: an arm of `a` must sit under ONE arm of `b`, so a
    /// list covered only by a union of lists reads as not below.
    pub fn le(&mut self, a: N, b: N) -> bool {
        self.settle();
        let mut assumed = Assumed::default();
        self.le_in(a, b, &mut assumed)
    }

    /// The value of `n` as the table holds it now (no settling).
    pub(crate) fn peek(&self, n: N) -> Val {
        self.core.val(&self.vals, n)
    }

    /// A pair is assumed while its own comparison runs (coinduction); when a
    /// comparison fails, everything assumed under it is taken back, so a
    /// failed branch never vouches for a later one.
    fn le_in(&mut self, a: N, b: N, assumed: &mut Assumed) -> bool {
        self.le_at(a, b, false, assumed)
    }

    /// `le_in`, with `a`'s absence free when `absent_ok`: a key that a rest
    /// covers may be missing (the rest admits no key at all).
    fn le_at(&mut self, a: N, b: N, absent_ok: bool, assumed: &mut Assumed) -> bool {
        let mark = assumed.mark();
        let ok = self.le_in0(a, b, absent_ok, assumed);
        if !ok {
            assumed.undo(mark);
        }
        ok
    }

    fn le_in0(&mut self, a: N, b: N, absent_ok: bool, assumed: &mut Assumed) -> bool {
        let (a, b) = (self.resolve(a), self.resolve(b));
        // the pair assumed is the question asked: absent_ok is part of it
        if a == b || !assumed.insert((a, b | (absent_ok as N) << 31)) {
            return true;
        }
        let va = self.peek(a);
        let vb = self.peek(b);
        // top holds every arm and undef, never absence it does not say
        if vb.top {
            let need = va.abs.without_undef();
            let need = if absent_ok { need.without_absent() } else { need };
            return need.le(vb.abs);
        }
        if va.top {
            return false;
        }
        let b_any = vb.open.is_some() || vb.arms.iter().any(|x| matches!(x, Arm::Atom(s) if s == "Unknown"));
        if va.open.is_some() && !b_any {
            return false;
        }
        // an open value holds undef (never absence)
        let need = if vb.open.is_some() { va.abs.without_undef() } else { va.abs };
        let need = if absent_ok { need.without_absent() } else { need };
        if !need.le(vb.abs) {
            return false;
        }
        for x in &va.arms {
            if b_any {
                continue;
            }
            let ok = vb.arms.iter().any(|y| {
                let mark = assumed.mark();
                let ok = self.arm_le(x, y, assumed);
                if !ok {
                    assumed.undo(mark);
                }
                ok
            });
            if !ok {
                return false;
            }
        }
        true
    }

    fn slot_le(&mut self, a: Slot, b: Slot, assumed: &mut Assumed) -> bool {
        self.le_in(a.n, b.n, assumed)
    }

    fn arm_le(&mut self, x: &Arm, y: &Arm, assumed: &mut Assumed) -> bool {
        // where a list is a map, a list sits where the map its positions
        // make does (the join's own absorption, read as order)
        if self.cfg.rules.list_into_map && is_map(y) && is_list(x) {
            if let Some(keyed) = self.list_as_map(x) {
                return self.arm_le(&keyed, y, assumed);
            }
        }
        match (x, y) {
            _ if x == y => true,
            // of one class, the one whose inside sits where the other's does
            (Arm::Object { on: a, inside: i }, Arm::Object { on: b, inside: j }) => a == b && self.slot_le(*i, *j, assumed),
            (Arm::Object { .. }, y @ (Arm::Atom(_) | Arm::Class(_))) => *x.bare() == *y,
            (Arm::Atom(_) | Arm::Class(_), Arm::Atom(_) | Arm::Class(_)) => self.name_under(x, y),
            // the join's own absorptions, read as order: a bare container is
            // the one it spells. A class and a hash overlap, neither under
            // the other (an object may be no hash, a hash ref any class's)
            (Arm::Atom(_), Arm::Hash { .. } | Arm::Seq { .. }) => match self.spelled_out(x) {
                Some(any) => self.arm_le(&any, y, assumed),
                None => false,
            },
            (Arm::Hash { .. } | Arm::Seq { .. }, Arm::Atom(_)) => match self.spelled_out(y) {
                Some(any) => self.arm_le(x, &any, assumed),
                None => false,
            },
            (Arm::Hash { form: fa, keys: ka, rest: ra, made: ma }, Arm::Hash { form: fb, keys: kb, rest: rb, made: mb }) => {
                if fa != fb || ma < mb {
                    return false;
                }
                for (k, s) in ka {
                    match kb.iter().find(|(k2, _)| k2 == k) {
                        Some((_, t)) => {
                            if !self.slot_le(*s, *t, assumed) {
                                return false;
                            }
                        }
                        None => match rb {
                            Some((_, rv)) => {
                                if !self.le_at(s.n, rv.n, true, assumed) {
                                    return false;
                                }
                            }
                            None => return false,
                        },
                    }
                }
                // a key only `b` names is one `a` may lack, and where `a` has
                // a rest the key may be there holding the rest's value
                for (k, t) in kb {
                    if ka.iter().any(|(k2, _)| k2 == k) {
                        continue;
                    }
                    if !self.peek(t.n).abs.absent() {
                        return false;
                    }
                    if let Some((_, av)) = ra {
                        if !self.le_at(av.n, t.n, true, assumed) {
                            return false;
                        }
                    }
                }
                match (ra, rb) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some((ak, av)), Some((bk, bv))) => self.le_in(ak.n, bk.n, assumed) && self.le_in(av.n, bv.n, assumed),
                }
            }
            (Arm::Seq { form: fa, slots: sa, rest: ra, made: ma, .. }, Arm::Seq { form: fb, slots: sb, rest: rb, made: mb, .. }) => {
                fa == fb && ma >= mb && self.seq_le((sa, *ra as usize), (sb, *rb as usize), assumed)
            }
            _ => false,
        }
    }

    /// Inclusion of `P G*` slot languages: walk `a`'s automaton against
    /// the set of `b` states it may be in.
    fn seq_le(&mut self, a: (&[Slot], usize), b: (&[Slot], usize), assumed: &mut Assumed) -> bool {
        use crate::solver::HashSet;
        // state = index of the next slot; closure adds the skip of an empty group
        let close = |l: (&[Slot], usize), q: usize| -> Vec<usize> {
            let (s, g) = l;
            let p = s.len() - g;
            if g > 0 && q == p { vec![q, s.len()] } else { vec![q] }
        };
        let step = |l: (&[Slot], usize), q: usize| -> usize {
            let (s, g) = l;
            let p = s.len() - g;
            if g > 0 && q == s.len() - 1 { p } else { q + 1 }
        };
        let start_b: BTreeSet<usize> = close(b, 0).into_iter().collect();
        let mut seen: HashSet<(usize, BTreeSet<usize>)> = HashSet::default();
        let mut todo: Vec<(usize, BTreeSet<usize>)> = close(a, 0).into_iter().map(|q| (q, start_b.clone())).collect();
        while let Some((qa, set)) = todo.pop() {
            if !seen.insert((qa, set.clone())) {
                continue;
            }
            if set.is_empty() {
                return false;
            }
            if qa == a.0.len() {
                if !set.contains(&b.0.len()) {
                    return false;
                }
                continue;
            }
            let e = a.0[qa];
            let mut next = BTreeSet::new();
            for &qb in &set {
                if qb < b.0.len() {
                    let mark = assumed.mark();
                    if self.slot_le(e, b.0[qb], assumed) {
                        next.extend(close(b, step(b, qb)));
                    } else {
                        assumed.undo(mark);
                    }
                }
            }
            for qa2 in close(a, step(a, qa)) {
                todo.push((qa2, next.clone()));
            }
        }
        true
    }
}

/// The TYPE a node spells, telling the absorbing top (`Top`) from an open
/// value of nothing known, which the laws need and a value does not say.
impl Writer<'_> {
    pub(crate) fn top(&self, c: usize) -> Option<Ty> {
        let v = &self.g[c];
        if v.is_bottom() {
            return None;
        }
        self.left.set(self.budget);
        self.cut.set(false);
        Some(self.head(c, None))
    }

    /// The member of `w`'s recursion its defs are read from: the one whose
    /// reading (the recursion rooted there, defs in `defs_from` order) is
    /// least. A minimised graph's members are unlike trees, so no two
    /// readings tie, and the def order depends on the recursion alone,
    /// never on the slot a read entered it by: every slot into it holds
    /// the same defs, and unfolding one gives the one another reads.
    fn least_entry(&self, w: usize) -> usize {
        let members = self.members_of(w);
        if members.at.len() < 2 {
            return w;
        }
        // readings are keys, not output: each reads on a budget of its own
        // (what is past it reads alike from every member), and charges
        // none of the print's
        let (left, cut) = (self.left.get(), self.cut.get());
        // Only a member whose own head reads least (its slots into the
        // recursion read alike) can start the least reading: a long cycle
        // of unlike shapes has one, and its reading is the only one taken.
        let local: Vec<(Ty, usize)> = members
            .at
            .iter()
            .map(|&m| {
                self.left.set(self.budget);
                (erase_backs(self.head(m, Some(&members))), m)
            })
            .collect();
        let least_local = local.iter().map(|(k, _)| k).min().cloned().expect("a recursion has members");
        let starts: Vec<usize> = local.into_iter().filter(|(k, _)| *k == least_local).map(|(_, m)| m).collect();
        let least = starts
            .iter()
            .map(|&m| {
                self.left.set(self.budget);
                let defs = self.defs_from(m);
                let key: Vec<Ty> = defs.at.iter().map(|&d| self.head(d, Some(&defs))).collect();
                (key, m)
            })
            .min()
            .map(|(_, m)| m)
            .expect("a recursion has members");
        self.left.set(left);
        self.cut.set(cut);
        least
    }

    pub(crate) fn slot(&self, s: Slot, ctx: Option<&DefOrder>) -> Ty {
        let (w, hoped) = (self.base[s.n as usize], self.base[s.n as usize] != s.n as usize);
        let back = ctx.and_then(|d| d.of.get(&w));
        // A head charges itself, so only a slot that prints a node of its
        // own is charged here: one node costs one, as `printed_size` counts.
        if back.is_some() || self.cyclic[w] {
            if self.left.get() == 0 {
                return self.past_budget(s.n as usize);
            }
            self.left.set(self.left.get() - 1);
        }
        let hope = |t: Ty| if hoped { Ty::Hopefully(Box::new(t)) } else { t };
        let t = if let Some(&at) = back {
            hope(Ty::Back(at))
        } else if self.cyclic[w] {
            // one def order per recursion, from where the read first met it,
            // so every slot into it holds the same recursion re-rooted
            let first = self.entered.borrow().get(&self.scc[w]).cloned();
            let defs = first.unwrap_or_else(|| {
                let defs = std::rc::Rc::new(self.defs_from(self.least_entry(w)));
                self.entered.borrow_mut().insert(self.scc[w], defs.clone());
                defs
            });
            let root = defs.of[&w];
            if defs.at.len() > self.left.get() {
                self.left.set(0);
                return self.past_budget(s.n as usize);
            }
            let tys = defs.at.iter().map(|&d| self.head(d, Some(&defs))).collect();
            hope(Ty::Rec { defs: tys, root })
        } else {
            self.head(s.n as usize, None)
        };
        t
    }

    /// The node `c` where the print stops: nothing of its value, and still
    /// whether it may be missing. A key that may be absent, read as one that
    /// is there, would claim more than the value it stands for.
    fn past_budget(&self, c: usize) -> Ty {
        self.cut.set(true);
        let t = Ty::Unit("Unknown".into());
        if self.may_be_missing(c) { Ty::Hopefully(Box::new(t)) } else { t }
    }

    fn head(&self, c: usize, ctx: Option<&DefOrder>) -> Ty {
        if self.left.get() == 0 {
            return self.past_budget(c);
        }
        self.left.set(self.left.get() - 1);
        let v = &self.g[c];
        let mut arms: Vec<Ty> = v.arms.iter().map(|a| self.arm(a, ctx)).collect();
        arms.sort();
        arms.dedup();
        let inner = match arms.len() {
            0 => None,
            1 => arms.pop(),
            _ => Some(Ty::Union(arms)),
        };
        // undef first, absence around it: every flag is written
        let t = match (v.open, v.abs.undef(), inner) {
            (Some(_), _, None) if v.top => Ty::Unit("Top".into()),
            (Some(_), _, None) => Ty::Unit("Unknown".into()),
            (Some(by), true, Some(t)) => Ty::Open(Box::new(Ty::Optional(Box::new(t))), by),
            (Some(by), false, Some(t)) => Ty::Open(Box::new(t), by),
            (None, true, None) => Ty::Unit("Undef".into()),
            (None, true, Some(t)) => Ty::Optional(Box::new(t)),
            (None, false, None) => Ty::Unit("Never".into()),
            (None, false, Some(t)) => t,
        };
        if v.abs.absent() { Ty::Hopefully(Box::new(t)) } else { t }
    }

    fn arm(&self, a: &Arm, ctx: Option<&DefOrder>) -> Ty {
        match a {
            Arm::Atom(x) if let Some(value) = self.opaque.get(&**x) => Ty::Other(crate::solver::ty::Opaque { text: x.to_string(), value: value.clone() }),
            Arm::Atom(x) => Ty::Unit(x.to_string()),
            Arm::Class(c) => Ty::Class(c.named(|c| c.to_string())),
            Arm::Object { on, inside } => Ty::Object { on: Box::new(self.arm(&on.bare(), ctx)), inside: Box::new(self.slot(*inside, ctx)) },
            Arm::Hash { form, keys, rest, made } => Ty::Hash {
                form: *form,
                made: *made,
                keys: keys
                    .iter()
                    .map(|(k, s)| (k.to_string(), if self.is_unknown(*s) && !self.cyclic[s.n as usize] { None } else { Some(self.slot(*s, ctx)) }))
                    .collect(),
                rest: rest.map(|(k, v)| (Box::new(self.slot(k, ctx)), Box::new(self.slot(v, ctx)))),
            },
            Arm::Seq { form, slots, rest, made, .. } => {
                Ty::Seq { form: *form, slots: slots.iter().map(|s| self.slot(*s, ctx)).collect(), rest: *rest, made: *made }
            }
            // `minimised_now` opens every location to its cell's arms
            Arm::Loc { hash, .. } => Ty::Unit(if *hash { "HashRef" } else { "ArrayRef" }.into()),
        }
    }}

/// `t` with every back-reference one: a head's own shape, whichever
/// member of its recursion a slot leads to.
fn erase_backs(t: Ty) -> Ty {
    let b = |t: Box<Ty>| Box::new(erase_backs(*t));
    match t {
        Ty::Back(_) => Ty::Back(0),
        Ty::Hash { form, keys, rest, made } => Ty::Hash {
            form,
            made,
            keys: keys.into_iter().map(|(k, v)| (k, v.map(erase_backs))).collect(),
            rest: rest.map(|(k, v)| (b(k), b(v))),
        },
        Ty::Seq { form, slots, rest, made } => Ty::Seq { form, slots: slots.into_iter().map(erase_backs).collect(), rest, made },
        Ty::Object { on, inside } => Ty::Object { on, inside: b(inside) },
        Ty::Optional(x) => Ty::Optional(b(x)),
        Ty::Hopefully(x) => Ty::Hopefully(b(x)),
        Ty::Open(x, by) => Ty::Open(b(x), by),
        Ty::Union(arms) => Ty::Union(arms.into_iter().map(erase_backs).collect()),
        t => t,
    }
}
