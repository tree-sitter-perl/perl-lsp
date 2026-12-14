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

/// One frame's equation: the frame's name and its body's answer.
pub struct Equation<'a> {
    pub name: u32,
    pub term: &'a InferredType,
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
    for (i, e) in eqs.iter().enumerate() {
        let v = serde_json::to_value(e.term).map_err(|err| Unspelled::Refused(err.to_string()))?;
        let label = format!("frame{}", e.name);
        unknowns.push(json!({ "id": i, "scc": 0, "label": label, "engine_known": false, "engine": null }));
        equations.push(json!({ "x": i, "term": spell.term(&v)? }));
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
        let out = solve_frames(&[Equation { name: 7, term: &t }]).expect("spelled");
        let (name, v) = &out[0];
        assert_eq!(*name, 7);
        let v = v.as_ref().expect("a value");
        assert!(format!("{v:?}").contains("String"), "{v:?}");
    }

    #[test]
    fn a_hold_of_a_frame_outside_the_system_is_refused() {
        let t = ty(json!({ "Union": ["String", hold(3)] }));
        assert_eq!(solve_frames(&[Equation { name: 7, term: &t }]).err(), Some(Unspelled::Foreign(3)));
    }

    #[test]
    fn two_frames_holding_each_other_solve_jointly() {
        let a = ty(json!({ "Union": ["Numeric", hold(2)] }));
        let b = ty(json!({ "Union": ["String", hold(1)] }));
        let out = solve_frames(&[Equation { name: 1, term: &a }, Equation { name: 2, term: &b }]).expect("spelled");
        assert_eq!(out[0].1, out[1].1, "{out:?}");
    }
}
