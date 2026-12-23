//! What a use, a guard or an expected type asks of a value.

use super::super::join::{fit, Fit};
use super::super::{Kinds, Value};
use crate::solver::graph::NeedRep;
use crate::solver::order::TypeOrder;

/// What a value says of being undef where it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undefness {
    /// It is undef.
    Undef,
    /// Some path leaves it undef.
    MayBeUndef,
    /// It was read where nothing proved a value present (`Hopefully`).
    MayBeMissing,
    /// Every value it may be is defined.
    Defined,
    /// Nothing is known: a path no type names may bring anything, undef
    /// included, whatever arms stand beside it.
    Unsaid,
}

/// What a value says of being an instance of a class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsA {
    /// Every value it may be is one.
    Always,
    /// No class it names is one. A type names the class a value has at
    /// least, so these are carried for a reader that knows what sits below.
    Never(Vec<String>),
    /// Some may be, or an ancestor nobody declares could make it so.
    Unsaid,
}

impl<K: Kinds> Value<K> {
    /// What the value says of being undef. The marks are read outermost
    /// first, as they are laid: absence over openness over an undef arm.
    pub fn undefness(&self) -> Undefness {
        match self {
            Value::Hopefully(_) => Undefness::MayBeMissing,
            Value::Undef => Undefness::Undef,
            Value::Optional(_) => Undefness::MayBeUndef,
            t if t.receiver_is_open() => Undefness::Unsaid,
            _ => Undefness::Defined,
        }
    }

    /// Whether the value is one value: known on every path, and not a choice
    /// of several.
    pub fn is_settled(&self) -> bool {
        !matches!(self, Value::Union(_) | Value::Open(_) | Value::Unknown)
    }

    /// Whether this is a value to offer where `expected` is taken: every
    /// defined arm the value is known to have fits it ([`fit`]), an object of
    /// a class or of one under it included. For ranking what a reader may
    /// mean, never for a warning: an undef arm and an open value's `…` are
    /// passed over, where a proof would stop at them.
    pub fn suits(&self, expected: &Value<K>, order: &dyn TypeOrder) -> bool {
        // An invocant and an object of its class are two arms to a join, and
        // one object to whoever passes it.
        let is_one = |arm: &Value<K>| {
            arm.class_name().is_some_and(|c| {
                expected.receiver_arms().iter().filter_map(Value::class_name).any(|e| order.isa(c, e))
            })
        };
        let arms = self.receiver_arms();
        expected.is_known()
            && !arms.is_empty()
            && arms.iter().all(|a| a.is_known() && (is_one(a) || fit(a, expected, order) == Fit::Yes))
    }

    /// Which kinds of reference the value's defined arms are, each once: how
    /// a `->` after it may go on. An object names none, whatever holds it.
    pub fn reference_kinds(&self) -> Vec<NeedRep> {
        let mut kinds = Vec::new();
        for arm in self.receiver_arms() {
            let kind = match arm {
                a if a.is_array_shaped() => NeedRep::Array,
                a if a.is_hash_shaped() => NeedRep::Hash,
                Value::CodeRef { .. } => NeedRep::Code,
                _ => continue,
            };
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds
    }

    /// Whether every arm of the value is an instance of `class`, or none is.
    /// An arm of a class above `class` may be either (a downcast), and so may
    /// one whose ancestry, or `class`'s own, runs past what `order` sees. An
    /// undef arm is no instance of anything.
    pub fn isa(&self, class: &str, order: &dyn TypeOrder) -> IsA {
        if !self.is_known() || self.receiver_is_open() {
            return IsA::Unsaid;
        }
        let mut apart = Vec::new();
        let mut under = 0;
        for arm in self.receiver_arms() {
            match arm.class_name() {
                Some(c) if order.isa(c, class) => under += 1,
                Some(c) if !order.isa(class, c) && order.ancestry_closed(c) && order.ancestry_closed(class) => apart.push(c.to_string()),
                _ => return IsA::Unsaid,
            }
        }
        match (under, apart.is_empty()) {
            (0, false) => IsA::Never(apart),
            (1.., true) if self.undefness() == Undefness::Defined => IsA::Always,
            _ => IsA::Unsaid,
        }
    }
}
