//! What a stated type leaves out of the value it is of, and that value's own
//! account of it (`docs/adr/declared-bounds.md` §"Declared returns").

use super::super::fit::{fit, Fit};
use super::super::join::join_all;
use super::super::*;
use crate::solver::order::TypeOrder;

/// Who can say what a stated type leaves out.
pub trait TakesArguments {
    /// Whether the class takes type arguments; `None` where only another
    /// file could say.
    fn takes_arguments(&self, class: &str) -> Option<bool>;
}

/// Who can also read an object's part of it.
pub trait FillsIn<K: Kinds>: TakesArguments {
    /// The object as one of `class`, under the type arguments it is one with.
    fn seen_as(&mut self, object: Value<K>, class: &str) -> Option<Value<K>>;

    /// The unknown stands for the answer being filled in, or one it is read
    /// for.
    fn comes_round(&self, unknown: u32) -> bool;
}

/// What filling in gives.
pub enum FilledIn<K: Kinds> {
    /// The type, nothing of it still to come.
    Settled(Value<K>),
    /// This is what the value gives, and nothing says yet what it adds.
    Waits(Value<K>),
}

/// What one of the values a type allows leaves out.
enum LeftOut<'v> {
    Nothing,
    /// What the list or map holds.
    Contents,
    /// The type arguments of the class.
    Arguments(&'v str),
    /// Nothing says yet what it is, or whether its class takes any.
    Untold,
}

fn left_out<'v, K: Kinds>(d: &'v Value<K>, by: &dyn TakesArguments) -> LeftOut<'v> {
    match d.without_hope() {
        Value::HashRef | Value::ArrayRef => LeftOut::Contents,
        Value::Pending { .. } => LeftOut::Untold,
        d => match d.class_name().filter(|_| d.type_arguments().is_empty()) {
            Some(class) => match by.takes_arguments(class) {
                Some(true) => LeftOut::Arguments(class),
                Some(false) => LeftOut::Nothing,
                None => LeftOut::Untold,
            },
            None => LeftOut::Nothing,
        },
    }
}

impl<K: Kinds> Value<K> {
    /// Whether a value could say more than this type does.
    pub fn leaves_out(&self, by: &dyn TakesArguments) -> bool {
        self.receiver_arms().iter().any(|d| !matches!(left_out(d, by), LeftOut::Nothing))
    }

    /// This type, what it leaves out read off `gives`, a value of it. A value
    /// part of which nothing types may be anything, so it adds nothing.
    pub fn filled_in(self, gives: &Value<K>, order: &dyn TypeOrder, by: &mut dyn FillsIn<K>) -> FilledIn<K> {
        let adds = |a: &&Value<K>| a.is_pending() || a.is_object() || a.is_hash_shaped() || a.is_array_shaped();
        // An answer that comes back round to this one adds nothing to it.
        let round = |a: &Value<K>| matches!(a.without_hope(), Value::Pending { pass } if by.comes_round(*pass));
        let straight: Vec<Value<K>> = gives.receiver_arms().iter().filter(|a| !round(a)).filter(|a| adds(&a.without_hope())).cloned().collect();
        if gives.receiver_is_open() || straight.is_empty() || !self.leaves_out(by) {
            return FilledIn::Settled(self);
        }
        let untold = self.receiver_arms().iter().any(|d| matches!(left_out(d, by), LeftOut::Untold));
        if untold || straight.iter().any(|a| a.without_hope().is_pending()) {
            return FilledIn::Waits(join_all(&straight, order).unwrap_or(Value::Unknown));
        }
        let mut more: Vec<(Value<K>, Value<K>)> = Vec::new();
        for d in self.receiver_arms() {
            let filled = match left_out(d, by) {
                LeftOut::Nothing | LeftOut::Untold => None,
                LeftOut::Contents => contents(&straight, order),
                LeftOut::Arguments(class) => arguments(&straight, d, class, order, by),
            };
            more.extend(filled.map(|f| (d.clone(), f)));
        }
        FilledIn::Settled(self.with_arms(order, &|d| more.iter().find(|(of, _)| of == d).map(|(_, f)| f.clone())))
    }

    /// This, each value it may be as `f` gives it, where it gives one.
    fn with_arms(self, order: &dyn TypeOrder, f: &dyn Fn(&Value<K>) -> Option<Value<K>>) -> Value<K> {
        match self {
            Value::Hopefully(inner) => Value::hoped(inner.with_arms(order, f)),
            Value::Optional(inner) => inner.with_arms(order, f).or_undef(),
            Value::Open(known, by) => Value::with_beside(known.with_arms(order, f), by, Value::Unknown, order),
            Value::Union(_) => {
                let arms: Vec<Value<K>> = self.receiver_arms().iter().map(|d| f(d).unwrap_or_else(|| d.clone())).collect();
                join_all(&arms, order).unwrap_or(Value::Unknown)
            }
            d => f(&d).unwrap_or(d),
        }
    }
}

/// The lists and maps of `gives`, joined; `None` where one of them says
/// nothing of what it holds, or none holds anything.
fn contents<K: Kinds>(gives: &[Value<K>], order: &dyn TypeOrder) -> Option<Value<K>> {
    let held: Vec<Value<K>> = gives.iter().filter(|a| a.is_hash_shaped() || a.is_array_shaped()).cloned().collect();
    let told = held.iter().all(|t| !matches!(t, Value::HashRef | Value::ArrayRef));
    (told && !held.iter().all(Value::holds_no_entry)).then(|| join_all(&held, order)).flatten()
}

/// The object of `class`, the class of `d`, under the type arguments those of
/// `gives` are one with; `None` where one of them says none.
fn arguments<K: Kinds>(gives: &[Value<K>], d: &Value<K>, class: &str, order: &dyn TypeOrder, by: &mut dyn FillsIn<K>) -> Option<Value<K>> {
    let mut seen = Vec::new();
    for a in gives.iter().filter(|a| a.is_object()) {
        match by.seen_as(a.clone(), class) {
            Some(t) if t.type_arguments().iter().any(Value::is_known) => seen.push(t),
            None if fit(a, d, order) == Fit::No => {}
            _ => return None,
        }
    }
    join_all(&seen, order)
}
