//! A callable a value names: `'f'` and `[$dog, 'bark']` are run by the
//! function and the method they spell.

use super::super::{Kinds, Value};
use crate::solver::order::TypeOrder;

/// What a value that holds no callable of its own names.
pub enum Names<K: Kinds> {
    /// The text of a string.
    Spelled(String),
    /// A list of two: an object or a class, and the name of its method.
    MethodOf { on: Value<K>, method: Value<K> },
}

impl<K: Kinds> Value<K> {
    /// `opened`: a part of the list as a read of it gives it.
    pub fn names_callable(&self, order: &dyn TypeOrder, opened: &mut dyn FnMut(Value<K>) -> Value<K>) -> Option<Names<K>> {
        if let Some(text) = self.written_text() {
            return Some(Names::Spelled(text.to_string()));
        }
        let Value::Sequence(pair) = self.without_hope() else { return None };
        if !pair.is_exact() || pair.slots().len() != 2 {
            return None;
        }
        let (on, method) = (opened(self.element(0, order)?), opened(self.element(1, order)?));
        Some(Names::MethodOf { on: on.into_invocant(), method })
    }
}
