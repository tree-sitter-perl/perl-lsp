//! A value as a receiver: the classes a member access on it dispatches to,
//! the value each of them runs on, and whose keys it holds.
//!
//! A value says which classes it names; which of them exist, how a template
//! is specialised and what class registers a source are facts about
//! declarations, asked through [`ClassTable`], which the model implements.

use super::super::join::{match_template_pattern, substitute_type_params};
use super::super::{Kinds, Mark, ObjectOf, ParametricType, Value};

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
    /// The class registered as the source `moniker`, in `schema` when the
    /// value names one.
    fn source_class(&self, moniker: &str, schema: Option<&str>) -> Option<String>;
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

/// The classes a member access may dispatch on — one per value its
/// receiver may be, deduplicated in arm order. A union receiver has
/// several; nothing pins an empty one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReceiverClasses(Vec<String>, bool);

impl ReceiverClasses {
    /// Some path holds a value nothing names (an `X | …` receiver): the
    /// classes are possibilities, so none of them is THE class.
    pub fn is_open(&self) -> bool {
        self.1
    }

    pub fn mark_open(&mut self) {
        self.1 = true;
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, class: &str) -> bool {
        self.0.iter().any(|c| c == class)
    }

    /// The class, when the receiver can only be one. For a consumer whose
    /// answer IS one class (a frozen edge, an owner key); each caller says
    /// why at its call. A union has none.
    pub fn single(&self) -> Option<&str> {
        match self.0.as_slice() {
            [one] if !self.1 => Some(one),
            _ => None,
        }
    }

    /// The one class the receiver names, also when some path holds a
    /// value nothing names (`Foo|…`): a hope, for a feature that offers
    /// what the class would answer (an owner key, a rename's kind, a
    /// slot's subject). Never proof: a diagnostic asks [`Self::single`].
    pub fn hoped(&self) -> Option<&str> {
        match self.0.as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }

    pub fn push(&mut self, class: String) {
        if !self.contains(&class) {
            self.0.push(class);
        }
    }
}

impl FromIterator<String> for ReceiverClasses {
    fn from_iter<I: IntoIterator<Item = String>>(it: I) -> Self {
        let mut out = ReceiverClasses::default();
        for c in it {
            out.push(c);
        }
        out
    }
}

impl IntoIterator for ReceiverClasses {
    type Item = String;
    type IntoIter = std::vec::IntoIter<String>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<K: Kinds> ParametricType<K> {
    /// The spelling a full specialization of this template instance is
    /// declared under (`formatter<int, char>`): its arguments were made
    /// canonical where they were read (`canonical_template_spelling`).
    /// `None` for any other flavor, and for an instance with an argument
    /// that names no class, which no declaration can spell.
    fn specialization(&self) -> Option<String> {
        let ParametricType::Instance { base, args } = self else { return None };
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
        let ParametricType::Instance { base, .. } = self else { return Vec::new() };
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
    /// Where a member access on this one value looks, in the order it
    /// looks: a declared full specialization, the partial ones it matches,
    /// then the class it names. A row of a source looks in the class that
    /// registers it. Empty for a value that says no class.
    ///
    /// One arm of a receiver: a value that may be several is asked arm by
    /// arm ([`Self::receiver_arms`], [`Self::classes`]).
    pub fn dispatch_ladder(&self, table: &dyn ClassTable) -> Vec<DispatchTarget<K>> {
        let t = self.clone().into_invocant();
        let Some(t) = t.defined_part() else { return Vec::new() };
        let on_itself = |class: String| DispatchTarget { class, receiver: t.clone() };
        let mut out: Vec<DispatchTarget<K>> = Vec::new();
        match t.as_parametric() {
            // A moniker is no class until the table says which.
            Some(ParametricType::Row { moniker, schema }) => {
                return table.source_class(moniker, schema.as_deref()).map(on_itself).into_iter().collect();
            }
            Some(p) => {
                out.extend(p.specialization().filter(|s| table.declares(s)).map(on_itself));
                out.extend(p.partial_matches(table));
            }
            None => {}
        }
        out.extend(t.class_name().map(|c| on_itself(c.to_string())));
        let mut seen = crate::solver::HashSet::default();
        out.retain(|target| seen.insert(target.class.clone()));
        out
    }

    /// The class a member access on this one value dispatches to first.
    pub fn dispatch_class(&self, table: &dyn ClassTable) -> Option<String> {
        self.dispatch_ladder(table).into_iter().next().map(|t| t.class)
    }

    /// The classes a member access on this value may dispatch to, one per
    /// value it may be, and whether it may be one nothing names.
    pub fn classes(&self, table: &dyn ClassTable) -> ReceiverClasses {
        let t = self.clone().into_invocant();
        let mut classes: ReceiverClasses = t.receiver_arms().iter().filter_map(|arm| arm.dispatch_class(table)).collect();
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
            arms => arms.iter().find(|a| a.dispatch_class(table).as_deref() == Some(class)).cloned(),
        }
    }

    /// The class whose keys `->{key}` reads on this value and whose columns
    /// its verbs' arguments name: a row's own class, for a set of rows as
    /// for one (never a source's bare moniker), else the class it names.
    pub fn key_class(&self, table: &dyn ClassTable) -> Option<String> {
        match self.as_parametric() {
            Some(p @ ParametricType::ResultSet { .. }) => p.column_row()?.row_type::<K>().dispatch_class(table),
            Some(ParametricType::Row { .. }) => self.dispatch_class(table),
            Some(ParametricType::Instance { .. }) | None => self.class_name().map(str::to_string),
        }
    }

    /// Whether this value's verbs take arguments keyed by a row's columns
    /// (`$rs->search({ name => … })`).
    pub fn keys_by_columns(&self) -> bool {
        self.as_parametric().is_some_and(|p| p.column_row().is_some())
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
