//! What another file can ask of this one, answered as far as this file
//! alone decides it: each question's equation system, open in what its
//! caller passes and in what other files answer
//! (`docs/adr/stored-equations.md`).

use super::*;
use crate::model::witnesses::solver::stored::{Spell, StoredRow};
use crate::model::witnesses::{ArgGuard, Binders, CallArgs, CallDemand, ConclusionKey, EdgeMemo, IndexReads, MemberAspect, PassedArgs, ProjectionStep, ReducerQuery, ReducerRegistry, ReturnExpr, WitnessAttachment, WitnessPayload};

/// The most argument places a question is asked with. A file that reads one
/// past it says what it answers by its equations instead
/// (`FileAnalysis::edge_answers`).
const MOST_PLACES: u32 = 64;

impl FileAnalysis {
    /// Every type question another file can ask of this one, with a digest
    /// of its answer's system: while the digest stands, whatever a caller
    /// passes and whatever the other files answer, the answer does. `None`
    /// where the answer is no system of its own (`StoredRow::digest`), so
    /// only the file's equations say what it is.
    ///
    /// Each type is spelled by `spell`, which leaves out what a position in
    /// the file decides.
    pub(crate) fn edge_answers(&self, spell: &Spell) -> Vec<(ConclusionKey, Option<u64>)> {
        let shapes = Shapes::of(self);
        let mut solved = EdgeMemo::default();
        let mut out: Vec<(ConclusionKey, Option<u64>)> = Vec::new();
        for att in self.witnesses.attachments() {
            let Some(key) = ConclusionKey::from_attachment(att) else { continue };
            let digest = shapes.digest(self, att, &mut solved, spell);
            out.push((key, digest));
        }
        // A callable no package owns is asked by its name alone.
        for s in self.symbols() {
            if matches!(s.kind, SymKind::Sub | SymKind::Method) && s.package.is_none() && !matches!(s.detail, SymbolDetail::Sub { lexical: true, .. }) {
                let key = ConclusionKey::SubByName(s.name.clone());
                let digest = shapes.digest(self, &WitnessAttachment::Symbol(s.id), &mut solved, spell);
                out.push((key, digest));
            }
        }
        out.sort_unstable();
        out
    }
}

/// How a question is asked so that its system says what every call gets: a
/// place for each argument the file reads by position, one arity on each
/// side of every count it tests, and a callable with and without a receiver.
/// A shape left out must look like an asked one to everything the file reads
/// (formalisms `Solver/Edge.lean`, `shapes_cover`).
struct Shapes {
    /// `None`: a place or a count past `MOST_PLACES` is read.
    places: Option<u32>,
    arities: Vec<u32>,
}

impl Shapes {
    fn of(fa: &FileAnalysis) -> Shapes {
        let (mut from, mut index) = (0u32, 0u32);
        let mut arities = std::collections::BTreeSet::from([0u32]);
        for w in fa.witnesses.all() {
            match &w.payload {
                WitnessPayload::Projected { step, .. } => match step {
                    ProjectionStep::Slot(n) | ProjectionStep::Tail(n) => index = index.max(*n + 1),
                    ProjectionStep::ArrayIndex(n) => index = index.max(n.unsigned_abs() + 1),
                    _ => {}
                },
                WitnessPayload::ReturnExpr(ReturnExpr::Passed { from: Some(n), .. }) => from = from.max(*n),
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
        let most = arities.last().copied().unwrap_or(0).max(from + index);
        let places = (most <= MOST_PLACES).then_some(from + index);
        Shapes { places, arities: arities.into_iter().collect() }
    }

    fn digest(&self, fa: &FileAnalysis, att: &WitnessAttachment, solved: &mut EdgeMemo, spell: &Spell) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        let places = self.places?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        // A callable is also called as a plain function, whose first
        // argument is then no receiver.
        let receivers: &[bool] = match att {
            WitnessAttachment::Symbol(_) | WitnessAttachment::Member { aspect: MemberAspect::Returns, .. } => &[true, false],
            _ => &[true],
        };
        for &receiver in receivers {
            // Each row is taken with the shape it was asked at: the same
            // rows at other counts are another answer.
            let mut take = |arity: Option<u32>, demand: Option<CallDemand>| -> Option<Binders> {
                let shape = Shape { receiver, places: arity.unwrap_or(places), arity, demand };
                let (row, read) = ask(fa, att, shape, solved);
                shape.hash(&mut h);
                row.digest(spell)?.hash(&mut h);
                Some(read)
            };
            let read = take(None, None)?;
            let demands: &[Option<CallDemand>] = match read.contains(Binders::DEMAND) {
                true => &[None, Some(CallDemand::List), Some(CallDemand::Scalar), Some(CallDemand::Void)],
                false => &[None],
            };
            let counted = self.arities.iter().filter(|_| read.contains(Binders::ARITY)).map(|n| Some(*n));
            for arity in std::iter::once(None).chain(counted) {
                for demand in demands {
                    if (arity, *demand) != (None, None) {
                        take(arity, *demand)?;
                    }
                }
            }
        }
        Some(h.finish())
    }
}

/// What one ask passes, apart from the values.
#[derive(Clone, Copy, Hash)]
struct Shape {
    receiver: bool,
    places: u32,
    arity: Option<u32>,
    demand: Option<CallDemand>,
}

fn ask(fa: &FileAnalysis, att: &WitnessAttachment, shape: Shape, solved: &mut EdgeMemo) -> (StoredRow, Binders) {
    let args = PassedArgs::from_places(vec![InferredType::Unknown; shape.places as usize], None);
    let q = ReducerQuery::new(att, None)
        .with_receiver(shape.receiver.then_some(InferredType::Unknown))
        .with_arity(shape.arity)
        .with_demand(shape.demand)
        .with_args(CallArgs::passed_args(args, shape.arity));
    ReducerRegistry::with_defaults().edge_row(fa, IndexReads::residual_of(att.clone()), &q, |q| q, solved)
}
