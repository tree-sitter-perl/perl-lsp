//! What a file's answers say, told apart by a digest: every equation the
//! answers of one file name, each read once however many answers reach it.

use super::engine;
use super::stored::{equation, portable, Spell, StoredArgs, StoredEq, StoredOp, StoredQuestion, Unstorable};
use crate::model::file_analysis::InferredType;
use serde::Serialize;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// One thing said in terms of others: an unknown's equation, an answer's
/// term, a key by the rows it was asked for, or a call waited on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Said(usize);

/// Reads a type as an equation holds it (`portable`).
type ToLocal<'t> = dyn Fn(&InferredType) -> Result<InferredType, Unstorable> + 't;

/// What an equation holds, in the order it is first met there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Held {
    Said(Said),
    /// A call waited on (`EdgeReads`), by its index there.
    Wait(u32),
}

struct Node {
    /// All it says but what it holds, each of which it names by its place in
    /// `holds`. `None` where only the file's own equations can say it
    /// (`Unstorable`), and so of all that holds it.
    says: Option<u64>,
    holds: Vec<Held>,
}

/// The equations the answers of one file name. An unknown a later run is
/// given too (`Exits`) keeps its name, so its equation is read by the run
/// that made it and by no other; the rest go with their run.
#[derive(Default)]
pub struct Equations {
    nodes: Vec<Node>,
    /// The unknowns every later run is given.
    kept: HashMap<u32, Said>,
    /// Those of the run being read.
    fresh: HashMap<u32, Said>,
    written: usize,
}

impl Equations {
    /// How much the equations read hold, each type by its nodes: one equation
    /// can name every arm the ones before it joined.
    pub fn written(&self) -> usize {
        self.written
    }

    /// How many equations were read.
    #[cfg(test)]
    pub fn read(&self) -> usize {
        self.nodes.len()
    }

    /// The answer `t` of the run that just ended, before its unknowns go,
    /// and every equation it reaches. `Err` when the run was cut short.
    pub fn answer(&mut self, t: &InferredType, spell: &Spell) -> Result<Said, Unstorable> {
        let whole = || crate::util::query_budget::spent().map_or(Ok(()), |_| Err(Unstorable::Spent));
        whole()?;
        self.fresh.clear();
        let root = self.nodes.len();
        let mut todo: Vec<u32> = Vec::new();
        self.say(spell, |to_local, says, _| Ok(says.ty(&to_local(t)?)), root, &mut todo);
        while let Some(k) = todo.get(self.nodes.len() - root - 1).copied() {
            self.say(spell, |to_local, says, names| Ok(says.equation(&equation(k, to_local)?, names)), root, &mut todo);
        }
        whole().inspect_err(|_| {
            self.nodes.truncate(root);
            self.fresh.clear();
        })?;
        Ok(Said(root))
    }

    /// The next node of the answer at `root`, as `read` says it. An unknown
    /// met for the first time joins `todo` and takes the place it will be
    /// said at, so a circle of equations closes on places already taken.
    fn say(&mut self, spell: &Spell, read: impl FnOnce(&ToLocal, &mut Says, &Names) -> Result<(), Unstorable>, root: usize, todo: &mut Vec<u32>) {
        let (names, mut says) = (Names::default(), Says { h: Default::default(), spell, written: 0 });
        let node = match read(&|x| portable(x, &|n| names.of(n)), &mut says, &names) {
            Ok(()) => {
                let holds = names.0.into_inner().1.into_iter().map(|name| match name {
                    Name::Wait(w) => Held::Wait(w),
                    Name::Unknown(n) => Held::Said(*self.kept.get(&n).unwrap_or_else(|| {
                        self.fresh.entry(n).or_insert_with(|| {
                            todo.push(n);
                            Said(root + todo.len())
                        })
                    })),
                });
                Node { says: Some(says.h.finish()), holds: holds.collect() }
            }
            Err(why) => {
                crate::util::ghost_stats::count(why.tag());
                Node { says: None, holds: Vec::new() }
            }
        };
        self.written += says.written;
        self.nodes.push(node);
    }

    /// The unknowns of the last answer that `stands` in every later run.
    pub fn keep(&mut self, stands: impl Fn(u32) -> bool) {
        self.kept.extend(self.fresh.drain().filter(|(n, _)| stands(*n)));
    }

    /// `what`, said of `parts` in their order.
    pub fn of(&mut self, what: &impl Hash, parts: Vec<Said>) -> Said {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        what.hash(&mut h);
        self.nodes.push(Node { says: Some(h.finish()), holds: parts.into_iter().map(Held::Said).collect() });
        Said(self.nodes.len() - 1)
    }

    /// A digest of everything said, `waits[w]` being what the wait `w` is:
    /// equal ones say the same, whatever they are read with. `None` for one
    /// that reaches what only the file's own equations can say.
    ///
    /// What names nothing round about is told by what it says and the
    /// digests of what it holds. A circle is told whole, from where `roots`
    /// first enter it, and each of its equations by the circle and its place
    /// there: once for the circle, however many it has. Entered elsewhere the
    /// same circle has another digest, so an edit that moves the way in moves
    /// it, and more is redone than needed, never less.
    pub fn digests(&self, waits: &[Said], roots: impl IntoIterator<Item = Said>) -> Digests {
        const UNSEEN: usize = usize::MAX;
        let held = |v: usize| self.nodes[v].holds.iter().map(|h| match h {
            Held::Said(s) => s.0,
            Held::Wait(w) => waits[*w as usize].0,
        });
        let holds: Vec<Vec<usize>> = (0..self.nodes.len()).map(|v| held(v).collect()).collect();
        let mut out: Vec<Option<u64>> = vec![None; self.nodes.len()];
        // Tarjan's walk, kept on a stack of its own: chains are as long as
        // the file. `met`: when each was first met; `low`: the earliest it
        // reaches among those not yet told.
        let (mut met, mut low, mut told) = (vec![UNSEEN; holds.len()], vec![0usize; holds.len()], vec![false; holds.len()]);
        let (mut open, mut path, mut clock): (Vec<usize>, Vec<(usize, usize)>, usize) = Default::default();
        for root in roots.into_iter().map(|s| s.0) {
            if met[root] != UNSEEN {
                continue;
            }
            path.push((root, 0));
            while let Some(&mut (v, ref mut next)) = path.last_mut() {
                if *next == 0 {
                    (met[v], low[v]) = (clock, clock);
                    clock += 1;
                    open.push(v);
                }
                if let Some(&w) = holds[v].get(*next) {
                    *next += 1;
                    if met[w] == UNSEEN {
                        path.push((w, 0));
                    } else if !told[w] {
                        low[v] = low[v].min(met[w]);
                    }
                    continue;
                }
                path.pop();
                if let Some(&(up, _)) = path.last() {
                    low[up] = low[up].min(low[v]);
                }
                if low[v] == met[v] {
                    let at = open.iter().rposition(|&w| w == v).expect("`v` is open until it is told");
                    let circle = open.split_off(at);
                    self.tell(&circle, &holds, &mut out);
                    circle.iter().for_each(|&w| told[w] = true);
                }
            }
        }
        Digests(out)
    }

    /// Digest the equations of `circle`, in the order they were met; what
    /// they hold outside it is told already.
    fn tell(&self, circle: &[usize], holds: &[Vec<usize>], out: &mut [Option<u64>]) {
        let place: HashMap<usize, usize> = circle.iter().enumerate().map(|(i, &v)| (v, i)).collect();
        let whole = || {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for &v in circle {
                self.nodes[v].says?.hash(&mut h);
                for w in &holds[v] {
                    match place.get(w) {
                        Some(i) => (0u8, *i as u64).hash(&mut h),
                        None => (1u8, out[*w]?).hash(&mut h),
                    }
                }
            }
            Some(h.finish())
        };
        let Some(whole) = whole() else { return };
        for (i, &v) in circle.iter().enumerate() {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (whole, i).hash(&mut h);
            out[v] = Some(h.finish());
        }
    }
}

/// `Equations::digests`.
pub struct Digests(Vec<Option<u64>>);

impl Digests {
    pub fn of(&self, said: Said) -> Option<u64> {
        self.0[said.0]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Name {
    Unknown(u32),
    Wait(u32),
}

/// The names one equation holds, each by its place there.
#[derive(Default)]
struct Names(std::cell::RefCell<(HashMap<Name, u32>, Vec<Name>)>);

impl Names {
    fn place(&self, n: Name) -> u32 {
        let (at, met) = &mut *self.0.borrow_mut();
        *at.entry(n).or_insert_with(|| {
            met.push(n);
            met.len() as u32 - 1
        })
    }

    fn of(&self, n: u32) -> Option<u32> {
        engine::is_unknown(n).then(|| engine::AUX_BASE + self.place(Name::Unknown(n)))
    }
}

/// What one equation says, hashed as it is read.
struct Says<'s> {
    h: std::collections::hash_map::DefaultHasher,
    spell: &'s Spell<'s>,
    /// The nodes of the types hashed (`held_nodes`).
    written: usize,
}

impl std::io::Write for Says<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.h.write(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Says<'_> {
    /// Less what only a position in the file decides (`Spell`). The names of a
    /// recursion's defs are presentation and take no part (`InferredType`'s `Hash`).
    fn ty(&mut self, t: &InferredType) {
        self.written += t.held_nodes();
        crate::solver::shared::hashed_whole(&self.spell.ty(t), &mut self.h);
    }

    fn opt(&mut self, t: &Option<InferredType>) {
        t.is_some().hash(&mut self.h);
        t.iter().for_each(|t| self.ty(t));
    }

    /// What names no type, by its wire form.
    fn plain(&mut self, x: &impl Serialize) {
        if self.spell.nameless.is_empty() {
            let _ = bincode::serialize_into(&mut *self, x);
        } else if let Ok(mut x) = serde_json::to_value(x) {
            self.spell.names_in(&mut x);
            x.to_string().hash(&mut self.h);
        }
    }

    fn args(&mut self, a: &StoredArgs) {
        a.values.len().hash(&mut self.h);
        a.values.iter().for_each(|t| self.ty(t));
        self.plain(&a.gives);
    }

    fn equation(&mut self, StoredEq { base, op }: &StoredEq, names: &Names) {
        self.ty(base);
        std::mem::discriminant(op).hash(&mut self.h);
        match op {
            StoredOp::Extend { hops, value, replaces } => {
                self.plain(&(hops, replaces));
                self.opt(value);
            }
            StoredOp::Relay { writes } => writes.iter().for_each(|(hops, v)| {
                self.plain(hops);
                self.opt(v);
            }),
            StoredOp::Opened { by } => self.plain(by),
            StoredOp::Project(step) => self.plain(step),
            StoredOp::Reference { hash } => self.plain(hash),
            StoredOp::Ask { question, args, arity, demand, on_receiver, otherwise } => {
                // Which call it waits on is told by what that call is.
                let placed = |on: &Vec<u32>| on.iter().map(|w| names.place(Name::Wait(*w))).collect();
                let question = match question {
                    StoredQuestion::HoldsIf(on) => &StoredQuestion::HoldsIf(placed(on)),
                    StoredQuestion::HoldsIfAny(on) => &StoredQuestion::HoldsIfAny(placed(on)),
                    question => question,
                };
                self.plain(&(question, arity, demand, on_receiver));
                self.args(args);
                self.opt(otherwise);
            }
            StoredOp::Send { callee, args, passes, demand } => {
                self.plain(&(callee, passes, demand));
                self.args(args);
            }
            StoredOp::Frame => {}
            StoredOp::When { class, value } => {
                self.plain(class);
                self.ty(value);
            }
        }
    }
}

#[cfg(test)]
#[path = "equations_tests.rs"]
mod tests;
