//! What another file can ask of this one, answered as far as this file
//! alone decides it: each question's equation system, open in what its
//! caller passes and in what other files answer
//! (`docs/adr/stored-equations.md`).

use super::*;
use crate::model::witnesses::solver::stored::{Spell, StoredRow};
use crate::model::witnesses::{ArgGuard, Binders, CallArgs, CallDemand, ConclusionKey, EdgeMemo, EdgeReads, IndexReads, MemberAspect, PassedArgs, ProjectionStep, ReadPoint, ReducerQuery, ReducerRegistry, ReturnExpr, Takes, WitnessAttachment, WitnessPayload};

/// The most argument places a question is asked with. A file that reads one
/// past it says what it answers by its equations instead
/// (`FileAnalysis::edge_answers`).
const MOST_PLACES: u32 = 64;

/// How many times over a file's facts may be written out as equations before
/// its answers say no more than the facts do. Keys that share one system (a
/// file variable every sub writes) each write all of it, so their digests
/// move together, and taking them is quadratic. Of 8,621 real Perl files
/// (2026-12-24: Perl's library, the gold modules, BMO, Znuny) two of Znuny's
/// largest write more than this, 8 and 14 times over.
const MOST_COPIES: usize = 8;

/// What a file answers under every key another file can ask
/// (`FileAnalysis::edge_answers`).
pub(crate) struct EdgeAnswers {
    /// Each key's digest; `None` where the answer is no system of its own
    /// (`StoredRow::digest`), so only the file's equations say what it is.
    pub keys: Vec<(ConclusionKey, Option<u64>)>,
    /// What the answers went on without, as another file would say it
    /// (`EdgeReads::asked`).
    pub asked: std::collections::BTreeSet<String>,
    /// How each callable of the file ends where a call decides it: the arm
    /// of it, and the call's digest.
    pub ends: std::collections::BTreeSet<(String, u64)>,
    /// Every call waited on, by its digest. A digest stops where the calls of
    /// this file are told apart, so one an answer names need not say what the
    /// next one it waits on is called on; compared one by one they say it all
    /// (formalisms `Solver/WaitRounds.lean`, `all_compared`).
    pub waits: std::collections::BTreeSet<u64>,
    /// Whether the rest says all the file answers; what it leaves out only
    /// the file's equations say.
    pub whole: bool,
}

/// A row's digest, and the calls its values wait on in the order it names
/// them (`StoredRow::digest`).
type Skeleton = (u64, Vec<u32>);

impl FileAnalysis {
    /// Every type question another file can ask of this one, with a digest
    /// of its answer's system: while the digests stand, whatever a caller
    /// passes and whatever the other files answer, the answers do
    /// (formalisms `Solver/KeyByKey.lean`, `alike_every_key`: each key held
    /// as a question is compared, and everything read from outside is one).
    ///
    /// Each type is spelled by `spell`, which leaves out what a position in
    /// the file decides. `None` past `MOST_COPIES`: the file's equations then
    /// say what it answers, so more is redone than needed, never less.
    pub(crate) fn edge_answers(&self, spell: &Spell) -> Option<EdgeAnswers> {
        self.edge_answers_within(spell, MOST_COPIES)
    }

    fn edge_answers_within(&self, spell: &Spell, copies: usize) -> Option<EdgeAnswers> {
        let shapes = Shapes::of(self, copies);
        let mut solved = EdgeMemo::default();
        let reads = EdgeReads::default();
        let mut keys: Vec<(ConclusionKey, Option<Skeleton>)> = Vec::new();
        let mut take = |att: &WitnessAttachment, key: ConclusionKey| {
            let digest = shapes.digest(self, att, None, &reads, &mut solved, spell);
            keys.push((key, digest));
        };
        let mut asked: std::collections::HashSet<WitnessAttachment> = Default::default();
        for att in self.witnesses.attachments() {
            let Some(key) = ConclusionKey::from_attachment(att) else { continue };
            asked.insert(att.clone());
            take(att, key);
            if shapes.spent() {
                return None;
            }
        }
        // A callable no package owns is asked by its name alone.
        for s in self.symbols().every() {
            if matches!(s.kind, SymKind::Sub | SymKind::Method) && s.package.is_none() && !matches!(s.detail, SymbolDetail::Sub { lexical: true, .. }) {
                let att = WitnessAttachment::Symbol(s.id);
                take(&att, ConclusionKey::SubByName(reads.told_apart(self.symbols(), s).unwrap_or_else(|| s.name.clone())));
                asked.insert(att);
                if shapes.spent() {
                    return None;
                }
            }
        }
        // A write files a slot under its name alone (`SlotWrites`) where the
        // class of its object is the read's to say: another file can ask it
        // of any class of this one, and no read here need name the slot.
        let declared = self.symbols().every().filter(|s| matches!(s.kind, SymKind::Package | SymKind::Class)).map(|s| &s.name);
        let classes: std::collections::BTreeSet<&String> = declared.chain(self.packages.keys()).collect();
        for att in self.witnesses.attachments() {
            let WitnessAttachment::SlotWrites { space, name } = att else { continue };
            for class in &classes {
                let att = WitnessAttachment::holds_of(class.to_string(), *space, name.clone());
                if let Some(key) = ConclusionKey::from_attachment(&att).filter(|_| asked.insert(att.clone())) {
                    crate::util::ghost_stats::count("edge.slot_only_written");
                    take(&att, key);
                    if shapes.spent() {
                        return None;
                    }
                }
            }
        }
        // Answering one key can hold another.
        let mut next = 0;
        while let Some(att) = { let k = reads.keys.borrow().get(next).cloned(); k } {
            next += 1;
            let key = match &att {
                WitnessAttachment::Symbol(sid) => reads.told_apart(self.symbols(), &self.symbols()[sid.0 as usize]).map(ConclusionKey::SubByName),
                att => ConclusionKey::from_attachment(att),
            };
            if let Some(key) = key.filter(|_| asked.insert(att.clone())) {
                take(&att, key);
                if shapes.spent() {
                    return None;
                }
            }
        }
        // A receiver's value is no key, and it decides which callee runs, so
        // whether control comes back from the call. One can wait on calls of
        // its own.
        let mut waits: Vec<(String, Option<Skeleton>)> = Vec::new();
        let mut whole = true;
        while let Some(wait) = reads.nth_wait(waits.len()) {
            let receiver = wait.receiver.map(|(att, site)| shapes.digest(self, &att, Some(site), &reads, &mut solved, spell));
            whole &= receiver != Some(None);
            waits.push((spell.text(wait.what), receiver.flatten()));
            if shapes.spent() {
                return None;
            }
        }
        let waits = digest_waits(&waits);
        let ends = reads.ends.take().into_iter().map(|(arm, call)| (spell.text(arm), waits[call as usize])).collect();
        let mut keys: Vec<(ConclusionKey, Option<u64>)> = keys.into_iter().map(|(k, d)| (k, d.map(|d| over(&d, &waits)))).collect();
        whole &= !reads.unsaid.get() && keys.iter().all(|(_, d)| d.is_some());
        keys.sort_unstable();
        for (n, on) in [("edge.unsaid", reads.unsaid.get()), ("edge.not_whole", !whole)] {
            if on { crate::util::ghost_stats::count(n); }
        }
        crate::util::ghost_stats::count_by("edge.waits", waits.len() as u64);
        let asked = reads.asked.into_inner().into_iter().map(|s| spell.text(s)).collect();
        Some(EdgeAnswers { keys, asked, ends, waits: waits.into_iter().collect(), whole })
    }
}

/// `row` with each call it waits on told by `waits`.
fn over(row: &Skeleton, waits: &[u64]) -> u64 {
    let on: Vec<u64> = row.1.iter().map(|w| waits[*w as usize]).collect();
    crate::model::witnesses::wire_hash(&(row.0, on))
}

/// A digest of each call waited on: what it calls, and its receiver's system,
/// whose own calls are told by theirs. They can name each other in a circle,
/// so each round tells apart what the last one did not, until one tells
/// nothing more apart.
fn digest_waits(waits: &[(String, Option<Skeleton>)]) -> Vec<u64> {
    let kinds = |ds: &[u64]| ds.iter().collect::<std::collections::HashSet<_>>().len();
    let mut now: Vec<u64> = waits.iter().map(|(what, _)| crate::model::witnesses::wire_hash(what)).collect();
    loop {
        let next: Vec<u64> = waits
            .iter()
            .map(|(what, receiver)| crate::model::witnesses::wire_hash(&(what, receiver.as_ref().map(|r| over(r, &now)))))
            .collect();
        let settled = kinds(&next) == kinds(&now);
        now = next;
        if settled {
            return now;
        }
    }
}

/// How a question is asked so that its system says what every call gets: a
/// place for each argument the file reads by position, every name only a name
/// reaches, nothing at all where a parameter has a default, one arity on each
/// side of every count it tests, and a callable with and without a receiver.
/// A shape left out must look like an asked one to everything the file reads
/// (formalisms `Solver/Edge.lean`, `shapes_cover`).
struct Shapes {
    /// `None`: a place or a count past `MOST_PLACES` is read.
    places: Option<u32>,
    /// The names only a parameter that fills no place takes. What a name
    /// says of one that does, its place says (`MethodSurface::names`).
    names: Vec<String>,
    /// Whether a parameter holds something where the call passes it nothing.
    defaults: bool,
    arities: Vec<u32>,
    /// How much the rows so far wrote (`StoredRow::written`), and the most they may.
    written: std::cell::Cell<usize>,
    most: usize,
}

impl Shapes {
    fn of(fa: &FileAnalysis, copies: usize) -> Shapes {
        let mut index = 0u32;
        // How many slots the reads of one argument array may stand past its first.
        let mut shifts: crate::model::witnesses::QueryMap<&WitnessAttachment, u32> = Default::default();
        let mut names = std::collections::BTreeSet::new();
        let mut defaults = false;
        // Whether a parameter gathers names, and the keys read of anything.
        let mut collects = false;
        let mut keys = std::collections::BTreeSet::new();
        let mut arities = std::collections::BTreeSet::from([0u32]);
        for w in fa.witnesses.all() {
            match &w.payload {
                WitnessPayload::Projected { step, .. } => match step {
                    ProjectionStep::Slot(n) | ProjectionStep::Tail(n) => index = index.max(*n + 1),
                    ProjectionStep::ArrayIndex(n) => index = index.max(n.unsigned_abs() + 1),
                    ProjectionStep::HashKey(k) => _ = keys.insert(k),
                    _ => {}
                },
                WitnessPayload::Extend(x) if x.hops == [crate::model::file_analysis::WriteKey::Shift] && w.attachment.names_arguments() => *shifts.entry(&w.attachment).or_default() += 1,
                WitnessPayload::Parameter(p) => {
                    defaults |= p.default.is_some();
                    match &p.takes {
                        Takes::One { place: Some(n), .. } => index = index.max(n + 1),
                        Takes::One { place: None, name } => names.extend(name.clone()),
                        // One place more than those before it says what it
                        // makes of the rest.
                        Takes::Places { from, .. } => {
                            index = index.max(from + 1);
                            arities.insert(from + 1);
                        }
                        Takes::Names { .. } => collects = true,
                    }
                }
                WitnessPayload::ReturnExpr(ReturnExpr::Arg(n)) => index = index.max(*n + 1),
                WitnessPayload::ReturnExpr(ReturnExpr::UnionOnArgs { branches }) => {
                    for (g, _) in branches {
                        match g {
                            ArgGuard::Exact(n) | ArgGuard::AtLeast(n) | ArgGuard::AtMost(n) => arities.extend([n.saturating_sub(1), *n, n + 1]),
                            ArgGuard::Empty => arities.extend([0, 1]),
                            ArgGuard::Any | ArgGuard::Unguarded => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if collects {
            names.extend(keys.into_iter().cloned());
        }
        let from = shifts.into_values().max().unwrap_or(0);
        let most = arities.last().copied().unwrap_or(0).max(from + index);
        let places = (most <= MOST_PLACES).then_some(from + index);
        Shapes { places, names: names.into_iter().collect(), defaults, arities: arities.into_iter().collect(), written: Default::default(), most: copies * fa.witnesses.len() }
    }

    /// Whether the rows wrote more than the file is worth.
    fn spent(&self) -> bool {
        let spent = self.written.get() > self.most;
        if spent {
            crate::util::ghost_stats::count("edge.copies_cut");
        }
        spent
    }

    fn digest(&self, fa: &FileAnalysis, att: &WitnessAttachment, site: Option<Point>, reads: &EdgeReads, solved: &mut EdgeMemo, spell: &Spell) -> Option<Skeleton> {
        use std::hash::{Hash, Hasher};
        let places = self.places?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut waits = Vec::new();
        // A callable is also called as a plain function, whose first
        // argument is then no receiver.
        let receivers: &[bool] = match att {
            WitnessAttachment::Symbol(_) | WitnessAttachment::Member { aspect: MemberAspect::Returns, .. } => &[true, false],
            _ => &[true],
        };
        for &receiver in receivers {
            // Each row is taken with the shape it was asked at: the same
            // rows at other counts are another answer.
            let mut take = |arity: Option<u32>, demand: Option<CallDemand>, names: &[String]| -> Option<Binders> {
                let shape = Shape { receiver, places: arity.unwrap_or(places), names, arity, demand };
                let (row, read) = ask(fa, att, site, shape, reads, solved);
                shape.hash(&mut h);
                self.written.set(self.written.get() + row.written());
                row.digest(spell, &mut waits)?.hash(&mut h);
                Some(read)
            };
            let read = take(None, None, &[])?;
            let demands: &[Option<CallDemand>] = match read.contains(Binders::DEMAND) {
                true => &[None, Some(CallDemand::List), Some(CallDemand::Scalar), Some(CallDemand::Void)],
                false => &[None],
            };
            let counted = self.arities.iter().filter(|_| read.contains(Binders::ARITY)).map(|n| Some(*n));
            for arity in std::iter::once(None).chain(counted) {
                for demand in demands {
                    if (arity, *demand) != (None, None) {
                        take(arity, *demand, &[])?;
                    }
                }
            }
            if read.contains(Binders::ARGS) {
                if self.defaults && !read.contains(Binders::ARITY) {
                    take(Some(0), None, &[])?;
                }
                if !self.names.is_empty() {
                    take(None, None, &self.names)?;
                }
            }
        }
        Some((h.finish(), waits))
    }
}

/// What one ask passes, apart from the values.
#[derive(Clone, Copy, Hash)]
struct Shape<'n> {
    receiver: bool,
    places: u32,
    names: &'n [String],
    arity: Option<u32>,
    demand: Option<CallDemand>,
}

/// `att`'s row at `shape`, read at `site` where it is a place.
fn ask(fa: &FileAnalysis, att: &WitnessAttachment, site: Option<Point>, shape: Shape<'_>, reads: &EdgeReads, solved: &mut EdgeMemo) -> (StoredRow, Binders) {
    let args = PassedArgs::with_names(vec![InferredType::Unknown; shape.places as usize], shape.names.iter().map(|n| (n.clone(), InferredType::Unknown)));
    let at = site.filter(|_| att.is_temporal()).map(ReadPoint::position);
    let q = ReducerQuery::new(att, None)
        .with_receiver(shape.receiver.then_some(InferredType::Unknown))
        .with_arity(shape.arity)
        .with_demand(shape.demand)
        .with_args(CallArgs::passed_args(args, shape.arity));
    ReducerRegistry::with_defaults().edge_row(fa, IndexReads::residual_of(att.clone(), reads), &q, |q| q.at(at), solved)
}

#[cfg(test)]
#[path = "edge_systems_tests.rs"]
mod tests;
