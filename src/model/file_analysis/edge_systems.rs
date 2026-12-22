//! What another file can ask of this one, answered as far as this file
//! alone decides it: each question's equation system, open in what its
//! caller passes and in what other files answer
//! (`docs/adr/stored-equations.md`).

use super::*;
use crate::model::witnesses::solver::stored::{Spell, StoredRow};
use crate::model::witnesses::{ArgGuard, Binders, CallArgs, CallDemand, ConclusionKey, EdgeMemo, PassedArgs, ProjectionStep, ReducerQuery, ReducerRegistry, ReturnExpr, WitnessAttachment, WitnessPayload};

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
/// place for each argument the file reads by position, and one arity on each
/// side of every count it tests.
struct Shapes {
    /// `None`: a place past `MOST_PLACES` is read.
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
        let places = Some(from + index).filter(|n| *n <= MOST_PLACES);
        arities.retain(|n| *n <= MOST_PLACES);
        Shapes { places, arities: arities.into_iter().collect() }
    }

    fn digest(&self, fa: &FileAnalysis, att: &WitnessAttachment, solved: &mut EdgeMemo, spell: &Spell) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut take = |row: &StoredRow| -> Option<()> {
            row.digest(spell)?.hash(&mut h);
            Some(())
        };
        let (row, read) = ask(fa, att, self.places?, None, None, solved);
        take(&row)?;
        let demands: &[Option<CallDemand>] = match read.contains(Binders::DEMAND) {
            true => &[None, Some(CallDemand::List), Some(CallDemand::Scalar), Some(CallDemand::Void)],
            false => &[None],
        };
        let arities = std::iter::once(None).chain(self.arities.iter().filter(|_| read.contains(Binders::ARITY)).map(|n| Some(*n)));
        for arity in arities {
            for demand in demands {
                if (arity, *demand) != (None, None) {
                    take(&ask(fa, att, arity.unwrap_or(self.places?), arity, *demand, solved).0)?;
                }
            }
        }
        Some(h.finish())
    }
}

fn ask(fa: &FileAnalysis, att: &WitnessAttachment, places: u32, arity: Option<u32>, demand: Option<CallDemand>, solved: &mut EdgeMemo) -> (StoredRow, Binders) {
    let args = PassedArgs::from_places(vec![InferredType::Unknown; places as usize], None);
    let q = ReducerQuery::new(att, None)
        .with_receiver(Some(InferredType::Unknown))
        .with_arity(arity)
        .with_demand(demand)
        .with_args(CallArgs::passed_args(args, arity));
    ReducerRegistry::with_defaults().edge_row(fa, &q, |q| q, solved)
}
