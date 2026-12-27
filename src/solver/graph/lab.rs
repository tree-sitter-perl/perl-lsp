//! The store read and compared from outside a solve: what the law tests and
//! the lab documents (`ir`) hand in as TYPEs and wire JSON, and the order
//! by meaning they check answers with. Built only with the tests.

use super::*;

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
    fn ref_tag(&self, _: &[TagArm<'_>], _: bool, _: bool, _: &crate::solver::ty::Opaque) -> Option<crate::solver::ty::Opaque> {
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
    fn is_lazy(&self, _: &crate::solver::ty::OpaqueValue) -> bool {
        false
    }
    fn lazy_escaped(&self, _: &crate::solver::ty::OpaqueValue) -> Option<crate::solver::ty::Opaque> {
        None
    }
    fn read_spelled(&self, _: &str) -> Option<crate::solver::ty::OpaqueValue> {
        None
    }
    fn class_name(&self, _: &crate::solver::ty::OpaqueValue) -> Option<String> {
        None
    }
    fn names_class(&self, _: &crate::solver::ty::OpaqueValue) -> Option<String> {
        None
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
        self.finalize_tagged(roots, &[])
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

    /// A hash over slots whose values exist (a write's result, a constant).
    pub fn hash(&mut self, form: u8, keys: Vec<(String, Slot)>, rest: Option<(Slot, Slot)>) -> N {
        let arm = Self::hash_arm(form, keys.into_iter().map(|(k, s)| (k.into(), s)).collect(), rest);
        self.done(Val { arms: Arms::one(arm), ..Val::default() })
    }

    /// A list over slots whose values exist.
    pub fn seq(&mut self, form: u8, slots: Vec<Slot>, rest: u32, suffix: u32) -> N {
        let arm = Arm::seq(form, slots, rest, suffix);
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
            Ty::Class(c) => self.class(c),
            Ty::Hash { form, keys, rest } => {
                for (k, _) in keys {
                    self.note_key(k);
                }
                let keys = keys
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
                self.hash(*form, keys, rest)
            }
            Ty::Seq { form, slots, layout } => {
                self.note_len(slots.len());
                let slots = slots.iter().map(|s| self.slot_of(s, env)).collect();
                let (r, s) = layout.unwrap_or((0, 0));
                self.seq(*form, slots, r, s)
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
            Ty::Open(x) => {
                let n = self.from_ty_in(x, env);
                let u = self.unknown;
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
                let (r, sf) = match &x["layout"] {
                    Value::Array(a) if a.len() == 2 => {
                        let (r, sf) = (a[0].as_u64().unwrap_or(0) as u32, a[1].as_u64().unwrap_or(0) as u32);
                        if r > 0 && (r + sf) as usize <= slots.len() { (r, sf) } else { (0, 0) }
                    }
                    _ => (0, 0),
                };
                self.seq(form, slots, r, sf)
            }
            "Optional" | "Hopefully" | "Open" => {
                let n = self.wire_ty(x, env, w, depth);
                let o = match k.as_str() {
                    "Optional" => self.undef,
                    "Hopefully" => self.hope,
                    _ => self.unknown,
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
        let b_any = vb.open || vb.arms.iter().any(|x| matches!(x, Arm::Atom(s) if s == "Unknown"));
        if va.open && !b_any {
            return false;
        }
        // an open value holds undef (never absence)
        let need = if vb.open { va.abs.without_undef() } else { va.abs };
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
            (Arm::Hash { form: fa, keys: ka, rest: ra }, Arm::Hash { form: fb, keys: kb, rest: rb }) => {
                if fa != fb {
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
            (Arm::Seq { form: fa, slots: sa, rest: ra, suffix: xa, .. }, Arm::Seq { form: fb, slots: sb, rest: rb, suffix: xb, .. }) => {
                fa == fb && self.seq_le((sa, *ra as usize, *xa as usize), (sb, *rb as usize, *xb as usize), assumed)
            }
            _ => false,
        }
    }

    /// Inclusion of `P G* S` slot languages: walk `a`'s automaton against
    /// the set of `b` states it may be in.
    fn seq_le(&mut self, a: (&Vec<Slot>, usize, usize), b: (&Vec<Slot>, usize, usize), assumed: &mut Assumed) -> bool {
        use crate::solver::HashSet;
        // state = index of the next slot; closure adds the skip of an empty group
        let close = |l: (&Vec<Slot>, usize, usize), q: usize| -> Vec<usize> {
            let (s, g, x) = l;
            let p = s.len() - g - x;
            if g > 0 && q == p { vec![q, p + g] } else { vec![q] }
        };
        let step = |l: (&Vec<Slot>, usize, usize), q: usize| -> usize {
            let (s, g, x) = l;
            let p = s.len() - g - x;
            if g > 0 && q == p + g - 1 { p } else { q + 1 }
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
