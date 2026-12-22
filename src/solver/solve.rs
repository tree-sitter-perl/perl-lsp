//! The solver. Per SCC (dependencies first): one hole per unknown, each
//! equation built over the holes as written (writes on the SCC's own cycle in
//! closure form, `cycle_writes`), the holes aliased to their heads, and the
//! SCC's cells settled by synchronous rounds to the least fixed point in the
//! store's lattice (`Store::settle`). The answer is that fixed point: a
//! function of the equations alone, whatever the order of unknowns, arms or ids.

use super::graph::{Hop, PStep, Step, Store, N};
use super::term::{self, subst, val, Fv, Term, T};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

#[derive(Default, Debug, Clone)]
pub struct SolveStats {
    pub unknowns: u64,
    pub no_equation: u64,
    pub sccs: u64,
    pub cyclic_sccs: u64,
    pub largest_scc: u64,
    /// Equations read: always the number of unknowns with one.
    pub equations_read: u64,
    /// Cycle list writes turned into star hops (the equation-level widening).
    pub star_writes: u64,
    /// Per SCC (its unknowns, as solved): the rounds its cycle took to
    /// settle (0: nothing on a cycle; the cells no hole reaches settle first).
    pub rounds: Vec<(Vec<u32>, u64)>,
    pub max_rounds: u64,
    pub substituted_nodes: u64,
    pub resist: Vec<String>,
}


pub struct Solver<'a> {
    pub store: &'a mut Store,
    pub fv: Fv,
    pub stats: SolveStats,
    keep: Vec<T>,
    pub labels: HashMap<u32, String>,
}

impl<'a> Solver<'a> {
    pub fn new(store: &'a mut Store) -> Solver<'a> {
        Solver { store, fv: Fv::default(), stats: SolveStats::default(), keep: vec![], labels: HashMap::new() }
    }

    pub fn subst(&mut self, t: &T, map: &HashMap<u32, T>) -> T {
        let r = subst(t, map, &mut self.fv, &mut self.stats.substituted_nodes);
        self.keep.push(r.clone());
        r
    }

    pub fn label(&self, x: u32) -> String {
        self.labels.get(&x).cloned().unwrap_or_else(|| format!("x{x}"))
    }

    fn cycle_writes(&mut self, t: &T, comp: &BTreeSet<u32>, growing: &HashSet<usize>) -> T {
        crate::util::stack::with_stack_headroom(|| self.cycle_writes_in(t, comp, growing))
    }

    fn cycle_writes_in(&mut self, t: &T, comp: &BTreeSet<u32>, growing: &HashSet<usize>) -> T {
        let r = |s: &mut Self, u: &T| s.cycle_writes(u, comp, growing);
        match &**t {
            Term::Val(_) | Term::X(_) => t.clone(),
            Term::Join(ts) => Rc::new(Term::Join(ts.iter().map(|u| r(self, u)).collect())),
            Term::Hash { form, keys, rest } => Rc::new(Term::Hash {
                form: *form,
                keys: keys.iter().map(|(k, v)| (k.clone(), r(self, v))).collect(),
                rest: rest.as_ref().map(|(a, b)| (r(self, a), r(self, b))),
            }),
            Term::Seq { form, slots, rest, suffix } => Rc::new(Term::Seq { form: *form, slots: slots.iter().map(|u| r(self, u)).collect(), rest: *rest, suffix: *suffix }),
            Term::Read(b, p) => Rc::new(Term::Read(r(self, b), p.clone())),
            Term::When(a, g, b) => Rc::new(Term::When(r(self, a), g.clone(), r(self, b))),
            Term::Extend(b, p, v) => {
                let on_cycle = growing.contains(&term::ptr(t)) && self.fv.of(b).iter().any(|i| comp.contains(i));
                let (b2, v2) = (r(self, b), r(self, v));
                let p2 = if on_cycle { self.starred(p.clone()) } else { p.clone() };
                Rc::new(Term::Extend(b2, p2, v2))
            }
        }
    }

    /// A write whose own length comes round to it (`growing_writes`) is laid
    /// in the closure form of its last hop (`++ v*`, every tail for `shift`).
    fn starred(&mut self, mut p: Vec<Step>) -> Vec<Step> {
        let last = p.iter().rposition(|s| !matches!(s, Step::W(Hop::Replaces)));
        if let Some(i) = last {
            let star = match &p[i] {
                Step::W(Hop::Append) => Some(Hop::AppendStar),
                Step::W(Hop::Prepend) => Some(Hop::PrependStar),
                Step::W(Hop::Shift) => Some(Hop::ShiftStar),
                Step::W(Hop::Pop) => Some(Hop::PopStar),
                _ => None,
            };
            if let Some(h) = star {
                self.stats.star_writes += 1;
                p[i] = Step::W(h);
            }
        }
        p
    }
}

#[derive(Default)]
pub struct System {
    pub unknowns: Vec<u32>,
    pub eqs: BTreeMap<u32, T>,
    /// rank in the exporter's canonical order (per SCC)
    pub rank: HashMap<u32, usize>,
}

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn shuffle<X>(&mut self, v: &mut [X]) {
        for i in (1..v.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

/// Strongly connected components of the dependency graph, dependencies
/// first (Tarjan, iterative, ids visited in ascending order).
pub fn sccs(sys: &System, fv: &mut Fv) -> Vec<Vec<u32>> {
    let ids: Vec<u32> = sys.unknowns.clone();
    let pos: HashMap<u32, usize> = ids.iter().enumerate().map(|(i, x)| (*x, i)).collect();
    let succ: Vec<Vec<usize>> = ids
        .iter()
        .map(|x| match sys.eqs.get(x) {
            Some(t) => fv.of(t).iter().filter_map(|v| pos.get(v).copied()).collect(),
            None => vec![],
        })
        .collect();
    components(&succ)
        .into_iter()
        .map(|c| {
            let mut comp: Vec<u32> = c.into_iter().map(|w| ids[w]).collect();
            comp.sort();
            comp
        })
        .collect()
}

/// Strongly connected components of the graph `succ` (node -> successors),
/// each after every component it reaches (Tarjan, iterative, nodes visited
/// in ascending order).
fn components(succ: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = succ.len();
    let mut index = vec![usize::MAX; n];
    let mut low = vec![0; n];
    let mut on = vec![false; n];
    let mut st = vec![];
    let mut out = vec![];
    let mut counter = 0;
    for s in 0..n {
        if index[s] != usize::MAX {
            continue;
        }
        let mut call: Vec<(usize, usize)> = vec![(s, 0)];
        index[s] = counter;
        low[s] = counter;
        counter += 1;
        st.push(s);
        on[s] = true;
        while let Some(&mut (v, ref mut i)) = call.last_mut() {
            if *i < succ[v].len() {
                let w = succ[v][*i];
                *i += 1;
                if index[w] == usize::MAX {
                    index[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    st.push(w);
                    on[w] = true;
                    call.push((w, 0));
                } else if on[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                call.pop();
                if let Some(&(p, _)) = call.last() {
                    low[p] = low[p].min(low[v]);
                }
                if low[v] == index[v] {
                    let mut comp = vec![];
                    loop {
                        let w = st.pop().unwrap();
                        on[w] = false;
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    out.push(comp);
                }
            }
        }
    }
    out
}

/// Solve every unknown: its closed value's node. `shuffle` permutes each
/// SCC's elimination order (the order check).
pub fn solve_system(s: &mut Solver, sys: &System, shuffle: Option<&mut Rng>) -> HashMap<u32, N> {
    // The answer of each SCC is the least fixed point of its equations in the
    // store's lattice: one hole per unknown, every equation built over the
    // holes as written, the holes aliased to their heads, and every cell of
    // the SCC settled by synchronous rounds. Nothing symbolic decides an
    // answer, so no order of unknowns can change one; `--order` shuffles the
    // hole order to check it.
    // the positions a write below its base is named by come from the file's
    // keys and lengths, all known before any SCC is built: so no SCC order
    // can change which positions are `Far`
    let mut seen = HashSet::new();
    for t in sys.eqs.values() {
        note_shapes(t, s.store, &mut seen);
    }
    // what the file's constants made settles before any SCC, so no SCC's
    // rounds count it
    s.store.settle();
    let mut comps = sccs(sys, &mut s.fv);
    let mut rng = shuffle;
    let mut solved: HashMap<u32, T> = HashMap::new();
    s.stats.unknowns += sys.unknowns.len() as u64;
    for comp in comps.iter_mut() {
        if s.store.spent() {
            break;
        }
        let substituted = s.stats.substituted_nodes;
        s.stats.sccs += 1;
        let cyclic = comp.len() > 1 || sys.eqs.get(&comp[0]).is_some_and(|t| s.fv.of(t).contains(&comp[0]));
        if cyclic {
            s.stats.cyclic_sccs += 1;
        }
        s.stats.largest_scc = s.stats.largest_scc.max(comp.len() as u64);
        comp.sort_by_key(|x| (sys.rank.get(x).copied().unwrap_or(usize::MAX), *x));
        if let Some(r) = rng.as_deref_mut() {
            r.shuffle(comp);
        }
        let comp_set: BTreeSet<u32> = comp.iter().copied().collect();
        // a push of one value onto a list written out is that list with one
        // more slot: what the list literal it spells is
        let spreads = spreads(sys, &comp_set, s.store);
        let eqs: HashMap<u32, T> = comp
            .iter()
            .filter_map(|u| sys.eqs.get(u).map(|t| (*u, inline_pushes(t, &comp_set, &spreads, s.store))))
            .collect();
        // an unknown that is a list written out is that literal wherever
        // it is named, as a list spelled in place is
        let literals: HashMap<u32, T> = eqs
            .iter()
            .filter(|(u, t)| matches!(&***t, Term::Seq { .. }) && !s.fv.of(t).contains(u))
            .map(|(u, t)| (*u, t.clone()))
            .collect();
        let eqs: HashMap<u32, T> = match literals.is_empty() {
            true => eqs,
            false => eqs
                .into_iter()
                .map(|(u, t)| match literals.contains_key(&u) {
                    true => (u, t),
                    false => (u, subst(&t, &literals, &mut s.fv, &mut s.stats.substituted_nodes)),
                })
                .collect(),
        };
        let growing = if cyclic { growing_writes(&eqs, &comp_set, &spreads, s.store) } else { HashSet::new() };
        let start = s.store.len() as N;
        let holes: Vec<(u32, N)> = comp.iter().map(|&u| (u, s.store.hole())).collect();
        let mut heads: Vec<(N, N)> = vec![];
        for &(u, hole) in &holes {
            let e = match eqs.get(&u) {
                Some(t) => {
                    s.stats.equations_read += 1;
                    t.clone()
                }
                None => {
                    s.stats.no_equation += 1;
                    val(s.store.unknown)
                }
            };
            let e = if growing.is_empty() { e } else { s.cycle_writes(&e, &comp_set, &growing) };
            let e = s.subst(&e, &solved);
            for v in s.fv.of(&e).iter() {
                if !comp_set.contains(v) {
                    let msg = format!("{} names x{v} from no solved SCC", s.label(u));
                    eprintln!("RESIST: {msg}");
                    s.stats.resist.push(msg);
                }
            }
            let n = term::build_in(&e, &holes, s.store, &mut s.fv);
            heads.push((hole, n));
        }
        for &(hole, n) in &heads {
            s.store.fill_hole(hole, n);
        }
        // each term node a substitution made: the cells built from them
        // charge themselves (`Core::charge`)
        let made = s.stats.substituted_nodes - substituted;
        s.store.charge(made, made * std::mem::size_of::<Term>() as u64);
        s.store.seal(start);
        s.store.settle_closed(start);
        let r = s.store.settle();
        s.stats.max_rounds = s.stats.max_rounds.max(r);
        s.stats.rounds.push((comp.clone(), r));
        for &(u, hole) in &holes {
            solved.insert(u, val(s.store.resolve(hole)));
        }
    }
    let mut out = HashMap::new();
    for (u, t) in solved {
        if let Term::Val(n) = &*t {
            out.insert(u, *n);
        }
    }
    out
}


/// The list writes of the SCC `comp` whose length can go round its cycle
/// (`term::ptr`): those on a cycle of the graph whose nodes are its list
/// writes, with an edge `w -> w'` where `w'` takes `w`'s value as its base
/// (a whole-value position), or adds values that may be a list of values (a
/// spread) and reach `w` through any position. Any other write is laid a
/// bounded number of times on lengths fixed before it, and needs no closure
/// form: a list a loop builds afresh keeps its length, whatever it holds. A
/// function of the equations and the values fixed before the SCC (Lean,
/// 2026-12-17), so of no order.
fn growing_writes(eqs: &HashMap<u32, T>, comp: &BTreeSet<u32>, spread: &HashMap<u32, bool>, store: &Store) -> HashSet<usize> {
    let mut writes: Vec<T> = Vec::new();
    let mut ids: HashMap<usize, usize> = HashMap::new();
    for u in comp {
        if let Some(t) = eqs.get(u) {
            collect_writes(t, &mut writes, &mut ids, &mut HashSet::new());
        }
    }
    if writes.is_empty() {
        return HashSet::new();
    }
    // One graph: a node per write, and per unknown of the comp one for the
    // writes its value reaches through whole-value positions and one for
    // those through any. `w -> w'` paths through unknown nodes are the
    // write edges, so a write cycle is a component holding a write that is
    // more than one node or loops on itself.
    let at: HashMap<u32, usize> = comp.iter().enumerate().map(|(k, u)| (*u, k)).collect();
    let (whole_of, any_of) = (|u: &u32| writes.len() + 2 * at[u], |u: &u32| writes.len() + 2 * at[u] + 1);
    let mut succ: Vec<Vec<usize>> = vec![vec![]; writes.len() + 2 * comp.len()];
    let mut paths = Paths { comp, ids: &ids, whole: HashMap::new(), any: HashMap::new() };
    let mut flow = |r: &Reached, into: usize, by: &dyn Fn(&u32) -> usize, succ: &mut Vec<Vec<usize>>| {
        r.writes.iter().for_each(|&i| succ[i].push(into));
        r.via.iter().for_each(|v| succ[by(v)].push(into));
    };
    for u in comp {
        if let Some(t) = eqs.get(u) {
            flow(&paths.whole(t), whole_of(u), &whole_of, &mut succ);
            flow(&paths.any(t), any_of(u), &any_of, &mut succ);
        }
    }
    let r = Reach { comp, spread, store };
    for (j, w) in writes.iter().enumerate() {
        let Term::Extend(b, p, v) = &**w else { continue };
        flow(&paths.whole(b), j, &whole_of, &mut succ);
        if matches!(p.last(), Some(Step::W(Hop::Append | Hop::Prepend))) && r.spread(v) {
            flow(&paths.any(v), j, &any_of, &mut succ);
        }
    }
    components(&succ)
        .iter()
        .filter(|c| !matches!(c.as_slice(), [w] if !succ[*w].contains(w)))
        .flatten()
        .filter_map(|w| writes.get(*w))
        .map(term::ptr)
        .collect()
}

/// What a value reaches on its own: the list writes it spells, and the
/// comp's unknowns whose reach it takes on.
#[derive(Default)]
struct Reached {
    writes: BTreeSet<usize>,
    via: BTreeSet<u32>,
}

impl Reached {
    fn union(parts: impl IntoIterator<Item = Rc<Reached>>) -> Reached {
        let mut out = Reached::default();
        for p in parts {
            out.writes.extend(p.writes.iter().copied());
            out.via.extend(p.via.iter().copied());
        }
        out
    }
}

/// Each term's `Reached`, once per shared node: the equations are a DAG,
/// and walking it as a tree costs its paths, not its nodes.
struct Paths<'a> {
    comp: &'a BTreeSet<u32>,
    ids: &'a HashMap<usize, usize>,
    whole: HashMap<usize, Rc<Reached>>,
    any: HashMap<usize, Rc<Reached>>,
}

impl Paths<'_> {
    /// The writes whose list this value is, as a whole value: a read that
    /// keeps the container (`Deref`, `Values`, a guard) passes it on, a
    /// part read or a template starts another.
    fn whole(&mut self, t: &T) -> Rc<Reached> {
        crate::util::stack::with_stack_headroom(|| self.whole_in(t))
    }

    fn whole_in(&mut self, t: &T) -> Rc<Reached> {
        if let Some(r) = self.whole.get(&term::ptr(t)) {
            return r.clone();
        }
        let out = Rc::new(match &**t {
            Term::X(u) if self.comp.contains(u) => Reached { writes: BTreeSet::new(), via: BTreeSet::from([*u]) },
            Term::Val(_) | Term::X(_) | Term::Hash { .. } | Term::Seq { .. } => Reached::default(),
            Term::Join(ts) => Reached::union(ts.iter().map(|u| self.whole(u)).collect::<Vec<_>>()),
            Term::When(a, _, b) => Reached::union([self.whole(a), self.whole(b)]),
            Term::Read(b, p) if p.iter().all(keeps_container) => return self.remember_whole(t, b),
            Term::Read(..) => Reached::default(),
            Term::Extend(b, ..) => match self.ids.get(&term::ptr(t)) {
                Some(&i) => Reached { writes: BTreeSet::from([i]), via: BTreeSet::new() },
                None => return self.remember_whole(t, b),
            },
        });
        self.whole.insert(term::ptr(t), out.clone());
        out
    }

    fn remember_whole(&mut self, t: &T, inner: &T) -> Rc<Reached> {
        let r = self.whole(inner);
        self.whole.insert(term::ptr(t), r.clone());
        r
    }

    /// The writes this value reaches through any position.
    fn any(&mut self, t: &T) -> Rc<Reached> {
        crate::util::stack::with_stack_headroom(|| self.any_in(t))
    }

    fn any_in(&mut self, t: &T) -> Rc<Reached> {
        if let Some(r) = self.any.get(&term::ptr(t)) {
            return r.clone();
        }
        let out = Rc::new(match &**t {
            Term::X(u) if self.comp.contains(u) => Reached { writes: BTreeSet::new(), via: BTreeSet::from([*u]) },
            Term::Val(_) | Term::X(_) => Reached::default(),
            Term::Join(ts) => Reached::union(ts.iter().map(|u| self.any(u)).collect::<Vec<_>>()),
            Term::Hash { keys, rest, .. } => {
                let mut parts: Vec<Rc<Reached>> = keys.iter().map(|(_, v)| self.any(v)).collect();
                if let Some((a, b)) = rest {
                    parts.push(self.any(a));
                    parts.push(self.any(b));
                }
                Reached::union(parts)
            }
            Term::Seq { slots, .. } => Reached::union(slots.iter().map(|u| self.any(u)).collect::<Vec<_>>()),
            Term::Read(b, _) => {
                let r = self.any(b);
                self.any.insert(term::ptr(t), r.clone());
                return r;
            }
            Term::When(a, _, b) => Reached::union([self.any(a), self.any(b)]),
            Term::Extend(b, _, v) => {
                let mut r = Reached::union([self.any(b), self.any(v)]);
                r.writes.extend(self.ids.get(&term::ptr(t)).copied());
                r
            }
        });
        self.any.insert(term::ptr(t), out.clone());
        out
    }
}

/// Per unknown of `comp`: whether its value may be a list of values
/// (`Reach::spread`), the least fixed point over the comp's equations.
fn spreads(sys: &System, comp: &BTreeSet<u32>, store: &mut Store) -> HashMap<u32, bool> {
    let mut spread: HashMap<u32, bool> = comp.iter().map(|u| (*u, false)).collect();
    loop {
        store.charge(comp.len() as u64, 0);
        let mut moved = false;
        for u in comp {
            let Some(t) = sys.eqs.get(u) else { continue };
            let sp = Reach { comp, spread: &spread, store: &*store }.spread(t);
            moved |= spread.insert(*u, sp) != Some(sp);
        }
        if !moved {
            return spread;
        }
    }
}

/// `t` with each push of one value (no list of values) onto a list written
/// out of known length made that list with the value as its last slot.
fn inline_pushes(t: &T, comp: &BTreeSet<u32>, spread: &HashMap<u32, bool>, store: &Store) -> T {
    let r = Reach { comp, spread, store };
    let mut memo: HashMap<usize, T> = HashMap::new();
    inline_in(t, &r, &mut memo)
}

fn inline_in(t: &T, r: &Reach<'_>, memo: &mut HashMap<usize, T>) -> T {
    crate::util::stack::with_stack_headroom(|| inline_node(t, r, memo))
}

fn inline_node(t: &T, r: &Reach<'_>, memo: &mut HashMap<usize, T>) -> T {
    if let Some(d) = memo.get(&term::ptr(t)) {
        return d.clone();
    }
    let mut g = |u: &T| inline_in(u, r, memo);
    let out = match &**t {
        Term::Val(_) | Term::X(_) => t.clone(),
        Term::Join(ts) => Rc::new(Term::Join(ts.iter().map(&mut g).collect())),
        Term::Hash { form, keys, rest } => Rc::new(Term::Hash {
            form: *form,
            keys: keys.iter().map(|(k, v)| (k.clone(), g(v))).collect(),
            rest: rest.as_ref().map(|(a, b)| (g(a), g(b))),
        }),
        Term::Seq { form, slots, rest, suffix } => Rc::new(Term::Seq { form: *form, slots: slots.iter().map(&mut g).collect(), rest: *rest, suffix: *suffix }),
        Term::Read(b, p) => Rc::new(Term::Read(g(b), p.clone())),
        Term::When(a, gd, b) => Rc::new(Term::When(g(a), gd.clone(), g(b))),
        Term::Extend(b, p, v) => {
            let (b, v) = (g(b), g(v));
            let written = match (&*b, p.as_slice()) {
                (Term::Seq { form, slots, rest: 0, suffix: 0 }, [Step::W(Hop::Append)]) if !r.spread(&v) => Some((*form, slots.clone())),
                (Term::Val(n), [Step::W(Hop::Append)]) if !r.spread(&v) => r.store.written_list(*n).map(|(form, slots)| (form, slots.into_iter().map(val).collect())),
                _ => None,
            };
            match written {
                Some((form, mut slots)) => {
                    slots.push(v);
                    Rc::new(Term::Seq { form, slots, rest: 0, suffix: 0 })
                }
                None => Rc::new(Term::Extend(b, p.clone(), v)),
            }
        }
    };
    memo.insert(term::ptr(t), out.clone());
    out
}

/// The list writes a term spells (`cycle_writes` stars them), each once.
fn collect_writes(t: &T, out: &mut Vec<T>, ids: &mut HashMap<usize, usize>, seen: &mut HashSet<usize>) {
    crate::util::stack::with_stack_headroom(|| collect_writes_in(t, out, ids, seen))
}

fn collect_writes_in(t: &T, out: &mut Vec<T>, ids: &mut HashMap<usize, usize>, seen: &mut HashSet<usize>) {
    if !seen.insert(term::ptr(t)) {
        return;
    }
    let mut kids = |u: &T, out: &mut Vec<T>, ids: &mut HashMap<usize, usize>| collect_writes(u, out, ids, seen);
    match &**t {
        Term::Val(_) | Term::X(_) => {}
        Term::Join(ts) => ts.iter().for_each(|u| kids(u, out, ids)),
        Term::Hash { keys, rest, .. } => {
            keys.iter().for_each(|(_, v)| kids(v, out, ids));
            if let Some((a, b)) = rest {
                kids(a, out, ids);
                kids(b, out, ids);
            }
        }
        Term::Seq { slots, .. } => slots.iter().for_each(|u| kids(u, out, ids)),
        Term::Read(b, _) => kids(b, out, ids),
        Term::When(a, _, b) => {
            kids(a, out, ids);
            kids(b, out, ids);
        }
        Term::Extend(b, p, v) => {
            kids(b, out, ids);
            kids(v, out, ids);
            if matches!(p.last(), Some(Step::W(Hop::Append | Hop::Prepend | Hop::Shift | Hop::Pop))) {
                ids.insert(term::ptr(t), out.len());
                out.push(t.clone());
            }
        }
    }
}

struct Reach<'a> {
    comp: &'a BTreeSet<u32>,
    spread: &'a HashMap<u32, bool>,
    store: &'a Store,
}

impl Reach<'_> {
    /// Whether this value may be a list of values, which a push splices.
    fn spread(&self, t: &T) -> bool {
        crate::util::stack::with_stack_headroom(|| self.spread_in(t))
    }

    fn spread_in(&self, t: &T) -> bool {
        match &**t {
            Term::X(u) if self.comp.contains(u) => self.spread.get(u).copied().unwrap_or(false),
            // an unknown of no comp solved here is a value fixed before it
            Term::X(_) => true,
            Term::Val(n) => self.store.may_give_values(*n),
            Term::Join(ts) => ts.iter().any(|u| self.spread(u)),
            Term::When(a, _, b) => self.spread(a) || self.spread(b),
            Term::Hash { form, .. } | Term::Seq { form, .. } => *form == 1,
            Term::Read(b, p) if p.iter().all(keeps_container) => self.spread(b) || p.iter().any(gives_values),
            // a reference is one value, whatever it refers to
            Term::Read(_, p) if matches!(p.last(), Some(Step::P(PStep::Reference(_)))) => false,
            // a place holds one value: what is laid in it is never a list of
            // values, only a reference to one
            Term::Read(_, p) => !p.iter().rfind(|st| !keeps_container(st) || gives_values(st)).is_some_and(Step::reads_part),
            Term::Extend(b, ..) => self.spread(b),
        }
    }
}

/// A read step that gives the container it reads, or the values in it.
fn keeps_container(st: &Step) -> bool {
    match st {
        Step::Deref | Step::P(PStep::Deref(_) | PStep::Values) => true,
        Step::P(ps) => ps.keeps_its_base(),
        _ => false,
    }
}

/// A read step whose answer is a list of values.
fn gives_values(st: &Step) -> bool {
    matches!(st, Step::Deref | Step::P(PStep::Deref(_) | PStep::Values))
}

/// Every key, list length and index literal a term names.
fn note_shapes(t: &T, store: &mut Store, seen: &mut HashSet<usize>) {
    crate::util::stack::with_stack_headroom(|| note_shapes_in(t, store, seen))
}

fn note_shapes_in(t: &T, store: &mut Store, seen: &mut HashSet<usize>) {
    if !seen.insert(term::ptr(t)) {
        return;
    }
    match &**t {
        Term::Val(_) | Term::X(_) => {}
        Term::Join(ts) => ts.iter().for_each(|u| note_shapes(u, store, seen)),
        Term::Hash { keys, rest, .. } => {
            for (k, v) in keys {
                store.note_key(k);
                note_shapes(v, store, seen);
            }
            if let Some((a, b)) = rest {
                note_shapes(a, store, seen);
                note_shapes(b, store, seen);
            }
        }
        Term::Seq { slots, .. } => {
            store.note_len(slots.len());
            slots.iter().for_each(|u| note_shapes(u, store, seen));
        }
        Term::Read(b, p) => {
            p.iter().for_each(|st| store.note_step(st));
            note_shapes(b, store, seen);
        }
        Term::Extend(b, p, v) => {
            p.iter().for_each(|st| store.note_step(st));
            note_shapes(b, store, seen);
            note_shapes(v, store, seen);
        }
        Term::When(a, _, b) => {
            note_shapes(a, store, seen);
            note_shapes(b, store, seen);
        }
    }
}

