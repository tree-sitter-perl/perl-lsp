//! The joins a file's places make, as facts (`docs/adr/cfg-tier.md` §Ways
//! out). A loop's `next`s are one path of its joins until every join is
//! known: only then is it known where between two of them a place changes, so
//! only here are they told apart, and never into more than the changes ask
//! for.

use super::control::{join_arms, JoinArm, Landings};
use super::{Binding, BranchJoin, JoinPlan, Place, Proofs, Span, Stored, Touches};
use crate::model::witnesses::{Proves, Witness, WitnessAttachment, WitnessPayload, WitnessSource, JOIN_SOURCE};
use std::collections::HashMap;
use tree_sitter::Point;

/// The joins laid so far, in the order their facts come.
pub struct Laid<'p, 'v> {
    plan: &'p JoinPlan<'v>,
    proofs: &'p Proofs<'p>,
    facts: Vec<Witness>,
    waiting: Vec<Waiting>,
    landings: Landings,
    /// The view's, once a region needs them.
    paths: std::cell::OnceCell<super::Paths>,
}

/// A join with a path that is many jumps, and where its facts go.
struct Waiting {
    before: usize,
    join: WitnessAttachment,
    place: Place,
    key: Option<Place>,
    arms: Vec<JoinArm>,
}

impl<'p, 'v> Laid<'p, 'v> {
    pub fn new(plan: &'p JoinPlan<'v>, proofs: &'p Proofs<'p>) -> Self {
        Laid { plan, proofs, facts: Vec::new(), waiting: Vec::new(), landings: Landings::default(), paths: Default::default() }
    }

    /// A write's `join` of `place`. `held` is the end of the scope it holds
    /// to, where the place outlives that scope.
    pub fn join(&mut self, place: &Place, join: &BranchJoin, held: Option<Point>) {
        self.landings.add(place, join, held);
        self.arms(join.attachment(place), place, None, &join.arms);
    }

    /// The landings of the joins since the last call, over what each place
    /// is `stored`.
    pub fn land(&mut self, stored: impl IntoIterator<Item = Stored>) {
        self.facts.extend(std::mem::take(&mut self.landings).into_witnesses(stored));
    }

    /// The region a guard's `join` holds over, from where it lands to `end`,
    /// or to the first write `disturbed` finds in a span, told whether an
    /// undef passes a test the join rests on. Every path out
    /// carries a proof, so the region is one too: under a declared bound it
    /// reads by the guard rule, not as a write.
    pub fn region(&mut self, place: &Place, join: BranchJoin, end: Point, disturbed: impl Fn(Span, bool) -> Option<Point>) {
        let of_undef = join.arms.iter().filter_map(|a| self.proofs.of(&a.untaken?.of, place)).any(|p| p.holds_of_undef());
        let joined = join.attachment(place);
        let cut = |region: Span| {
            let paths = || self.paths.get_or_init(|| super::Paths::of(self.plan.view()));
            super::cut_region(region, [disturbed(region, of_undef).map(|at| match place.is_variable() {
                true => at,
                false => paths().reached(false, at, region),
            })])
        };
        let over: Vec<Span> = join.lands.iter().filter_map(|&at| cut(Span { start: at, end })).collect();
        if over.is_empty() && !join.role.names_ways() {
            return;
        }
        // One way here, which a test took: the region is that outcome's, told
        // as the test's own regions are.
        if let [JoinArm { untaken: Some(untaken), gates, mute: false, jumps: None, .. }] = &join.arms[..] {
            let uses = self.proofs.of(&untaken.of, place).filter(|p| gates.is_empty() && !join.role.names_ways() && p.is_use_of(place));
            if let Some(payload) = uses {
                let source = || WitnessSource::Builder(JOIN_SOURCE.into());
                self.facts.extend(over.into_iter().map(|region| Witness::tested(place, payload.clone(), region, source())));
                return;
            }
        }
        // It states a type where every path that ran no arm is one whose test did.
        let mut untaken = join.arms.iter().filter_map(|a| self.proofs.of(&a.untaken?.of, place)).peekable();
        let states = untaken.peek().is_some() && untaken.all(|p| p.proof() == WitnessPayload::Proof(Proves::States));
        let proof = WitnessPayload::Proof(if states { Proves::States } else { Proves::Narrows });
        for region in over {
            self.over(place, joined.clone(), region);
            self.facts.push(fact(WitnessAttachment::Place(Box::new(place.clone())), proof.clone(), region));
        }
        self.arms(joined, place, None, &join.arms);
    }

    /// `join` of `place` over `region`, each of `arms` holding only where
    /// `key` may be defined.
    pub fn keyed(&mut self, join: WitnessAttachment, place: &Place, key: &Place, arms: &[JoinArm], region: Span) {
        self.arms(join.clone(), place, Some(key), arms);
        self.over(place, join, region);
    }

    fn over(&mut self, place: &Place, join: WitnessAttachment, region: Span) {
        self.facts.push(fact(WitnessAttachment::Place(Box::new(place.clone())), WitnessPayload::Edge(join), region));
    }

    fn arms(&mut self, join: WitnessAttachment, place: &Place, key: Option<&Place>, arms: &[JoinArm]) {
        let w = Waiting { before: self.facts.len(), join, place: place.clone(), key: key.cloned(), arms: arms.to_vec() };
        match arms.iter().any(|a| a.jumps.is_some()) {
            true => self.waiting.push(w),
            false => self.facts.extend(self.facts_of(&w, &w.arms)),
        }
    }

    fn facts_of(&self, w: &Waiting, arms: &[JoinArm]) -> Vec<Witness> {
        let mut out = join_arms(&w.join, &w.place, arms, self.proofs, self.plan.view());
        if let Some(key) = &w.key {
            for f in out.iter_mut().filter(|f| matches!(f.payload, WitnessPayload::Edge(_))) {
                let arm = Box::new(std::mem::replace(&mut f.payload, WitnessPayload::Reset));
                f.payload = WitnessPayload::KeyedArm { key: WitnessAttachment::Place(Box::new(key.clone())), arm };
            }
        }
        for (f, path) in out.iter_mut().zip(arms) {
            let payload = std::mem::replace(&mut f.payload, WitnessPayload::Reset);
            f.payload = payload.under(self.plan.view().tested.on(path));
        }
        out
    }

    /// Every fact, where `touches` says what the source does to a place
    /// joined here. What the joins themselves do to it, by landing or by
    /// holding over a region, is read off their facts.
    pub fn into_witnesses<'t, 's: 't>(mut self, touches: impl Fn(&Place) -> Vec<&'t Touches<'s>>) -> Vec<Witness> {
        let waiting = std::mem::take(&mut self.waiting);
        let mut landed: HashMap<&Binding, Vec<Point>> = HashMap::new();
        for w in &waiting {
            for place in std::iter::once(&w.place).chain(&w.key) {
                landed.entry(&place.root).or_default();
            }
        }
        for f in &self.facts {
            let WitnessAttachment::Place(place) = &f.attachment else { continue };
            if let Some(at) = landed.get_mut(&place.root) {
                at.extend([f.span.start, f.span.end]);
            }
        }
        for at in landed.values_mut() {
            at.sort_unstable();
            at.dedup();
        }
        let end = Point { row: usize::MAX, column: usize::MAX };
        let mut late: Vec<(usize, Vec<Witness>)> = Vec::with_capacity(waiting.len());
        for w in &waiting {
            let places = || std::iter::once(&w.place).chain(&w.key);
            let mut changes: Vec<Touches<'_>> = places().map(|p| Touches::over([&landed[&p.root][..]], [])).collect();
            // A place nothing is said of may change anywhere.
            let known = places().all(|p| {
                let said = touches(p);
                changes.extend(said.iter().map(|&t| t.clone()));
                !said.is_empty()
            });
            let changed = |from: Point| match known {
                true => changes.iter().filter_map(|t| t.first_in(from, end)).min(),
                false => Some(from),
            };
            late.push((w.before, self.facts_of(w, &self.plan.told_apart(&w.arms, &changed))));
        }
        let mut out = Vec::with_capacity(self.facts.len());
        let mut facts = self.facts.into_iter();
        let mut placed = 0;
        for (before, late) in late {
            out.extend(facts.by_ref().take(before - placed));
            out.extend(late);
            placed = before;
        }
        out.extend(facts);
        out
    }
}

fn fact(attachment: WitnessAttachment, payload: WitnessPayload, span: Span) -> Witness {
    Witness { attachment, source: WitnessSource::Builder(JOIN_SOURCE.into()), payload, span }
}
