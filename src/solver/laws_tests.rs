//! Property test of the lattice laws over random closed values.
//!
//! Every law is checked on canonical TYPEs (`Store::finalize`), so two
//! values are equal exactly when they denote the same regular tree.
//! A count whose name says it measures precision (a lossy distribution, the
//! meaning order beside the join's, how many parallel rounds a set of writes takes) is not a law:
//! its count per seed is pinned (`PRECISION`), so a change that makes the
//! lattice lossier or slower to settle fails until the pin moves with it.

use super::graph::{Hop, LangRules, PStep, SolveConfig, Slot, Step, Store, N, UNION_WIDTH_CAP};
use super::solve::Rng;
use super::ty::Ty;
use std::collections::BTreeMap;

#[allow(dead_code)]
fn pick<'a, X>(r: &mut Rng, xs: &'a [X]) -> &'a X {
    &xs[(r.next() % xs.len() as u64) as usize]
}

fn coin(r: &mut Rng, pct: u64) -> bool {
    r.next() % 100 < pct
}

fn slot(s: &mut Store, n: N, hoped: bool) -> Slot {
    Slot { n: if hoped { s.with_hope(n) } else { n } }
}

fn value(s: &mut Store, r: &mut Rng, depth: u32) -> N {
    let k = if depth == 0 { r.next() % 5 } else { r.next() % 9 };
    match k {
        0 => s.atom("Numeric"),
        1 => s.atom("String"),
        2 => s.undef,
        3 => s.class("Foo"),
        4 => s.unknown,
        5 | 6 => {
            let mut keys = vec![];
            for key in ["a", "b"] {
                if coin(r, 60) {
                    let v = value(s, r, depth - 1);
                    let hs1 = slot(s, v, coin(r, 25));
                    keys.push((key.to_string(), hs1));
                }
            }
            let rest = coin(r, 25).then(|| {
                let st = s.atom("String");
                let v = value(s, r, depth - 1);
                (Slot { n: st }, Slot { n: v })
            });
            s.hash(0, keys, rest)
        }
        7 | 8 => {
            let n = (r.next() % 3) as usize;
            let slots: Vec<Slot> = (0..n).map(|_| { let v = value(s, r, depth - 1); Slot { n: v } }).collect();
            let rest = if n > 0 && coin(r, 40) { 1 + (r.next() % n as u64) as u32 } else { 0 };
            s.seq(0, slots, rest)
        }
        _ => unreachable!(),
    }
}

#[derive(Clone, Debug)]
struct Write {
    hops: Vec<Hop>,
    has_value: bool,
}

fn w(hops: &[Hop], has_value: bool) -> Write {
    Write { hops: hops.to_vec(), has_value }
}

fn writes() -> Vec<Write> {
    use Hop::*;
    let a = || Hash("a".into());
    let b = || Hash("b".into());
    vec![
        w(&[a()], true),
        w(&[a(), b()], true),
        w(&[a(), Index(0)], true),
        w(&[Index(0)], true),
        w(&[Index(1)], true),
        w(&[Index(-1)], true),
        w(&[Index(0), a()], true),
        w(&[AnyKey], true),
        w(&[AnyKey, b()], true),
        w(&[AnyIndex], true),
        w(&[Unknown], false),
        w(&[Append], true),
        w(&[Prepend], true),
        w(&[Shift], false),
        w(&[Pop], false),
        w(&[Insert(0)], true),
        w(&[Insert(1)], true),
        w(&[Clear], false),
        w(&[a(), Append], true),
        w(&[a(), Pop], false),
        w(&[a(), Replaces], false),
        w(&[a(), b(), Append], true),
        w(&[Index(0), a(), b()], true),
        w(&[a(), Index(0), Pop], false),
        w(&[b(), a(), Unknown], false),
        w(&[Extend], true),
        w(&[a(), Extend], true),
        w(&[Reorder], false),
        w(&[AnyEntry], true),
        w(&[AnyEntry, b()], true),
        w(&[Default("a".into())], true),
        w(&[b(), Default("a".into())], true),
    ]
}

/// The read of one key, as the engine asks it.
fn key(k: &str) -> Step {
    Step::P(PStep::HashKey(k.into()))
}

/// The read of one index.
fn index(i: i64) -> Step {
    Step::P(PStep::ArrayIndex(i))
}

fn reads() -> Vec<Vec<Step>> {
    vec![
        vec![key("a")],
        vec![key("a"), key("b")],
        vec![index(0)],
        vec![index(1)],
        vec![Step::P(PStep::Element)],
        vec![Step::P(PStep::Slot(0))],
        vec![Step::P(PStep::Slot(1))],
    ]
}

fn apply(s: &mut Store, x: N, wr: &Write, v: N) -> N {
    let path: Vec<Step> = wr.hops.iter().cloned().map(Step::W).collect();
    let v = if wr.has_value { v } else { s.novalue };
    s.extend(x, path, v)
}

struct Laws {
    tally: BTreeMap<String, (u64, u64, Option<String>, BTreeMap<String, u64>)>,
}

impl Laws {
    fn check(&mut self, s: &mut Store, law: &str, op: &str, lhs: N, rhs: N, leq: bool, ctx: &dyn Fn(&mut Store) -> String) {
        let law_owned;
        let mut law = law;
        if !leq && law.contains("distributes") {
            let t = s.finalize(&[lhs, rhs]);
            if t[0] != t[1] {
                // W(a|b) >= W(a)|W(b) always holds when W is monotone; equal
                // is exact, wider is a lossy join, anything else is wrong
                let j = s.join(&[lhs, rhs]);
                let u = s.finalize(&[j, lhs]);
                let wider = u[0] == u[1] || s.le(rhs, lhs);
                law_owned = format!("{law} ({})", if wider { "lossy" } else { "WRONG" });
                law = &law_owned;
            }
        }
        let ok = if leq {
            let j = s.join(&[lhs, rhs]);
            let t = s.finalize(&[j, rhs]);
            // the join order is coarser than meaning where no least layout
            // exists (two open lists); meaning order decides
            // the order the rounds need is the join's own (a <= b iff
            // a|b = b on representations); meaning order is reported beside
            // it, as information only
            let held = t[0] == t[1];
            if !held && s.le(lhs, rhs) {
                self.tally.entry(format!("{law} (below by meaning)")).or_default().0 += 1;
            }
            held
        } else {
            let t = s.finalize(&[lhs, rhs]);
            t[0] == t[1]
        };
        let e = self.tally.entry(law.to_string()).or_default();
        e.0 += 1;
        if !ok {
            e.1 += 1;
            *e.3.entry(op.to_string()).or_default() += 1;
            if e.2.is_none() {
                let t = s.finalize(&[lhs, rhs]);
                e.2 = Some(format!("{}\n      lhs = {}\n      rhs = {}", ctx(s), show(&t[0]), show(&t[1])));
            }
        }
    }
}

fn show(t: &Option<Ty>) -> String {
    match t {
        None => "none".into(),
        Some(t) => serde_json::to_string(&t.to_json()).unwrap_or_default(),
    }
}

pub(super) fn shown(s: &mut Store, n: N) -> String {
    let t = s.finalize(&[n]);
    show(&t[0])
}

/// One arm of every kind the join merges or caps: atoms that absorb
/// (Bool into Numeric, HashRef into a class, ArrayRef over a list), classes,
/// both hash forms, exact and open lists of both forms.
fn one_arm(s: &mut Store, r: &mut Rng) -> N {
    match r.next() % 12 {
        0 => s.atom("Numeric"),
        1 => s.atom("Bool"),
        2 => s.atom("String"),
        3 => s.atom("HashRef"),
        4 => s.atom("ArrayRef"),
        5 => s.class("Foo"),
        6 => s.class("Bar"),
        7 => s.class("Baz"),
        8 | 9 => {
            let form = (r.next() % 2) as u8;
            let v = value(s, r, 1);
            let hs2 = slot(s, v, coin(r, 30));
            s.hash(form, vec![("a".into(), hs2)], None)
        }
        _ => {
            let form = (r.next() % 2) as u8;
            let n = 1 + (r.next() % 3) as usize;
            let slots: Vec<Slot> = (0..n).map(|_| { let v = value(s, r, 1); Slot { n: v } }).collect();
            let rest = if coin(r, 40) { 1 } else { 0 };
            s.seq(form, slots, rest)
        }
    }
}

fn run_laws(count: u64, seed: u64) -> Laws {
    let mut at = (seed, seed ^ 0x5851F42D4C957F2D);
    let mut laws = Laws { tally: BTreeMap::new() };
    for _ in 0..count {
        at = one_round(at, &mut laws);
    }
    laws
}

/// One round of the law checks on fresh values, from the two generators'
/// states; answers their states after it, so a found round can be replayed
/// alone.
fn one_round(at: (u64, u64), laws: &mut Laws) -> (u64, u64) {
    let mut r = Rng(at.0);
    let mut r2 = Rng(at.1);
    let ws = writes();
    let rs = reads();
    {
        let mut s = Store::new(&super::graph::NoRules);
        let a = value(&mut s, &mut r, 3);
        let b = value(&mut s, &mut r, 2);
        let vals = [s.atom("Numeric"), s.atom("String"), s.class("Bar")];
        let vi = (r.next() % 3) as usize;
        let v = vals[vi];
        let vn = ["Numeric", "String", "Bar"][vi];
        let ab = s.join(&[a, b]);
        let ctx_ab = |s: &mut Store, op: &str| format!("{op}\n      a = {}\n      b = {}", shown(s, a), shown(s, b));

        // a scalar use (`PStep::Scalar`) names only the untyped part:
        // monotone, extensive, idempotent, and two uses commute
        {
            let uses = ["Numeric", "String", "Regexp"];
            let u = *pick(&mut r2, &uses);
            let u2 = *pick(&mut r2, &uses);
            let used = |s: &mut Store, x: N, u: &str| s.read(x, &[Step::P(PStep::Scalar(u.into()))]);
            let ua = used(&mut s, a, u);
            let uab = used(&mut s, ab, u);
            laws.check(&mut s, "scalar use monotone", u, ua, uab, true, &|s| ctx_ab(s, "a <= a|b"));
            laws.check(&mut s, "scalar use extensive", u, a, ua, true, &|s| ctx_ab(s, "a <= use(a)"));
            let uua = used(&mut s, ua, u);
            laws.check(&mut s, "scalar use idempotent", u, uua, ua, false, &|s| ctx_ab(s, "use(use(a))"));
            let one = used(&mut s, ua, u2);
            let ua2 = used(&mut s, a, u2);
            let other = used(&mut s, ua2, u);
            laws.check(&mut s, "scalar use order-free", u2, one, other, false, &|s| ctx_ab(s, "use2(use(a)) = use(use2(a))"));
        }

        // kinds monotone (the Top cap's premise): a join never lowers the
        // kind count, at any point of a left fold, and the cap is
        // associative: a random split joins to the flat join
        {
            let k = 1 + (r.next() % (UNION_WIDTH_CAP as u64 + 3)) as usize;
            let mut pool: Vec<N> = (0..k).map(|_| one_arm(&mut s, &mut r)).collect();
            for i in (1..pool.len()).rev() {
                let j = (r.next() % (i as u64 + 1)) as usize;
                pool.swap(i, j);
            }
            let mut acc = pool[0];
            for &p in &pool[1..] {
                let before = s.kinds(acc);
                let next = s.join(&[acc, p]);
                let after = s.kinds(next);
                let e = laws.tally.entry("kinds monotone".into()).or_default();
                e.0 += 1;
                if after < before {
                    e.1 += 1;
                    if e.2.is_none() {
                        e.2 = Some(format!("{} kinds -> {} kinds\n      acc = {}\n      arm = {}\n      join = {}", before, after, shown(&mut s, acc), shown(&mut s, p), shown(&mut s, next)));
                    }
                }
                acc = next;
            }
            let cut = (r.next() % pool.len() as u64) as usize;
            let (l, rr) = pool.split_at(cut.max(1));
            let jl = s.join(l);
            let jr = if rr.is_empty() { s.bottom } else { s.join(rr) };
            let split = s.join(&[jl, jr]);
            let flat = s.join(&pool);
            laws.check(&mut s, "join ACI", "cap split", split, flat, false, &|_| format!("split at {cut} of {k} arms"));
            // one level down: the same arms under one key join (and cap) there
            let wrapped: Vec<N> = pool.iter().map(|&p| s.hash(0, vec![("k".into(), Slot { n: p })], None)).collect();
            let (l, rr) = wrapped.split_at(cut.max(1));
            let jl = s.join(l);
            let jr = if rr.is_empty() { s.bottom } else { s.join(rr) };
            let split = s.join(&[jl, jr]);
            let flat = s.join(&wrapped);
            laws.check(&mut s, "join ACI", "cap split nested", split, flat, false, &|_| format!("split at {cut} of {k} arms, under a key"));
            let inner = s.read(flat, &[key("k")]);
            let ki = s.kinds(inner);
            let kt = s.kinds(acc);
            let e = laws.tally.entry("kinds monotone".into()).or_default();
            e.0 += 1;
            if ki != kt {
                e.1 += 1;
                if e.2.is_none() {
                    e.2 = Some(format!("nested {ki} kinds vs top level {kt}"));
                }
            }
        }

        // le is tied to the join: below in the join's order is below by
        // meaning, and le is a congruence for the join
        {
            let x = one_arm(&mut s, &mut r);
            let y = one_arm(&mut s, &mut r);
            let z = one_arm(&mut s, &mut r);
            for (p, q) in [(a, b), (x, y), (a, x), (y, b)] {
                let pq = s.join(&[p, q]);
                let ok = s.le(p, pq);
                let e = laws.tally.entry("le above the join".into()).or_default();
                e.0 += 1;
                if !ok {
                    e.1 += 1;
                    if e.2.is_none() {
                        e.2 = Some(format!("p = {}\n      p|q = {}", shown(&mut s, p), shown(&mut s, pq)));
                    }
                }
                if s.le(p, q) {
                    let pz = s.join(&[p, z]);
                    let qz = s.join(&[q, z]);
                    let ok = s.le(pz, qz);
                    let e = laws.tally.entry("le congruent with join".into()).or_default();
                    e.0 += 1;
                    if !ok {
                        e.1 += 1;
                        if e.2.is_none() {
                            e.2 = Some(format!("p = {}  q = {}  z = {}\n      p|z = {}\n      q|z = {}", shown(&mut s, p), shown(&mut s, q), shown(&mut s, z), shown(&mut s, pz), shown(&mut s, qz)));
                        }
                    }
                }
            }
        }

        // the rounds' own join, on values over cells compared with `==` (no
        // minimising): commutative, associative, idempotent, and a change
        // raises the rank (the rounds' termination rests on both)
        {
            // its own stream, so the other laws see the cases they always saw
            let r = &mut r2;
            let c = value(&mut s, r, 2);
            let x = one_arm(&mut s, r);
            let y = one_arm(&mut s, r);
            let ops = [a, b, c, x, y, ab];
            let vs: Vec<_> = ops.iter().map(|&n| s.force(n)).collect();
            let pick3 = |r: &mut Rng| [(r.next() % 6) as usize, (r.next() % 6) as usize, (r.next() % 6) as usize];
            for _ in 0..3 {
                let [i, j, k] = pick3(r);
                let (p, q, z) = (&vs[i], &vs[j], &vs[k]);
                let pq = s.join_vals(p, q);
                let qp = s.join_vals(q, p);
                let pq_z = s.join_vals(&pq, z);
                let qz = s.join_vals(q, z);
                let p_qz = s.join_vals(p, &qz);
                let pp = s.join_vals(p, p);
                for (op, ok) in [("p|q vs q|p", pq == qp), ("(p|q)|z vs p|(q|z)", pq_z == p_qz), ("p|p vs p", &pp == p)] {
                    let e = laws.tally.entry("join ACI ==".into()).or_default();
                    e.0 += 1;
                    if !ok {
                        e.1 += 1;
                        *e.3.entry(op.to_string()).or_default() += 1;
                        if e.2.is_none() {
                            e.2 = Some(format!("{op}\n      p = {p:?}\n      q = {q:?}\n      z = {z:?}\n      p|q = {pq:?}\n      q|p = {qp:?}\n      (p|q)|z = {pq_z:?}\n      p|(q|z) = {p_qz:?}"));
                        }
                    }
                }
                let e = laws.tally.entry("rank rises".into()).or_default();
                e.0 += 1;
                if &pq != p && s.rank(&pq) <= s.rank(p) {
                    e.1 += 1;
                    if e.2.is_none() {
                        e.2 = Some(format!("rank {:?} -> {:?}\n      p = {p:?}\n      q = {q:?}\n      p|q = {pq:?}", s.rank(p), s.rank(&pq)));
                    }
                }
            }
        }

        // join: commutative, associative, idempotent
        let ba = s.join(&[b, a]);
        laws.check(&mut s, "join ACI", "join", ab, ba, false, &|s| ctx_ab(s, "a|b vs b|a"));
        let aa = s.join(&[a, a]);
        laws.check(&mut s, "join ACI", "join", aa, a, false, &|s| ctx_ab(s, "a|a vs a"));

        // round trip: a value written as a TYPE and read back is itself
        {
            let t = s.finalize(&[a]).pop().flatten();
            if let Some(t) = t {
                let back = s.from_ty(&t);
                laws.check(&mut s, "round trip", "from_ty", back, a, false, &|s| ctx_ab(s, "from_ty(finalize(a))"));
            }
        }

        for wr in &ws {
            let op = format!("{:?}", wr.hops);
            // monotone: a <= a|b  =>  W(a) <= W(a|b)
            let wa = apply(&mut s, a, wr, v);
            let wab = apply(&mut s, ab, wr, v);
            // round trip over a value an operator built, not a generated one
            if let Some(t) = s.finalize(&[wab]).pop().flatten() {
                let back = s.from_ty(&t);
                laws.check(&mut s, "round trip", "of a write", back, wab, false, &|s| ctx_ab(s, &format!("from_ty(finalize(W(a|b))) W={op}")));
            }
            laws.check(&mut s, "write monotone", &op, wa, wab, true, &|s| ctx_ab(s, &format!("W={op} v={vn}")));
            // distributes: W(a|b) = W(a) | W(b)
            let wb = apply(&mut s, b, wr, v);
            let j = s.join(&[wa, wb]);
            laws.check(&mut s, "write distributes", &op, wab, j, false, &|s| ctx_ab(s, &format!("W={op} v={vn}")));
            // a write is seen: reading the written place gives at least the value
            if wr.has_value {
                let rd: Option<Vec<Step>> = match wr.hops.as_slice() {
                    [Hop::Hash(k)] => Some(vec![key(k)]),
                    [Hop::Hash(k), Hop::Hash(k2)] => Some(vec![key(k), key(k2)]),
                    [Hop::Index(i)] => Some(vec![index(*i)]),
                    _ => None,
                };
                if let Some(rd) = rd {
                    // into a container that has the place: a hash for a key,
                    // a list for an index
                    let c = if matches!(wr.hops[0], Hop::Hash(_)) {
                        let inner = s.hash(0, vec![], None);
                        let bs = Slot { n: inner };
                        s.hash(0, vec![("a".into(), bs)], None)
                    } else {
                        let st = s.atom("String");
                        s.seq(0, vec![Slot { n: st }, Slot { n: st }], 0)
                    };
                    let wc = apply(&mut s, c, wr, v);
                    let got = s.read(wc, &rd);
                    laws.check(&mut s, "write is seen", &op, v, got, true, &|s| ctx_ab(s, &format!("W={op} v={vn} read {rd:?}")));
                }
            }
        }

        for rd in &rs {
            let op = format!("{rd:?}");
            let ra = s.read(a, rd);
            let rab = s.read(ab, rd);
            if let Some(t) = s.finalize(&[rab]).pop().flatten() {
                let back = s.from_ty(&t);
                laws.check(&mut s, "round trip", "of a read", back, rab, false, &|s| ctx_ab(s, &format!("from_ty(finalize(R(a|b))) R={op}")));
            }
            laws.check(&mut s, "read monotone", &op, ra, rab, true, &|s| ctx_ab(s, &format!("R={op}")));
            let rb = s.read(b, rd);
            let j = s.join(&[ra, rb]);
            laws.check(&mut s, "read distributes", &op, rab, j, false, &|s| ctx_ab(s, &format!("R={op}")));
        }

        // a loop's writes laid again on what they leave, `C' = C | W1(C) | ..
        // | Wk(C)`, come to rest: the join's cap on arms is what stops a list
        // that grows, so nothing else has to
        let all_ws: Vec<Write> = ws.iter().cloned().collect();
        for _ in 0..6 {
            let k = 1 + (r.next() % 8) as usize;
            let picked: Vec<&Write> = (0..k).map(|_| &all_ws[(r.next() % all_ws.len() as u64) as usize]).collect();
            let mut c = a;
            let mut rounds = 0;
            let settled = loop {
                let mut parts = vec![c];
                for wr in &picked {
                    parts.push(apply(&mut s, c, wr, v));
                }
                let c2 = s.join(&parts);
                rounds += 1;
                let t = s.finalize(&[c2, c]);
                if t[0] == t[1] || rounds == 64 {
                    break t[0] == t[1];
                }
                c = c2;
            };
            if settled {
                laws.tally.entry(format!("parallel k={k:02} rounds={rounds}")).or_default().0 += 1;
            }
            let e = laws.tally.entry("repeated writes settle".into()).or_default();
            e.0 += 1;
            if !settled {
                e.1 += 1;
                let op = picked.iter().map(|w| format!("{:?}", w.hops)).collect::<Vec<_>>().join(" + ");
                e.2.get_or_insert_with(|| ctx_ab(&mut s, &op));
                *e.3.entry(op).or_default() += 1;
            }
        }
        g5(&mut s, &mut r, laws, a, b, &ws, &rs, v);
    }
    (r.0, r2.0)
}

fn is_information(law: &str) -> bool {
    law.contains("lossy") || law.starts_with("parallel") || law.contains("below by meaning")
}

/// What the precision counts are, per seed: (seed, count, failures). A
/// count that moves is a change in how lossy the lattice is or how fast its
/// rounds settle; update the row in the commit that moves it, saying why.
const PRECISION: &[(u64, &str, u64)] = &[
    (0x9e3779b97f4a7c15, "parallel max rounds", 7),
    (0x9e3779b97f4a7c15, "read distributes (lossy)", 6),
    (0x9e3779b97f4a7c15, "write distributes (lossy)", 4),
    (0x7, "parallel max rounds", 7),
    (0x7, "read distributes (lossy)", 2),
    (0x7, "write distributes (lossy)", 7),
    (0x8, "parallel max rounds", 7),
    (0x8, "read distributes (lossy)", 2),
    (0x8, "write distributes (lossy)", 8),
];

/// The pinned measure of a precision count: its failures, how often the
/// join order missed a meaning-order hold, or for the parallel-round
/// histogram the most rounds any run took.
fn precision(laws: &Laws) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for (law, t) in &laws.tally {
        if let Some(r) = law.strip_prefix("parallel k=").and_then(|l| l.split_once(" rounds=")).and_then(|(_, r)| r.parse::<u64>().ok()) {
            let m = out.entry("parallel max rounds".to_string()).or_insert(0);
            *m = (*m).max(r);
        } else if law.contains("below by meaning") {
            // how often the join's order missed what meaning holds
            out.insert(law.clone(), t.0);
        } else if is_information(law) {
            out.insert(law.clone(), t.1);
        }
    }
    out
}

#[test]
fn fuzz_lattice_laws_hold() {
    let mut got: Vec<(u64, String, u64)> = vec![];
    for seed in [0x9e3779b97f4a7c15u64, 7, 8] {
        let laws = run_laws(150, seed);
        let bad: Vec<String> = laws
            .tally
            .iter()
            .filter(|(law, t)| t.1 > 0 && !is_information(law))
            .map(|(law, t)| format!("{law}: {} / {} fail; first {}", t.1, t.0, t.2.clone().unwrap_or_default()))
            .collect();
        assert!(bad.is_empty(), "seed {seed}:\n{}", bad.join("\n"));
        got.extend(precision(&laws).into_iter().map(|(law, n)| (seed, law, n)));
    }
    let pinned: Vec<(u64, String, u64)> = PRECISION.iter().map(|&(s, l, n)| (s, l.to_string(), n)).collect();
    let rows: Vec<String> = got.iter().map(|(s, l, n)| format!("    ({s:#x}, {l:?}, {n}),")).collect();
    assert_eq!(got, pinned, "precision counts moved; the counts now:\n{}", rows.join("\n"));
}

/// Where a list is a map keyed by position, a list a loop writes a key on
/// becomes a map, and the map must rank above the list it came from: a
/// solve's rounds end by the rank rising, and `Store::commit` panics where it
/// does not. An open list outranked every map while the layout came first.
#[test]
fn a_list_that_becomes_a_map_ranks_higher() {
    let mut s = Store::with_config(SolveConfig { rules: LangRules { list_into_map: true, ..LangRules::PERL }, ..SolveConfig::new(&super::graph::NoRules) });
    let num = s.atom("Numeric");
    let of = |n: usize| vec![Slot { n: num }; n];
    let (empty, pair, open) = (s.seq(0, vec![], 0), s.seq(0, of(2), 0), s.seq(0, of(1), 1));
    let (no_keys, a) = (s.hash(0, vec![], None), s.hash(0, vec![("a".into(), Slot { n: num })], None));
    let maybe = r#"{"Hopefully":"Numeric"}"#;
    let map = |keys: &str, rest: &str| format!(r#"{{"HashWithKeys":{{"form":0,"keys":{{"Def":[{keys}]}},"rest":{rest}}}}}"#);
    let any_number = r#"{"key":"Numeric","value":"Numeric"}"#;
    for (list, with, becomes) in [
        (empty, a, map(&format!(r#"["a",{maybe}]"#), "null")),
        (pair, no_keys, map(&format!(r#"["0",{maybe}],["1",{maybe}]"#), "null")),
        (open, no_keys, map("", any_number)),
        (open, a, map(&format!(r#"["a",{maybe}]"#), any_number)),
    ] {
        let both = s.join(&[list, with]);
        assert_eq!(shown(&mut s, both), becomes);
        let (was, is) = (s.force(list), s.force(both));
        assert!(s.rank(&is) > s.rank(&was), "{was:?} -> {is:?}");
    }
}

/// A class supposed gives way to the same class stated, one entry for one, so
/// the stated one must rank higher or a solve's rounds would not end
/// (`Store::commit` panics), whichever of the two says what it holds.
#[test]
fn a_class_stated_ranks_above_the_same_one_supposed() {
    use super::object::ObjectOf;
    let mut s = Store::with_config(SolveConfig::new(&super::graph::NoRules));
    let num = s.atom("Numeric");
    let (stated, supposed) = (ObjectOf::exactly("A"), ObjectOf::exactly("A").told_otherwise());
    let bare = [s.object(&supposed), s.object(&stated)];
    let holding = [supposed, stated].map(|c| s.object_holding(super::graph::On::Class(c.named(|c| c.as_str().into())), Slot { n: num }));
    let class = r#"{"ClassName":{"exactly":"A"}}"#;
    let object = |inside: &str| format!(r#"{{"Object":{{"inside":{inside},"on":{class}}}}}"#);
    for (was, with, becomes) in [
        (bare[0], bare[1], class.to_string()),
        (holding[0], bare[1], object(r#"{"Open":"Numeric"}"#)),
        (bare[0], holding[1], object(r#"{"Open":"Numeric"}"#)),
        (holding[0], holding[1], object(r#""Numeric""#)),
    ] {
        let both = s.join(&[was, with]);
        assert_eq!(shown(&mut s, both), becomes);
        let (was, is) = (s.force(was), s.force(both));
        assert!(s.rank(&is) > s.rank(&was), "{was:?} -> {is:?}");
    }
}

/// Where a list is a map, a list of any length beside `{ a?: String, ... }`
/// has every key the map's rest takes, numbers now among them, so `a` may
/// hold what the list does. A write on the way (`pop`) is what meets the
/// list first, with no number spelled in the store before it.
#[test]
fn a_maybe_key_beside_a_list_takes_what_the_list_holds() {
    let mut s = Store::with_config(SolveConfig { rules: LangRules { list_into_map: true, ..LangRules::PERL }, ..SolveConfig::new(&super::graph::NoRules) });
    let (string, foo, bar, hope, unknown) = (s.atom("String"), s.class("Foo"), s.class("Bar"), s.hope, s.unknown);
    let maybe = s.join(&[string, hope]);
    let list = s.seq(0, vec![Slot { n: foo }], 1);
    let map = s.hash(0, vec![("a".into(), Slot { n: maybe })], Some((Slot { n: string }, Slot { n: bar })));
    let start = s.next_node();
    let either = s.hole();
    let popped = s.extend(map, vec![Step::W(Hop::Pop)], unknown);
    let all = s.join(&[list, popped]);
    s.fill_hole(either, all);
    s.seal(start);
    s.settle();
    let (foo, bar) = (r#"{"ClassName":"Foo"}"#, r#"{"ClassName":"Bar"}"#);
    assert_eq!(
        shown(&mut s, either),
        format!(r#"{{"HashWithKeys":{{"form":0,"keys":{{"Def":[["a",{{"Hopefully":{{"Union":["String",{bar},{foo}]}}}}]]}},"rest":{{"key":{{"Union":["Numeric","String"]}},"value":{{"Union":[{bar},{foo}]}}}}}}}}"#)
    );
}

/// Solves a small random system under `rules`: up to three unknowns,
/// each the join of values, reads and writes of the others. The debug build
/// checks what the solve settled (`check_idempotent`).
fn solve_a_random_system(rules: LangRules, seed: u64) {
    let mut r = Rng(seed.wrapping_mul(0x9e3779b97f4a7c15) | 1);
    let mut s = Store::with_config(SolveConfig { rules, ..SolveConfig::new(&super::graph::NoRules) });
    let given: Vec<N> = (0..4).map(|_| if coin(&mut r, 50) { one_arm(&mut s, &mut r) } else { value(&mut s, &mut r, 1) }).collect();
    let start = s.next_node();
    let unknowns: Vec<N> = (0..1 + r.next() % 3).map(|_| s.hole()).collect();
    for &x in &unknowns {
        let arms: Vec<N> = (0..1 + r.next() % 4)
            .map(|_| {
                let of = *pick(&mut r, &unknowns);
                match r.next() % 4 {
                    0 => *pick(&mut r, &given),
                    1 | 2 => s.read(of, pick(&mut r, &reads())),
                    _ => {
                        let put = if coin(&mut r, 50) { *pick(&mut r, &unknowns) } else { *pick(&mut r, &given) };
                        apply(&mut s, of, pick(&mut r, &writes()), put)
                    }
                }
            })
            .collect();
        let all = s.join(&arms);
        s.fill_hole(x, all);
    }
    s.seal(start);
    s.settle();
}

/// The last round moves a join nothing reads: it lags for good, is forgotten
/// when the rounds close, and is no settled value that moved
/// (`check_idempotent`, which every debug solve runs).
///
/// `pair` is `({ a: String }, Foo)` with a `HashRef` put in any number of
/// times, `part` is that pair or `pair`'s second value, and `chain` is `part`
/// with `chain` itself pushed on: what is no list stays, or is a list of
/// what was pushed.
#[test]
fn a_join_nothing_reads_may_lag_when_its_system_settles() {
    let mut s = Store::new(&super::graph::NoRules);
    let (string, foo, any_hash) = (s.atom("String"), s.class("Foo"), s.atom("HashRef"));
    let hash = s.hash(0, vec![("a".into(), Slot { n: string })], None);
    let given = s.seq(1, vec![Slot { n: hash }, Slot { n: foo }], 0);
    let start = s.next_node();
    let (chain, pair, part) = (s.hole(), s.hole(), s.hole());
    let pushed = s.extend(part, vec![Step::W(Hop::Append)], chain);
    let all = s.join(&[pushed]);
    s.fill_hole(chain, all);
    let put_in = s.extend(pair, vec![Step::W(Hop::Insert(0))], any_hash);
    let all = s.join(&[put_in, given]);
    s.fill_hole(pair, all);
    let second = s.read(pair, &[index(1)]);
    let all = s.join(&[given, second]);
    s.fill_hole(part, all);
    s.seal(start);
    s.settle();
    let (hash, foo) = (r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a","String"]]},"rest":null}}"#, r#"{"ClassName":"Foo"}"#);
    // the hash of anything beside `{a: String}` leaves `a` a hope
    let any = r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a",{"Hopefully":{"Open":"String"}}]]},"rest":{"key":"Unknown","value":"Unknown"}}}"#;
    let one_or_more = |t: &str| format!(r#"{{"Sequence":{{"form":1,"rest":1,"slots":{{"Def":[{t}]}}}}}}"#);
    let two = format!(r#"{{"Sequence":{{"form":1,"rest":null,"slots":{{"Def":[{hash},{foo}]}}}}}}"#);
    assert_eq!(shown(&mut s, pair), one_or_more(&format!(r#"{{"Union":[{foo},{any}]}}"#)));
    assert_eq!(shown(&mut s, part), format!(r#"{{"Hopefully":{{"Union":[{foo},{any},{two}]}}}}"#));
    let list = |rest: &str, form: u8, slots: &str| format!(r#"{{"Sequence":{{"form":{form},"rest":{rest},"slots":{{"Def":[{slots}]}}}}}}"#);
    let hope = |t: &str| format!(r#"{{"Hopefully":{t}}}"#);
    let holder = hope(r#"{"RecVar":0}"#);
    let of_itself = list("1", 0, &format!("{holder},{holder}"));
    let itself = hope(&format!(r#"{{"Rec":{{"defs":{{"Def":[{{"Union":[{foo},{any},{of_itself}]}}]}},"names":null,"root":0}}}}"#));
    let pushed_on_none = list("1", 0, &format!("{itself},{itself}"));
    let pushed_on_two = list("1", 1, &format!("{hash},{foo},{itself}"));
    assert_eq!(shown(&mut s, chain), hope(&format!(r#"{{"Union":[{foo},{any},{pushed_on_none},{pushed_on_two}]}}"#)));
}

/// `while (..) { $h->{k0} = Foo; $h->{k1} = Foo; ... }`: each write is over
/// the one before it, and the first over the last. Every key the body writes
/// goes round with the others: one round lays them, one takes them round to
/// the first write, and one finds nothing new, however many there are.
#[test]
fn a_loop_takes_every_key_it_writes_round_at_once() {
    let settled = |writes: usize| {
        let mut s = Store::new(&super::graph::NoRules);
        let (foo, empty) = (s.class("Foo"), s.lit_hash(0, vec![], None));
        let start = s.next_node();
        let head = s.hole();
        let last = (0..writes).fold(head, |h, i| s.extend(h, vec![Step::W(Hop::Hash(format!("k{i:02}")))], foo));
        let all = s.join(&[empty, last]);
        s.fill_hole(head, all);
        s.seal(start);
        let rounds = s.settle();
        (rounds, shown(&mut s, head))
    };
    let held = |writes: usize| {
        let keys: Vec<String> = (0..writes).map(|i| format!(r#"["k{i:02}",{{"Hopefully":{{"ClassName":"Foo"}}}}]"#)).collect();
        format!(r#"{{"HashWithKeys":{{"form":0,"keys":{{"Def":[{}]}},"rest":null}}}}"#, keys.join(","))
    };
    assert_eq!(settled(4), (3, held(4)));
    assert_eq!(settled(64), (3, held(64)));
}

/// How many of `seeds` systems move after they settled, and the first few.
fn systems_that_move(rules: LangRules, seeds: std::ops::Range<u64>) -> Vec<u64> {
    seeds.filter(|&seed| std::panic::catch_unwind(|| solve_a_random_system(rules, seed)).is_err()).collect()
}

/// `$h = [\\%x, 's', $h['a']]` beside a map, and a reference to a list: where
/// a list is a map a read of `a` opens the reference into the map beside it,
/// so it hears of every key that map gains.
#[test]
fn a_read_of_one_key_beside_a_reference_hears_of_the_others() {
    let rules = LangRules { bool_into_numeric: false, list_into_map: true, string_into_letters: true };
    let mut s = Store::with_config(SolveConfig { rules, ..SolveConfig::new(&super::graph::NoRules) });
    let (any_hash, string, undef) = (s.atom("HashRef"), s.atom("String"), s.atom("Undef"));
    let start = s.next_node();
    let (map, list, at) = (s.hole(), s.hole(), s.hole());
    let literal = s.lit_seq(0, vec![Slot { n: any_hash }, Slot { n: string }, Slot { n: at }], 0);
    let reference = s.read(list, &[Step::P(PStep::Reference(false))]);
    let empty = s.lit_hash(0, vec![], None);
    let written = s.extend(list, vec![Step::W(Hop::AnyKey)], list);
    let all = s.join(&[literal, reference, empty, written]);
    s.fill_hole(map, all);
    let entry = s.read(list, &[Step::P(PStep::Element)]);
    let all = s.join(&[undef, entry]);
    s.fill_hole(list, all);
    let read = s.read(map, &[Step::P(PStep::HashKey("a".into()))]);
    s.fill_hole(at, read);
    s.seal(start);
    s.settle();
    let got = shown(&mut s, at);
    assert!(got.contains("HashRef") && got.contains("String"), "{got}");
}

#[test]
fn fuzz_a_solved_system_stays_as_it_settled() {
    let bad = systems_that_move(LangRules::PERL, 0..150_000);
    assert!(bad.is_empty(), "{} systems, first {:?}", bad.len(), &bad[..bad.len().min(20)]);
}

#[test]
fn fuzz_a_solved_system_stays_as_it_settled_where_a_list_is_a_map() {
    let bad = systems_that_move(LangRules { bool_into_numeric: false, list_into_map: true, string_into_letters: true }, 0..150_000);
    assert!(bad.is_empty(), "{} systems, first {:?}", bad.len(), &bad[..bad.len().min(20)]);
}

/// `\@x` and `\%x` answer in the form a join holds, so the next round, which
/// joins the answer with itself, changes nothing: a list held as values and
/// one held by reference are one list once both are referred to, and the bare
/// `ArrayRef` of what is no list merges into the list beside it.
#[test]
fn a_reference_to_a_container_is_in_a_joins_form() {
    let mut s = Store::new(&super::graph::NoRules);
    let (num, string) = (s.atom("Numeric"), s.atom("String"));
    let one = |s: &mut Store, form: u8, n: N| s.seq(form, vec![Slot { n }], 0);
    let key = |s: &mut Store, form: u8, k: &str, n: N| s.hash(form, vec![(k.into(), Slot { n })], None);
    let (values, by_ref) = (one(&mut s, 1, num), one(&mut s, 0, string));
    let (hash_values, hash_ref) = (key(&mut s, 1, "a", num), key(&mut s, 0, "b", string));
    for (of, hash, refers_to) in [
        ([values, by_ref], false, r#"{"Sequence":{"form":0,"rest":null,"slots":{"Def":[{"Union":["Numeric","String"]}]}}}"#),
        ([values, string], false, r#"{"Sequence":{"form":0,"rest":1,"slots":{"Def":[{"Open":"Numeric"}]}}}"#),
        ([hash_values, hash_ref], true, r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a",{"Hopefully":"Numeric"}],["b",{"Hopefully":"String"}]]},"rest":null}}"#),
    ] {
        let of = s.join(&of);
        let made = s.read(of, &[Step::P(PStep::Reference(hash)), Step::P(PStep::Defined)]);
        assert_eq!(s.force(made).arms.len(), 1, "one container, not one per arm of what it refers to");
        assert_eq!(shown(&mut s, made), refers_to);
    }
}

/// G5: strict literals, bottom and top as operands, and the L3 width
/// normal form (a join of more than UNION_WIDTH_CAP arms).
#[allow(clippy::too_many_arguments)]
fn g5(s: &mut Store, r: &mut Rng, laws: &mut Laws, a: N, b: N, ws: &[Write], rs: &[Vec<Step>], v: N) {
    let ab = s.join(&[a, b]);
    let bot = s.bottom;
    // the top: every shape and absence (Top swallows undef, never absence)
    let top = { let (t, h) = (s.top, s.hope); s.join(&[t, h]) };
    let ctx = |s: &mut Store, op: &str| format!("{op}\n      a = {}\n      b = {}", shown(s, a), shown(s, b));
    let hoped = coin(r, 30);
    // literal strict: a non-maybe slot with no value makes the literal bottom
    let l = s.lit_hash(0, vec![("a".into(), Slot { n: a }), ("b".into(), Slot { n: bot })], None);
    laws.check(s, "lit strict", "hash", l, bot, false, &|s| ctx(s, "{a: a, b: bottom}"));
    let l = s.lit_seq(0, vec![Slot { n: bot }, Slot { n: a }], 0);
    laws.check(s, "lit strict", "seq", l, bot, false, &|s| ctx(s, "[bottom, a]"));
    // a maybe key, a hash rest or a repeated part with no value is absent
    let hs3 = slot(s, bot, true);
    let l1 = s.lit_hash(0, vec![("a".into(), Slot { n: a }), ("b".into(), hs3)], None);
    let l2 = s.lit_hash(0, vec![("a".into(), Slot { n: a })], None);
    laws.check(s, "lit absent part", "maybe key", l1, l2, false, &|s| ctx(s, "{a: a, b?: bottom} vs {a: a}"));
    let st = s.atom("String");
    let l1 = s.lit_hash(0, vec![("a".into(), Slot { n: a })], Some((Slot { n: st }, Slot { n: bot })));
    laws.check(s, "lit absent part", "hash rest", l1, l2, false, &|s| ctx(s, "{a: a, String => bottom} vs {a: a}"));
    let l1 = s.lit_seq(0, vec![Slot { n: a }, Slot { n: bot }], 1);
    let l2 = s.lit_seq(0, vec![Slot { n: a }], 0);
    laws.check(s, "lit absent part", "seq rest", l1, l2, false, &|s| ctx(s, "[a, bottom*] vs [a]"));
    // literal monotone in every slot, bottom included as the low operand
    for low in [a, bot] {
        let hs4 = slot(s, low, hoped);
        let la = s.lit_hash(0, vec![("a".into(), hs4), ("b".into(), Slot { n: b })], None);
        let hs5 = slot(s, ab, hoped);
        let lab = s.lit_hash(0, vec![("a".into(), hs5), ("b".into(), Slot { n: b })], None);
        laws.check(s, "lit monotone", "hash", la, lab, true, &|s| ctx(s, "{a: x, b: b} x <= a|b"));
        let la = s.lit_seq(0, vec![Slot { n: b }, Slot { n: low }], 1);
        let lab = s.lit_seq(0, vec![Slot { n: b }, Slot { n: ab }], 1);
        let lw = if low == bot { "seq bottom" } else { "seq a" }; laws.check(s, "lit monotone", lw, la, lab, true, &|s| ctx(s, "[b, x*] x <= a|b"));
    }
    // a literal round trips through its printed TYPE
    let hs6 = slot(s, a, hoped);
    let l = s.lit_hash(0, vec![("a".into(), hs6), ("b".into(), Slot { n: b })], None);
    if let Some(t) = s.finalize(&[l]).pop().flatten() {
        let back = s.from_ty(&t);
        laws.check(s, "round trip", "lit", back, l, false, &|s| ctx(s, "lit {a, b}"));
    }
    // join monotone in meaning (Lean lab_not_mono): a <= a|c by meaning,
    // so a|d <= (a|c)|d by meaning
    {
        let c = value(s, r, 2);
        let d = value(s, r, 2);
        let ac = s.join(&[a, c]);
        let ad = s.join(&[a, d]);
        let acd = s.join(&[ac, d]);
        let ok = s.le(ad, acd);
        let e = laws.tally.entry("join monotone by meaning".into()).or_default();
        e.0 += 1;
        if !ok {
            e.1 += 1;
            if e.2.is_none() {
                e.2 = Some(format!("a|d = {}\n      (a|c)|d = {}", shown(s, ad), shown(s, acd)));
            }
        }
        // Lean's case: X = [x, y, (b c)*] inside X' = [(x|b) (y|c)]*, Y = [(d e)*]
        let at = |s: &mut Store, k: &str| s.atom(k);
        let (x, y, b2, c2, d2, e2) = (at(s, "Numeric"), at(s, "String"), s.class("B"), s.class("C"), s.class("D"), s.class("E"));
        let xs = s.seq(0, vec![Slot { n: x }, Slot { n: y }, Slot { n: b2 }, Slot { n: c2 }], 2);
        let xb = s.join(&[x, b2]);
        let yc = s.join(&[y, c2]);
        let xp = s.seq(0, vec![Slot { n: xb }, Slot { n: yc }], 2);
        let ys = s.seq(0, vec![Slot { n: d2 }, Slot { n: e2 }], 2);
        let l = s.join(&[xs, ys]);
        let rr = s.join(&[xp, ys]);
        let ok = s.le(l, rr);
        let e = laws.tally.entry("join monotone by meaning (Lean case)".into()).or_default();
        e.0 += 1;
        if !ok {
            e.1 += 1;
            if e.2.is_none() {
                e.2 = Some(format!("X|Y = {}\n      X'|Y = {}", shown(s, l), shown(s, rr)));
            }
        }
    }
    // the arm-set join (exact lists of several lengths beside an open one,
    // past the width cap) is monotone by meaning too
    {
        let (an, bn) = (s.atom("Numeric"), s.atom("String"));
        let l = |s: &mut Store, xs: &[N]| { let v: Vec<Slot> = xs.iter().map(|&n| Slot { n: n }).collect(); s.seq(0, v, 0) };
        let a1 = l(s, &[an]);
        let a2 = l(s, &[an, bn]);
        let a3 = l(s, &[an, bn, bn]);
        let c = s.seq(0, vec![Slot { n: an }, Slot { n: bn }], 2);
        let mut small = vec![a1, a2];
        let mut big = vec![a1, a2, a3];
        // random extra exact lengths and kinds, some runs past the cap
        for _ in 0..(r.next() % 6) {
            let k = 1 + (r.next() % 6) as usize;
            let xs: Vec<N> = (0..k).map(|_| if coin(r, 50) { an } else { bn }).collect();
            let x = l(s, &xs);
            big.push(x);
            if coin(r, 50) {
                small.push(x);
            }
        }
        if coin(r, 30) {
            let f = s.class("Foo");
            big.push(f);
        }
        // Lean's pair (norm_mono needs exact-into-open merging): five exact
        // lengths merged against [a*] | [b, b]
        {
            let bb = l(s, &[bn, bn]);
            let mut sm: Vec<N> = (1..=4).map(|k| l(s, &vec![an; k])).collect();
            sm.push(bb);
            let astar = s.seq(0, vec![Slot { n: an }], 1);
            let x = s.join(&sm);
            let y = s.join(&[astar, bb]);
            let ok = s.le(x, y);
            let e = laws.tally.entry("arm-set join monotone by meaning (Lean pair)".into()).or_default();
            e.0 += 1;
            if !ok {
                e.1 += 1;
                if e.2.is_none() {
                    e.2 = Some(format!("small = {}\n      big = {}", shown(s, x), shown(s, y)));
                }
            }
        }
        small.push(c);
        big.push(c);
        let x = s.join(&small);
        let y = s.join(&big);
        let ok = s.le(x, y);
        let e = laws.tally.entry("arm-set join monotone by meaning".into()).or_default();
        e.0 += 1;
        if !ok {
            e.1 += 1;
            if e.2.is_none() {
                e.2 = Some(format!("small = {}\n      big = {}", shown(s, x), shown(s, y)));
            }
        }
    }
    // a key or index read off undef is undef
    let u = s.undef;
    for rd in [vec![key("a")], vec![index(1)]] {
        let got = s.read(u, &rd);
        laws.check(s, "undef read", &format!("{rd:?}"), got, u, false, &|s| ctx(s, "read undef"));
    }
    // bottom is the unit of join; top absorbs it
    let j = s.join(&[a, bot]);
    laws.check(s, "bottom unit", "join", j, a, false, &|s| ctx(s, "a|bottom"));
    let j = s.join(&[a, top]);
    laws.check(s, "top absorbs", "join", j, top, false, &|s| ctx(s, "a|top"));
    for rd in rs {
        let op = format!("{rd:?}");
        let rt = s.read(top, rd);
        laws.check(s, "top absorbs", &format!("read {op}"), rt, top, false, &|s| ctx(s, "read top"));
        let rb = s.read(bot, rd);
        laws.check(s, "bottom strict", &format!("read {op}"), rb, bot, false, &|s| ctx(s, "read bottom"));
        // reads monotone with bottom/top as operands
        let ra = s.read(a, rd);
        laws.check(s, "read monotone", &format!("top {op}"), ra, rt, true, &|s| ctx(s, "read a <= read top"));
        // and with the present top (no absence) above a present value: a
        // value the rounds widen to top must not lose what its read missed
        let pt = s.top;
        if s.le(a, pt) {
            let rpt = s.read(pt, rd);
            laws.check(s, "read monotone", &format!("present top {op}"), ra, rpt, true, &|s| ctx(s, "read a <= read Top"));
        }
    }
    for wr in ws {
        let op = format!("{:?}", wr.hops);
        let wt = apply(s, top, wr, v);
        laws.check(s, "top absorbs", &format!("write {op}"), wt, top, false, &|s| ctx(s, "write on top"));
        let wa = apply(s, a, wr, v);
        laws.check(s, "write monotone", &format!("top {op}"), wa, wt, true, &|s| ctx(s, "W(a) <= W(top)"));
        // a write of a bottom value is bottom (Extend strict)
        if wr.has_value {
            let w0 = apply(s, a, wr, bot);
            laws.check(s, "bottom strict", &format!("write value {op}"), w0, bot, false, &|s| ctx(s, "W(a, bottom)"));
            let wv = apply(s, a, wr, v);
            laws.check(s, "write monotone", &format!("value {op}"), w0, wv, true, &|s| ctx(s, "W(a, bottom) <= W(a, v)"));
        }
    }
    // associativity on three values (lists of different layouts included)
    let c = value(s, r, 2);
    let l = s.join(&[ab, c]);
    let bc = s.join(&[b, c]);
    let rr = s.join(&[a, bc]);
    laws.check(s, "join ACI", "assoc", l, rr, false, &|s| ctx(s, "(a|b)|c vs a|(b|c)"));
    // L3: wide joins. n = join of 5..8 random values.
    let k = 5 + (r.next() % 4) as usize;
    let xs: Vec<N> = (0..k).map(|_| value(s, r, 2)).collect();
    let n = s.join(&xs);
    for &x in &xs {
        laws.check(s, "width extensive", "join", x, n, true, &|s| ctx(s, "x <= n(xs)"));
    }
    let nn = s.join(&[n, n]);
    laws.check(s, "width idempotent", "join", nn, n, false, &|s| ctx(s, "n|n"));
    let mut ys = xs.clone();
    for i in (1..ys.len()).rev() {
        let j = (r.next() % (i as u64 + 1)) as usize;
        ys.swap(i, j);
    }
    let n2 = s.join(&ys);
    laws.check(s, "width order-free", "shuffle", n2, n, false, &|s| ctx(s, "join(shuffled xs)"));
    let h = ys.len() / 2;
    let p = s.join(&ys[..h]);
    let q = s.join(&ys[h..]);
    let n3 = s.join(&[p, q]);
    laws.check(s, "width order-free", "split", n3, n, false, &|s| ctx(s, "join(join(xs1), join(xs2))"));
    let mut more = xs.clone();
    more.push(b);
    let nb = s.join(&more);
    laws.check(s, "width monotone", "join", n, nb, true, &|s| ctx(s, "n(xs) <= n(xs + b)"));
    if let Some(t) = s.finalize(&[n]).pop().flatten() {
        let back = s.from_ty(&t);
        laws.check(s, "round trip", "wide", back, n, false, &|s| ctx(s, "wide join"));
    }
}

// The cases the law fuzz found (seeds 1000..2000, 300 rounds a seed,
// 2026-12-21), each pinned on the smallest values found. A case that only
// fails late in a round's store (the same join answers otherwise in a fresh
// one) is pinned as that round, replayed alone from its generators' states.

// The cases the law fuzz found (seeds 1000..2000, 300 rounds a seed,
// 2026-12-21), each pinned on the smallest values found. A case that only
// fails late in a round's store (the same join answers otherwise in a fresh
// one) is pinned as that round, replayed alone from its generators' states.

// The cases the law fuzz found (seeds 1000..2000, 300 rounds a seed,
// 2026-12-21), each pinned on the smallest values found. A case that only
// fails late in a round's store (the same join answers otherwise in a fresh
// one) is pinned as that round, replayed alone from its generators' states.

// The cases the law fuzz found (seeds 1000..2000, 300 rounds a seed,
// 2026-12-21), each pinned on the smallest values found. A case that only
// fails late in a round's store (the same join answers otherwise in a fresh
// one) is pinned as that round, replayed alone from its generators' states.

// The cases the law fuzz found (2026-12-21), each on the smallest values that
// show it, with its answer.

fn hash_of(s: &mut Store, keys: &[(&str, N)], rest: Option<N>) -> N {
    let keys = keys.iter().map(|&(k, n)| (k.to_string(), Slot { n })).collect();
    let rest = rest.map(|v| {
        let st = s.atom("String");
        (Slot { n: st }, Slot { n: v })
    });
    s.hash(0, keys, rest)
}

/// `f($h->{b}{a})` where only the hash's rest covers `b`: the empty hash at
/// `$h->{b}{a}` may hold anything after, and the one at `$h->{c}{a}` still
/// holds nothing.
#[test]
fn an_escape_below_a_key_the_rest_covers_opens_that_key_only() {
    let mut s = Store::new(&super::graph::NoRules);
    let empty = hash_of(&mut s, &[], None);
    let inner = hash_of(&mut s, &[("a", empty)], None);
    let h = hash_of(&mut s, &[], Some(inner));
    let wr = w(&[Hop::Hash("b".into()), Hop::Hash("a".into()), Hop::Unknown], false);
    let unused = s.atom("String");
    let after = apply(&mut s, h, &wr, unused);
    let handed = s.read(after, &[key("b"), key("a"), key("z")]);
    assert_eq!(shown(&mut s, handed), r#"{"Hopefully":"Unknown"}"#);
    let other = s.read(after, &[key("c"), key("a"), key("z")]);
    // no such key: the read says it is missing
    assert_eq!(shown(&mut s, other), r#"{"Hopefully":"Never"}"#);
}

/// `{a: String} | {a: []} | {a: Numeric}`, whose middle arm is a read that
/// settles a round later than the others, passes through `String | []` when
/// the settle checks itself. That join was left in the memo with no value,
/// and the next one to ask for it read none.
#[test]
fn a_join_a_settle_passed_through_has_its_value() {
    let mut s = Store::new(&super::graph::NoRules);
    let (st, num) = (s.atom("String"), s.atom("Numeric"));
    let empty = list(&mut s, &[], 0);
    let string = hash_of(&mut s, &[("a", st)], None);
    let listed = hash_of(&mut s, &[("a", empty)], None);
    let outer = hash_of(&mut s, &[("k", listed)], None);
    let late = s.read(outer, &[key("k")]);
    let number = hash_of(&mut s, &[("a", num)], None);
    let all = s.join(&[string, late, number]);
    s.finalize(&[all]);

    let slot = s.join(&[st, empty]);
    assert_eq!(shown(&mut s, slot), r#"{"Union":["String",{"Sequence":{"form":0,"rest":null,"slots":{"Def":[]}}}]}"#);
    let hash = s.join(&[string, listed]);
    assert_eq!(
        shown(&mut s, hash),
        r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a",{"Union":["String",{"Sequence":{"form":0,"rest":null,"slots":{"Def":[]}}}]}]]},"rest":null}}"#
    );
}

/// `{String => Numeric}` may hold a number under `a`, so it is not below
/// `{a?: String, String => Numeric}`, and is below the same hash whose `a`
/// takes a number too.
#[test]
fn a_rest_is_below_a_named_key_only_where_the_key_takes_its_value() {
    let mut s = Store::new(&super::graph::NoRules);
    let (st, num) = (s.atom("String"), s.atom("Numeric"));
    let any_key = hash_of(&mut s, &[], Some(num));
    let string = s.with_hope(st);
    let string = hash_of(&mut s, &[("a", string)], Some(num));
    assert!(!s.le(any_key, string));
    let either = s.join(&[st, num]);
    let either = s.with_hope(either);
    let either = hash_of(&mut s, &[("a", either)], Some(num));
    assert!(s.le(any_key, either));
}

// The law breaks the lab review found (2026-12-13), each with its answer.

fn list(s: &mut Store, items: &[N], rest: u32) -> N {
    s.seq(0, items.iter().map(|&n| Slot { n }).collect(), rest)
}

/// `pop @a` takes the one entry of `[S]`. Of `[S, N*]` it takes an `N` or,
/// where there is none, the `S`: what is left holds either, any number of
/// times, so it still covers the empty list the first leaves.
#[test]
fn a_pop_may_take_the_entry_before_a_lists_rest() {
    let mut s = Store::new(&super::graph::NoRules);
    let (st, num) = (s.atom("String"), s.atom("Numeric"));
    let (one, open) = (list(&mut s, &[st], 0), list(&mut s, &[st, num], 1));
    let pop = w(&[Hop::Pop], false);
    let (one, open) = (apply(&mut s, one, &pop, num), apply(&mut s, open, &pop, num));
    assert_eq!(shown(&mut s, one), r#"{"Sequence":{"form":0,"rest":null,"slots":{"Def":[]}}}"#);
    assert_eq!(shown(&mut s, open), r#"{"Sequence":{"form":0,"rest":1,"slots":{"Def":[{"Union":["Numeric","String"]}]}}}"#);
}

/// `shift` takes nothing out of a hash: each key of `{a: N} | {b: S}` keeps
/// its value, and may be missing as before.
#[test]
fn a_shift_leaves_the_keys_of_a_hash() {
    let mut s = Store::new(&super::graph::NoRules);
    let (st, num) = (s.atom("String"), s.atom("Numeric"));
    let (a, b) = (hash_of(&mut s, &[("a", num)], None), hash_of(&mut s, &[("b", st)], None));
    let ab = s.join(&[a, b]);
    let after = apply(&mut s, ab, &w(&[Hop::Shift], false), num);
    assert_eq!(shown(&mut s, after), r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a",{"Hopefully":"Numeric"}],["b",{"Hopefully":"String"}]]},"rest":null}}"#);
}

/// `f(\@a)` may put anything into an empty `@a`, or nothing: `$a[0]` is
/// untyped and may be missing, not a read with no value.
#[test]
fn an_escaped_empty_list_may_hold_anything_at_an_index() {
    let mut s = Store::new(&super::graph::NoRules);
    let num = s.atom("Numeric");
    let empty = list(&mut s, &[], 0);
    let x = s.extend(empty, vec![Step::W(Hop::Unknown)], num);
    let at0 = s.read(x, &[index(0)]);
    assert_eq!(shown(&mut s, at0), r#"{"Hopefully":"Unknown"}"#);
}

/// `$h->{$k}{b} = 'x'` over `{}` and over `{ a => undef }` joins to the same
/// write over their join: the first leaves the hash of anything, which must
/// join the second's as the hash it is and not stand beside it as an arm.
#[test]
fn a_write_below_an_unknown_key_distributes() {
    let mut s = Store::new(&super::graph::NoRules);
    let (st, undef) = (s.atom("String"), s.undef);
    let (a, b) = (hash_of(&mut s, &[], None), hash_of(&mut s, &[("a", undef)], None));
    let ab = s.join(&[a, b]);
    let wr = w(&[Hop::AnyKey, Hop::Hash("b".into())], true);
    let (wa, wb, wab) = (apply(&mut s, a, &wr, st), apply(&mut s, b, &wr, st), apply(&mut s, ab, &wr, st));
    let j = s.join(&[wa, wb]);
    let written = r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a",{"Hopefully":"Unknown"}]]},"rest":{"key":"Unknown","value":"Unknown"}}}"#;
    assert_eq!(shown(&mut s, wab), written);
    assert_eq!(shown(&mut s, j), written);
}

/// `HashRef` and the hash with no keys and an untyped rest are one value, so
/// a hash with a key joins either as the hash that may hold that key.
#[test]
fn a_hash_joins_the_hash_of_anything_in_either_spelling() {
    let mut s = Store::new(&super::graph::NoRules);
    let (num, unk) = (s.atom("Numeric"), s.unknown);
    let keyed = hash_of(&mut s, &[("a", num)], None);
    for bare in [s.atom("HashRef"), s.hash(0, vec![], Some((Slot { n: unk }, Slot { n: unk })))] {
        let j = s.join(&[bare, keyed]);
        assert_eq!(shown(&mut s, j), r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a",{"Hopefully":{"Open":"Numeric"}}]]},"rest":{"key":"Unknown","value":"Unknown"}}}"#);
    }
}

/// Storing a value and reading it where it is there both leave out that it may
/// be missing: over a value one of them answered, the other is that value,
/// the same cell, so a loop of the two makes no cell each time round.
#[test]
fn a_value_stored_and_read_in_turn_is_one_cell() {
    let mut s = Store::new(&super::graph::NoRules);
    let (st, hope) = (s.atom("String"), s.hope);
    let maybe = s.join(&[st, hope]);
    let (stored, present) = (Step::P(PStep::Stored), Step::P(PStep::Present));

    let kept = s.read(maybe, std::slice::from_ref(&stored));
    let again = s.read(kept, &[present.clone(), stored.clone(), present.clone()]);
    let there = s.read(maybe, std::slice::from_ref(&present));
    let there_again = s.read(there, &[stored, present]);

    assert_eq!((again, there_again), (kept, there));
    assert_eq!(shown(&mut s, kept), r#"{"Optional":"String"}"#);
    assert_eq!(shown(&mut s, there), r#""String""#);
}

/// An escape of a slot opens what the slot holds, in each arm that may be
/// there, and nothing beside it; a second one of the same place adds nothing.
/// A string has nothing in it to write to.
#[test]
fn an_escape_of_a_slot_opens_what_the_slot_holds_once() {
    use Hop::*;
    let mut s = Store::new(&super::graph::NoRules);
    let (st, num) = (s.atom("String"), s.atom("Numeric"));
    let map = hash_of(&mut s, &[("k", num)], None);
    let row = list(&mut s, &[st], 0);
    let copy = s.read(row, &[Step::P(PStep::Stored)]);
    let either = s.join(&[map, row]);

    // `{k: Numeric}` and `[String]`, closed and opened: anything may have
    // been written to `k` or added beside it, or pushed.
    const MAP: &str = r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["k","Numeric"]]},"rest":null}}"#;
    const MAP_OPEN: &str = r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["k",{"Hopefully":{"Open":"Numeric"}}]]},"rest":{"key":"Unknown","value":"Unknown"}}}"#;
    const ROW: &str = r#"{"Sequence":{"form":0,"rest":null,"slots":{"Def":["String"]}}}"#;
    const ROW_OPEN: &str = r#"{"Sequence":{"form":0,"rest":1,"slots":{"Def":[{"Open":"String"},"Unknown"]}}}"#;
    const STRING: &str = r#""String""#;
    let under_a = |a: &str| format!(r#"{{"HashWithKeys":{{"form":0,"keys":{{"Def":[["a",{a}]]}},"rest":null}}}}"#);
    let under_a_b = |a: &str, b: &str| format!(r#"{{"HashWithKeys":{{"form":0,"keys":{{"Def":[["a",{a}],["b",{b}]]}},"rest":null}}}}"#);
    let pair = |x: &str, y: &str| format!(r#"{{"Sequence":{{"form":0,"rest":null,"slots":{{"Def":[{x},{y}]}}}}}}"#);

    let cases = [
        (hash_of(&mut s, &[("a", map), ("b", map)], None), Hash("a".into()), under_a_b(MAP_OPEN, MAP)),
        (hash_of(&mut s, &[("a", map), ("b", st)], None), AnyKey, under_a_b(MAP_OPEN, STRING)),
        (hash_of(&mut s, &[("a", either)], None), Hash("a".into()), under_a(&format!(r#"{{"Union":[{MAP_OPEN},{ROW_OPEN}]}}"#))),
        (hash_of(&mut s, &[("a", copy)], None), Hash("a".into()), under_a(ROW_OPEN)),
        (list(&mut s, &[map, row], 0), Index(0), pair(MAP_OPEN, ROW)),
        (list(&mut s, &[map, row], 0), Index(-1), pair(MAP, ROW_OPEN)),
        (list(&mut s, &[map, st], 0), AnyIndex, pair(MAP_OPEN, STRING)),
    ];
    for (held, at, want) in cases {
        let escape = w(&[at.clone(), Unknown], false);
        let none = s.novalue;
        let once = apply(&mut s, held, &escape, none);
        assert_eq!(shown(&mut s, once), want, "{at:?} of {}", shown(&mut s, held));
        let twice = apply(&mut s, once, &escape, none);
        assert_eq!(shown(&mut s, twice), want, "{at:?} twice of {}", shown(&mut s, held));
    }
}

/// One write under two keys below a third: made where nothing was, laid on
/// the key that is there, and on both where both are.
#[test]
fn a_write_under_many_keys_lands_under_each_below_another() {
    let mut s = Store::new(&super::graph::NoRules);
    let (st, num) = (s.atom("String"), s.atom("Numeric"));
    let both = w(&[Hop::Hash("a".into()), Hop::Keys(vec!["x".to_string(), "y".to_string()].into())], true);
    let made = hash_of(&mut s, &[("x", num), ("y", num)], None);
    let wanted = hash_of(&mut s, &[("a", made)], None);
    let mut lands = |keys: &[&str]| {
        let held: Vec<(&str, N)> = keys.iter().map(|k| (*k, st)).collect();
        let inner = hash_of(&mut s, &held, None);
        let of: &[(&str, N)] = if keys.is_empty() { &[] } else { &[("a", inner)] };
        let h = hash_of(&mut s, of, None);
        let written = apply(&mut s, h, &both, num);
        let t = s.finalize(&[written, wanted]);
        assert_eq!(t[0], t[1], "on {keys:?}");
    };
    lands(&[]);
    lands(&["x"]);
    lands(&["x", "y"]);
}

/// `$h{$k} =~ s/…//` over and over, on a hash of many keys: each value is
/// opened once, wherever it is held, so another escape makes no cell for a
/// key nothing wrote since.
#[test]
fn an_escape_of_every_key_opens_each_value_once() {
    let cells = |escapes: usize| {
        let mut s = Store::new(&super::graph::NoRules);
        let (none, any) = (s.novalue, w(&[Hop::AnyKey, Hop::Unknown], false));
        let st = s.atom("String");
        let named: Vec<String> = (0..50).map(|k| format!("k{k}")).collect();
        let keys: Vec<(&str, N)> = named.iter().map(|k| (k.as_str(), hash_of(&mut s, &[(k, st)], None))).collect();
        let mut h = hash_of(&mut s, &keys, None);
        for _ in 0..escapes {
            // a key written anew is the one value the next escape finds closed
            let fresh = hash_of(&mut s, &[("n", h)], None);
            h = apply(&mut s, h, &w(&[Hop::Hash("k0".into())], true), fresh);
            h = apply(&mut s, h, &any, none);
        }
        s.finalize(&[h]);
        s.len()
    };
    let (few, many) = (cells(10), cells(40));
    assert!(many - few <= 30 * 10, "30 more escapes of 50 keys made {} cells", many - few);
}
