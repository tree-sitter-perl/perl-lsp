//! A value as a receiver: the classes a member access on it dispatches to,
//! the value each of them runs on, and whose keys it holds.
//!
//! A value says which classes it names; which of them exist, how a template
//! is specialised and what class registers a source are facts about
//! declarations, asked through [`ClassTable`], which the model implements.

use super::super::join::{match_template_pattern, substitute_type_params};
use super::super::{Kinds, ListForm, Mark, ObjectOf, ParametricType, Value};

/// What dispatch asks of the classes in reach.
pub trait ClassTable {
    /// Whether a class of exactly this name is declared.
    fn declares(&self, class: &str) -> bool;
    /// The partial specializations of the template `base`: each one's
    /// spelling (`formatter<vector<T>>`) and its own parameters, in order.
    fn partial_specs(&self, base: &str) -> Vec<(String, Vec<String>)>;
    /// The parameters `class` declares, in order; none for a class that is
    /// no template.
    fn template_params(&self, class: &str) -> Vec<String>;
}

/// An object of `class`, or of one below it.
pub fn object_of<K: Kinds>(class: impl Into<String>) -> Value<K> {
    Value::ClassName(ObjectOf::or_below(class))
}

/// One class a member access on a value looks in, and the value a member
/// found there runs on: the receiver itself, or for a partial
/// specialization the receiver rebound to the parameters that
/// specialization declares (`formatter<vector<int>>` on
/// `formatter<vector<T>>` binds `T` to `int`).
#[derive(Debug, Clone, PartialEq)]
pub struct DispatchTarget<K: Kinds> {
    pub class: String,
    pub receiver: Value<K>,
}

impl<K: Kinds> DispatchTarget<K> {
    /// `class` asked by name, no value in hand: its member runs on an
    /// object of it.
    pub fn named(class: &str) -> Self {
        DispatchTarget { class: class.to_string(), receiver: object_of(class) }
    }

    /// The type `declared` that this class gives a stored member, read on
    /// this receiver: the class's own parameters stand for the receiver's
    /// arguments.
    pub fn member_value(&self, declared: Value<K>, table: &dyn ClassTable) -> Value<K> {
        let params = table.template_params(&self.class);
        match &self.receiver {
            Value::Parametric(ParametricType::Instance { args, .. }) if !params.is_empty() => {
                substitute_type_params(&declared, &params, args)
            }
            _ => declared,
        }
    }
}

/// The classes a member access may dispatch on: for each value its receiver
/// may be, in arm order, the classes that value is of. A union receiver has
/// several values, and one that is several classes at once (`A&B`) has
/// several classes; nothing pins an empty one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReceiverClasses {
    values: Vec<Vec<String>>,
    /// Which of `values` are the class a constructor was called on, put in
    /// beside an answer nothing types the rest of (`ObjectOf::supposed`).
    supposed: Vec<usize>,
    open: bool,
}

impl ReceiverClasses {
    /// Some path holds a value nothing names (an `X | …` receiver): the
    /// classes are possibilities, so none of them is THE class.
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn mark_open(&mut self) {
        self.open = true;
    }

    /// Every class a member may be found in, each once, whichever value is
    /// of it: where to look. What every value must satisfy (a missing
    /// method, a member all of them offer) is asked of [`Self::each_value`].
    pub fn anywhere(&self) -> impl Iterator<Item = &str> {
        let named = |i: usize| self.values[i].iter().map(String::as_str);
        (0..self.values.len()).flat_map(move |i| named(i).filter(move |c| !(0..i).flat_map(named).any(|before| before == *c)))
    }

    /// The classes of each value the receiver may be, all of which that value
    /// is: a member any of them has is one the value has.
    pub fn each_value(&self) -> impl Iterator<Item = &[String]> {
        self.values.iter().map(Vec::as_slice)
    }

    /// The values that die where only a class `lacks` nothing of lives on: a
    /// union receiver's own, each for itself. Beside a supposed class the
    /// rest is unknown and any value may be the object made, so one that does
    /// not lack it speaks for all, and a supposed one is never reported (Lean
    /// `HalfKnown.lean`, `warn_no_more`).
    pub fn values_that_lack(&self, lacks: impl Fn(&[String]) -> bool) -> Vec<&[String]> {
        let lacking: Vec<usize> = (0..self.values.len()).filter(|i| lacks(&self.values[*i])).collect();
        if !self.supposed.is_empty() && lacking.len() < self.values.len() {
            return Vec::new();
        }
        lacking.into_iter().filter(|i| !self.supposed.contains(i)).map(|i| self.values[i].as_slice()).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn contains(&self, class: &str) -> bool {
        self.values.iter().flatten().any(|c| c == class)
    }

    /// Whether the receiver is one value for sure, of one class or of several
    /// at once.
    pub fn is_one_value(&self) -> bool {
        self.values.len() == 1 && !self.open
    }

    /// The class, when the receiver can only be one. For a consumer whose
    /// answer IS one class (a frozen edge, an owner key); each caller says
    /// why at its call. A union has none.
    pub fn single(&self) -> Option<&str> {
        self.hoped().filter(|_| !self.open)
    }

    /// The one class the receiver names, also when some path holds a
    /// value nothing names (`Foo|…`): a hope, for a feature that offers
    /// what the class would answer (an owner key, a rename's kind, a
    /// slot's subject). Never proof: a diagnostic asks [`Self::single`].
    pub fn hoped(&self) -> Option<&str> {
        match self.values.as_slice() {
            [one] => match one.as_slice() {
                [class] => Some(class),
                _ => None,
            },
            _ => None,
        }
    }

    /// One more value the receiver may be, of all of `classes`; one of none
    /// adds nothing.
    pub fn push(&mut self, classes: Vec<String>) {
        if classes.is_empty() {
            return;
        }
        match self.values.iter().position(|held| *held == classes) {
            Some(held) => self.supposed.retain(|i| *i != held),
            None => self.values.push(classes),
        }
    }

    fn push_supposed(&mut self, classes: Vec<String>) {
        if !classes.is_empty() && !self.values.contains(&classes) {
            self.supposed.push(self.values.len());
            self.values.push(classes);
        }
    }
}

/// One value per class.
impl FromIterator<String> for ReceiverClasses {
    fn from_iter<I: IntoIterator<Item = String>>(it: I) -> Self {
        let mut out = ReceiverClasses::default();
        for c in it {
            out.push(vec![c]);
        }
        out
    }
}

impl<K: Kinds> ParametricType<K> {
    /// The spelling a full specialization of this template instance is
    /// declared under (`formatter<int, char>`): its arguments were made
    /// canonical where they were read (`canonical_template_spelling`).
    /// `None` where an argument names no class, which no declaration can
    /// spell.
    fn specialization(&self) -> Option<String> {
        let ParametricType::Instance { base, args } = self;
        let args: Option<Vec<String>> = args
            .iter()
            .map(|a| match a {
                Value::ClassName(n) => Some(n.class.clone()),
                Value::Parametric(p) => p.specialization(),
                _ => None,
            })
            .collect();
        Some(format!("{base}<{}>", args?.join(", ")))
    }

    /// The partial specializations this instance matches, the most literal
    /// first (then by spelling), each with the instance rebound to it.
    fn partial_matches(&self, table: &dyn ClassTable) -> Vec<DispatchTarget<K>> {
        let ParametricType::Instance { base, .. } = self;
        let mut found: Vec<(u32, DispatchTarget<K>)> = table
            .partial_specs(base)
            .into_iter()
            .filter_map(|(spec, params)| {
                let pattern = ParametricType::instance_from_spelling(&spec)?;
                let (args, score) = match_template_pattern(&pattern, &params, self)?;
                let receiver = Value::Parametric(ParametricType::Instance { base: spec.clone(), args });
                Some((score, DispatchTarget { class: spec, receiver }))
            })
            .collect();
        found.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.class.cmp(&y.class)));
        found.into_iter().map(|(_, t)| t).collect()
    }
}

impl<K: Kinds> Value<K> {
    /// The class every value this may be is of, with no class below it left
    /// open: `Point->new`, but not what `isa('Point')` proved.
    pub fn exact_class(&self) -> Option<&str> {
        match self {
            Value::ClassName(of) if of.exact => Some(&of.class),
            Value::Object { on, .. } | Value::Branded { base: on, .. } => on.exact_class(),
            _ => None,
        }
    }

    /// Whether a method call dies on every value this may be. A string may
    /// name a class, and a hash known only by its reads (`$x->{k}`) may be an
    /// object: only one written whole is known to be unblessed.
    pub fn takes_no_method(&self) -> bool {
        self.receiver_arms().iter().all(|arm| {
            matches!(arm, Value::Undef | Value::Numeric | Value::HashWithKeys { form: ListForm::Ref, rest: None, .. })
        })
    }

    /// Where a member access on this one value looks, in the order it
    /// looks: a declared full specialization, the partial ones it matches,
    /// then the class it names. Empty for a value that says no class.
    ///
    /// One arm of a receiver: a value that may be several is asked arm by
    /// arm ([`Self::receiver_arms`], [`Self::classes`]). One that is several
    /// classes at once looks where each of them does, a member found there
    /// running on what it is of that class.
    pub fn dispatch_ladder(&self, table: &dyn ClassTable) -> Vec<DispatchTarget<K>> {
        let t = self.clone().into_invocant();
        let Some(t) = t.defined_part() else { return Vec::new() };
        if let Value::AllOf(facts) = t {
            return facts.iter().flat_map(|f| f.dispatch_ladder(table)).collect();
        }
        let on_itself = |class: String| DispatchTarget { class, receiver: t.clone() };
        let mut out: Vec<DispatchTarget<K>> = Vec::new();
        if let Some(p) = t.as_parametric() {
            out.extend(p.specialization().filter(|s| table.declares(s)).map(on_itself));
            out.extend(p.partial_matches(table));
        }
        out.extend(t.class_name().map(|c| on_itself(c.to_string())));
        let mut seen = crate::solver::HashSet::default();
        out.retain(|target| seen.insert(target.class.clone()));
        out
    }

    /// The class a member access on this one value dispatches to first; none
    /// where it is of several at once, as no one of them is where it runs.
    pub fn dispatch_class(&self, table: &dyn ClassTable) -> Option<String> {
        self.dispatch_classes(table).and_then(|classes| <[String; 1]>::try_from(classes).ok()).map(|[class]| class)
    }

    /// [`Self::dispatch_class`] of each class this one value is of at once.
    pub fn dispatch_classes(&self, table: &dyn ClassTable) -> Option<Vec<String>> {
        let t = self.clone().into_invocant();
        let first = |f: &Value<K>| f.dispatch_ladder(table).into_iter().next().map(|t| t.class);
        t.defined_part()?.facts().iter().map(first).collect()
    }

    /// The classes a member access on this value may dispatch to, one per
    /// value it may be, and whether it may be one nothing names.
    pub fn classes(&self, table: &dyn ClassTable) -> ReceiverClasses {
        let t = self.clone().into_invocant();
        let mut classes = ReceiverClasses::default();
        for arm in t.receiver_arms() {
            let Some(of) = arm.dispatch_classes(table) else { continue };
            match arm.object_of().is_some_and(|of| of.supposed) {
                true => classes.push_supposed(of),
                false => classes.push(of),
            }
        }
        if t.dispatches_open() {
            classes.mark_open();
        }
        classes
    }

    /// Whether this receiver says nothing of its class: no value it may be
    /// names one, and one may be untyped. Only then does a sub's receiver
    /// dispatch on the enclosing class; one a guard proves an array is an
    /// array.
    pub fn leaves_class_unsaid(&self, table: &dyn ClassTable) -> bool {
        self.receiver_is_open() && self.classes(table).is_empty()
    }

    /// The value this receiver is where a call on it runs in `class`: its
    /// only arm, else the arm that dispatches there.
    pub fn arm_in(&self, class: &str, table: &dyn ClassTable) -> Option<Value<K>> {
        let t = self.clone().into_invocant();
        match t.receiver_arms() {
            [one] => Some(one.clone()),
            arms => arms.iter().find(|a| a.dispatch_classes(table).is_some_and(|of| of.iter().any(|c| c == class))).cloned(),
        }
    }

    /// This value for a reader that will ask its class by name with no
    /// table in hand: a parametric value that dispatches to another class
    /// than it names (a specialization, a source's row) is an object of
    /// that class; any other value is itself, an instance its primary
    /// answers with its arguments kept.
    pub fn named_by_dispatch(self, table: &dyn ClassTable) -> Value<K> {
        if self.as_parametric().is_none() {
            return self;
        }
        match self.dispatch_class(table) {
            Some(class) if self.class_name() != Some(class.as_str()) => object_of(class),
            _ => self,
        }
    }

    /// The template instance `spelling` writes (`Box<Widget>`); `None`
    /// where it writes none.
    pub fn instance_spelled(spelling: &str) -> Option<Value<K>> {
        ParametricType::instance_from_spelling(spelling).map(Value::Parametric)
    }

    /// Whether this is an instance of a template, whose specializations and
    /// primary may each define a member of it.
    pub fn is_template_instance(&self) -> bool {
        matches!(self.as_parametric(), Some(ParametricType::Instance { .. }))
    }

    /// This value with `marks` laid on it ([`Value::branded`]).
    pub fn marked(self, marks: Vec<Mark>) -> Value<K> {
        Value::branded(self, marks)
    }
}

#[cfg(test)]
#[path = "receivers_tests.rs"]
mod receivers_tests;
