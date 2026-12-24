//! What a use, a guard or an expected type asks of a value.

use super::super::{Kinds, Value};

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
}
