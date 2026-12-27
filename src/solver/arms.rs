//! The arms of a value, in the one form a join holds them in: ordered by
//! [`Arm::key_cmp`], and no arm able to take another in.
//!
//! A cell's rank counts on that form (`graph::Core::rank`): a value holding
//! `String` beside a string `String` takes in loses the second at the next
//! join, so it grows and ranks lower. The list is private and an arm goes in
//! only through [`Underway`], so no evaluation can build the other kind.

use std::ops::Deref;

use super::graph::{Arm, Keys, Name, Slot};
use super::keyed::KeyedList;
use super::mix::Passing;
use super::{HashMap, HashSet};

/// Says a list's layout came from [`Arm::seq`]: only this module makes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Laid(());

impl Arm {
    /// A list in the one layout its value has: where nothing repeats, every
    /// slot is of the prefix. "0 repeated, then n" would name the same list
    /// in a second way, and a reader counts its prefix from the layout.
    pub fn seq(form: u8, slots: Vec<Slot>, rest: u32) -> Arm {
        debug_assert!(rest as usize <= slots.len(), "{rest} repeated, of {} slots", slots.len());
        Arm::Seq { form, slots, rest, laid: Laid(()) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Arms(Vec<Arm>);

impl Arms {
    pub fn one(arm: Arm) -> Arms {
        Arms(vec![arm])
    }

    /// Where `arm` stands, or would.
    fn at(&self, arm: &Arm) -> Result<usize, usize> {
        self.0.binary_search_by(|a| a.key_cmp(arm))
    }

    fn put(&mut self, arm: Arm) {
        match self.at(&arm) {
            Ok(i) | Err(i) => self.0.insert(i, arm),
        }
    }

    fn take_out(&mut self, gone: impl Iterator<Item = Arm>) {
        for a in gone {
            let i = self.at(&a).expect("an arm found by its name is here");
            self.0.remove(i);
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

    /// What the arms hold on the heap that no value counted yet: the list,
    /// and each arm's own keys and slots. Keys two values share count for the
    /// first. A key's text is shared with the cells that name it.
    pub(super) fn newly_held(&self) -> usize {
        self.held(KeyedList::newly_held)
    }

    /// What goes when the arms do.
    pub(super) fn held_alone(&self) -> usize {
        self.held(KeyedList::held_alone)
    }

    fn held(&self, of_keys: impl Fn(&Keys) -> usize) -> usize {
        let own = |a: &Arm| match a {
            Arm::Hash { keys, .. } => of_keys(keys),
            Arm::Seq { slots, .. } => slots.capacity() * std::mem::size_of::<Slot>(),
            Arm::Atom(_) | Arm::Class(_) | Arm::Loc { .. } => 0,
        };
        self.0.capacity() * std::mem::size_of::<Arm>() + self.0.iter().map(own).sum::<usize>()
    }
}

/// What an arm that stands for a class or a string joins, looked up by
/// name: a union may hold hundreds of them.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Named {
    /// An object of the class.
    Object(Name),
    /// A string that says what it names, with the class it spells where a
    /// class's name is that class.
    Tag(Option<Name>),
    /// `String`.
    String,
}

/// The arms of a join of many under way (`Core::joining`): arms join arms
/// only here, and only while a [`Passing`] names the slots that meet.
pub(super) struct Underway {
    arms: Arms,
    /// The objects and the tags among `arms`, by class; `None` until one is
    /// joined in.
    named: Option<ByClass>,
}

#[derive(Default)]
struct ByClass {
    objects: HashMap<Name, Vec<Arm>>,
    tags: HashMap<Option<Name>, Vec<Arm>>,
}

impl ByClass {
    fn put(&mut self, by: Named, arm: Arm) {
        match by {
            Named::Object(c) => self.objects.entry(c).or_default().push(arm),
            Named::Tag(c) => self.tags.entry(c).or_default().push(arm),
            Named::String => {}
        }
    }
}

impl Underway {
    pub(super) fn over(arms: Arms, _: &Passing) -> Underway {
        Underway { arms, named: None }
    }

    /// What the join made, in no more room than it takes: a cell keeps it as
    /// long as the store lives, and room to grow is charged and held too.
    pub(super) fn done(mut self) -> Arms {
        self.arms.0.shrink_to_fit();
        self.arms
    }

    pub(super) fn is_empty(&self) -> bool {
        self.arms.is_empty()
    }

    /// Whether `arm` itself is in.
    pub(super) fn holds(&self, arm: &Arm) -> bool {
        // one key may be several shapes', which the order leaves side by side
        self.arms.at(arm).is_ok_and(|i| self.arms.0[i] == *arm)
    }

    /// The arms of a value whole, into a join that holds none.
    pub(super) fn take(&mut self, arms: Arms) {
        assert!(self.arms.is_empty(), "a value goes in whole only where nothing meets it");
        *self = Underway { arms, named: None };
    }

    /// Everything in goes: the top took it.
    pub(super) fn clear(&mut self) {
        *self = Underway { arms: Arms::default(), named: None };
    }

    /// Joins a shape in. `join` answers the one shape two shapes make, or
    /// `None` where they stand side by side, as a shape and any other arm
    /// do; what it makes meets the rest in turn.
    pub(super) fn join_in(&mut self, mut arm: Arm, mut join: impl FnMut(&Arm, &Arm) -> Option<Arm>) {
        while let Some((i, joined)) = self.arms.0.iter().enumerate().find_map(|(i, held)| Some((i, join(held, &arm)?))) {
            // in order, so the place `arm` goes is a search away
            self.arms.0.remove(i);
            arm = joined;
        }
        self.arms.put(arm);
    }

    /// Puts in an arm no other can join (`Core::stands_alone`).
    pub(super) fn place(&mut self, arm: Arm) {
        self.arms.put(arm);
    }

    /// Puts in an arm by its name, once `named` can say the names of those
    /// here: it joins none of them.
    pub(super) fn place_named(&mut self, by: Named, arm: Arm, named: impl Fn(&Arm) -> Option<Named>) {
        self.by_class(named).put(by, arm.clone());
        self.arms.put(arm);
    }

    fn by_class(&mut self, named: impl Fn(&Arm) -> Option<Named>) -> &mut ByClass {
        self.named.get_or_insert_with(|| {
            let mut by = ByClass::default();
            for a in &self.arms {
                if let Some(n) = named(a) {
                    by.put(n, a.clone());
                }
            }
            by
        })
    }

    /// Whether an object of `class` is here.
    pub(super) fn has_object(&mut self, class: &Name, named: impl Fn(&Arm) -> Option<Named>) -> bool {
        self.by_class(named).objects.contains_key(class)
    }

    /// Which of `classes` an object or a string here names. The fewer of the
    /// two are gone through, so a class with many below it costs what is here.
    pub(super) fn named_here(&mut self, classes: &HashSet<Name>, named: impl Fn(&Arm) -> Option<Named>) -> Vec<Name> {
        let by = self.by_class(named);
        if classes.len() <= by.objects.len() + by.tags.len() {
            return classes.iter().filter(|c| by.objects.contains_key(*c) || by.tags.contains_key(&Some((*c).clone()))).cloned().collect();
        }
        let here: HashSet<&Name> = by.objects.keys().chain(by.tags.keys().flatten()).collect();
        here.into_iter().filter(|c| classes.contains(*c)).cloned().collect()
    }

    /// Takes out the objects of `class` and the strings that name it: what
    /// joins in takes them in.
    pub(super) fn absorb(&mut self, class: &Name) {
        let Some(by) = &mut self.named else { return };
        let gone = by.objects.remove(class).into_iter().chain(by.tags.remove(&Some(class.clone())));
        self.arms.take_out(gone.flatten());
    }

    /// Takes out every string that says what it names.
    pub(super) fn absorb_tags(&mut self, named: impl Fn(&Arm) -> Option<Named>) {
        let gone = std::mem::take(&mut self.by_class(named).tags);
        self.arms.take_out(gone.into_values().flatten());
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
            let mut arms = Underway::over(Arms::default(), &Passing::begin(0, 1));
            for x in order {
                arms.join_in(atom(x), rule);
            }
            assert_eq!(arms.done(), Arms::one(atom("Z")), "{order:?}");
        }
    }

    #[test]
    fn what_a_join_makes_holds_no_room_it_does_not_use() {
        let mut one = Underway::over(Arms::default(), &Passing::begin(0, 1));
        one.place(atom("A"));
        assert_eq!(one.done().newly_held(), std::mem::size_of::<Arm>());
    }

    /// What a value's arms hold grows with every key and slot of every arm:
    /// it is what the store's cap and a query's budget count.
    #[test]
    fn a_wide_hash_or_list_counts_each_key_and_slot() {
        let hash = |n: u32| Arm::Hash { form: 0, keys: (0..n).map(|k| (k.to_string().as_str().into(), Slot { n: k })).collect(), rest: None };
        let list = |n: u32| Arm::seq(0, (0..n).map(|k| Slot { n: k }).collect(), 0);
        let held = |a: Arm| Arms::one(a).newly_held();
        assert!(held(hash(200)) - held(hash(100)) >= 100 * std::mem::size_of::<(super::super::graph::Name, Slot)>());
        assert!(held(list(200)) - held(list(100)) >= 100 * std::mem::size_of::<Slot>());
    }
}
