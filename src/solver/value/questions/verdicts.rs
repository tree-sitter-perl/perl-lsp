//! What a use, a guard or an expected type asks of a value.

use super::super::fit::{fit, Fit};
use super::super::{Kinds, Value};
use crate::solver::graph::{Hop, NeedRep};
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsA {
    /// Every value it may be is one.
    Always,
    /// No value it may be is one.
    Never,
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
        !matches!(self, Value::Union(_) | Value::Open(_, _) | Value::Unknown)
    }

    /// Whether this is a value to offer where `expected` is taken: every
    /// defined arm the value is known to have fits it ([`fit`]), an object of
    /// a class or of one under it included. For ranking what a reader may
    /// mean, never for a warning: an undef arm and an open value's `…` are
    /// passed over, where a proof would stop at them.
    pub fn suits(&self, expected: &Value<K>, order: &dyn TypeOrder) -> bool {
        // As a bound an open value takes anything, which ranks nothing.
        let expected = match expected.without_hope() {
            Value::Open(known, _) => known,
            e => e,
        };
        // An invocant and an object of its class are two arms to a join, and
        // one object to whoever passes it.
        let is_one = |arm: &Value<K>| {
            let told: Vec<_> = arm.facts().iter().filter_map(Value::class_name).map(|c| order.ancestry(c)).collect();
            let is = |e: &Value<K>| e.is_object() && e.facts().iter().filter_map(Value::class_name).all(|e| told.iter().any(|c| c.isa(e)));
            expected.receiver_arms().iter().any(is)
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
        let above = std::cell::LazyCell::new(|| order.ancestry(class));
        let of_class = |fact: &Value<K>| match fact.class_name() {
            None => IsA::Unsaid,
            Some(c) if order.ancestry(c).isa(class) => IsA::Always,
            Some(c) if above.isa(c) || !order.ancestry_closed(c) || !order.ancestry_closed(class) => IsA::Unsaid,
            Some(_) => IsA::Never,
        };
        // An object of several classes at once is one of `class` where any of
        // them is.
        let arm = |arm: &Value<K>| {
            let mut of = arm.facts().iter().map(of_class);
            let first = of.next().unwrap_or(IsA::Unsaid);
            of.fold(first, |a, b| match (a, b) {
                (IsA::Always, _) | (_, IsA::Always) => IsA::Always,
                (IsA::Never, IsA::Never) => IsA::Never,
                _ => IsA::Unsaid,
            })
        };
        let mut verdicts = self.receiver_arms().into_iter().map(arm);
        match verdicts.next() {
            Some(IsA::Always) if self.undefness() != Undefness::Defined => IsA::Unsaid,
            Some(first) if verdicts.all(|v| v == first) => first,
            _ => IsA::Unsaid,
        }
    }

    /// Whether a call that passes this to a parameter declared `bound` is
    /// refused, whichever of its values it is. Nothing is claimed of what a
    /// language may convert (a scalar to a scalar, null to one, an object to a
    /// string) or of what may be a callable (a string, a list, an object).
    /// `apart` says no object is of both classes.
    pub fn is_refused(&self, bound: &Value<K>, order: &dyn TypeOrder, apart: &dyn Fn(&str, &str) -> bool) -> bool {
        if !self.is_known() || self.is_never() || self.receiver_is_open() || !bound.is_known() || bound.receiver_is_open() {
            return false;
        }
        let scalar = |t: &Value<K>| t.is_string() || matches!(t, Value::Numeric | Value::Bool);
        let code = |t: &Value<K>| matches!(t, Value::CodeRef { .. });
        let class_apart = |a: &Value<K>, b: &Value<K>| {
            a.facts().iter().filter_map(Value::class_name).any(|a| b.facts().iter().filter_map(Value::class_name).any(|b| apart(a, b)))
        };
        let refuses = |a: &Value<K>, b: &Value<K>| match (a.without_hope(), b.without_hope()) {
            (a, b) if scalar(a) && scalar(b) || a.is_object() && b.is_string() => false,
            (a, b) if code(a) || code(b) && !matches!(a, Value::Numeric | Value::Bool) => false,
            (a, b) if a.is_object() && b.is_object() && a.exact_class().is_none() => class_apart(a, b),
            (a, b) => fit(a, b, order) == Fit::No,
        };
        let takes = bound.receiver_arms();
        let null_refused = || !bound.may_be_undef() && !takes.iter().any(|b| scalar(b.without_hope()));
        (!self.may_be_undef() || null_refused()) && self.receiver_arms().iter().all(|a| takes.iter().all(|b| refuses(a, b)))
    }

    /// Whether no arm of the value can be an object of `class` itself: an
    /// arm's own class is the one it names or one below it, so `class` must
    /// be neither. The other way is never proved: no value says which class
    /// below its own an object is of.
    pub fn is_never_exactly(&self, class: &str, order: &dyn TypeOrder) -> bool {
        let arms = self.receiver_arms();
        self.is_known()
            && !self.receiver_is_open()
            && !arms.is_empty()
            && order.ancestry_closed(class)
            && {
                let above = order.ancestry(class);
                arms.iter().all(|a| a.facts().iter().any(|f| f.class_name().is_some_and(|c| !above.isa(c))))
            }
    }
}

impl<K: Kinds> Value<K> {
    /// Whether a write through `hops` lands in a slot no other index reads:
    /// every list on the way holds the element at a place of its own.
    pub fn has_slot_of_its_own(&self, hops: &[Hop]) -> bool {
        let Some((first, rest)) = hops.split_first() else { return true };
        match self {
            Value::Optional(t) | Value::Open(t, _) | Value::Hopefully(t) => t.has_slot_of_its_own(hops),
            Value::Branded { base, .. } => base.has_slot_of_its_own(hops),
            Value::Union(arms) => arms.iter().all(|a| a.has_slot_of_its_own(hops)),
            Value::Sequence(seq) => match first {
                Hop::Index(i) => usize::try_from(*i).is_ok_and(|i| match seq.prefix().get(i) {
                    Some(h) => h.term().has_slot_of_its_own(rest),
                    None => seq.is_exact() && i == seq.prefix().len(),
                }),
                _ => true,
            },
            Value::HashWithKeys { keys, .. } => match first {
                Hop::Hash(k) => keys.held(k).and_then(Option::as_ref).is_none_or(|h| h.term().has_slot_of_its_own(rest)),
                _ => true,
            },
            Value::ArrayRef => !matches!(first, Hop::Index(_)),
            _ => true,
        }
    }
}
