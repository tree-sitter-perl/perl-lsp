//! A value told down to a depth, and past it by the places it repeats.

use std::collections::BTreeSet;

use super::join::join_all;
use crate::solver::order::TypeOrder;
use crate::solver::HashMap;
use super::{Held, KeyRest, Kinds, Value};
use crate::util::stack::with_stack_headroom;

/// How a container holds a value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Step {
    Key(String),
    /// What a hash's unnamed keys are.
    Keys,
    Rest,
    Index(usize),
}

/// What holds a value.
#[derive(Clone, Copy)]
enum By {
    Container,
    Object,
}

impl By {
    /// How many containers down what it holds may still be told, of `left`.
    /// An object takes all of them: a circle of methods that wraps its
    /// argument in an object of any of N classes would else be asked for N
    /// objects at each level, which multiply.
    fn leaves(self, left: usize, most: usize) -> usize {
        left.saturating_sub(match self {
            By::Container => 1,
            By::Object => most,
        })
    }
}

/// A value of [`folded`], as a system: what each unknown holds, the value
/// itself first.
pub type Folded<K> = Vec<(u32, Value<K>)>;

struct Fold<'a, K: Kinds> {
    order: &'a dyn TypeOrder,
    most: usize,
    name: &'a mut dyn FnMut() -> u32,
    /// What each value read is told as, by how many containers it may still
    /// be told down.
    told: HashMap<(Value<K>, usize), u32>,
    system: Folded<K>,
}

/// The places below one value at the depth, by the last step to them, and
/// which of the values met below stand at each.
struct Below<K: Kinds> {
    places: Vec<(u32, BTreeSet<usize>)>,
    by_step: HashMap<Step, usize>,
    met: Vec<Value<K>>,
    by_value: HashMap<Value<K>, usize>,
}

/// `t` with every value more than `most` containers down, or an object down,
/// told by the way to it cut there, and its last step: two that share both are one
/// place, which holds what either does. A value that holds itself once more
/// each time it is made is then one of finitely many. Whatever makes `t`
/// wider makes this wider (`Solver/Routed.lean`), which an unknown value past
/// the depth would break: it says nothing of what it holds, so nothing is
/// told of the places it stands among. One just past the depth is such a value
/// too: what it was cut from may have gone on. `None` where `t` ends by the
/// depth.
///
/// What stands below a way turns only on the value at its end, so equal
/// values are read once and share their places: a hash of `n` keys that each
/// hold it again has `n` cubed ways three steps long, and one value.
pub fn folded<K: Kinds>(t: &Value<K>, most: usize, order: &dyn TypeOrder, name: &mut dyn FnMut() -> u32) -> Option<Folded<K>> {
    if !nests_past(t, most + 1, most) && !untold_at(t, most + 1, most) {
        return None;
    }
    let mut fold = Fold { order, most, name, told: HashMap::default(), system: Vec::new() };
    fold.tell(t.clone(), most);
    Some(fold.system)
}

impl<K: Kinds> Fold<'_, K> {
    /// `t`, told `left` containers down.
    fn tell(&mut self, t: Value<K>, left: usize) -> Value<K> {
        if !nests_past(&t, 0, self.most) {
            return t;
        }
        if let Some(name) = self.told.get(&(t.clone(), left)) {
            return Value::pending(*name);
        }
        let name = (self.name)();
        let at = self.system.len();
        self.system.push((name, Value::Unknown));
        self.told.insert((t.clone(), left), name);
        let order = self.order;
        self.system[at].1 = match left {
            0 => self.tell_below(&t),
            _ => layer(&t, order, &mut |by, _, held| self.tell(held, by.leaves(left, self.most))),
        };
        Value::pending(name)
    }

    /// `t`, at the depth: each value it holds is told by its place.
    fn tell_below(&mut self, t: &Value<K>) -> Value<K> {
        let order = self.order;
        let mut below = Below { places: Vec::new(), by_step: HashMap::default(), met: Vec::new(), by_value: HashMap::default() };
        let told = layer(t, order, &mut |_, step, held| below.place(step, held, self.name));
        let mut layers = Vec::new();
        while let Some(met) = below.met.get(layers.len()).cloned() {
            layers.push(layer(&met, order, &mut |_, step, held| below.place(step, held, self.name)));
        }
        let untold = layers.iter().any(says_nothing);
        // Places that hold the same values are one.
        let mut alike: HashMap<BTreeSet<usize>, u32> = HashMap::default();
        for (name, held) in below.places {
            let value = match alike.get(&held) {
                _ if untold => Value::Unknown,
                Some(same) => Value::pending(*same),
                None => {
                    let held_here: Vec<_> = held.iter().map(|i| layers[*i].clone()).collect();
                    alike.insert(held, name);
                    join_all(&held_here, order).unwrap_or(Value::Unknown)
                }
            };
            self.system.push((name, value));
        }
        told
    }
}

impl<K: Kinds> Below<K> {
    /// The unknown of the place `last` leads to, which `held` is a value of.
    fn place(&mut self, last: Step, held: Value<K>, name: &mut dyn FnMut() -> u32) -> Value<K> {
        crate::util::query_budget::charge_work(1);
        let place = *self.by_step.entry(last).or_insert_with(|| {
            self.places.push((name(), BTreeSet::new()));
            self.places.len() - 1
        });
        let met = *self.by_value.entry(held).or_insert_with_key(|held| {
            self.met.push(held.clone());
            self.met.len() - 1
        });
        self.places[place].1.insert(met);
        Value::pending(self.places[place].0)
    }
}

fn says_nothing<K: Kinds>(t: &Value<K>) -> bool {
    match t {
        Value::Unknown => true,
        Value::HashWithKeys { rest: Some(r), .. } => says_nothing(r.key.term()),
        Value::Hopefully(x) | Value::Optional(x) | Value::Open(x, _) => says_nothing(x),
        Value::Union(arms) => arms.iter().any(says_nothing),
        _ => false,
    }
}

/// `t` with each value it holds read as what `held` makes of it.
fn layer<K: Kinds>(t: &Value<K>, order: &dyn TypeOrder, held: &mut dyn FnMut(By, Step, Value<K>) -> Value<K>) -> Value<K> {
    layer_by(By::Container, t, order, held)
}

fn layer_by<K: Kinds>(by: By, t: &Value<K>, order: &dyn TypeOrder, held: &mut dyn FnMut(By, Step, Value<K>) -> Value<K>) -> Value<K> {
    let slot = |h: &Held<K>, step: Step, held: &mut dyn FnMut(By, Step, Value<K>) -> Value<K>| Held::new(held(by, step, h.open().into_owned())).hoped(h.is_hoped());
    match t {
        Value::HashWithKeys { keys, rest, form, made } => Value::HashWithKeys {
            keys: keys.mapped_in(&|_| true, &mut |(k, h)| {
                let step = Step::Key(k.clone());
                // A key whose value nothing is known of is a place too.
                let h = match h {
                    Some(h) => Some(slot(h, step, held)),
                    None => Some(held(by, step, Value::Unknown)).filter(|t| !matches!(t, Value::Unknown)).map(Held::new),
                };
                Some((k.clone(), h))
            }).unwrap_or_else(|| keys.clone()),
            rest: rest.as_ref().map(|r| KeyRest {
                // Keys that hold nothing are told as they are: a string is no place.
                key: match is_flat(&r.key.open()) {
                    true => r.key.clone(),
                    false => slot(&r.key, Step::Keys, held),
                },
                value: slot(&r.value, Step::Rest, held),
            }),
            form: *form,
            made: *made,
        },
        Value::Sequence(seq) => seq.with_slots(seq.slots().iter().enumerate().map(|(i, h)| slot(h, Step::Index(i), held)).collect()),
        Value::Optional(x) => Value::Optional(Box::new(layer_by(by, x, order, held))),
        Value::Hopefully(x) => Value::Hopefully(Box::new(layer_by(by, x, order, held))),
        Value::Open(x, beside) => Value::Open(Box::new(layer_by(by, x, order, held)), *beside),
        Value::Union(arms) => {
            let arms: Vec<_> = arms.iter().map(|a| layer_by(by, a, order, held)).collect();
            join_all(&arms, order).unwrap_or(Value::Unknown)
        }
        Value::Object { on, inside } => Value::Object { on: on.clone(), inside: Held::new(layer_by(By::Object, &inside.open(), order, held)).hoped(inside.is_hoped()) },
        Value::Rec(r) => layer_by(by, &r.open(), order, held),
        t => t.clone(),
    }
}

/// Whether `t` holds no value.
fn is_flat<K: Kinds>(t: &Value<K>) -> bool {
    !nests_past(t, 0, 0)
}

/// Whether `t`, told `left` containers down of `most`, holds more.
fn nests_past<K: Kinds>(t: &Value<K>, left: usize, most: usize) -> bool {
    nests_past_by(By::Container, t, left, most)
}

fn nests_past_by<K: Kinds>(by: By, t: &Value<K>, left: usize, most: usize) -> bool {
    let held = |h: &Held<K>| left == 0 || nests_past(&h.open(), by.leaves(left, most), most);
    with_stack_headroom(|| match t {
        Value::HashWithKeys { keys, rest, .. } => keys.iter().any(|(_, h)| h.as_ref().is_some_and(held)) || rest.as_ref().is_some_and(|r| held(&r.value) || held(&r.key)),
        Value::Sequence(s) => s.slots().iter().any(held),
        Value::Optional(x) | Value::Hopefully(x) | Value::Open(x, _) => nests_past_by(by, x, left, most),
        Value::Union(arms) => arms.iter().any(|a| nests_past_by(by, a, left, most)),
        Value::Object { inside, .. } => nests_past_by(By::Object, &inside.open(), left, most),
        Value::Rec(r) => nests_past_by(by, &r.open(), left, most),
        _ => false,
    })
}

/// Whether nothing is known of a value that stands where `t`, told `left`
/// containers down of `most`, ends.
fn untold_at<K: Kinds>(t: &Value<K>, left: usize, most: usize) -> bool {
    untold_at_by(By::Container, t, left, most)
}

fn untold_at_by<K: Kinds>(by: By, t: &Value<K>, left: usize, most: usize) -> bool {
    let below = by.leaves(left, most);
    let held = |h: &Held<K>| untold_at(&h.open(), below, most);
    with_stack_headroom(|| match t {
        _ if left == 0 => says_nothing(t),
        Value::HashWithKeys { keys, rest, .. } => keys.iter().any(|(_, h)| h.as_ref().map_or(below == 0, held)) || rest.as_ref().is_some_and(|r| held(&r.value) || (!is_flat(&r.key.open()) && held(&r.key))),
        Value::Sequence(s) => s.slots().iter().any(held),
        Value::Optional(x) | Value::Hopefully(x) | Value::Open(x, _) => untold_at_by(by, x, left, most),
        Value::Union(arms) => arms.iter().any(|a| untold_at_by(by, a, left, most)),
        Value::Object { inside, .. } => untold_at_by(By::Object, &inside.open(), left, most),
        Value::Rec(r) => untold_at_by(by, &r.open(), left, most),
        _ => false,
    })
}

#[cfg(test)]
#[path = "nested_tests.rs"]
mod nested_tests;
