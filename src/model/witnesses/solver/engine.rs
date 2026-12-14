//! The engine's side of the solver: a cycle's equations, spelled as the
//! engine holds them (each frame's answer with the frames it waited on held
//! by name, `InferredType::Pending`), turned into the solver's terms, solved,
//! and read back as engine types.
//!
//! A frame's equation is its body chased once: a hold of a frame by name is
//! that frame's unknown, a hold of a part of it (`Pending { part }`) a read
//! of the unknown, and the join and the wrappers are the solver's operators.
//! A hold that carries a copy (`so_far`) is a later pass's, not an equation's.

use super::ir;
use super::ty::Ty;
use crate::model::file_analysis::InferredType;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Why a system could not be spelled as the solver's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unspelled {
    /// A hold carries a copy of the answer so far: a later pass's value.
    Copy,
    /// A hold names a frame outside the system.
    Foreign(u32),
    /// The solver refused the system (its message).
    Refused(String),
}

/// One unknown's equation: a frame's name and its body's answer, or an aux
/// unknown's operation on a value held by name.
pub struct Equation<'a> {
    pub name: u32,
    pub term: EqTerm<'a>,
}

#[derive(Clone, Copy)]
pub enum EqTerm<'a> {
    Body(&'a InferredType),
    Aux(&'a Aux),
}

/// An operation the chase met on a value it holds only by name (a frame
/// still being solved): the write or the read as a term, under a fresh
/// unknown of its own that the reader holds by name (`lab/IR.md` aux
/// unknowns). Never dropped, never guessed: the solver applies it.
#[derive(Debug, Clone)]
pub struct Aux {
    pub base: InferredType,
    pub op: AuxOp,
}

impl AuxOp {
    /// A write of nothing typed at a key nothing names: applying it twice is
    /// applying it once.
    fn is_opening(&self) -> bool {
        use crate::model::file_analysis::WriteKey;
        matches!(self, AuxOp::Extend { hops, value: None, replaces: false } if hops.iter().all(|h| matches!(h, WriteKey::Unknown | WriteKey::AnyKey | WriteKey::AnyIndex)))
    }
}

#[derive(Debug, Clone)]
pub enum AuxOp {
    /// `extend_in_place(base, hops, value, replaces)`.
    Extend { hops: Vec<crate::model::file_analysis::WriteKey>, value: Option<InferredType>, replaces: bool },
    /// A `Projected` step read out of the base.
    Project(crate::model::witnesses::ProjectionStep),
}

/// Aux names live above every frame name a query hands out.
pub const AUX_BASE: u32 = 1 << 30;

thread_local! {
    static AUX: std::cell::RefCell<HashMap<u32, Aux>> = Default::default();
    static AUX_NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(AUX_BASE) };
}

thread_local! {
    /// Per query being answered (innermost last): the frames whose body is
    /// being chased once, whose names are unknowns of a system the solver
    /// will take, and the first aux name the query minted. A query's frame
    /// names are its own (`QueryState::name_pass`), so they never reach
    /// another query's table.
    static FRAMES: std::cell::RefCell<Vec<(std::collections::HashSet<u32>, u32)>> = Default::default();
}

/// One query's solver tables, from its start to its end.
pub struct Scope(());

impl Scope {
    pub fn enter() -> Scope {
        let first = AUX_NEXT.with(|n| n.get());
        FRAMES.with(|f| f.borrow_mut().push((Default::default(), first)));
        Scope(())
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let Some((_, first)) = FRAMES.with(|f| f.borrow_mut().pop()) else { return };
        let last = AUX_NEXT.with(|n| n.get());
        AUX.with(|a| {
            let mut a = a.borrow_mut();
            let before = a.len();
            a.retain(|k, _| !(*k >= first && *k < last));
            if a.len() != before {
                crate::util::ghost_stats::count("solver.aux.unclosed");
            }
        });
    }
}

pub fn frame_opens(name: u32) {
    FRAMES.with(|f| {
        if let Some((set, _)) = f.borrow_mut().last_mut() {
            set.insert(name);
        }
    });
}

pub fn frame_closes(name: u32) {
    FRAMES.with(|f| {
        if let Some((set, _)) = f.borrow_mut().last_mut() {
            set.remove(&name);
        }
    });
}

/// Whether an operation on `name` held with no value is the solver's: a
/// frame the innermost query is chasing, or an aux unknown of one.
pub fn solves(name: u32) -> bool {
    is_aux(name) || FRAMES.with(|f| f.borrow().last().is_some_and(|(set, _)| set.contains(&name)))
}

/// A fresh aux unknown for `op` on `base`, held by name.
pub fn mint_aux(base: InferredType, op: AuxOp) -> InferredType {
    // One operation on one value is one unknown, however often the chase
    // meets it; an opening (a write of nothing typed at an unknown key) on
    // a value already so opened leaves it as it is.
    let same = |a: &Aux| a.base == base && format!("{:?}", a.op) == format!("{op:?}");
    if let InferredType::Pending { pass, so_far: None, part } = &base {
        if part.is_empty() && is_aux(*pass) && op.is_opening() && aux_of(*pass).is_some_and(|a| format!("{:?}", a.op) == format!("{op:?}")) {
            return base;
        }
    }
    if let Some(name) = AUX.with(|a| a.borrow().iter().find(|(_, a)| same(a)).map(|(k, _)| *k)) {
        return InferredType::pending(name, None);
    }
    let name = AUX_NEXT.with(|n| {
        let v = n.get();
        n.set(if v == u32::MAX { AUX_BASE } else { v + 1 });
        v
    });
    crate::util::ghost_stats::count(match op {
        AuxOp::Extend { .. } => "solver.aux.extend",
        AuxOp::Project(_) => "solver.aux.project",
    });
    AUX.with(|a| a.borrow_mut().insert(name, Aux { base, op }));
    InferredType::pending(name, None)
}

pub fn is_aux(name: u32) -> bool {
    name >= AUX_BASE
}

/// The aux equation of `name`, while its system stands.
pub fn aux_of(name: u32) -> Option<Aux> {
    AUX.with(|a| a.borrow().get(&name).cloned())
}

/// The aux unknowns `t` reaches, through each aux's base and value, in the
/// order met.
pub fn aux_reached(t: &InferredType) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let mut stack: Vec<u32> = t.passes_named().into_iter().filter(|n| is_aux(*n)).collect();
    while let Some(n) = stack.pop() {
        if out.contains(&n) {
            continue;
        }
        out.push(n);
        if let Some(a) = aux_of(n) {
            let mut more = a.base.passes_named();
            if let AuxOp::Extend { value: Some(v), .. } = &a.op {
                more.extend(v.passes_named());
            }
            stack.extend(more.into_iter().filter(|m| is_aux(*m)));
        }
    }
    out
}

/// The system closing at frame `name`, whose body chased once is `body`:
/// the frame's equation and every live aux unknown whose names lie inside
/// the system (the frame, other aux of it). Solved by the order-free
/// solver: the frame's least value, and each aux unknown's. `Foreign`
/// when the body or an aux it reaches holds a frame still open above.
pub fn solve_frame(name: u32, body: &InferredType) -> Result<(Option<InferredType>, Vec<(u32, Option<InferredType>)>), Unspelled> {
    let live: Vec<(u32, Aux)> = AUX.with(|a| {
        let mut v: Vec<(u32, Aux)> = a.borrow().iter().map(|(k, x)| (*k, x.clone())).collect();
        v.sort_by_key(|(k, _)| *k);
        v
    });
    let names_of = |a: &Aux| {
        let mut n = a.base.passes_named();
        if let AuxOp::Extend { value: Some(v), .. } = &a.op {
            n.extend(v.passes_named());
        }
        n
    };
    // The aux of this system: reached from the body, and every live aux
    // whose names are all of the system (a remembered answer may hold one
    // the body no longer reaches).
    let reached = aux_reached(body);
    let mut inside: Vec<u32> = reached.clone();
    loop {
        let before = inside.len();
        for (k, a) in &live {
            if inside.contains(k) {
                continue;
            }
            let ns = names_of(a);
            if !ns.is_empty() && ns.iter().all(|n| *n == name || inside.contains(n)) {
                inside.push(*k);
            }
        }
        if inside.len() == before {
            break;
        }
    }
    let auxes: Vec<(u32, Aux)> = live.into_iter().filter(|(k, _)| inside.contains(k)).collect();
    let mut eqs = vec![Equation { name, term: EqTerm::Body(body) }];
    eqs.extend(auxes.iter().map(|(k, a)| Equation { name: *k, term: EqTerm::Aux(a) }));
    let out = solve_frames(&eqs)?;
    let mut it = out.into_iter();
    let (_, frame) = it.next().expect("the frame's own equation");
    Ok((frame, it.collect()))
}

/// The live aux unknowns that hold `name` (directly or through other aux).
pub fn aux_holding(name: u32) -> Vec<u32> {
    let live: Vec<(u32, Aux)> = AUX.with(|a| a.borrow().iter().map(|(k, x)| (*k, x.clone())).collect());
    let mut out: Vec<u32> = Vec::new();
    loop {
        let before = out.len();
        for (k, a) in &live {
            if out.contains(k) {
                continue;
            }
            let mut ns = a.base.passes_named();
            if let AuxOp::Extend { value: Some(v), .. } = &a.op {
                ns.extend(v.passes_named());
            }
            if ns.iter().any(|n| *n == name || out.contains(n)) {
                out.push(*k);
            }
        }
        if out.len() == before {
            break;
        }
    }
    out.sort_unstable();
    out
}

/// The aux unknowns a system solved are gone with it.
pub fn forget_aux(names: &[u32]) {
    AUX.with(|a| {
        let mut a = a.borrow_mut();
        for n in names {
            a.remove(n);
        }
    });
}

struct Spell<'a> {
    names: &'a HashMap<u32, usize>,
}

fn holds_pending(v: &Value) -> bool {
    match v {
        Value::Object(m) => (m.len() == 1 && m.contains_key("Pending")) || m.values().any(holds_pending),
        Value::Array(a) => a.iter().any(holds_pending),
        _ => false,
    }
}

impl Spell<'_> {
    fn hold(&self, p: &Value) -> Result<Value, Unspelled> {
        if p.get("so_far").is_some_and(|s| !s.is_null()) {
            return Err(Unspelled::Copy);
        }
        let pass = p.get("pass").and_then(Value::as_u64).unwrap_or(0) as u32;
        let x = *self.names.get(&pass).ok_or(Unspelled::Foreign(pass))?;
        Ok(match p.get("part").and_then(Value::as_array).filter(|a| !a.is_empty()) {
            Some(part) => json!({ "read": [{ "x": x }, part] }),
            None => json!({ "x": x }),
        })
    }

    /// A TYPE's serde form as a term: names become unknowns, the join and
    /// the wrappers operators, any other constructor holding a name a
    /// template with holes.
    fn term(&self, v: &Value) -> Result<Value, Unspelled> {
        if !holds_pending(v) {
            return Ok(json!({ "ty": v }));
        }
        if let Some((k, inner)) = v.as_object().filter(|m| m.len() == 1).and_then(|m| m.iter().next()) {
            match k.as_str() {
                "Pending" => return self.hold(inner),
                "Union" => {
                    let arms = inner.as_array().into_iter().flatten().map(|a| self.term(a)).collect::<Result<Vec<_>, _>>()?;
                    return Ok(json!({ "join": arms }));
                }
                "Open" => return Ok(json!({ "open": self.term(inner)? })),
                "Hopefully" => return Ok(json!({ "hope": self.term(inner)? })),
                "Optional" => return Ok(json!({ "optional": self.term(inner)? })),
                _ => {}
            }
        }
        Ok(json!({ "tmpl": self.holes(v)? }))
    }

    fn holes(&self, v: &Value) -> Result<Value, Unspelled> {
        Ok(match v {
            Value::Object(m) if m.len() == 1 && m.contains_key("Pending") => json!({ "$t": self.term(v)? }),
            Value::Object(m) => Value::Object(m.iter().map(|(k, x)| Ok((k.clone(), self.holes(x)?))).collect::<Result<Map<String, Value>, Unspelled>>()?),
            Value::Array(a) => Value::Array(a.iter().map(|x| self.holes(x)).collect::<Result<_, _>>()?),
            x => x.clone(),
        })
    }
}

/// The system's document (`lab/IR.md`): one SCC of every equation.
pub fn document(eqs: &[Equation<'_>]) -> Result<Value, Unspelled> {
    let names: HashMap<u32, usize> = eqs.iter().enumerate().map(|(i, e)| (e.name, i)).collect();
    let spell = Spell { names: &names };
    let mut unknowns = Vec::new();
    let mut equations = Vec::new();
    let mut asks = Vec::new();
    let ty = |t: &InferredType| serde_json::to_value(t).map_err(|err| Unspelled::Refused(err.to_string()));
    for (i, e) in eqs.iter().enumerate() {
        let (label, term) = match e.term {
            EqTerm::Body(t) => (format!("frame{}", e.name), spell.term(&ty(t)?)?),
            EqTerm::Aux(a) => {
                let base = spell.term(&ty(&a.base)?)?;
                let term = match &a.op {
                    AuxOp::Extend { hops, value, replaces } => json!({ "extend": {
                        "base": base,
                        "hops": serde_json::to_value(hops).map_err(|err| Unspelled::Refused(err.to_string()))?,
                        "value": match value { Some(v) => spell.term(&ty(v)?)?, None => Value::Null },
                        "replaces": replaces,
                    }}),
                    AuxOp::Project(step) => json!({ "project": {
                        "base": base,
                        "step": serde_json::to_value(step).map_err(|err| Unspelled::Refused(err.to_string()))?,
                    }}),
                };
                (format!("aux{}", e.name), term)
            }
        };
        unknowns.push(json!({ "id": i, "scc": 0, "label": label, "engine_known": false, "engine": null }));
        equations.push(json!({ "x": i, "term": term }));
        asks.push(json!({ "key": label, "x": i, "engine": null }));
    }
    let ids: Vec<usize> = (0..eqs.len()).collect();
    Ok(json!({
        "ir_version": 2,
        "path": "engine",
        "unknowns": unknowns,
        "sccs": [{ "id": 0, "unknowns": ids, "canonical_order": ids, "heads": [] }],
        "equations": equations,
        "asks": asks,
    }))
}

/// The least solution of the frames' equations, per frame name, as engine
/// types. `None` for a frame is the bottom (no value: the frame never ends).
pub fn solve_frames(eqs: &[Equation<'_>]) -> Result<Vec<(u32, Option<InferredType>)>, Unspelled> {
    let doc = document(eqs)?;
    let out = ir::run(&doc, None).map_err(Unspelled::Refused)?;
    let by_id: HashMap<u32, Option<Ty>> = out.every.into_iter().collect();
    Ok(eqs
        .iter()
        .enumerate()
        .map(|(i, e)| (e.name, by_id.get(&(i as u32)).cloned().flatten().and_then(|t| t.to_inferred())))
        .collect())
}

/// How two engine answers compare in the solver's order (by meaning).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compared {
    Same,
    Wider,
    Narrower,
    Apart,
    /// One side has no spelling in the solver's types.
    Unspelled,
}

/// `a` against `b`: `Wider` when `a` sits above `b`.
pub fn compare(a: &InferredType, b: &InferredType) -> Compared {
    let (Some(ta), Some(tb)) = (Ty::of_inferred(a), Ty::of_inferred(b)) else { return Compared::Unspelled };
    let mut s = super::graph::Store::new();
    let (x, y) = (s.from_ty(&ta), s.from_ty(&tb));
    match (s.le(x, y), s.le(y, x)) {
        (true, true) => Compared::Same,
        (false, true) => Compared::Wider,
        (true, false) => Compared::Narrower,
        (false, false) => Compared::Apart,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ty(v: Value) -> InferredType {
        serde_json::from_value(v).expect("an engine type")
    }

    fn hold(pass: u32) -> Value {
        json!({ "Pending": { "pass": pass, "so_far": null, "part": [] } })
    }

    /// `my $n = 'a'; $n = [$n] while ...;` closes as a list nested in itself
    /// or the string: the least solution, not a depth the rounds stopped at.
    #[test]
    fn a_frame_holding_itself_solves_to_its_least_value() {
        let t = ty(json!({ "Union": ["String", { "Sequence": { "form": 0, "layout": null, "slots": { "Def": [hold(7)] } } }] }));
        let out = solve_frames(&[Equation { name: 7, term: EqTerm::Body(&t) }]).expect("spelled");
        let (name, v) = &out[0];
        assert_eq!(*name, 7);
        let v = v.as_ref().expect("a value");
        assert!(format!("{v:?}").contains("String"), "{v:?}");
    }

    #[test]
    fn a_hold_of_a_frame_outside_the_system_is_refused() {
        let t = ty(json!({ "Union": ["String", hold(3)] }));
        assert_eq!(solve_frames(&[Equation { name: 7, term: EqTerm::Body(&t) }]).err(), Some(Unspelled::Foreign(3)));
    }

    #[test]
    fn two_frames_holding_each_other_solve_jointly() {
        let a = ty(json!({ "Union": ["Numeric", hold(2)] }));
        let b = ty(json!({ "Union": ["String", hold(1)] }));
        let out = solve_frames(&[Equation { name: 1, term: EqTerm::Body(&a) }, Equation { name: 2, term: EqTerm::Body(&b) }]).expect("spelled");
        assert_eq!(out[0].1, out[1].1, "{out:?}");
    }
}
