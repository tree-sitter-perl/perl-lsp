//! The solver. Per SCC (dependencies first): one hole per unknown, each
//! equation built over the holes as written, the holes aliased to their heads,
//! and the SCC's cells settled in rounds to the least fixed point
//! in the store's lattice (`Store::settle`). A list that grows round a cycle
//! stops at the join's own cap on arms, so no write needs a closure form. The answer is that fixed point: a
//! function of the equations alone, whatever the order of unknowns, arms or ids.

use super::graph::{Store, N};
use super::term::{self, subst, val, Fv, Term, T};
use std::collections::{BTreeMap, BTreeSet};
use super::{HashMap, HashSet};

#[derive(Default, Debug, Clone)]
pub struct SolveStats {
    pub unknowns: u64,
    pub no_equation: u64,
    pub sccs: u64,
    pub cyclic_sccs: u64,
    pub largest_scc: u64,
    /// Equations read: always the number of unknowns with one.
    pub equations_read: u64,
    /// Per SCC (its unknowns, as solved): the rounds its cycle took to
    /// settle (0: nothing on a cycle; the cells no hole reaches settle first).
    pub rounds: Vec<(Vec<u32>, u64)>,
    pub max_rounds: u64,
    pub substituted_nodes: u64,
    pub resist: Vec<String>,
}

/// Why a run gave no outcome.
#[derive(Debug)]
pub enum Refusal {
    /// The system is not one the solver reads (its message).
    Refused(String),
    /// The asker's query budget ran out before the system settled.
    Spent,
    /// The solve looked into right sides nobody has typed (their spelling).
    Lazy(Vec<String>),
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
        Solver { store, fv: Fv::default(), stats: SolveStats::default(), keep: vec![], labels: HashMap::default() }
    }

    pub fn subst(&mut self, t: &T, map: &HashMap<u32, T>) -> T {
        let r = subst(t, map, &mut self.fv, &mut self.stats.substituted_nodes);
        self.keep.push(r.clone());
        r
    }

    pub fn label(&self, x: u32) -> String {
        self.labels.get(&x).cloned().unwrap_or_else(|| format!("x{x}"))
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
pub(super) fn components(succ: &[Vec<usize>]) -> Vec<Vec<usize>> {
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
    // the SCC settled in rounds. Nothing symbolic decides an
    // answer, so no order of unknowns can change one; `--order` shuffles the
    // hole order to check it.
    // the positions a write below its base is named by come from the file's
    // keys and lengths, all known before any SCC is built: so no SCC order
    // can change which positions are `Far`
    let mut seen = super::HashSet::default();
    for t in sys.eqs.values() {
        note_shapes(t, s.store, &mut seen);
    }
    // what the file's constants made settles before any SCC, so no SCC's
    // rounds count it
    s.store.settle();
    let mut comps = sccs(sys, &mut s.fv);
    let mut rng = shuffle;
    let mut solved: HashMap<u32, T> = HashMap::default();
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
        let start = s.store.len() as N;
        let holes: Vec<(u32, N)> = comp.iter().map(|&u| (u, s.store.hole())).collect();
        let bound: HashMap<u32, N> = holes.iter().copied().collect();
        let mut heads: Vec<(N, N)> = vec![];
        for &(u, hole) in &holes {
            let e = match sys.eqs.get(&u) {
                Some(t) => {
                    s.stats.equations_read += 1;
                    t.clone()
                }
                None => {
                    s.stats.no_equation += 1;
                    val(s.store.unknown)
                }
            };
            let e = s.subst(&e, &solved);
            for v in s.fv.of(&e).iter() {
                if !comp_set.contains(v) {
                    let msg = format!("{} names x{v} from no solved SCC", s.label(u));
                    eprintln!("RESIST: {msg}");
                    s.stats.resist.push(msg);
                }
            }
            let n = term::build_in(&e, &bound, s.store, &mut s.fv);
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
    let mut out = HashMap::default();
    for (u, t) in solved {
        if let Term::Val(n) = &*t {
            out.insert(u, *n);
        }
    }
    out
}


/// The equation of an unknown brought to a system that stays open.
pub enum Brought {
    /// It stands as it is.
    Whole(T),
    /// The unknown may be each of these, and be given more
    /// (`OpenSystem::give`).
    Grows(Vec<T>),
}

/// A system that gains equations after its unknowns were read, and is solved
/// on from where it was (`Store::stay_open`): what it answers is what
/// `solve_system` does for all it was brought.
pub struct OpenSystem {
    pub store: Store,
    /// The cell of each unknown.
    at: HashMap<u32, N>,
}

impl OpenSystem {
    pub fn new(mut store: Store) -> OpenSystem {
        store.stay_open();
        OpenSystem { store, at: HashMap::default() }
    }

    /// Brings the equations `new`, each of an unknown the system does not
    /// have, which may name one another, and gives the unknowns of `more`,
    /// each brought as one that grows, what stands beside them. `false` where
    /// the names its positions went by are no longer the ones the whole
    /// system has, or cells were settled as holding no invocant and one came
    /// (`Store::given_an_invocant`): it has to be brought anew.
    #[must_use]
    pub fn bring(&mut self, new: Vec<(u32, Brought)>, more: Vec<(u32, T)>) -> bool {
        let clamp = self.store.index_clamp();
        let mut seen = HashSet::default();
        for (_, e) in &new {
            match e {
                Brought::Whole(t) => note_shapes(t, &mut self.store, &mut seen),
                Brought::Grows(ts) => ts.iter().for_each(|t| note_shapes(t, &mut self.store, &mut seen)),
            }
        }
        more.iter().for_each(|(_, t)| note_shapes(t, &mut self.store, &mut seen));
        if self.store.index_clamp() != clamp && !self.at.is_empty() {
            return false;
        }
        let start = self.store.next_node();
        for (x, e) in &new {
            let cell = match e {
                Brought::Whole(_) => self.store.hole(),
                Brought::Grows(_) => self.store.unknown_that_grows(),
            };
            self.at.insert(*x, cell);
        }
        let mut fv = Fv::default();
        let mut heads: Vec<(N, N)> = vec![];
        let mut given: Vec<(N, N)> = vec![];
        for (x, e) in new {
            let cell = self.at[&x];
            match e {
                Brought::Whole(t) => heads.push((cell, term::build_in(&t, &self.at, &mut self.store, &mut fv))),
                Brought::Grows(ts) => given.extend(ts.iter().map(|t| (cell, term::build_in(t, &self.at, &mut self.store, &mut fv)))),
            }
        }
        given.extend(more.iter().map(|(x, t)| (self.at[x], term::build_in(t, &self.at, &mut self.store, &mut fv))));
        for (hole, n) in heads {
            self.store.fill_hole(hole, n);
        }
        self.store.seal(start);
        for (x, n) in given {
            self.store.gives(x, n);
        }
        !self.store.given_an_invocant()
    }

    /// The cell `x` is, solved with all that was brought.
    pub fn solved(&mut self, x: u32) -> N {
        self.store.settle();
        self.store.resolve(self.at[&x])
    }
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
        Term::Object(_, inside) => note_shapes(inside, store, seen),
        Term::Extend(b, p, v) => {
            p.iter().for_each(|st| store.note_step(st));
            note_shapes(b, store, seen);
            note_shapes(v, store, seen);
        }
        Term::When(a, _, b) | Term::Settled(a, _, b) => {
            note_shapes(a, store, seen);
            note_shapes(b, store, seen);
        }
    }
}

