//! The top of a value: what a reader that never goes into its slots reads.

use super::{HeldCallable, InferredType, ReceiverClasses};
use crate::solver::value::questions::receivers::ClassTable;
use crate::solver::value::questions::verdicts::{IsA, Undefness};
use crate::solver::order::TypeOrder;
use crate::solver::value::Mark;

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
