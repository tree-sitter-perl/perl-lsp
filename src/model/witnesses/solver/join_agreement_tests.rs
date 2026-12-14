//! The engine's own join (`file_analysis::join`) against the solver's, on
//! random closed values: an operation the engine evaluates natively on a
//! solved operand must give what the solver's term gives (the switch's
//! condition, docs/adr/order-free-solver.md). The census groups every
//! disagreement by the arms involved; it is information until the engine's
//! join follows the lattice.

use super::graph::{Slot, Store, N};
use super::solve::Rng;
use super::ty::Ty;
use crate::model::file_analysis::{join, InferredType, LatticeRules, Subsumption};
use std::collections::BTreeMap;

fn coin(r: &mut Rng, pct: u64) -> bool {
    r.next() % 100 < pct
}

fn value(s: &mut Store, r: &mut Rng, depth: u32) -> N {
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
            for key in ["a", "b"] {
                if coin(r, 60) {
                    let v = value(s, r, depth - 1);
                    let v = if coin(r, 25) { s.with_hope(v) } else { v };
                    keys.push((key.to_string(), Slot { n: v }));
                }
            }
            let rest = coin(r, 25).then(|| {
                let st = s.atom("String");
                let v = value(s, r, depth - 1);
                (Slot { n: st }, Slot { n: v })
            });
            let form = (r.next() % 2) as u8;
            s.hash(form, keys, rest)
        }
        _ => {
            let n = (r.next() % 3) as usize;
            let slots: Vec<Slot> = (0..n).map(|_| Slot { n: value(s, r, depth - 1) }).collect();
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
fn census(count: u64, seed: u64) -> ([u64; 5], BTreeMap<String, (u64, String)>) {
    let mut r = Rng(seed);
    let mut tally = [0u64; 5];
    let mut classes: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for _ in 0..count {
        let mut s = Store::new();
        let many = |s: &mut Store, r: &mut Rng| {
            let n = 1 + r.next() % 4;
            let arms: Vec<N> = (0..n).map(|_| value(s, r, 2)).collect();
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
        // Perl's rules: the solver's lattice is Perl's
        let perl = LatticeRules::new(&[Subsumption::ObjectAbsorbsHash, Subsumption::BoolIntoNumeric, Subsumption::ClassNameIsClass]);
        let ej: InferredType = join(&ea, &eb, &perl);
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
        let mut s2 = Store::new();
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
#[ignore = "census: run with --ignored --nocapture"]
fn engine_join_against_the_solver() {
    let (tally, classes) = census(20000, 7);
    eprintln!("agree {} engine wider {} engine narrower {} apart {} unspelled {}", tally[0], tally[1], tally[2], tally[3], tally[4]);
    let mut by: Vec<_> = classes.into_iter().collect();
    by.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));
    for (k, (n, ex)) in by.iter().take(25) {
        eprintln!("{n:5}  {k}\n    {ex}");
    }
}
