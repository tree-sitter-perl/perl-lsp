//! A question about some keys of a hash is asked of those keys.
//!
//! A write through `$h->{k}` changes what `k` holds, and a join of two
//! steps of one hash changes the keys they differ in; every other key
//! stands (Lean `OneKey.lean`: `write_named`, `join_same`, `path_read`). So
//! the store is handed the hash with the other keys left out, and what it
//! answers is put back among them: a program that builds a hash a key at a
//! time asks as much at its last key as at its first.
//!
//! What a question does to a key it does not name it does to all of them:
//! a write on a hash that may be undef leaves every other key maybe
//! missing, a PHP map's numbered keys may go into its rest and be met there
//! by the others. Two stand-ins ride along for the keys left out, one that
//! is there and one that may be missing, and where either comes back
//! changed the question is asked whole.

use super::join::UNION_WIDTH_CAP;
use super::{Held, Kinds, SharedKeys, UnionArms, Value};
use crate::solver::graph::{Hop, PStep, Step};
use crate::solver::shared::NodeMark;
use std::collections::BTreeMap;

/// How much of a value a question is about.
#[derive(Clone, Debug, PartialEq)]
pub enum Asked {
    Whole,
    /// What stands under these keys.
    Keys(BTreeMap<String, Asked>),
}

/// Fewer keys than this left out are asked along.
const WORTH_CUTTING: usize = 8;

/// The names the stand-ins go by, which no program spells.
const THERE: &str = "\0there";
const MAYBE: &str = "\0maybe";

/// What the stand-ins hold: a value nothing a map's rest names takes in.
fn stand_in<K: Kinds>(hoped: bool) -> Option<Held<K>> {
    Some(Held::new(Value::TypeConstraintOf(None)).hoped(hoped))
}

impl Asked {
    /// What the writes through `paths` may change, before what their order
    /// or a cut adds.
    pub fn by_paths(paths: &[&[Step]]) -> Asked {
        paths.iter().map(|p| Asked::by_path(p)).reduce(Asked::and).unwrap_or(Asked::Whole)
    }

    fn by_path(path: &[Step]) -> Asked {
        let Some((first, below)) = path.split_first() else { return Asked::Whole };
        let key = |k: &str| Asked::Keys(BTreeMap::from([(k.to_string(), Asked::by_path(below))]));
        match first {
            Step::W(Hop::Hash(k)) | Step::P(PStep::HashKey(k)) => key(k),
            Step::W(Hop::Keys(ks)) => Asked::Keys(ks.iter().map(|k| (k.clone(), Asked::by_path(below))).collect()),
            Step::W(Hop::Default(k)) => Asked::Keys(BTreeMap::from([(k.clone(), Asked::Whole)])),
            Step::P(PStep::Deref(_) | PStep::Unblessed) => Asked::by_path(below),
            _ => Asked::Whole,
        }
    }

    fn and(self, other: Asked) -> Asked {
        match (self, other) {
            (Asked::Keys(mut a), Asked::Keys(b)) => {
                for (k, more) in b {
                    let now = a.remove(&k).map_or(more.clone(), |had| had.and(more));
                    a.insert(k, now);
                }
                Asked::Keys(a)
            }
            _ => Asked::Whole,
        }
    }

    /// Where `values`, one of them or steps of one, differ, and what a join
    /// cuts though they agree on it: a slot of more kinds than a join
    /// leaves.
    fn by_join<K: Kinds>(values: &[&Value<K>]) -> Asked {
        let maps: Vec<&SharedKeys<K>> = values.iter().filter_map(|v| map_in(v)).map(|(keys, _)| keys).collect();
        let [first, rest @ ..] = &maps[..] else { return Asked::Whole };
        let mut asked: BTreeMap<String, Asked> = wide(first);
        for other in rest {
            for (a, b) in first.apart(other) {
                let (k, _) = a.or(b).expect("a key one of them has");
                asked.entry(k.clone()).or_insert_with(|| {
                    let held: Option<Vec<&Value<K>>> = maps.iter().map(|m| m.held(k)?.as_ref().map(Held::term)).collect();
                    held.map_or(Asked::Whole, |held| Asked::by_join(&held))
                });
            }
        }
        Asked::Keys(asked)
    }

    /// `self` over `values`, each level that leaves too little out asked
    /// whole; and the keys a join cuts where `joins`.
    fn worth<K: Kinds>(self, values: &[&Value<K>], joins: bool) -> Asked {
        let Asked::Keys(mut keys) = self else { return Asked::Whole };
        let maps: Vec<&SharedKeys<K>> = values.iter().filter_map(|v| map_in(v)).map(|(keys, _)| keys).collect();
        let Some(most) = maps.iter().map(|m| m.len()).max() else { return Asked::Whole };
        for (k, below) in &mut keys {
            let held: Vec<&Value<K>> = maps.iter().filter_map(|m| m.held(k)?.as_ref().map(Held::term)).collect();
            *below = std::mem::replace(below, Asked::Whole).worth(&held, joins);
        }
        if joins {
            for m in &maps {
                keys.extend(wide(m));
            }
        }
        if keys.len() + WORTH_CUTTING <= most {
            return Asked::Keys(keys);
        }
        // Too few to leave out here, and maybe many under a key asked for.
        if keys.values().all(|below| *below == Asked::Whole) {
            return Asked::Whole;
        }
        for m in &maps {
            for (k, _) in m.iter() {
                keys.entry(k.clone()).or_insert(Asked::Whole);
            }
        }
        Asked::Keys(keys)
    }

    /// `self` with its deepest level asked whole.
    fn shallower(self) -> Asked {
        fn depth(a: &Asked) -> usize {
            match a {
                Asked::Whole => 0,
                Asked::Keys(keys) => 1 + keys.values().map(depth).max().unwrap_or(0),
            }
        }
        fn to(a: Asked, left: usize) -> Asked {
            match a {
                Asked::Keys(keys) if left > 0 => Asked::Keys(keys.into_iter().map(|(k, a)| (k, to(a, left - 1))).collect()),
                _ => Asked::Whole,
            }
        }
        let left = depth(&self).saturating_sub(1);
        to(self, left)
    }
}

/// The keys whose slots hold a union past the cap.
fn wide<K: Kinds>(keys: &SharedKeys<K>) -> BTreeMap<String, Asked> {
    keys.marked(NodeMark::Wide).into_iter().map(|(k, _)| (k.clone(), Asked::Whole)).collect()
}

/// The one map among what `v` may be, and the value its shape stands in;
/// `None` where it is none, or may be two.
fn map_in<K: Kinds>(v: &Value<K>) -> Option<(&SharedKeys<K>, &Value<K>)> {
    match v {
        Value::HashWithKeys { keys, .. } => Some((keys, v)),
        Value::Optional(t) | Value::Open(t) | Value::Hopefully(t) => map_in(t),
        Value::Union(arms) => {
            let mut maps = arms.iter().filter_map(map_in);
            maps.next().filter(|_| maps.next().is_none())
        }
        _ => None,
    }
}

/// `v` with the one map in it made `new`.
fn with_map<K: Kinds>(v: &Value<K>, new: Value<K>) -> Value<K> {
    match v {
        Value::Optional(t) => Value::Optional(Box::new(with_map(t, new))),
        Value::Open(t) => Value::Open(Box::new(with_map(t, new))),
        Value::Hopefully(t) => Value::Hopefully(Box::new(with_map(t, new))),
        Value::Union(arms) => {
            let mut new = Some(new);
            Value::Union(UnionArms::of(
                arms.iter()
                    .map(|a| match map_in(a) {
                        Some(_) => with_map(a, new.take().expect("one map")),
                        None => a.clone(),
                    })
                    .collect(),
            ))
        }
        _ => new,
    }
}

fn slot_with<K: Kinds>(slot: &Held<K>, term: Value<K>) -> Held<K> {
    Held::new(term).hoped(slot.is_hoped())
}

/// `v` with only what is asked in it; a value with no map in it stands.
fn cut<K: Kinds>(v: &Value<K>, asked: &Asked) -> Value<K> {
    let (Asked::Keys(asked), Some((keys, map))) = (asked, map_in(v)) else { return v.clone() };
    let Value::HashWithKeys { rest, form, .. } = map else { unreachable!("a map") };
    let mut left: Vec<(String, Option<Held<K>>)> = vec![(THERE.into(), stand_in(false)), (MAYBE.into(), stand_in(true))];
    for (k, below) in asked {
        if let Some(slot) = keys.held(k) {
            left.push((k.clone(), slot.as_ref().map(|slot| if *below == Asked::Whole { slot.clone() } else { slot_with(slot, cut(slot.term(), below)) })));
        }
    }
    with_map(v, Value::HashWithKeys { keys: SharedKeys::in_order(left), rest: rest.clone(), form: *form })
}

/// `answer`, given about what `cut` left of `values`, with the keys left
/// out put back: those of the first that holds a map, as each that does
/// holds the same. `None` where it says something of those keys.
fn put_back<K: Kinds>(values: &[&Value<K>], answer: &Value<K>, asked: &Asked) -> Option<Value<K>> {
    let maps: Vec<(&SharedKeys<K>, &Value<K>)> = values.iter().filter_map(|v| map_in(v)).collect();
    let (Asked::Keys(asked), Some((had, map))) = (asked, maps.first()) else { return Some(answer.clone()) };
    let Value::HashWithKeys { form: was, .. } = map else { unreachable!("a map") };
    let (now, map) = map_in(answer)?;
    let Value::HashWithKeys { rest, form, .. } = map else { unreachable!("a map") };
    let stands = |k: &str, hoped| now.held(k) == Some(&stand_in(hoped));
    if form != was || !stands(THERE, false) || !stands(MAYBE, true) {
        return None;
    }
    let mut keys = (*had).clone();
    for k in asked.keys().filter(|k| now.held(k).is_none()) {
        keys.remove(k);
    }
    for (k, slot) in now.iter().filter(|(k, _)| k != THERE && k != MAYBE) {
        let slot = match (slot, asked.get(k)?) {
            (Some(slot), below @ Asked::Keys(_)) => {
                let held: Vec<&Value<K>> = maps.iter().filter_map(|(m, _)| m.held(k)?.as_ref().map(Held::term)).collect();
                Some(slot_with(slot, put_back(&held, slot.term(), below)?))
            }
            (slot, _) => slot.clone(),
        };
        keys.set(k.clone(), slot);
    }
    Some(with_map(answer, Value::HashWithKeys { keys, rest: rest.clone(), form: *form }))
}

/// `ask` of `values`, which are one value or what a join joins, about no
/// more of them than `asked`: what it answers of the first of them that
/// holds a map, or of a value none does.
fn asked_of<K: Kinds>(values: &[&Value<K>], mut asked: Asked, ask: &mut dyn FnMut(&[&Value<K>]) -> Option<Value<K>>) -> Option<Value<K>> {
    while asked != Asked::Whole {
        let small: Vec<Value<K>> = values.iter().map(|v| cut(v, &asked)).collect();
        // No answer about the few keys is none about them all.
        let answer = ask(&small.iter().collect::<Vec<_>>())?;
        if let Some(all) = put_back(values, &answer, &asked) {
            return Some(all);
        }
        crate::util::ghost_stats::count("focus.asked_again");
        asked = asked.shallower();
    }
    ask(values)
}

/// A write through `path` on `base`.
pub fn written<K: Kinds>(base: &Value<K>, path: &[Step], ask: &mut dyn FnMut(&Value<K>) -> Option<Value<K>>) -> Option<Value<K>> {
    asked_of(&[base], Asked::by_path(path).worth(&[base], false), &mut |vs| ask(vs[0]))
}

/// `base` joined with what the writes through `paths` leave on it.
pub fn opened<K: Kinds>(base: &Value<K>, paths: &[Vec<Step>], ask: &mut dyn FnMut(&Value<K>) -> Option<Value<K>>) -> Option<Value<K>> {
    let paths: Vec<&[Step]> = paths.iter().map(|p| &p[..]).collect();
    asked_of(&[base], Asked::by_paths(&paths).worth(&[base], true), &mut |vs| ask(vs[0]))
}

/// The join of `values`.
pub fn joined<K: Kinds>(values: &[&Value<K>], ask: &mut dyn FnMut(&[&Value<K>]) -> Option<Value<K>>) -> Option<Value<K>> {
    asked_of(values, Asked::by_join(values).worth(values, true), ask)
}

/// What a read through `path` needs of `base`: what stands on its way.
pub fn read<K: Kinds>(base: &Value<K>, path: &[Step]) -> Value<K> {
    cut(base, &Asked::by_path(path).worth(&[base], false))
}

/// Whether a join cuts this union: it may hold more kinds than one leaves.
pub(super) fn is_wide<K: Kinds>(v: &Value<K>) -> bool {
    matches!(v, Value::Union(arms) if arms.len() > UNION_WIDTH_CAP)
}
