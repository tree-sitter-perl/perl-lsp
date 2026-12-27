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
use super::{WitnessAttachment, WitnessBag, WitnessPayload};
use crate::model::file_analysis::{SymKind, SymbolId};
use std::collections::{HashMap, HashSet};

type Map<K, V> = HashMap<K, V, super::FixedState>;
pub(super) type Names = HashSet<String, super::FixedState>;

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
/// `step` is told each witness looked at, and whether to go on.
pub(super) fn names_that_come_back(bag: &WitnessBag, symbols: &crate::model::file_analysis::SymbolTable, never: &dyn Fn(&str) -> bool, step: &mut dyn FnMut() -> bool) -> Option<Names> {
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
        f.ways_out(id, fact, step)?;
    }
    while let Some(call) = f.unread.pop() {
        f.read_call(call, step)?;
    }
    let holds = f.grow();
    Some(f.names.iter().filter(|(_, fact)| holds[**fact]).map(|(name, _)| name.to_string()).collect())
}

impl<'a> Facts<'a> {
    fn add(&mut self, wants: usize) -> usize {
        self.facts.push(Fact { wants, tells: Vec::new() });
        self.facts.len() - 1
    }

    /// The ways out of callable `id`, each telling `fact` where it is taken.
    fn ways_out(&mut self, id: SymbolId, fact: usize, step: &mut dyn FnMut() -> bool) -> Option<()> {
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
            step().then_some(())?;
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
        Some(())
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
    fn read_call(&mut self, att: &'a WitnessAttachment, step: &mut dyn FnMut() -> bool) -> Option<()> {
        let fact = self.calls[att];
        let mut evidence = false;
        for w in self.bag.iter_attachment(att) {
            step().then_some(())?;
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
                        Callee::Construct { .. } | Callee::Value(_) | Callee::Held { .. } | Callee::Runs(_) | Callee::Code(_) => self.facts[fact].wants = 0,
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
        Some(())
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
