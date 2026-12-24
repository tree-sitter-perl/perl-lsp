//! The arms of a value, in the one form a join holds them in: ordered by
//! [`Arm::key_cmp`], and no arm able to take another in.
//!
//! A cell's rank counts on that form (`graph::Core::rank`): a value holding
//! `String` beside a string `String` takes in loses the second at the next
//! join, so it grows and ranks lower. The list is private and an arm goes in
//! only through [`Arms::join_in`] or [`Arms::place`], so no evaluation can build the other kind.

use std::ops::Deref;

use super::graph::{Arm, Slot};
use super::mix::Underway;

/// Says a list's layout came from [`Arm::seq`]: only this module makes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Laid(());

impl Arm {
    /// A list in the one layout its value has: where nothing repeats, every
    /// slot is of the prefix. "0 repeated, then n" would name the same list
    /// in a second way, and a reader counts its prefix from the layout.
    pub fn seq(form: u8, slots: Vec<Slot>, rest: u32, suffix: u32) -> Arm {
        debug_assert!((rest + suffix) as usize <= slots.len(), "{rest} repeated and {suffix} after, of {} slots", slots.len());
        let suffix = if rest == 0 { 0 } else { suffix };
        Arm::Seq { form, slots, rest, suffix, laid: Laid(()) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Arms(Vec<Arm>);

impl Arms {
    pub fn one(arm: Arm) -> Arms {
        Arms(vec![arm])
    }

    /// Joins `arm` in. `join` answers the one arm two arms make, or `None`
    /// where they stand side by side; what it makes meets the rest in turn.
    pub(super) fn join_in(&mut self, _: &Underway, mut arm: Arm, mut join: impl FnMut(&Arm, &Arm) -> Option<Arm>) {
        while let Some((i, joined)) = self.0.iter().enumerate().find_map(|(i, held)| Some((i, join(held, &arm)?))) {
            // in order, so the place `arm` goes is a search away
            self.0.remove(i);
            arm = joined;
        }
        let at = self.0.partition_point(|a| a.key_cmp(&arm).is_lt());
        self.0.insert(at, arm);
    }

    /// Puts in an arm no other can join (`Core::stands_alone`): it is
    /// here already, or it goes in beside the rest.
    pub(super) fn place(&mut self, arm: Arm) {
        let at = self.0.partition_point(|a| a.key_cmp(&arm).is_lt());
        if self.0.get(at) != Some(&arm) {
            self.0.insert(at, arm);
        }
    }

    /// The arms `keep` picks: some of a join's arms are a join's arms.
    pub(super) fn kept(&self, keep: impl FnMut(&&Arm) -> bool) -> Arms {
        Arms(self.0.iter().filter(keep).cloned().collect())
    }

    /// The arms of an answer read out of a settled store, whose slots name
    /// nodes of the answer: never a cell's value, and never joined again.
    pub(super) fn of_answer(mut arms: Vec<Arm>) -> Arms {
        arms.sort_by(|a, b| a.key_cmp(b));
        Arms(arms)
    }

    /// The same arms with each slot renamed to the cell it stands for.
    pub(super) fn renamed(&self, name: impl FnMut(&Arm) -> Arm) -> Arms {
        Arms(self.0.iter().map(name).collect())
    }

    /// What the arms hold on the heap: the list, and each arm's own keys and
    /// slots. A key's text is shared with the cells that name it.
    pub(super) fn heap_bytes(&self) -> usize {
        let own = |a: &Arm| match a {
            Arm::Hash { keys, .. } => keys.capacity() * std::mem::size_of::<(super::graph::Name, Slot)>(),
            Arm::Seq { slots, .. } => slots.capacity() * std::mem::size_of::<Slot>(),
            Arm::Atom(_) | Arm::Class(_) | Arm::Loc { .. } => 0,
        };
        self.0.capacity() * std::mem::size_of::<Arm>() + self.0.iter().map(own).sum::<usize>()
    }
}

impl Deref for Arms {
    type Target = [Arm];
    fn deref(&self) -> &[Arm] {
        &self.0
    }
}

impl IntoIterator for Arms {
    type Item = Arm;
    type IntoIter = std::vec::IntoIter<Arm>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Arms {
    type Item = &'a Arm;
    type IntoIter = std::slice::Iter<'a, Arm>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(x: &str) -> Arm {
        Arm::Atom(x.into())
    }

    /// Arms go in by a rule where `Z` takes in every one-letter name and
    /// `AA` beside `B` makes `Z`: whatever the order, what one join makes
    /// meets the arms already held.
    #[test]
    fn joining_an_arm_in_leaves_none_that_another_takes_in() {
        let rule = |a: &Arm, b: &Arm| match (a, b) {
            (Arm::Atom(x), Arm::Atom(y)) => match (&**x, &**y) {
                (x, y) if x == y => Some(a.clone()),
                ("Z", o) | (o, "Z") if o.len() == 1 => Some(atom("Z")),
                ("AA", "B") | ("B", "AA") => Some(atom("Z")),
                _ => None,
            },
            _ => None,
        };
        for order in [["A", "B", "C", "AA"], ["AA", "C", "B", "A"], ["B", "AA", "A", "C"], ["C", "A", "AA", "B"]] {
            let mut arms = Arms::default();
            for x in order {
                arms.join_in(&super::super::mix::Passing::begin(0, None).1, atom(x), rule);
            }
            assert_eq!(arms, Arms::one(atom("Z")), "{order:?}");
        }
    }

    /// What a value's arms hold grows with every key and slot of every arm:
    /// it is what the store's cap and a query's budget count.
    #[test]
    fn a_wide_hash_or_list_counts_each_key_and_slot() {
        let hash = |n: u32| Arm::Hash { form: 0, keys: (0..n).map(|k| (k.to_string().as_str().into(), Slot { n: k })).collect(), rest: None };
        let list = |n: u32| Arm::seq(0, (0..n).map(|k| Slot { n: k }).collect(), 0, 0);
        let held = |a: Arm| Arms::one(a).heap_bytes();
        assert!(held(hash(200)) - held(hash(100)) >= 100 * std::mem::size_of::<(super::super::graph::Name, Slot)>());
        assert!(held(list(200)) - held(list(100)) >= 100 * std::mem::size_of::<Slot>());
    }
}
