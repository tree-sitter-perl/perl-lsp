//! What a recursion goes by: the subs and variables that build it, by holding
//! it in a part of what they are.
//!
//! Which unknowns a system has turns on what was asked before: what another
//! system solved comes in finished. A name rests on what does not turn on it:
//! - An unknown is a step of a build where a cycle of the equations runs
//!   through it and through a part of what one of them is. What only reads a
//!   recursion (`$was = $tree`) is on no such cycle.
//! - A shape goes by the least, in one order read off the source (`DefName`'s
//!   own), of the steps of the builds that made it and the asked value
//!   reaches. A recursion that came in finished has its least one with it, so
//!   the least of those is the least of all. Never by how often one is met,
//!   nor by which are taken: `ShownName.lean` has the case against each.
//! - Two subs that return one shape each name their own: the names are the
//!   asker's (`Names::asker`), not the shape's.
//! - A step may be a wider value than the shape it names (`$tree` may be
//!   `undef` too), so it names each that is a container of a kind it holds.

use super::lower::KTerm;
use super::{DefName, Kinds, Value};
use crate::solver::graph::{Arm, Val, Writer};
use crate::solver::HashMap;
use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::rc::Rc;

/// The terms of a system, unknown by unknown, each handed on in turn.
type Terms<'n, K> = &'n dyn Fn(&mut dyn FnMut(Option<&KTerm<K>>));

/// The names of the recursions a system's answers hold. Nothing is worked out
/// before an answer holds one.
pub struct Names<'n, K: Kinds> {
    of: Of<'n, K>,
    built: OnceCell<Built<K>>,
}

enum Of<'n, K: Kinds> {
    /// The recursions of the values brought, by the names they have.
    Brought,
    /// Each unknown is a shape of one recursion, by the name it had.
    Shapes(&'n [Option<DefName<K>>]),
    System { terms: Terms<'n, K>, passes: usize, shapes: &'n [(u32, DefName<K>)], asked: &'n dyn Fn() -> Vec<GoesBy<K>> },
}

/// What an unknown of a system goes by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoesBy<K: Kinds> {
    /// What it is the value of.
    pub name: Option<DefName<K>>,
    /// The answers made on the way to it that hold it in a part of a
    /// container they are, by the container. The question that was asked
    /// first is the unknown, and one on the way back to it stands written out
    /// in its equation: `f` calls `g` and `g` calls `f`, and only one of them
    /// is an unknown, but both build what they return.
    pub inlined: Vec<(Container, DefName<K>)>,
}

impl<K: Kinds> GoesBy<K> {
    pub fn by(name: Option<DefName<K>>) -> Self {
        GoesBy { name, inlined: Vec::new() }
    }

    /// The answer `v` goes by `name`, and may hold `unknown` in a part.
    pub fn on_the_way(&mut self, unknown: u32, v: &Value<K>, name: &DefName<K>) {
        let mut left = vec![v];
        while let Some(v) = left.pop() {
            let at = match v {
                Value::Open(t, _) | Value::Optional(t) | Value::Hopefully(t) => {
                    left.push(t);
                    continue;
                }
                Value::Union(arms) => {
                    left.extend(arms.iter());
                    continue;
                }
                Value::HashWithKeys { form, .. } => (0, u8::from(*form)),
                Value::Sequence(s) => (1, u8::from(s.form)),
                Value::Object { .. } => (3, 0),
                _ => continue,
            };
            if v.passes_named().contains(&unknown) {
                self.inlined.push((at, name.clone()));
            }
        }
    }

    /// Each name once, so that what it goes by is the same however often one
    /// was met.
    pub fn told(mut self) -> Self {
        self.inlined.sort();
        self.inlined.dedup();
        self
    }
}

/// What an unknown's equation reaches, itself included.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Met<K: Kinds> {
    /// A build of the system.
    Build(usize),
    /// A finished recursion, by the digest of its defs, and a name one has.
    Finished(u64),
    Name(DefName<K>),
}

type Reached<K> = Rc<BTreeSet<Met<K>>>;

/// The builds of a system.
struct Built<K: Kinds> {
    /// Per unknown asked for, the build it is a step of and what it is the
    /// value of.
    steps: Vec<Option<(usize, GoesBy<K>)>>,
    /// Per unknown asked for, its place in `reached`.
    asker: Vec<usize>,
    /// What the unknowns reach, each set once.
    reached: Vec<Reached<K>>,
    /// Per build, what its steps reach.
    builds: HashMap<usize, Reached<K>>,
}

impl<'n, K: Kinds> Names<'n, K> {
    fn of(of: Of<'n, K>) -> Self {
        Names { of, built: OnceCell::new() }
    }

    pub fn brought() -> Self {
        Names::of(Of::Brought)
    }

    pub fn shapes(names: &'n [Option<DefName<K>>]) -> Self {
        Names::of(Of::Shapes(names))
    }

    /// Of the system `terms`: its first `passes` unknowns are solved for each
    /// other, and `asked` says what each of the unknowns asked for is the
    /// value of. Those past `passes` are holders, answers made on the way to a
    /// pass they hold: nothing in the system reads them back, and one that
    /// holds a building pass in a part of itself is a step of that build.
    /// `shapes` are the unknowns that stand for shapes of a recursion brought
    /// in with something unsolved inside, by the names they have.
    pub fn of_system(terms: Terms<'n, K>, passes: usize, shapes: &'n [(u32, DefName<K>)], asked: &'n dyn Fn() -> Vec<GoesBy<K>>) -> Self {
        Names::of(Of::System { terms, passes, shapes, asked })
    }

    /// Who asks for the value of root `i`: two askers of one number are told
    /// the same names.
    pub(crate) fn asker(&self, i: usize) -> usize {
        self.built().and_then(|b| b.asker.get(i).copied()).unwrap_or(0)
    }

    /// The names `asker` is told of the shapes `defs` of a recursion, in that
    /// order; `digest` is of the defs as values.
    pub(crate) fn of_defs(&self, w: &Writer, asker: usize, defs: &[usize], digest: u64, nodes: &Nodes<K>) -> Vec<Option<DefName<K>>> {
        let held = |d: &usize| nodes.held.get(d).into_iter().flatten().cloned();
        if let Of::Shapes(names) = &self.of {
            let shape = |d: &usize| nodes.unknowns.get(d).into_iter().flatten().filter_map(|x| names.get(*x).cloned().flatten());
            return defs.iter().map(|d| held(d).chain(shape(d)).min()).collect();
        }
        let Some((built, reached)) = self.built().and_then(|b| Some((b, b.reached.get(asker)?))) else {
            return defs.iter().map(|d| held(d).min()).collect();
        };
        let made = nodes.made.get_or_init(|| Made::of(w, built, &nodes.roots));
        let builders = made.builders(built, reached, w.scc[defs[0]], digest);
        let steps = |d: &usize| {
            let kinds: Vec<Container> = containers(&w.g[*d]).collect();
            builders.iter().flat_map(|b| kinds.iter().filter_map(|c| made.containers.get(&(*b, *c)).cloned()).collect::<Vec<_>>()).collect::<Vec<_>>()
        };
        defs.iter().map(|d| held(d).filter(|n| reached.contains(&Met::Name(n.clone()))).chain(steps(d)).min()).collect()
    }

    fn built(&self) -> Option<&Built<K>> {
        let Of::System { terms, passes, shapes, asked } = &self.of else { return None };
        Some(self.built.get_or_init(|| Built::of(*terms, *passes, shapes, asked())))
    }
}

impl<K: Kinds> Built<K> {
    fn of(terms: Terms<K>, passes: usize, shapes: &[(u32, DefName<K>)], names: Vec<GoesBy<K>>) -> Self {
        let mut flows: Vec<Vec<(u32, bool)>> = Vec::new();
        let mut own: Vec<BTreeSet<Met<K>>> = Vec::new();
        terms(&mut |t| {
            let (mut to, mut finished, mut named) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
            t.into_iter().for_each(|t| {
                t.flows(false, &mut to);
                t.recursions(&mut finished);
                t.recursion_names(&mut named);
            });
            to.sort_unstable();
            to.dedup();
            flows.push(to);
            own.push(finished.into_iter().map(Met::Finished).chain(named.into_iter().map(|(_, _, name)| Met::Name(name))).collect());
        });
        shapes.iter().for_each(|(x, name)| own[*x as usize].extend([Met::Name(name.clone())]));
        let builds = builds(&flows, passes, names.len());
        for (x, build) in builds.iter().enumerate() {
            own[x].extend(build.map(Met::Build));
        }
        let succ: Vec<Vec<usize>> = flows.iter().map(|to| to.iter().map(|&(x, _)| x as usize).filter(|&x| x < flows.len()).collect()).collect();
        let sets = reached(&succ, own);
        let mut of_builds: HashMap<usize, Reached<K>> = HashMap::default();
        for (x, build) in builds.iter().enumerate() {
            if let Some(b) = build {
                of_builds.entry(*b).or_insert_with(|| Rc::clone(&sets[x]));
            }
        }
        let (mut reached, mut known): (Vec<Reached<K>>, HashMap<*const BTreeSet<Met<K>>, usize>) = Default::default();
        let mut asker = |set: &Reached<K>| {
            *known.entry(Rc::as_ptr(set)).or_insert_with(|| {
                reached.iter().position(|r| r == set).unwrap_or_else(|| {
                    reached.push(Rc::clone(set));
                    reached.len() - 1
                })
            })
        };
        let asker = sets.iter().take(names.len()).map(&mut asker).collect();
        let steps = names.into_iter().zip(builds).map(|(name, b)| b.map(|build| (build, name))).collect();
        Built { steps, asker, reached, builds: of_builds }
    }
}

/// What each node of a graph reaches of what the nodes have of their `own`. A
/// set that adds nothing to one it reaches is that one.
fn reached<T: Ord + Clone>(succ: &[Vec<usize>], mut own: Vec<BTreeSet<T>>) -> Vec<Rc<BTreeSet<T>>> {
    let empty = Rc::new(BTreeSet::new());
    let mut sets: Vec<Rc<BTreeSet<T>>> = vec![Rc::clone(&empty); succ.len()];
    // each component comes after those it reaches
    for nodes in crate::solver::solve::components(succ) {
        let mut below: Vec<Rc<BTreeSet<T>>> = Vec::new();
        for to in nodes.iter().flat_map(|&x| &succ[x]) {
            if !sets[*to].is_empty() && !below.iter().any(|b| Rc::ptr_eq(b, &sets[*to])) {
                below.push(Rc::clone(&sets[*to]));
            }
        }
        let mine: BTreeSet<T> = nodes.iter().flat_map(|&x| std::mem::take(&mut own[x])).collect();
        let most = below.iter().max_by_key(|b| b.len()).unwrap_or(&empty);
        let more: Vec<&T> = below.iter().flat_map(|b| b.iter()).chain(&mine).filter(|t| !most.contains(*t)).collect();
        let set = match more.is_empty() {
            true => Rc::clone(most),
            false => Rc::new(most.iter().chain(more).cloned().collect()),
        };
        nodes.iter().for_each(|&x| sets[x] = Rc::clone(&set));
    }
    sets
}

/// The build each of the first `asked` unknowns is a step of: a cycle of the
/// system that goes through a part of what one of its unknowns is.
fn builds(flows: &[Vec<(u32, bool)>], passes: usize, asked: usize) -> Vec<Option<usize>> {
    let succ: Vec<Vec<usize>> = flows.iter().map(|to| to.iter().map(|&(x, _)| x as usize).filter(|&x| x < flows.len()).collect()).collect();
    let mut builds: Vec<Option<usize>> = vec![None; flows.len()];
    for (c, unknowns) in crate::solver::solve::components(&succ).into_iter().enumerate() {
        unknowns.iter().for_each(|&x| builds[x] = Some(c));
        if !unknowns.iter().any(|&x| flows[x].iter().any(|&(y, inside)| inside && builds.get(y as usize) == Some(&Some(c)))) {
            unknowns.iter().for_each(|&x| builds[x] = None);
        }
    }
    for h in passes..asked {
        let mut seen = BTreeSet::new();
        let mut left: Vec<(usize, bool)> = vec![(h, false)];
        while let Some((x, inside)) = left.pop() {
            if x < passes {
                builds[h] = builds[h].or(builds[x].filter(|_| inside));
                continue;
            }
            left.extend(flows[x].iter().map(|&(y, i)| (y as usize, inside || i)).filter(|&at| at.0 < flows.len() && seen.insert(at)));
        }
    }
    builds.truncate(asked);
    builds
}

/// A kind of container, and the form it is held in.
type Container = (u8, u8);

/// The containers `v` may be.
fn containers(v: &Val) -> impl Iterator<Item = Container> + '_ {
    v.arms.iter().filter_map(|a| match a {
        Arm::Atom(_) | Arm::Class(_) => None,
        Arm::Hash { form, .. } => Some((0, *form)),
        Arm::Seq { form, .. } => Some((1, *form)),
        Arm::Loc { hash, .. } => Some((2, u8::from(*hash))),
        Arm::Object { .. } => Some((3, 0)),
    })
}

/// The nodes of a written graph that something names, for all its recursions.
pub(crate) struct Nodes<K: Kinds> {
    /// Each unknown's.
    roots: Vec<usize>,
    /// Per node, the unknowns whose value it is.
    unknowns: HashMap<usize, Vec<usize>>,
    /// Per node, the names it was brought in under.
    held: HashMap<usize, Vec<DefName<K>>>,
    made: OnceCell<Made<K>>,
}

impl<K: Kinds> Nodes<K> {
    pub(crate) fn new(roots: Vec<usize>, named: impl Iterator<Item = (usize, DefName<K>)>) -> Self {
        let mut unknowns: HashMap<usize, Vec<usize>> = HashMap::default();
        roots.iter().enumerate().for_each(|(i, r)| unknowns.entry(*r).or_default().push(i));
        let mut held: HashMap<usize, Vec<DefName<K>>> = HashMap::default();
        named.for_each(|(c, n)| held.entry(c).or_default().push(n));
        Nodes { roots, unknowns, held, made: OnceCell::new() }
    }
}

/// What the builds of a system made.
struct Made<K: Kinds> {
    /// Per build, the recursions (strongly connected classes) its steps hold.
    holds: HashMap<usize, Rc<BTreeSet<usize>>>,
    /// The least of the steps of a build that may be a container.
    containers: HashMap<(usize, Container), DefName<K>>,
}

impl<K: Kinds> Made<K> {
    fn of(w: &Writer, built: &Built<K>, roots: &[usize]) -> Self {
        let succ: Vec<Vec<usize>> = w.g.iter().map(|v| v.arms.iter().flat_map(Arm::slots).map(|s| w.base[s.n as usize]).collect()).collect();
        let own = (0..w.g.len()).map(|v| w.cyclic[v].then_some(w.scc[w.base[v]]).into_iter().collect()).collect();
        let sets = reached(&succ, own);
        let mut made = Made { holds: HashMap::default(), containers: HashMap::default() };
        for ((build, called), root) in built.steps.iter().zip(roots).filter_map(|(s, r)| Some((s.as_ref()?, *r))) {
            let holds = made.holds.entry(*build).or_insert_with(|| Rc::clone(&sets[root]));
            if !sets[root].is_subset(holds) {
                *holds = Rc::new(holds.union(&sets[root]).copied().collect());
            }
            let own = containers(&w.g[root]).filter_map(|c| Some((c, called.name.clone()?)));
            for (c, name) in own.chain(called.inlined.iter().cloned()) {
                let least = made.containers.entry((*build, c)).or_insert_with(|| name.clone());
                if name < *least {
                    *least = name;
                }
            }
        }
        made
    }

    /// The builds among `reached` that made `recursion`: each holds it, and
    /// had it neither finished nor from a build of its own.
    fn builders(&self, built: &Built<K>, reached: &Reached<K>, recursion: usize, digest: u64) -> Vec<usize> {
        let holds = |b: &usize| self.holds.get(b).is_some_and(|h| h.contains(&recursion));
        let builds = |r: &Reached<K>| r.iter().filter_map(|m| if let Met::Build(b) = m { Some(*b) } else { None }).filter(holds).collect::<Vec<_>>();
        let made = |b: &usize| built.builds.get(b).is_some_and(|r| !r.contains(&Met::Finished(digest)) && builds(r) == [*b]);
        builds(reached).into_iter().filter(made).collect()
    }
}
