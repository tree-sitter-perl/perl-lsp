//! Load one `<n>.eq.json` (lab/IR.md), solve it, write its answers.

use super::graph::{CellMeter, Store};
use super::solve::{solve_system, Rng, SolveStats, Solver, System};
use super::term::{Members, ParseStats, Parser};
use super::ty::Ty;
use serde_json::{json, Value};
use std::collections::HashMap;

pub struct Outcome {
    /// Per answer: (engine cell, oracle cell, the system holds no opaque
    /// and drops no name), where the file carries them (IR v1).
    pub refs: Vec<(Value, Value, bool)>,
    pub unknown_rows: Vec<(u32, Option<Ty>, Value, bool)>,
    /// Every unknown's answer, by the id the file gave it (the order check
    /// compares all of them, aux unknowns included), unsettled: a method
    /// invocant stays `FirstParam` for the frame that hands it on.
    pub every: Vec<(u32, Option<Ty>)>,
    /// `[[equiv_key, {"type": T} | null], ...]`, as `--equiv-dump` writes answers.
    pub answers: Vec<(Value, Option<Ty>)>,
    pub solve: SolveStats,
    pub parse: ParseStats,
    pub graph: super::graph::Stats,
    pub notes: Vec<String>,
    /// Rounds per SCC, keyed by the smallest id the file gave its unknowns
    /// (so the order check compares them across relabelings), in key order.
    pub rounds: Vec<(u32, u64)>,
}

/// `Member { owner: "C", name: "m", aspect: Returns, .. }` or an explicit
/// `"member": ["C", "m"]` on the unknown.
fn member_of(u: &Value) -> Option<(String, String)> {
    if let Some(m) = u.get("member").and_then(|m| m.as_array()) {
        return Some((m[0].as_str()?.to_string(), m[1].as_str()?.to_string()));
    }
    let a = u.get("attachment")?.as_str()?;
    if !a.contains("Member") || a.contains("Effects") || a.contains("Holds") {
        return None;
    }
    let field = |f: &str| -> Option<String> {
        let i = a.find(&format!("{f}: \""))? + f.len() + 3;
        let j = a[i..].find('"')? + i;
        Some(a[i..j].to_string())
    };
    Some((field("owner")?, field("name")?))
}

/// Shuffle every join's and case's arm order (the order check's other half).
fn shuffle_json(v: &mut Value, rng: &mut Rng) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if (k == "join" || k == "case") && x.is_array() {
                    rng.shuffle(x.as_array_mut().unwrap());
                }
                shuffle_json(x, rng);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| shuffle_json(x, rng)),
        _ => {}
    }
}

/// Rename every unknown by a random permutation (the order check's third
/// half): no answer may depend on which id an unknown carries.
fn relabel(doc: &mut Value, rng: &mut Rng) -> HashMap<u64, u64> {
    let ids: Vec<u64> = doc.get("unknowns").and_then(|u| u.as_array()).into_iter().flatten().filter_map(|u| u["id"].as_u64()).collect();
    let mut perm = ids.clone();
    rng.shuffle(&mut perm);
    let map: HashMap<u64, u64> = ids.into_iter().zip(perm).collect();
    fn refs(v: &mut Value, map: &HashMap<u64, u64>) {
        match v {
            Value::Object(m) => {
                for (k, x) in m.iter_mut() {
                    if k == "x" {
                        if let Some(n) = x.as_u64() {
                            *x = Value::from(*map.get(&n).unwrap_or(&n));
                            continue;
                        }
                    }
                    refs(x, map);
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|x| refs(x, map)),
            _ => {}
        }
    }
    for k in ["equations", "asks"] {
        if let Some(v) = doc.get_mut(k) {
            refs(v, &map);
        }
    }
    let ren = |x: &mut Value| {
        if let Some(n) = x.as_u64() {
            *x = Value::from(*map.get(&n).unwrap_or(&n));
        }
    };
    for u in doc.get_mut("unknowns").and_then(|u| u.as_array_mut()).into_iter().flatten() {
        ren(&mut u["id"]);
    }
    for c in doc.get_mut("sccs").and_then(|u| u.as_array_mut()).into_iter().flatten() {
        for k in ["unknowns", "canonical_order", "heads"] {
            for x in c.get_mut(k).and_then(|u| u.as_array_mut()).into_iter().flatten() {
                ren(x);
            }
        }
    }
    map
}

pub fn run(doc: &Value, seed: Option<u64>) -> Result<Outcome, String> {
    run_with(doc, seed, true)
}

/// Why a run gave no outcome.
#[derive(Debug)]
pub enum Refusal {
    /// The system is not one the solver reads (its message).
    Refused(String),
    /// The store's meter ran out before the system settled.
    Spent,
}

impl From<String> for Refusal {
    fn from(m: String) -> Refusal {
        Refusal::Refused(m)
    }
}

impl From<&str> for Refusal {
    fn from(m: &str) -> Refusal {
        Refusal::Refused(m.to_string())
    }
}

/// `every`: also print every unknown (the unknown-level order check and the
/// out file). Off, only the asks print, as an editor would.
pub fn run_with(doc: &Value, seed: Option<u64>, every: bool) -> Result<Outcome, String> {
    run_in(doc, seed, every, None).map_err(|r| match r {
        Refusal::Refused(m) => m,
        Refusal::Spent => "spent".to_string(),
    })
}

/// `run`, every cell the store makes charged to `meter`.
pub fn run_metered(doc: &Value, meter: CellMeter) -> Result<Outcome, Refusal> {
    run_in(doc, None, true, Some(meter))
}

fn run_in(doc: &Value, seed: Option<u64>, every: bool, meter: Option<CellMeter>) -> Result<Outcome, Refusal> {
    // a shuffled run edits its own copy; an unshuffled one reads the caller's
    let mut rng = seed.map(Rng);
    // new id -> the id the file gave, so every unknown compares across orders
    let mut original: HashMap<u32, u32> = HashMap::new();
    let owned: Option<Value> = rng.as_mut().map(|r| {
        let mut d = doc.clone();
        shuffle_json(&mut d, r);
        original = relabel(&mut d, r).into_iter().map(|(o, n)| (n as u32, o as u32)).collect();
        d
    });
    let doc: &Value = owned.as_ref().unwrap_or(doc);
    // the asker's language rules, which the document carries
    let cfg = super::graph::SolveConfig { rules: super::graph::LangRules::from_json(doc.get("rules")), ..Default::default() };
    let mut store = match meter {
        Some(m) => Store::with_config(cfg).metered(m),
        None => Store::with_config(cfg),
    };
    let mut constants = HashMap::new();
    for c in doc.get("constants").and_then(|c| c.as_array()).into_iter().flatten() {
        let id = c["id"].as_u64().ok_or("constant id")? as u32;
        let t = Ty::parse(&c["value"]).map_err(|e| e.0)?;
        let n = store.from_ty(&t);
        constants.insert(id, n);
    }
    let mut members = Members::default();
    let mut labels = HashMap::new();
    let mut sys = System::default();
    for u in doc.get("unknowns").and_then(|c| c.as_array()).into_iter().flatten() {
        let id = u["id"].as_u64().ok_or("unknown id")? as u32;
        sys.unknowns.push(id);
        if let Some(l) = u.get("label").and_then(|l| l.as_str()) {
            labels.insert(id, l.to_string());
        }
        if let Some((c, m)) = member_of(u) {
            members.by_method.entry(m).or_default().push((c, id));
        }
    }
    for v in members.by_method.values_mut() {
        v.sort();
    }
    for s in doc.get("sccs").and_then(|c| c.as_array()).into_iter().flatten() {
        let order = s.get("canonical_order").or_else(|| s.get("unknowns")).and_then(|o| o.as_array());
        for (i, x) in order.into_iter().flatten().enumerate() {
            if let Some(x) = x.as_u64() {
                sys.rank.insert(x as u32, i);
            }
        }
    }
    let v1 = doc.get("ir_version").and_then(|v| v.as_u64()).unwrap_or(0) >= 1;
    let mut parser = Parser { store: &mut store, members: &members, constants: &constants, stats: ParseStats::default(), notes: vec![], fresh: 1 << 30, extra: vec![] };
    // which systems hold an opaque term or a dropped name (their answers prove nothing)
    let mut sys_of: HashMap<u32, u64> = HashMap::new();
    for u in doc.get("unknowns").and_then(|c| c.as_array()).into_iter().flatten() {
        sys_of.insert(u["id"].as_u64().unwrap_or(0) as u32, u.get("scc").and_then(|s| s.as_u64()).unwrap_or(0));
    }
    let mut dirty_sys: std::collections::HashSet<u64> = Default::default();
    for e in doc.get("equations").and_then(|c| c.as_array()).into_iter().flatten() {
        let id = e["x"].as_u64().unwrap_or(0) as u32;
        let opaque = e["term"].to_string().contains("\"opaque\"");
        let dropped = e.get("dropped").and_then(|d| d.as_array()).is_some_and(|d| !d.is_empty());
        if opaque || dropped {
            dirty_sys.insert(sys_of.get(&id).copied().unwrap_or(u64::MAX));
        }
    }
    let mut known: std::collections::HashSet<u32> = sys.unknowns.iter().copied().collect();
    for e in doc.get("equations").and_then(|c| c.as_array()).into_iter().flatten() {
        let id = e["x"].as_u64().ok_or("equation x")? as u32;
        let t = if v1 { parser.term_v1(&e["term"]) } else { parser.term(&e["term"]) }.map_err(|m| format!("equation for x{id}: {m}"))?;
        if !known.contains(&id) {
            known.insert(id);
            sys.unknowns.push(id);
        }
        if sys.eqs.insert(id, t).is_some() {
            return Err(format!("x{id} has two equations").into());
        }
    }
    for (id, t) in std::mem::take(&mut parser.extra) {
        sys.unknowns.push(id);
        sys.eqs.insert(id, t);
    }
    let parse = parser.stats.clone();
    let notes = parser.notes.clone();
    sys.unknowns.sort();
    let mut solver = Solver::new(&mut store);
    solver.labels = labels;
    let sol = solve_system(&mut solver, &sys, rng.as_mut());
    let solve = solver.stats.clone();
    drop(solver);
    if store.spent() {
        return Err(Refusal::Spent);
    }
    let mut rounds: Vec<(u32, u64)> = solve.rounds.iter().map(|(comp, r)| (comp.iter().map(|x| *original.get(x).unwrap_or(x)).min().unwrap_or(0), *r)).collect();
    rounds.sort();
    // asks: the equiv keys answers are filed under
    let mut asks: Vec<(u32, Value)> = vec![];
    let mut refs: Vec<(Value, Value, bool)> = vec![];
    match doc.get("asks").and_then(|a| a.as_array()) {
        Some(a) => {
            for q in a {
                // v1: an ask on no unknown is a frozen constant, not the lab's to answer
                let Some(x) = q["x"].as_u64() else { continue };
                let x = x as u32;
                let key = q.get("key").or_else(|| q.get("equiv_key")).cloned().unwrap_or(Value::Null);
                asks.push((x, key));
                let clean = !dirty_sys.contains(&sys_of.get(&x).copied().unwrap_or(u64::MAX));
                refs.push((q.get("engine").cloned().unwrap_or(Value::Null), q.get("oracle").cloned().unwrap_or(Value::Null), clean));
            }
        }
        None => {
            for &u in &sys.unknowns {
                asks.push((u, json!(format!("x{u}"))));
            }
        }
    }
    // every unknown the engine knows a value of, for the unknown-level score
    let mut urows: Vec<(u32, Value, bool)> = vec![];
    if v1 {
        for u in doc.get("unknowns").and_then(|c| c.as_array()).into_iter().flatten() {
            if u.get("engine_known").and_then(|b| b.as_bool()) == Some(true) {
                let id = u["id"].as_u64().unwrap_or(0) as u32;
                let clean = !dirty_sys.contains(&sys_of.get(&id).copied().unwrap_or(u64::MAX));
                urows.push((id, u.get("engine").cloned().unwrap_or(Value::Null), clean));
            }
        }
    }
    let mut roots: Vec<u32> = asks.iter().map(|(x, _)| sol.get(x).copied().unwrap_or(store.unknown)).collect();
    roots.extend(urows.iter().map(|(x, _, _)| sol.get(x).copied().unwrap_or(store.unknown)));
    let mut every_ids: Vec<u32> = if every { sys.unknowns.iter().copied().collect() } else { vec![] };
    every_ids.sort();
    roots.extend(every_ids.iter().map(|x| sol.get(x).copied().unwrap_or(store.unknown)));
    // Each unknown printed is the value of its own root: what names a def
    // of a recursion it is (by the file's id, as `every` reports it).
    let mut tags: Vec<Option<u32>> = vec![None; asks.len() + urows.len()];
    tags.extend(every_ids.iter().map(|x| Some(*original.get(x).unwrap_or(x))));
    let mut tys = store.finalize_tagged(&roots, &tags);
    let etys = tys.split_off(asks.len() + urows.len());
    let mut every: Vec<(u32, Option<Ty>)> = every_ids.iter().map(|x| *original.get(x).unwrap_or(x)).zip(etys).collect();
    every.sort_by_key(|e| e.0);
    let utys = tys.split_off(asks.len());
    let answers = asks.into_iter().zip(tys).map(|((_, k), t)| (k, t.map(Ty::settled))).collect();
    let unknown_rows = urows.into_iter().zip(utys).map(|((x, e, c), t)| (x, t, e, c)).collect();
    store.stats.max_cell_evals = store.max_cell_evals();
    store.stats.cells_by_kind = store.cell_kinds();
    let graph = store.stats.clone();
    Ok(Outcome { answers, refs, unknown_rows, every, solve, parse, graph, notes, rounds })
}

pub fn every_json(o: &Outcome) -> Value {
    Value::Array(o.every.iter().map(|(k, t)| json!([format!("u{k}"), t.as_ref().map(|t| json!({ "type": t.to_json() })).unwrap_or(Value::Null)])).collect())
}

pub fn answers_json(o: &Outcome) -> Value {
    Value::Array(
        o.answers
            .iter()
            .map(|(k, t)| json!([k, t.as_ref().map(|t| json!({ "type": t.to_json() })).unwrap_or(Value::Null)]))
            .collect(),
    )
}
