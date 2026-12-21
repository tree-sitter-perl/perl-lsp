//! The engine's own join (`file_analysis::join`) against the solver's, on
//! random closed values: an operation the engine evaluates natively on a
//! solved operand must give what the solver's term gives (the switch's
//! condition, docs/adr/order-free-solver.md). Any disagreement fails, shown
//! grouped by the arms involved.

use super::graph::{SolveConfig, Slot, Store, N};
use super::solve::Rng;
use super::ty::Ty;
use crate::model::file_analysis::{join, InferredType, LatticeRules, Subsumption};
use std::collections::BTreeMap;

fn coin(r: &mut Rng, pct: u64) -> bool {
    r.next() % 100 < pct
}

fn value(s: &mut Store, r: &mut Rng, depth: u32, names: &[&str]) -> N {
    let k = if depth == 0 { r.next() % 6 } else { r.next() % 10 };
    match k {
        0 => s.atom("Numeric"),
        1 => s.atom("String"),
        2 => s.undef,
        3 => s.class("Foo"),
        4 => s.unknown,
        5 => match r.next() % 5 {
            0 => s.atom("HashRef"),
            1 => s.atom("ArrayRef"),
            2 => s.atom("Bool"),
            3 => s.class("Bar"),
            _ => s.class("Baz"),
        },
        6 | 7 => {
            let mut keys = vec![];
            for key in names {
                if coin(r, 60) {
                    let v = value(s, r, depth - 1, names);
                    let v = if coin(r, 25) { s.with_hope(v) } else { v };
                    keys.push((key.to_string(), Slot { n: v }));
                }
            }
            let rest = coin(r, 25).then(|| {
                let st = s.atom("String");
                let v = value(s, r, depth - 1, names);
                (Slot { n: st }, Slot { n: v })
            });
            let form = (r.next() % 2) as u8;
            s.hash(form, keys, rest)
        }
        _ => {
            let n = (r.next() % 3) as usize;
            let slots: Vec<Slot> = (0..n).map(|_| Slot { n: value(s, r, depth - 1, names) }).collect();
            let rest = u32::from(n > 0 && coin(r, 40));
            let form = (r.next() % 2) as u8;
            s.seq(form, slots, rest, 0)
        }
    }
}

fn kind(t: &Ty) -> String {
    let j = t.to_json();
    match &j {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Object(m) => m.keys().next().cloned().unwrap_or_default(),
        _ => "?".into(),
    }
}

/// (agree, wider, narrower, apart, unspelled) and the disagreeing kind pairs.
/// `rules`: the language's lattice, laid on both sides; `names`: the keys
/// its random hashes draw from.
fn census(count: u64, seed: u64, rules: &LatticeRules, names: &[&str]) -> ([u64; 5], BTreeMap<String, (u64, String)>) {
    let cfg = || SolveConfig { rules: super::engine::lang_rules(rules), ..Default::default() };
    let mut r = Rng(seed);
    let mut tally = [0u64; 5];
    let mut classes: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for _ in 0..count {
        let mut s = Store::with_config(cfg());
        let many = |s: &mut Store, r: &mut Rng| {
            let n = 1 + r.next() % 4;
            let arms: Vec<N> = (0..n).map(|_| value(s, r, 2, names)).collect();
            s.join(&arms)
        };
        let (a, b) = (many(&mut s, &mut r), many(&mut s, &mut r));
        let a = if coin(&mut r, 20) { s.with_hope(a) } else { a };
        let b = if coin(&mut r, 20) { let u = s.unknown; s.join(&[b, u]) } else { b };
        let j = s.join(&[a, b]);
        let tys = s.finalize(&[a, b, j]);
        let (Some(ta), Some(tb), Some(tj)) = (&tys[0], &tys[1], &tys[2]) else { continue };
        let (Some(ea), Some(eb)) = (ta.to_inferred(), tb.to_inferred()) else {
            tally[4] += 1;
            continue;
        };
        let ej: InferredType = join(&ea, &eb, rules);
        let Some(tej) = Ty::of_inferred(&ej) else {
            tally[4] += 1;
            continue;
        };
        // the solver's answer as the engine reads it back
        let Some(tj) = tj.to_inferred().and_then(|t| Ty::of_inferred(&t)) else {
            tally[4] += 1;
            continue;
        };
        let tj = &tj;
        let mut s2 = Store::with_config(cfg());
        let (x, y) = (s2.from_ty(&tej), s2.from_ty(tj));
        let at = match (s2.le(x, y), s2.le(y, x)) {
            (true, true) => 0,
            (false, true) => 1,
            (true, false) => 2,
            (false, false) => 3,
        };
        tally[at] += 1;
        if at != 0 {
            let name = ["", "engine wider", "engine narrower", "apart"][at];
            let key = format!("{name}: {} | {}", kind(ta), kind(tb));
            let e = classes.entry(key).or_insert((0, String::new()));
            e.0 += 1;
            if e.1.is_empty() {
                let show = |t: &Ty| serde_json::to_string(&t.to_json()).unwrap_or_default();
                e.1 = format!("a {}\n    b {}\n    engine {}\n    solver {}", show(ta), show(tb), show(&tej), show(tj));
            }
        }
    }
    (tally, classes)
}

#[test]
fn engine_join_agrees_with_the_solver() {
    agrees(&LatticeRules::new(&[Subsumption::BoolIntoNumeric, Subsumption::ClassNameIsClass]), &["a", "b"]);
}

/// Where a list is a map (PHP): a list meets a map as the map its
/// positions make, on both sides. 43 of 20,000 disagree, each a value the
/// solver joins as one n-ary join and the engine as two steps, which this
/// rule answers differently (`join_law_tests`' TODO(list-into-map-laws)):
/// it runs once that law holds.
#[test]
#[ignore = "a list's positions are kept or dropped by whether it met a map first (TODO(list-into-map-laws))"]
fn engine_join_agrees_with_the_solver_where_a_list_is_a_map() {
    agrees(&LatticeRules::new(&[Subsumption::ListIntoMap]), &["a", "0", "1"]);
}

fn agrees(rules: &LatticeRules, names: &[&str]) {
    let (tally, classes) = census(20000, 7, rules, names);
    let mut by: Vec<_> = classes.into_iter().collect();
    by.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));
    let shown: Vec<String> = by.iter().take(10).map(|(k, (n, ex))| format!("{n:5}  {k}\n    {ex}")).collect();
    assert!(
        tally[1..].iter().all(|&n| n == 0),
        "agree {} engine wider {} engine narrower {} apart {} unspelled {}\n{}",
        tally[0],
        tally[1],
        tally[2],
        tally[3],
        tally[4],
        shown.join("\n")
    );
}

/// The solver's join and order where a list is a map, against the engine's,
/// on the shapes the rule is for: a list meeting a map of its form joins as
/// the map its positions make (`ArrayRef` as the map of anything by
/// number), and one of the other form stays beside it.
#[test]
fn a_list_meets_a_map_as_one_where_a_list_is_a_map() {
    let rules = LatticeRules::new(&[Subsumption::ListIntoMap]);
    let cfg = || SolveConfig { rules: super::engine::lang_rules(&rules), ..Default::default() };
    let cases = [
        (r#"{"Sequence":{"form":0,"layout":null,"slots":{"Def":["Numeric","String"]}}}"#, r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["k","String"]]},"rest":null}}"#),
        (r#"{"Sequence":{"form":0,"layout":[1,0],"slots":{"Def":["Numeric","String"]}}}"#, r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["0","String"]]},"rest":null}}"#),
        (r#""ArrayRef""#, r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a","Numeric"]]},"rest":null}}"#),
        (r#"{"Sequence":{"form":0,"layout":null,"slots":{"Def":["Numeric"]}}}"#, r#""HashRef""#),
        (r#"{"Sequence":{"form":1,"layout":null,"slots":{"Def":["Numeric"]}}}"#, r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["k","String"]]},"rest":null}}"#),
    ];
    for (ja, jb) in cases {
        let parse = |j: &str| Ty::parse(&serde_json::from_str(j).expect("json")).expect("a type");
        let (ta, tb) = (parse(ja), parse(jb));
        let mut s = Store::with_config(cfg());
        let (a, b) = (s.from_ty(&ta), s.from_ty(&tb));
        let j = s.join(&[a, b]);
        let solver = s.finalize(&[j]).pop().flatten().expect("solved");
        let engine = join(&ta.to_inferred().expect("a"), &tb.to_inferred().expect("b"), &rules);
        let engine = Ty::of_inferred(&engine).expect("spelled");
        let mut s2 = Store::with_config(cfg());
        let (x, y) = (s2.from_ty(&engine), s2.from_ty(&solver));
        let show = |t: &Ty| serde_json::to_string(&t.to_json()).unwrap_or_default();
        assert!(s2.le(x, y) && s2.le(y, x), "{ja} ⊔ {jb}\n  engine {}\n  solver {}", show(&engine), show(&solver));
        // each side sits under the join
        let (pa, pb, pj) = (s.from_ty(&ta), s.from_ty(&tb), s.from_ty(&solver));
        assert!(s.le(pa, pj) && s.le(pb, pj), "{ja} ⊔ {jb}: a side above the join {}", show(&solver));
    }
}
