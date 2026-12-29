//! Which names of a file every callable comes back from, read off the calls
//! its bodies state (`docs/adr/cfg-tier.md` §Dispatch): a name proven here
//! needs no receiver typed to know that a call on it comes back.
//!
//! A callable comes back when one of its ways out does and every call on the
//! way there does; a call by name does when every callable of the name does.
//! That is the least set closed under those two, so it is grown from nothing:
//! a name asked about from inside its own recursion reads the same answer as
//! one asked from outside. Calls are taken by name alone, whatever their
//! receiver, so a name left out is not known to stay away.

use super::types::{Callee, Effect, Ends};
use super::{IndexReads, WitnessAttachment, WitnessBag, WitnessPayload};
use crate::model::file_analysis::{SymKind, SymbolId, SymbolTable};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

type Map<K, V> = HashMap<K, V, super::FixedState>;
pub(super) type Names = HashSet<String, super::FixedState>;

/// A file's names, kept with the bag they are read off: as far as the file
/// itself says, and by the names the last index asked under knows to stay
/// away. Any run over the bag reads them, whichever file's question it is in
/// and whether or not it may share answers.
#[derive(Default, Debug)]
pub(super) struct Kept(std::sync::Mutex<[Option<(Under, Arc<Names>)>; 2]>);

/// The index the names were told by, and its state; `None` for none.
type Under = Option<(usize, u64)>;

// A copy of a bag asks again: the lists are a few names, asked of few bags.
impl Clone for Kept {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Kept {
    pub(super) fn read(&self, bag: &WitnessBag, symbols: &SymbolTable, index: &IndexReads<'_>) -> Arc<Names> {
        let answering = index.answering();
        let under = answering.map(|idx| (idx.identity(), idx.resolution_epoch()));
        let place = usize::from(under.is_some());
        let held = || self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, names)) = held()[place].as_ref().filter(|(u, _)| *u == under) {
            return Arc::clone(names);
        }
        let names = Arc::new(names_that_come_back(bag, symbols, &|name| answering.is_some_and(|idx| idx.callable_never_completes(name))));
        held()[place] = Some((under, Arc::clone(&names)));
        names
    }

    pub(super) fn heap_bytes(&self) -> usize {
        let held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        held.iter().flatten().flat_map(|(_, names)| names.iter()).map(|n| n.capacity() + std::mem::size_of::<String>() + 1).sum()
    }
}

/// A fact holding once `wants` of the facts it is told of hold.
struct Fact {
    wants: usize,
    tells: Vec<usize>,
}

struct Facts<'a> {
    bag: &'a WitnessBag,
    never: &'a dyn Fn(&str) -> bool,
    facts: Vec<Fact>,
    callables: Map<SymbolId, usize>,
    names: Map<&'a str, usize>,
    calls: Map<&'a WitnessAttachment, usize>,
    /// The calls whose witnesses are still to be read.
    unread: Vec<&'a WitnessAttachment>,
}

/// The names each callable of which, in the file of `bag`, comes back,
/// `never` telling a name some other file's callable does not come back from.
pub(super) fn names_that_come_back(bag: &WitnessBag, symbols: &SymbolTable, never: &dyn Fn(&str) -> bool) -> Names {
    let mut f = Facts { bag, never, facts: Vec::new(), callables: Map::default(), names: Map::default(), calls: Map::default(), unread: Vec::new() };
    let mut of_name: Map<&str, Vec<SymbolId>> = Map::default();
    for s in symbols.every().filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method)) {
        of_name.entry(&s.name).or_default().push(s.id);
        let fact = f.add(1);
        f.callables.insert(s.id, fact);
    }
    for (name, of) in &of_name {
        let fact = f.add(of.len() + usize::from(never(name)));
        f.names.insert(name, fact);
        for id in of {
            let callable = f.callables[id];
            f.facts[callable].tells.push(fact);
        }
    }
    let mut callables: Vec<(SymbolId, usize)> = f.callables.iter().map(|(s, f)| (*s, *f)).collect();
    callables.sort_unstable();
    for (id, fact) in callables {
        f.ways_out(id, fact);
    }
    while let Some(call) = f.unread.pop() {
        f.read_call(call);
    }
    let holds = f.grow();
    f.names.iter().filter(|(_, fact)| holds[**fact]).map(|(name, _)| name.to_string()).collect()
}

impl<'a> Facts<'a> {
    fn add(&mut self, wants: usize) -> usize {
        self.facts.push(Fact { wants, tells: Vec::new() });
        self.facts.len() - 1
    }

    /// The ways out of callable `id`, each telling `fact` where it is taken.
    fn ways_out(&mut self, id: SymbolId, fact: usize) {
        let bag = self.bag;
        let att = WitnessAttachment::SymbolEffects(id);
        // As `EffectFold` reads them: the highest source, and there what is
        // declared over what is inferred.
        let top = bag.iter_attachment(&att).map(|w| w.source.priority()).max();
        let ways = || bag.iter_attachment(&att).filter(|w| Some(w.source.priority()) == top).map(|w| &w.payload);
        let declared = ways().any(|p| matches!(p, WitnessPayload::Effect(Effect::Declared(_))));
        if top.is_none() {
            // Nothing stated is no evidence that it stays away.
            self.facts[fact].wants = 0;
        }
        for way in ways() {
            match way {
                WitnessPayload::Effect(Effect::Declared(e)) if e.completes() => self.facts[fact].wants = 0,
                WitnessPayload::Effect(Effect::Ends(e)) if !declared && e.completes() => self.facts[fact].wants = 0,
                WitnessPayload::Edge(WitnessAttachment::SymbolEffects(s)) if !declared => {
                    if let Some(&of) = self.callables.get(s) {
                        self.facts[of].tells.push(fact);
                    }
                }
                WitnessPayload::Gated { gates, arm: Some(arm) } if !declared && matches!(**arm, WitnessPayload::Effect(Effect::Ends(e)) if e.contains(Ends::COMPLETES)) => {
                    let taken = self.add(gates.len());
                    self.facts[taken].tells.push(fact);
                    for g in gates {
                        let call = self.call(g);
                        self.facts[call].tells.push(taken);
                    }
                }
                _ => {}
            }
        }
    }

    /// The fact that the call at `att` comes back.
    fn call(&mut self, att: &'a WitnessAttachment) -> usize {
        if let Some(&fact) = self.calls.get(att) {
            return fact;
        }
        let fact = self.add(1);
        self.calls.insert(att, fact);
        self.unread.push(att);
        fact
    }

    /// What tells that the call at `att` comes back: one thing it may run
    /// does, or nothing says how it ends (`ReducerRegistry::ends_walk`).
    fn read_call(&mut self, att: &'a WitnessAttachment) {
        let fact = self.calls[att];
        let mut evidence = false;
        for w in self.bag.iter_attachment(att) {
            match &w.payload {
                WitnessPayload::Effect(Effect::Ends(e) | Effect::Declared(e)) => {
                    evidence = true;
                    if e.completes() {
                        self.facts[fact].wants = 0;
                    }
                }
                WitnessPayload::Invoke { callee, .. } => {
                    evidence = true;
                    match callee {
                        Callee::Function { local: Some(s), member_of: None, .. } if self.callables.contains_key(s) => {
                            let of = self.callables[s];
                            self.facts[of].tells.push(fact);
                        }
                        Callee::Function { name, .. } | Callee::Bare { name, .. } | Callee::Method { name, .. } | Callee::Package { name, .. } => {
                            let of = self.name(name);
                            self.facts[of].tells.push(fact);
                        }
                        Callee::Construct { .. } | Callee::Value(_) | Callee::Held { .. } | Callee::Runs(_) | Callee::Code(_) | Callee::Overload { .. } => self.facts[fact].wants = 0,
                    }
                }
                WitnessPayload::Edge(t @ WitnessAttachment::Expression(_)) => {
                    evidence = true;
                    let of = self.call(t);
                    self.facts[of].tells.push(fact);
                }
                _ => {}
            }
        }
        if !evidence {
            self.facts[fact].wants = 0;
        }
    }

    /// The fact that every callable of `name` comes back; one this file
    /// defines none of does unless another file's does not.
    fn name(&mut self, name: &'a str) -> usize {
        if let Some(&fact) = self.names.get(name) {
            return fact;
        }
        let fact = self.add(usize::from((self.never)(name)));
        self.names.insert(name, fact);
        fact
    }

    fn grow(&mut self) -> Vec<bool> {
        let mut holds: Vec<bool> = self.facts.iter().map(|f| f.wants == 0).collect();
        let mut new: Vec<usize> = (0..holds.len()).filter(|&i| holds[i]).collect();
        while let Some(i) = new.pop() {
            for t in std::mem::take(&mut self.facts[i].tells) {
                let told = &mut self.facts[t];
                told.wants = told.wants.saturating_sub(1);
                if told.wants == 0 && !std::mem::replace(&mut holds[t], true) {
                    new.push(t);
                }
            }
        }
        holds
    }
}
