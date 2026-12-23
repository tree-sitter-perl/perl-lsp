//! TERM per lab/IR.md, over closed values held in a [`Store`].

use super::graph::{Guard, Hop, PStep, Step, Store, N};
use super::ty::Ty;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use super::HashMap;
use std::rc::Rc;

pub type T = Rc<Term>;

#[derive(Debug)]
pub enum Term {
    /// A closed value.
    Val(N),
    /// An unknown of the system.
    X(u32),
    Join(Vec<T>),
    Hash { form: u8, keys: Vec<(String, T)>, rest: Option<(T, T)> },
    Seq { form: u8, slots: Vec<T>, rest: u32, suffix: u32 },
    Read(T, Vec<Step>),
    Extend(T, Vec<Step>, T),
    /// `then` where the guard may hold on `subject`, else bottom.
    When(T, Guard, T),
}

/// A term is as deep as the value it was lowered from: each level hands
/// its children to a stack with room for them, so dropping a deep term
/// never recurses on one stack.
impl Drop for Term {
    fn drop(&mut self) {
        let mut kids: Vec<T> = Vec::new();
        match self {
            Term::Val(_) | Term::X(_) => return,
            Term::Join(ts) => kids = std::mem::take(ts),
            Term::Hash { keys, rest, .. } => {
                kids.extend(std::mem::take(keys).into_iter().map(|(_, t)| t));
                if let Some((a, b)) = rest.take() {
                    kids.push(a);
                    kids.push(b);
                }
            }
            Term::Seq { slots, .. } => kids = std::mem::take(slots),
            Term::Read(b, _) => kids.push(std::mem::replace(b, leaf())),
            Term::Extend(b, _, v) | Term::When(b, _, v) => {
                kids.push(std::mem::replace(b, leaf()));
                kids.push(std::mem::replace(v, leaf()));
            }
        }
        crate::util::stack::with_stack_headroom(|| drop(kids));
    }
}

/// A shared term with no children, left where a dropped term's child was.
fn leaf() -> T {
    thread_local! {
        static LEAF: T = Rc::new(Term::X(0));
    }
    LEAF.with(Rc::clone)
}

pub fn ptr(t: &T) -> usize {
    Rc::as_ptr(t) as *const () as usize
}

pub fn val(n: N) -> T {
    Rc::new(Term::Val(n))
}

pub fn x(i: u32) -> T {
    Rc::new(Term::X(i))
}

pub fn join(ts: Vec<T>) -> T {
    Rc::new(Term::Join(ts))
}

/// What a send resolves through: the unknown of each (class, method).
#[derive(Default, Debug, Clone)]
pub struct Members {
    pub by_method: HashMap<String, Vec<(String, u32)>>,
}

#[derive(Default, Debug, Clone)]
pub struct ParseStats {
    pub opaque: u64,
    /// v1 opaque reasons
    pub opaque_why: std::collections::BTreeMap<String, u64>,
    pub tmpl: u64,
    pub tmpl_rec_holes: u64,
    pub tmpl_opaque: u64,
    pub sends: u64,
    pub send_no_candidate: u64,
    pub send_args_ignored: u64,
    pub case_no_subject: u64,
    pub extend: u64,
    pub project: u64,
    pub project_other: BTreeMap<String, u64>,
    pub extend_other: BTreeMap<String, u64>,
}

pub struct Parser<'a> {
    pub store: &'a mut Store,
    pub members: &'a Members,
    pub constants: &'a HashMap<u32, N>,
    pub stats: ParseStats,
    pub notes: Vec<String>,
    /// Fresh ids for the defs of a `Rec` that holds holes.
    pub fresh: u32,
    /// equations the parse adds (a `Rec` template's defs)
    pub extra: Vec<(u32, T)>,
}

/// `{"Def": ..}`/`{"Ref": n}` expanded, stopping at `{"$t": ..}` holes
/// (each hole's TERM is parsed, and expanded, on its own).
fn expand_tmpl(v: &Value) -> Value {
    fn go(v: &Value, depth: u32, table: &mut Vec<Value>) -> Value {
        match v {
            Value::Object(m) if m.len() == 1 && m.contains_key("$t") => v.clone(),
            Value::Object(m) if m.len() == 1 && m.contains_key("Def") && m["Def"].is_array() => {
                let mut fresh = Vec::new();
                let own: Vec<Value> = {
                    let t: &mut Vec<Value> = if depth == 0 { &mut fresh } else { table };
                    m["Def"].as_array().unwrap().iter().map(|x| go(x, depth + 1, t)).collect()
                };
                let l = Value::Array(own);
                if depth != 0 {
                    table.push(l.clone());
                }
                l
            }
            Value::Object(m) if m.len() == 1 && m.contains_key("Ref") && m["Ref"].is_u64() => table.get(m["Ref"].as_u64().unwrap() as usize).cloned().unwrap_or(Value::Null),
            Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), go(x, depth, table))).collect()),
            Value::Array(a) => Value::Array(a.iter().map(|x| go(x, depth, table)).collect()),
            x => x.clone(),
        }
    }
    go(v, 0, &mut Vec::new())
}

fn has_hole(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.contains_key("$t") || m.values().any(has_hole),
        Value::Array(a) => a.iter().any(has_hole),
        _ => false,
    }
}

fn engine_step(v: &Value) -> Result<Step, String> {
    use super::graph::SlotAt;
    match v {
        Value::String(s) if s == "RestKey" => Ok(Step::ERestKey),
        Value::String(s) if s == "RestValue" => Ok(Step::ERestValue),
        Value::Object(m) if m.contains_key("Key") => Ok(Step::EKey(m["Key"].as_str().ok_or("Key")?.to_string())),
        Value::Object(m) if m.contains_key("Slot") => {
            let a = m["Slot"].as_array().ok_or("Slot")?;
            let form = a[0].as_u64().unwrap_or(0) as u8;
            let at = &a[1];
            let at = if let Some(i) = at.get("Prefix") {
                SlotAt::Prefix(i.as_u64().unwrap_or(0) as u32)
            } else if let Some(r) = at.get("Rest") {
                SlotAt::Rest { at: r["at"].as_u64().unwrap_or(0) as u32, of: r["of"].as_u64().unwrap_or(0) as u32 }
            } else if let Some(r) = at.get("Suffix") {
                SlotAt::Suffix { at: r["at"].as_u64().unwrap_or(0) as u32, of: r["of"].as_u64().unwrap_or(0) as u32 }
            } else {
                return Err(format!("slot place {at}"));
            };
            Ok(Step::ESlot(form, at))
        }
        _ => Err(format!("unknown engine step {v}")),
    }
}

fn steps(v: &Value) -> Result<Vec<Step>, String> {
    let a = v.as_array().ok_or("steps must be a list")?;
    a.iter()
        .map(|s| match s {
            Value::String(x) if x == "elem" => Ok(Step::Elem),
            Value::String(x) if x == "anykey" => Ok(Step::AnyKey),
            Value::String(x) if x == "deref" => Ok(Step::Deref),
            Value::Object(m) if m.contains_key("key") => Ok(Step::Key(m["key"].as_str().ok_or("key")?.to_string())),
            Value::Object(m) if m.contains_key("index") => Ok(Step::Index(m["index"].as_i64().ok_or("index")?)),
            _ => Err(format!("unknown step {s}")),
        })
        .collect()
}

fn guard(v: &Value) -> Guard {
    if let Some(c) = v.get("isa").and_then(|c| c.as_str()) {
        return Guard::Isa(c.to_string());
    }
    if let Some(c) = v.get("atom").and_then(|c| c.as_str()) {
        return Guard::Atom(c.to_string());
    }
    if v.get("defined").is_some() {
        return Guard::Defined;
    }
    if v.get("open").is_some() {
        return Guard::Open;
    }
    if let Some(r) = v.get("reftype").and_then(|c| c.as_str()) {
        return Guard::RefType(r.to_string());
    }
    let mut m = v.clone();
    if let Some(o) = m.as_object_mut() {
        o.remove("on");
    }
    Guard::Other(m.to_string())
}

impl Parser<'_> {
    /// IR v1 (lab/IR.md): ty | x | read | join | open | hope | optional | tmpl | opaque.
    pub fn term_v1(&mut self, v: &Value) -> Result<T, String> {
        let m = v.as_object().ok_or_else(|| format!("a term is an object: {v}"))?;
        if let Some(why) = m.get("opaque") {
            let w = why.as_str().unwrap_or("?").to_string();
            let at = m.get("stuck_at").map(|a| format!(" @ {a}")).unwrap_or_default();
            *self.stats.opaque_why.entry(format!("{w}{}", if w == "stuck" { at.chars().take(80).collect::<String>() } else { String::new() })).or_default() += 1;
            self.stats.opaque += 1;
            return Ok(val(self.store.unknown));
        }
        let (k, a) = m.iter().next().ok_or("empty term")?;
        Ok(match k.as_str() {
            "ty" => match a {
                Value::Null => val(self.store.bottom),
                // shared lists read shared (`Store::from_wire`): an answer fed
                // back as a constant (postfix, kleene) expands past memory
                a => val(self.store.from_wire(a)),
            },
            "x" => x(a.as_u64().ok_or("x id")? as u32),
            "read" => {
                let l = a.as_array().ok_or("read")?;
                let st = l[1].as_array().ok_or("read steps")?.iter().map(engine_step).collect::<Result<Vec<_>, _>>()?;
                Rc::new(Term::Read(self.term_v1(&l[0])?, st))
            }
            "join" => join(a.as_array().ok_or("join list")?.iter().map(|t| self.term_v1(t)).collect::<Result<_, _>>()?),
            "open" => join(vec![self.term_v1(a)?, val(self.store.unknown)]),
            "hope" => join(vec![self.term_v1(a)?, val(self.store.hope)]),
            "optional" => join(vec![self.term_v1(a)?, val(self.store.undef)]),
            "tmpl" => {
                self.stats.tmpl += 1;
                let e = expand_tmpl(a);
                self.tmpl(&e, &[])?
            }
            "extend" => {
                // the base after a write through `hops` (outermost first) of `value`
                // (null: the engine had no type for the RHS)
                self.stats.extend += 1;
                let base = self.term_v1(&a["base"])?;
                let mut path = vec![];
                for h in a["hops"].as_array().ok_or("extend hops")? {
                    path.push(Step::W(write_hop(h, &mut self.stats.extend_other)));
                }
                if a["replaces"].as_bool() == Some(true) {
                    path.push(Step::W(Hop::Replaces));
                }
                let value = match &a["value"] {
                    Value::Null => val(self.store.novalue),
                    v => self.term_v1(v)?,
                };
                Rc::new(Term::Extend(base, path, value))
            }
            "case" => {
                // arms, each `then` where its guard may hold `on` the subject
                let mut out = Vec::new();
                for arm in a.as_array().ok_or("case arms")? {
                    let on = self.term_v1(&arm["on"])?;
                    let then = self.term_v1(&arm["then"])?;
                    out.push(Rc::new(Term::When(on, guard(arm), then)));
                }
                join(out)
            }
            "project" => {
                // the engine's ProjectionStep read out of the base
                self.stats.project += 1;
                let base = self.term_v1(&a["base"])?;
                let st = proj_step(&a["step"]);
                if let PStep::Other(o) = &st {
                    *self.stats.project_other.entry(o.clone()).or_default() += 1;
                }
                Rc::new(Term::Read(base, vec![Step::P(st)]))
            }
            other => return Err(format!("unknown v1 term kind {other}")),
        })
    }

    /// A TYPE with `{"$t": TERM}` holes, as constructor terms. `recs` maps
    /// the enclosing `Rec`s' def indices to the fresh unknowns that stand
    /// for them.
    fn tmpl(&mut self, v: &Value, recs: &[Vec<u32>]) -> Result<T, String> {
        if let Some(h) = v.get("$t") {
            return self.term_v1(h);
        }
        if !has_hole(v) && !(recs.last().is_some() && v.to_string().contains("RecVar")) {
            let t = Ty::from_json(v).map_err(|e| e.0)?;
            return Ok(val(self.store.from_ty(&t)));
        }
        let slot = |p: &mut Self, v: &Value, recs: &[Vec<u32>]| -> Result<T, String> {
            match v {
                Value::Null => Ok(val(p.store.unknown)),
                v => p.tmpl(v, recs),
            }
        };
        let m = match v.as_object() {
            Some(m) if m.len() == 1 => m,
            _ => {
                self.stats.tmpl_opaque += 1;
                return Ok(val(self.store.unknown));
            }
        };
        let (k, a) = m.iter().next().unwrap();
        Ok(match k.as_str() {
            "HashWithKeys" => {
                let form = a["form"].as_u64().unwrap_or(0) as u8;
                let mut keys = vec![];
                for kv in a["keys"].as_array().ok_or("tmpl keys")? {
                    let kv = kv.as_array().ok_or("tmpl kv")?;
                    keys.push((kv[0].as_str().ok_or("key")?.to_string(), slot(self, &kv[1], recs)?));
                }
                let rest = match &a["rest"] {
                    Value::Null => None,
                    r => Some((slot(self, &r["key"], recs)?, slot(self, &r["value"], recs)?)),
                };
                Rc::new(Term::Hash { form, keys, rest })
            }
            "Sequence" => {
                let form = a["form"].as_u64().unwrap_or(0) as u8;
                let slots = a["slots"].as_array().ok_or("tmpl slots")?.iter().map(|x| slot(self, x, recs)).collect::<Result<Vec<_>, _>>()?;
                let (rest, suffix) = match &a["layout"] {
                    Value::Array(l) if l.len() == 2 => {
                        let (r, s) = (l[0].as_u64().unwrap_or(0) as u32, l[1].as_u64().unwrap_or(0) as u32);
                        if r > 0 && (r + s) as usize <= slots.len() { (r, s) } else { (0, 0) }
                    }
                    _ => (0, 0),
                };
                Rc::new(Term::Seq { form, slots, rest, suffix })
            }
            "Optional" => join(vec![self.tmpl(a, recs)?, val(self.store.undef)]),
            "Hopefully" => join(vec![self.tmpl(a, recs)?, val(self.store.hope)]),
            "Open" => join(vec![self.tmpl(a, recs)?, val(self.store.unknown)]),
            "Union" => join(a.as_array().ok_or("union arms")?.iter().map(|x| self.tmpl(x, recs)).collect::<Result<_, _>>()?),
            "RecVar" => {
                let i = a.as_u64().unwrap_or(0) as usize;
                match recs.last().and_then(|r| r.get(i)) {
                    Some(id) => x(*id),
                    None => val(self.store.unknown),
                }
            }
            "Rec" => {
                // Bekić: each def a mu over its fresh name, the others
                // inlined (a def met again on the way is its name).
                self.stats.tmpl_rec_holes += 1;
                let defs: Vec<Value> = a["defs"].as_array().ok_or("rec defs")?.clone();
                let ids: Vec<u32> = defs.iter().map(|_| { self.fresh += 1; self.fresh }).collect();
                let mut inner = recs.to_vec();
                inner.push(ids.clone());
                let bodies: Vec<T> = defs.iter().map(|d| self.tmpl(d, &inner)).collect::<Result<_, _>>()?;
                let root = a["root"].as_u64().unwrap_or(0) as usize;
                // each def an unknown of its own, solved with the system (one
                // letrec), not a nest of mu binders: Bekic inlining is n! terms
                for (i, b) in ids.iter().zip(bodies) {
                    self.extra.push((*i, b));
                }
                x(ids[root])
            }
            _ => {
                self.stats.tmpl_opaque += 1;
                val(self.store.unknown)
            }
        })
    }

    pub fn term(&mut self, v: &Value) -> Result<T, String> {
        let m = v.as_object().ok_or_else(|| format!("a term is an object: {v}"))?;
        let (k, a) = m.iter().find(|(k, _)| k.as_str() != "else" && k.as_str() != "form").ok_or("empty term")?;
        let form = m.get("form").and_then(|f| f.as_u64()).unwrap_or(0) as u8;
        Ok(match k.as_str() {
            "ty" => val(self.store.from_wire(a)),
            "x" => x(a.as_u64().ok_or("x id")? as u32),
            "c" => {
                let id = a.as_u64().ok_or("c id")? as u32;
                val(*self.constants.get(&id).ok_or(format!("no constant {id}"))?)
            }
            "join" => join(a.as_array().ok_or("join list")?.iter().map(|t| self.term(t)).collect::<Result<_, _>>()?),
            "open" => join(vec![self.term(a)?, val(self.store.unknown)]),
            "hope" => join(vec![self.term(a)?, val(self.store.hope)]),
            "hash" => {
                let form = a.get("form").and_then(|f| f.as_u64()).map(|f| f as u8).unwrap_or(form);
                let mut keys = Vec::new();
                if let Some(ks) = a.get("keys").and_then(|k| k.as_object()) {
                    for (k, t) in ks {
                        keys.push((k.clone(), self.term(t)?));
                    }
                }
                keys.sort_by(|a, b| a.0.cmp(&b.0));
                let rest = match a.get("rest") {
                    None | Some(Value::Null) => None,
                    Some(r) => Some((val(self.store.unknown), self.term(r)?)),
                };
                Rc::new(Term::Hash { form, keys, rest })
            }
            "seq" => {
                let form = a.get("form").and_then(|f| f.as_u64()).map(|f| f as u8).unwrap_or(form);
                let mut slots: Vec<T> = a.get("slots").and_then(|s| s.as_array()).map(|s| s.iter().map(|t| self.term(t)).collect::<Result<Vec<_>, _>>()).transpose()?.unwrap_or_default();
                let rest = match a.get("rest") {
                    None | Some(Value::Null) => 0,
                    Some(r) => {
                        slots.push(self.term(r)?);
                        1
                    }
                };
                Rc::new(Term::Seq { form, slots, rest, suffix: 0 })
            }
            "read" => {
                let l = a.as_array().ok_or("read")?;
                Rc::new(Term::Read(self.term(&l[0])?, steps(&l[1])?))
            }
            "extend" => {
                let l = a.as_array().ok_or("extend")?;
                // v0's step path is the same write as v2's hops: one write
                // implementation (a deref is the ref the next hop goes through;
                // `elem` may be any key or element, or past the end)
                let hops = steps(&l[1])?
                    .into_iter()
                    .filter_map(|st| match st {
                        Step::Key(k) => Some(Step::W(Hop::Hash(k))),
                        Step::Index(i) => Some(Step::W(Hop::Index(i))),
                        Step::AnyKey => Some(Step::W(Hop::AnyKey)),
                        Step::Elem => Some(Step::W(Hop::Unknown)),
                        Step::Deref => None,
                        other => Some(Step::W(Hop::Other(format!("{other:?}")))),
                    })
                    .collect();
                Rc::new(Term::Extend(self.term(&l[0])?, hops, self.term(&l[2])?))
            }
            "send" => {
                let l = a.as_array().ok_or("send")?;
                let recv = self.term(&l[0])?;
                let method = l[1].as_str().ok_or("method")?.to_string();
                self.stats.sends += 1;
                if l.get(2).and_then(|x| x.as_array()).is_some_and(|x| !x.is_empty()) {
                    self.stats.send_args_ignored += 1;
                }
                // Case-split over the classes the static graph names for the
                // method: each arm resolves once the receiver is known.
                match self.members.by_method.get(&method) {
                    Some(cands) if !cands.is_empty() => join(cands.iter().map(|(c, u)| Rc::new(Term::When(recv.clone(), Guard::Isa(c.clone()), x(*u)))).collect()),
                    _ => {
                        self.stats.send_no_candidate += 1;
                        self.notes.push(format!("send ->{method}: no unknown answers it here; read as Unknown"));
                        val(self.store.unknown)
                    }
                }
            }
            "case" => {
                let arms = a.as_array().ok_or("case arms")?;
                let mut out = Vec::new();
                for arm in arms {
                    let arm = arm.as_array().ok_or("case arm")?;
                    let g = &arm[0];
                    let t = self.term(&arm[1])?;
                    match g.get("on") {
                        Some(on) => out.push(Rc::new(Term::When(self.term(on)?, guard(g), t))),
                        None => {
                            self.stats.case_no_subject += 1;
                            out.push(t);
                        }
                    }
                }
                if let Some(e) = m.get("else") {
                    out.push(self.term(e)?);
                }
                join(out)
            }
            "opaque" => {
                self.stats.opaque += 1;
                val(self.store.unknown)
            }
            other => return Err(format!("unknown term kind {other}")),
        })
    }
}

/// Free unknowns, memoised by node.
#[derive(Default)]
pub struct Fv {
    memo: HashMap<usize, Rc<BTreeSet<u32>>>,
    keep: Vec<T>,
}

impl Fv {
    pub fn of(&mut self, t: &T) -> Rc<BTreeSet<u32>> {
        crate::util::stack::with_stack_headroom(|| self.of_node(t))
    }

    fn of_node(&mut self, t: &T) -> Rc<BTreeSet<u32>> {
        if let Some(s) = self.memo.get(&ptr(t)) {
            return s.clone();
        }
        let mut s = BTreeSet::new();
        match &**t {
            Term::Val(_) => {}
            Term::X(i) => {
                s.insert(*i);
            }
            Term::Join(ts) => {
                for c in ts {
                    s.extend(self.of(c).iter());
                }
            }
            Term::Hash { keys, rest, .. } => {
                for (_, c) in keys {
                    s.extend(self.of(c).iter());
                }
                if let Some((a, b)) = rest {
                    s.extend(self.of(a).iter());
                    s.extend(self.of(b).iter());
                }
            }
            Term::Seq { slots, .. } => {
                for c in slots {
                    s.extend(self.of(c).iter());
                }
            }
            Term::Read(b, _) => s.extend(self.of(b).iter()),
            Term::Extend(b, _, v) | Term::When(b, _, v) => {
                s.extend(self.of(b).iter());
                s.extend(self.of(v).iter());
            }
        }
        let s = Rc::new(s);
        self.memo.insert(ptr(t), s.clone());
        self.keep.push(t.clone());
        s
    }
}

/// Simultaneous substitution of unknowns.
pub fn subst(t: &T, map: &HashMap<u32, T>, fv: &mut Fv, count: &mut u64) -> T {
    fn go(t: &T, map: &HashMap<u32, T>, fv: &mut Fv, memo: &mut HashMap<usize, T>, count: &mut u64) -> T {
        crate::util::stack::with_stack_headroom(|| go_node(t, map, fv, memo, count))
    }
    fn go_node(t: &T, map: &HashMap<u32, T>, fv: &mut Fv, memo: &mut HashMap<usize, T>, count: &mut u64) -> T {
        if fv.of(t).iter().all(|v| !map.contains_key(v)) {
            return t.clone();
        }
        if let Some(r) = memo.get(&ptr(t)) {
            return r.clone();
        }
        *count += 1;
        let mut g = |c: &T, fv: &mut Fv, memo: &mut HashMap<usize, T>| go(c, map, fv, memo, count);
        let r = match &**t {
            Term::Val(_) => t.clone(),
            Term::X(i) => map[i].clone(),
            Term::Join(ts) => join(ts.iter().map(|c| g(c, fv, memo)).collect()),
            Term::Hash { form, keys, rest } => Rc::new(Term::Hash {
                form: *form,
                keys: keys.iter().map(|(k, c)| (k.clone(), g(c, fv, memo))).collect(),
                rest: rest.as_ref().map(|(a, b)| (g(a, fv, memo), g(b, fv, memo))),
            }),
            Term::Seq { form, slots, rest, suffix } => Rc::new(Term::Seq { form: *form, slots: slots.iter().map(|c| g(c, fv, memo)).collect(), rest: *rest, suffix: *suffix }),
            Term::Read(b, p) => Rc::new(Term::Read(g(b, fv, memo), p.clone())),
            Term::Extend(b, p, v) => Rc::new(Term::Extend(g(b, fv, memo), p.clone(), g(v, fv, memo))),
            Term::When(s, gd, v) => Rc::new(Term::When(g(s, fv, memo), gd.clone(), g(v, fv, memo))),
        };
        memo.insert(ptr(t), r.clone());
        r
    }
    let mut memo = HashMap::default();
    go(t, map, fv, &mut memo, count)
}

/// A closed term (no unknowns) as a graph node; slots are never forced here.
pub fn build(t: &T, store: &mut Store, fv: &mut Fv) -> N {
    build_in(t, &[], store, fv)
}

/// [`build`] with unknowns bound to nodes (an SCC's holes). One node per
/// term node, so a recursion is a cycle through a hole.
pub fn build_in(t: &T, bound: &[(u32, N)], store: &mut Store, fv: &mut Fv) -> N {
    fn go(t: &T, env: &HashMap<u32, N>, store: &mut Store, fv: &mut Fv, memo: &mut HashMap<usize, N>) -> N {
        crate::util::stack::with_stack_headroom(|| go_node(t, env, store, fv, memo))
    }
    fn go_node(t: &T, env: &HashMap<u32, N>, store: &mut Store, fv: &mut Fv, memo: &mut HashMap<usize, N>) -> N {
        if let Some(n) = memo.get(&ptr(t)) {
            return *n;
        }
        let slot = |n: N| super::graph::Slot { n };
        let n = match &**t {
            Term::Val(n) => *n,
            Term::X(i) => match env.get(i) {
                Some(n) => *n,
                None => {
                    store.stats.resist.push(format!("build: free unknown x{i} in a closed term"));
                    store.unknown
                }
            },
            Term::Join(ts) => {
                let ns: Vec<N> = ts.iter().map(|c| go(c, env, store, fv, memo)).collect();
                store.join(&ns)
            }
            Term::Hash { form, keys, rest } => {
                let ks = keys.iter().map(|(k, c)| (k.clone(), slot(go(c, env, store, fv, memo)))).collect();
                let r = rest.as_ref().map(|(a, b)| (slot(go(a, env, store, fv, memo)), slot(go(b, env, store, fv, memo))));
                store.lit_hash(*form, ks, r)
            }
            Term::Seq { form, slots, rest, suffix } => {
                let ss = slots.iter().map(|c| slot(go(c, env, store, fv, memo))).collect();
                store.lit_seq(*form, ss, *rest, *suffix)
            }
            Term::Read(b, p) => {
                let b = go(b, env, store, fv, memo);
                store.read(b, p)
            }
            Term::Extend(b, p, v) => {
                let b = go(b, env, store, fv, memo);
                let v = go(v, env, store, fv, memo);
                store.extend(b, p.clone(), v)
            }
            Term::When(s, g, v) => {
                let s = go(s, env, store, fv, memo);
                let v = go(v, env, store, fv, memo);
                store.when(s, g.clone(), v)
            }
        };
        memo.insert(ptr(t), n);
        n
    }
    let env: HashMap<u32, N> = bound.iter().copied().collect();
    let mut memo = HashMap::default();
    let _ = fv;
    go(t, &env, store, fv, &mut memo)
}

thread_local! {
    static SHOW_BUDGET: std::cell::Cell<i64> = const { std::cell::Cell::new(-1) };
}

/// A term as text, cut past a few thousand nodes (a term is a DAG; printed
/// as a tree it can be exponential).
pub fn show(t: &T) -> String {
    let _budget = (SHOW_BUDGET.get() < 0).then(|| crate::util::hold::hold(&SHOW_BUDGET, 4000));
    let left = SHOW_BUDGET.with(|b| {
        let v = b.get();
        b.set(v - 1);
        v
    });
    if left <= 0 { "…".to_string() } else { show_node(t) }
}

fn show_node(t: &T) -> String {
    fn st(s: &Step) -> String {
        match s {
            Step::Key(k) => format!("{{{k}}}"),
            Step::Index(i) => format!("[{i}]"),
            Step::Elem => "[*]".into(),
            Step::AnyKey => "{*}".into(),
            Step::Deref => "@".into(),
            Step::EKey(k) => format!("{{{k}}}"),
            Step::ERestKey => "{..k}".into(),
            Step::ERestValue => "{..v}".into(),
            Step::ESlot(f, at) => format!("[{f}:{at:?}]"),
            Step::W(h) => format!("<{h:?}>"),
            Step::P(p) => format!(".{p:?}"),
            Step::Refs => ".refs".into(),
            Step::Single => ".single".into(),
        }
    }
    let p = |p: &Vec<Step>| p.iter().map(st).collect::<String>();
    match &**t {
        Term::Val(n) => format!("v{n}"),
        Term::X(i) => format!("x{i}"),
        Term::Join(ts) => format!("({})", ts.iter().map(show).collect::<Vec<_>>().join(" | ")),
        Term::Hash { keys, rest, .. } => format!(
            "{{{}{}}}",
            keys.iter().map(|(k, v)| format!("{k}: {}", show(v))).collect::<Vec<_>>().join(", "),
            rest.as_ref().map(|(_, v)| format!(", ..{}", show(v))).unwrap_or_default()
        ),
        Term::Seq { slots, rest, .. } => format!("[{}{}]", slots.iter().map(show).collect::<Vec<_>>().join(", "), if *rest > 0 { "*" } else { "" }),
        Term::Read(b, q) => format!("{}{}", show(b), p(q)),
        Term::Extend(b, q, v) => format!("{}[{} := {}]", show(b), p(q), show(v)),
        Term::When(s, g, v) => format!("when({} {:?} -> {})", show(s), g, show(v)),
    }
}

/// `dispatch.rs::WriteKey`, serde JSON.
pub(super) fn write_hop(h: &Value, other: &mut BTreeMap<String, u64>) -> Hop {
    if let Some(k) = h.get("Hash").and_then(|k| k.as_str()) {
        return Hop::Hash(k.to_string());
    }
    if let Some(i) = h.get("Index").and_then(|i| i.as_i64()) {
        return Hop::Index(i);
    }
    if let Some(a) = h.get("Admits") {
        return match needs(a) {
            Some(n) => Hop::Admits(n),
            None => {
                *other.entry(h.to_string()).or_default() += 1;
                Hop::Other(h.to_string())
            }
        };
    }
    match h.as_str() {
        Some("AnyKey") => Hop::AnyKey,
        Some("AnyIndex") => Hop::AnyIndex,
        Some("Unknown") => Hop::Unknown,
        Some("Append") => Hop::Append,
        Some("Prepend") => Hop::Prepend,
        Some("Shift") => Hop::Shift,
        Some("Pop") => Hop::Pop,
        Some("Insert") => Hop::Insert,
        Some("Merge") => Hop::Merge,
        Some("Clear") => Hop::Clear,
        Some("Remove") => Hop::Remove,
        _ => {
            *other.entry(h.to_string()).or_default() += 1;
            Hop::Other(h.to_string())
        }
    }
}

/// `types.rs::RefRep`, serde JSON.
fn need_rep(a: &Value) -> Option<super::graph::NeedRep> {
    use super::graph::NeedRep;
    Some(match a.as_str()? {
        "Hash" => NeedRep::Hash,
        "Array" => NeedRep::Array,
        "Code" => NeedRep::Code,
        _ => return None,
    })
}

/// `types.rs::RefTest`, serde JSON.
fn need_test(a: &Value) -> Option<super::graph::NeedTest> {
    let flag = |k: &str| a[k].as_bool();
    Some(super::graph::NeedTest { hash: flag("hash")?, array: flag("array")?, code: flag("code")?, object: flag("object")? })
}

/// `types.rs::UseNeeds`, serde JSON.
fn needs(a: &Value) -> Option<super::graph::Needs> {
    use super::graph::{NeedUndef, Needs};
    let rep = need_rep(&a["rep"])?;
    let undef = match a["undef"].as_str()? {
        "Vivifies" => NeedUndef::Vivifies,
        "Stays" => NeedUndef::Stays,
        "Fails" => NeedUndef::Fails,
        _ => return None,
    };
    let flag = |k: &str| a[k].as_bool().unwrap_or(false);
    Some(Needs { rep, strings: flag("strings"), undef, objects: flag("objects") })
}

/// `types.rs::ProjectionStep`, serde JSON.
fn proj_step(v: &Value) -> PStep {
    if let Some(k) = v.get("HashKey").and_then(|k| k.as_str()) {
        return PStep::HashKey(k.to_string());
    }
    if let Some(i) = v.get("ArrayIndex").and_then(|i| i.as_i64()) {
        return PStep::ArrayIndex(i);
    }
    if let Some(i) = v.get("Slot").and_then(|i| i.as_u64()) {
        return PStep::Slot(i as u32);
    }
    if let Some(i) = v.get("Tail").and_then(|i| i.as_u64()) {
        return PStep::Tail(i as u32);
    }
    if let Some(a) = v.get("Admits") {
        if let Some(s) = a.get("Scalar").and_then(|s| s.as_str()) {
            return PStep::Scalar(s.into());
        }
        if let Some(test) = a.get("Failed").and_then(need_test) {
            return PStep::Refuses(test);
        }
        if a.as_str() == Some("Reference") {
            return PStep::Referring;
        }
        return match a.get("Ref").and_then(needs) {
            Some(n) => PStep::Admits(n),
            None => PStep::Other(v.to_string()),
        };
    }
    if let Some(r) = v.get("Reference") {
        return PStep::Reference(r.get("hash").and_then(|h| h.as_bool()).unwrap_or(false));
    }
    if let Some(op) = v.get("List").and_then(|o| serde_json::from_value(o.clone()).ok()) {
        return PStep::List(op);
    }
    if let Some((form, gives)) = v.get("Entries").and_then(|e| Some((e.get("form")?.as_u64()?, serde_json::from_value::<Vec<_>>(e.get("gives")?.clone()).ok()?))) {
        return PStep::Entries(form as u8, gives.into());
    }
    if let Some(l) = v.get("ListElement") {
        let of = |k: &str| l.get(k).and_then(|n| n.as_u64()).map(|n| n as u32);
        return PStep::ListElement { at: of("at").unwrap_or(0), every: of("every").unwrap_or(1) };
    }
    if v.get("RefTag").is_some() {
        return PStep::RefTag(super::ty::Opaque::spelled(v.to_string()));
    }
    if let Some(d) = v.get("Deref") {
        return PStep::Deref(d.get("hash").and_then(|h| h.as_bool()).unwrap_or(false));
    }
    match v.as_str() {
        Some("Element") => PStep::Element,
        Some("Values") => PStep::Values,
        Some("Defined") => PStep::Defined,
        Some("Constructed") => PStep::Constructed,
        Some("Named") => PStep::Named,
        _ => PStep::Other(v.to_string()),
    }
}

/// Distinct nodes of a term DAG.
pub fn size(t: &T) -> usize {
    fn go(t: &T, seen: &mut super::HashSet<*const Term>) {
        crate::util::stack::with_stack_headroom(|| go_node(t, seen))
    }
    fn go_node(t: &T, seen: &mut super::HashSet<*const Term>) {
        if !seen.insert(Rc::as_ptr(t)) {
            return;
        }
        match &**t {
            Term::Val(_) | Term::X(_) => {}
            Term::Read(b, _) => go(b, seen),
            Term::Join(ts) => ts.iter().for_each(|c| go(c, seen)),
            Term::Hash { keys, rest, .. } => {
                keys.iter().for_each(|(_, c)| go(c, seen));
                if let Some((a, b)) = rest {
                    go(a, seen);
                    go(b, seen);
                }
            }
            Term::Seq { slots, .. } => slots.iter().for_each(|c| go(c, seen)),
            Term::Extend(b, _, v) | Term::When(b, _, v) => {
                go(b, seen);
                go(v, seen);
            }
        }
    }
    let mut seen = super::HashSet::default();
    go(t, &mut seen);
    seen.len()
}
