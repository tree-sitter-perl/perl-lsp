//! `A&B`: one value that is an object of several classes at once, which is
//! what two class tests that both passed say of it.
//!
//! A value is a choice of arms, one of which holds, and an arm is a set of
//! facts that all hold. Combining what two tests say keeps, for each arm of
//! one and each of the other, the facts of both, and takes the tests in any
//! order (`docs/adr/both-classes.md`; Lean `AllOf.lean`).

use serde::{Deserialize, Serialize};

use super::{join::join_all, Kinds, ObjectOf, Value};
use crate::solver::graph::OBJECT_CAP;
use crate::solver::order::TypeOrder;

/// The classes one object is of, each a [`Value::ClassName`] of the class or
/// one below it, a template instance, or either with a plugin's marks. The
/// field is private so the canonical form is the constructor's job: two or
/// more, sorted, no class twice.
#[derive(Debug, Clone, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AllOf<K: Kinds>(Vec<Value<K>>);

impl<K: Kinds> std::ops::Deref for AllOf<K> {
    type Target = [Value<K>];
    fn deref(&self) -> &[Value<K>] {
        &self.0
    }
}

/// What two arms say together of one value.
enum Together<K: Kinds> {
    Both(Value<K>),
    /// No value is both.
    Neither,
}

impl<K: Kinds> Value<K> {
    /// The object that is of every class `facts` name, a class another one
    /// stands below left out where `order` knows it. `None` where no object
    /// is (two classes it is each exactly of), or past [`OBJECT_CAP`].
    pub fn all_of(facts: Vec<Value<K>>, order: &dyn TypeOrder) -> Option<Value<K>> {
        let exact = |f: &Value<K>| f.object_of().is_some_and(|of| of.exact);
        let mut each: Vec<Value<K>> = Vec::with_capacity(facts.len());
        for fact in facts {
            let fact = match fact.into_bare() {
                Value::FirstParam { package } => Value::ClassName(ObjectOf::or_below(package)),
                fact => fact,
            };
            match each.iter_mut().find(|held| held.class_name() == fact.class_name()) {
                // Of one class said twice, what says more stands.
                Some(held) => {
                    if !exact(held) && (exact(&fact) || !says_more(held)) {
                        *held = fact;
                    }
                }
                None => each.push(fact),
            }
        }
        // An object of exactly a class is of no other but those above it.
        let mut exactly = each.iter().filter(|f| exact(f));
        if let Some(one) = exactly.next() {
            return exactly.next().is_none().then(|| one.clone());
        }
        let below = |up: &Value<K>, f: &Value<K>| match (up.class_name(), f.class_name()) {
            (Some(up), Some(c)) => up != c && order.ancestry(c).isa(up) && !order.ancestry(up).isa(c),
            _ => false,
        };
        let covered: Vec<bool> = each.iter().map(|up| !says_more(up) && each.iter().any(|f| below(up, f))).collect();
        let mut each: Vec<Value<K>> = each.into_iter().zip(covered).filter(|(_, covered)| !covered).map(|(f, _)| f).collect();
        each.sort();
        match each.len() {
            0 => None,
            1 => each.pop(),
            n => (n <= OBJECT_CAP).then_some(Value::AllOf(AllOf(each))),
        }
    }

    /// What this value is all of at once, one arm of a receiver: the classes
    /// of an `A&B`, else the value itself.
    pub fn facts(&self) -> &[Value<K>] {
        match self {
            Value::AllOf(each) => each,
            Value::Hopefully(t) => t.facts(),
            t => std::slice::from_ref(t),
        }
    }

    /// What each value a receiver may be is, once per class it is of.
    pub fn each_object(&self) -> impl Iterator<Item = &Value<K>> {
        self.receiver_arms().iter().flat_map(Value::facts)
    }

    /// Every class some value this may be is an object of. Where one arm has
    /// several, it is of all of them.
    pub fn class_names(&self) -> impl Iterator<Item = &str> {
        self.each_object().filter_map(Value::class_name)
    }

    /// Whether the value is one object, whose class or classes it says.
    pub fn is_object(&self) -> bool {
        self.facts().iter().all(|f| f.class_name().is_some())
    }

    /// What a value is that is both what `self` and what `other` say: each
    /// arm of one with each arm of the other. `None` where they say nothing
    /// together: neither names a class, or no value is both.
    ///
    /// An arm whose facts another arm's are among is left out: `A or (A and
    /// B)` is `A`. That reads the facts alone and no class order, so tests
    /// combine to one answer in any order.
    pub fn both(&self, other: &Value<K>, order: &dyn TypeOrder) -> Option<Value<K>> {
        let anything = [Value::Unknown];
        let arms = |t: &'_ Value<K>| -> Vec<Value<K>> {
            let open = t.receiver_is_open() && t.is_known();
            t.receiver_arms().iter().chain(anything.iter().filter(|_| open)).cloned().collect()
        };
        let (ours, theirs) = (arms(self), arms(other));
        if ours.len() * theirs.len() > OBJECT_CAP * OBJECT_CAP {
            return None;
        }
        let mut met: Vec<Value<K>> = Vec::new();
        for a in &ours {
            for b in &theirs {
                match together(a, b, order)? {
                    Together::Both(t) if !met.contains(&t) => met.push(t),
                    Together::Both(_) | Together::Neither => {}
                }
            }
        }
        let among = |few: &Value<K>, many: &Value<K>| few != many && few.facts().iter().all(|f| many.facts().contains(f));
        let kept: Vec<Value<K>> = met.iter().filter(|t| !met.iter().any(|few| among(few, t))).cloned().collect();
        join_all(&kept, order).filter(Value::is_known)
    }

    /// This value with the classes each `A&B` arm names left out that a class
    /// beside them stands below, by the reader's `order`.
    pub(super) fn all_of_told(self, order: &dyn TypeOrder) -> Value<K> {
        let told = |t: &Value<K>| match t {
            Value::AllOf(each) => Value::all_of(each.to_vec(), order).filter(|now| now != t),
            _ => None,
        };
        if !self.receiver_arms().iter().any(|a| matches!(a.without_hope(), Value::AllOf(_))) {
            return self;
        }
        self.rewrite(order, &mut |t| told(t), &mut |_| None).unwrap_or(self)
    }

    /// The arm rebuilt from facts a rewrite changed. Two it made one class
    /// are one; facts no object has together stay as they were.
    pub(super) fn all_of_rewritten(facts: Vec<Value<K>>, order: &dyn TypeOrder) -> Option<Value<K>> {
        facts.iter().all(|f| f.class_name().is_some()).then(|| Value::all_of(facts, order)).flatten()
    }
}

/// Whether a fact says more of its object than the class it is of.
fn says_more<K: Kinds>(fact: &Value<K>) -> bool {
    !matches!(fact, Value::ClassName(_))
}

/// `a` and `b`, each one value; `None` where neither names a class.
fn together<K: Kinds>(a: &Value<K>, b: &Value<K>, order: &dyn TypeOrder) -> Option<Together<K>> {
    let scalar = |t: &Value<K>| t.is_string() || matches!(t, Value::Numeric | Value::Bool | Value::Undef | Value::Never);
    let (a, b) = (a.without_hope(), b.without_hope());
    Some(match (a, b) {
        (Value::Unknown, t) | (t, Value::Unknown) => Together::Both(t.clone()),
        (a, b) if a == b => Together::Both(a.clone()),
        (a, b) if a.is_object() && b.is_object() => match Value::all_of([a.facts(), b.facts()].concat(), order) {
            Some(t) => Together::Both(t),
            None => Together::Neither,
        },
        // An object is no string and no number; what else a value may be
        // seen as (a hash, a callable) an object can be made of.
        (object, t) | (t, object) if object.is_object() => match scalar(t) {
            true => Together::Neither,
            false => Together::Both(object.clone()),
        },
        _ => return None,
    })
}

#[cfg(test)]
#[path = "all_of_tests.rs"]
mod all_of_tests;
