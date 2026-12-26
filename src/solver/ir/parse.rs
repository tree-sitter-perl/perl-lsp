//! TERM per lab/IR.md, read into the solver's terms.

use crate::solver::graph::{Guard, Hop, NeedRep, NeedTest, NeedUndef, Needs, PStep, SlotAt, Step, Store, N};
use crate::solver::term::{join, val, x, Term, T};
use crate::solver::ty::{Opaque, Ty};
use crate::solver::HashMap;
use serde_json::Value;
use std::rc::Rc;

/// What a send resolves through: the unknown of each (class, method).
#[derive(Default, Debug, Clone)]
pub struct Members {
    pub by_method: HashMap<String, Vec<(String, u32)>>,
}

pub struct Parser<'a> {
    pub store: &'a mut Store,
    pub members: &'a Members,
    pub constants: &'a HashMap<u32, N>,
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

fn guard(v: &Value) -> Result<Guard, String> {
    if let Some(c) = v.get("isa").and_then(|c| c.as_str()) {
        return Ok(Guard::Isa(c.to_string()));
    }
    if let Some(c) = v.get("atom").and_then(|c| c.as_str()) {
        return Ok(Guard::Atom(c.to_string()));
    }
    if v.get("open").is_some() {
        return Ok(Guard::Open);
    }
    Err(format!("unknown guard {v}"))
}

impl Parser<'_> {
    /// IR v1 (lab/IR.md): ty | x | read | join | open | hope | optional | tmpl | opaque.
    pub fn term_v1(&mut self, v: &Value) -> Result<T, String> {
        let m = v.as_object().ok_or_else(|| format!("a term is an object: {v}"))?;
        if m.contains_key("opaque") {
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
                let e = expand_tmpl(a);
                self.tmpl(&e, &[])?
            }
            "extend" => {
                // the base after a write through `hops` (outermost first) of `value`
                // (null: the engine had no type for the RHS)
                let base = self.term_v1(&a["base"])?;
                let mut path = vec![];
                for h in a["hops"].as_array().ok_or("extend hops")? {
                    path.push(Step::W(write_hop(h)));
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
                    out.push(Rc::new(Term::When(on, guard(arm)?, then)));
                }
                join(out)
            }
            "project" => {
                // the engine's ProjectionStep read out of the base
                let base = self.term_v1(&a["base"])?;
                Rc::new(Term::Read(base, vec![Step::P(proj_step(&a["step"]))]))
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
            _ => return Ok(val(self.store.unknown)),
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
            _ => val(self.store.unknown),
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
                // Case-split over the classes the static graph names for the
                // method: each arm resolves once the receiver is known.
                match self.members.by_method.get(&method) {
                    Some(cands) if !cands.is_empty() => join(cands.iter().map(|(c, u)| Rc::new(Term::When(recv.clone(), Guard::Isa(c.clone()), x(*u)))).collect()),
                    // no unknown answers it here
                    _ => val(self.store.unknown),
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
                        Some(on) => out.push(Rc::new(Term::When(self.term(on)?, guard(g)?, t))),
                        None => out.push(t),
                    }
                }
                if let Some(e) = m.get("else") {
                    out.push(self.term(e)?);
                }
                join(out)
            }
            "opaque" => val(self.store.unknown),
            other => return Err(format!("unknown term kind {other}")),
        })
    }
}

/// `dispatch.rs::WriteKey`, serde JSON.
fn write_hop(h: &Value) -> Hop {
    if let Some(k) = h.get("Hash").and_then(|k| k.as_str()) {
        return Hop::Hash(k.to_string());
    }
    if let Some(k) = h.get("Default").and_then(|k| k.as_str()) {
        return Hop::Default(k.to_string());
    }
    if let Some(i) = h.get("Index").and_then(|i| i.as_i64()) {
        return Hop::Index(i);
    }
    if let Some(at) = h.get("Insert").and_then(|i| i.as_u64()).and_then(|i| u32::try_from(i).ok()) {
        return Hop::Insert(at);
    }
    if let Some(a) = h.get("Admits") {
        return match needs(a) {
            Some(n) => Hop::Admits(n),
            None => Hop::Other(h.to_string()),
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
        Some("Extend") => Hop::Extend,
        Some("Merge") => Hop::Merge,
        Some("Reorder") => Hop::Reorder,
        Some("AnyEntry") => Hop::AnyEntry,
        Some("Clear") => Hop::Clear,
        Some("Remove") => Hop::Remove,
        _ => Hop::Other(h.to_string()),
    }
}

/// `types.rs::RefRep`, serde JSON.
fn need_rep(a: &Value) -> Option<NeedRep> {
    Some(match a.as_str()? {
        "Hash" => NeedRep::Hash,
        "Array" => NeedRep::Array,
        "Code" => NeedRep::Code,
        _ => return None,
    })
}

/// `types.rs::RefTest`, serde JSON.
fn need_test(a: &Value) -> Option<NeedTest> {
    let flag = |k: &str| a[k].as_bool();
    Some(NeedTest { hash: flag("hash")?, array: flag("array")?, code: flag("code")? })
}

/// `types.rs::UseNeeds`, serde JSON.
fn needs(a: &Value) -> Option<Needs> {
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
    if let Some(e) = v.get("Every") {
        let flag = |k: &str| e[k].as_bool().unwrap_or(false);
        return PStep::Every(crate::solver::graph::EveryPassed { defined: flag("defined"), refers: flag("refers"), admits: needs(&e["admits"]), refuses: need_test(&e["refuses"]) });
    }
    if let Some(l) = v.get("ListElement") {
        let of = |k: &str| l.get(k).and_then(|n| n.as_u64()).map(|n| n as u32);
        return PStep::ListElement { at: of("at").unwrap_or(0), every: of("every").unwrap_or(1) };
    }
    if v.get("RefTag").is_some() {
        return PStep::RefTag(Opaque::spelled(v.to_string()));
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
