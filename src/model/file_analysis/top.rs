//! The top of a value: what a reader that never goes into its slots reads.

use super::{EntryGives, HeldCallable, InferredType, OnClass, ReceiverClasses, Takes, UseVerdict, UsedAs};
use crate::solver::value::questions::receivers::ClassTable;
use crate::solver::value::questions::verdicts::{IsA, Undefness};
use crate::solver::order::TypeOrder;
use crate::model::witnesses::{BagType, UseNeeds};
use crate::solver::value::Mark;

/// A use of a value that its top decides.
#[derive(Clone, Copy)]
pub enum ValueUse<'a> {
    Reference(UseNeeds),
    Declared(&'a BagType),
}

/// An answer asked for its top alone (`Reads::Top`): the classes it
/// dispatches on, its rep, whether it is undef. No write to one of its keys was taken, so
/// no slot can be read here: a reader that needs one asks
/// for the slot (`Reads::Under`), or for the value whole. `N` reads of a
/// table of `N` keys cost `N`, where `N` whole reads cost each key each time.
#[derive(Debug, Clone)]
pub struct Top(InferredType);

impl Top {
    pub(super) fn of(t: InferredType) -> Top {
        Top(t)
    }

    pub fn is_known(&self) -> bool {
        self.0.is_known()
    }

    pub fn is_undef(&self) -> bool {
        self.0.is_undef()
    }

    pub fn may_be_undef(&self) -> bool {
        self.0.may_be_undef()
    }

    pub fn undefness(&self) -> Undefness {
        self.0.undefness()
    }

    /// Whether the value is a method's own invocant, in some arm.
    pub fn is_invocant(&self) -> bool {
        self.0.receiver_arms().iter().any(|a| matches!(a, InferredType::FirstParam { .. }))
    }

    pub fn class_name(&self) -> Option<&str> {
        self.0.class_name()
    }

    pub fn class_name_lenient(&self) -> Option<&str> {
        self.0.class_name_lenient()
    }

    pub fn classes(&self, table: &dyn ClassTable) -> ReceiverClasses {
        self.0.classes(table)
    }

    pub fn dispatch_class(&self, table: &dyn ClassTable) -> Option<String> {
        self.0.dispatch_class(table)
    }

    /// (`Value::dispatch_classes`)
    pub fn dispatch_classes(&self, table: &dyn ClassTable) -> Option<Vec<String>> {
        self.0.dispatch_classes(table)
    }

    /// The classes a member access on a template instance looks in, in
    /// order; empty for any other value.
    pub fn template_classes(&self, table: &dyn ClassTable) -> Vec<String> {
        match self.0.is_template_instance() {
            true => self.0.dispatch_ladder(table).into_iter().map(|on| on.class).collect(),
            false => Vec::new(),
        }
    }

    pub fn marks(&self) -> &[Mark] {
        self.0.marks()
    }

    pub fn held_callable(&self) -> Option<HeldCallable<'_>> {
        self.0.held_callable()
    }

    pub fn isa(&self, class: &str, order: &dyn TypeOrder) -> IsA {
        self.0.isa(class, order)
    }

    /// The top of the value the file `held` writes at `at`, without that file
    /// being read back (`ReducerRegistry::written_in`).
    pub fn written_in(held: &std::sync::Arc<super::CachedModule>, at: super::Span, index: &dyn super::CrossFileLookup) -> Option<Top> {
        use crate::model::witnesses::Reads;
        Self::written_in_reading(held, at, index, Reads::Top)
    }

    /// `written_in` as far as what the value is goes (`Reads::Kind`), which
    /// is what a receiver's classes are read from: none of the writes to its
    /// parts is followed.
    pub fn kind_written_in(held: &std::sync::Arc<super::CachedModule>, at: super::Span, index: &dyn super::CrossFileLookup) -> Option<Top> {
        Self::written_in_reading(held, at, index, crate::model::witnesses::Reads::Kind)
    }

    fn written_in_reading(held: &std::sync::Arc<super::CachedModule>, at: super::Span, index: &dyn super::CrossFileLookup, reads: crate::model::witnesses::Reads) -> Option<Top> {
        use crate::model::witnesses::{ReducedValue, ReducerRegistry};
        match ReducerRegistry::with_defaults().written_in(held, at, &held.analysis.bag_context(Some(index)), reads) {
            ReducedValue::Type(t) => Some(Top::of(t)),
            ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// (`Value::exact_class`)
    pub fn exact_class(&self) -> Option<&str> {
        self.0.exact_class()
    }

    /// The one class every value this may be is of, or is below.
    pub fn one_class(&self, table: &dyn ClassTable) -> Option<OnClass> {
        if let Some(class) = self.exact_class() {
            return Some(OnClass { class: class.into(), exact: true });
        }
        let classes = self.0.classes(table);
        let mut each = classes.each_value();
        let (Some([class]), None, false) = (each.next(), each.next(), classes.is_open()) else { return None };
        Some(OnClass { class: class.as_str().into(), exact: false })
    }

    /// Whether an argument whose syntax gives `gives` fills one place of the
    /// call for sure. A sub that may answer undef may as well give no value
    /// there: a bare `return` does.
    pub fn fills_one_place(&self, gives: EntryGives) -> bool {
        gives.is_one() || self.0.gives(gives).is_one() && !self.0.may_be_undef()
    }

    /// The arms the use dies on ([`InferredType::where_it_dies`]).
    pub(super) fn where_it_dies(&self, used: UsedAs) -> UseVerdict {
        self.0.where_it_dies(used)
    }

    /// What becomes of it where it is used so: it dies where every value it
    /// may be does, undef among them. Nothing is claimed of a value nothing
    /// types, nor of one no run reaches. A method call is
    /// `FileAnalysis::method_called_on`'s, which reads more than the top.
    pub fn used_as(&self, by: ValueUse, order: &dyn TypeOrder, apart: &dyn Fn(&str, &str) -> bool) -> UseVerdict {
        let dies = !self.0.is_never()
            && self.0.is_known()
            && !self.0.receiver_is_open()
            && match by {
                ValueUse::Reference(needs) => self.0.takes(UsedAs::Reference(needs)) == Takes::Dies,
                ValueUse::Declared(bound) => self.0.is_refused(bound.handed_on(), order, apart),
            };
        match by {
            _ if dies => UseVerdict::Dies(Vec::new()),
            ValueUse::Reference(needs) => match self.0.where_it_dies(UsedAs::Reference(needs)) {
                UseVerdict::Dies(arms) => UseVerdict::MayDie(arms),
                other => other,
            },
            ValueUse::Declared(_) => UseVerdict::Takes,
        }
    }

    /// No run gives this value: the types rule the code out.
    pub fn is_never(&self) -> bool {
        self.0.is_never()
    }

    /// Every string the value may be; none where one of them is not known.
    pub fn texts(&self) -> Vec<String> {
        self.0.texts().unwrap_or_default().into_iter().map(str::to_string).collect()
    }

    pub fn is_never_exactly(&self, class: &str, order: &dyn TypeOrder) -> bool {
        self.0.is_never_exactly(class, order)
    }
}
