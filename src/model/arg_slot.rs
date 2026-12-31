//! The address of one argument of one callable: how a manifest, or the
//! language's own table, says which argument it speaks of.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::model::file_analysis::{ConfigSlot, SlotPlace};

/// One argument of one callable: the address every manifest that speaks of
/// an argument uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgSlot {
    /// The callable. A sub a module's `use` binds is `Sub` with the package
    /// the import names; a `Method` is the slot for every class that
    /// inherits it, decided where the call's receiver is typed.
    pub target: OverrideTarget,
    /// Which argument, the receiver left out.
    pub place: SlotPlace,
}

impl ArgSlot {
    /// The class and name of the method the slot is an argument of; `None`
    /// for a free sub's.
    pub fn method(&self) -> Option<(&str, &str)> {
        match &self.target {
            OverrideTarget::Method { class, name } => Some((class, name)),
            OverrideTarget::Sub { .. } => None,
        }
    }

    /// The slot as a place a load's config goes to.
    pub(crate) fn config(&self) -> Result<ConfigSlot, String> {
        match (self.method(), self.place) {
            (Some((class, method)), SlotPlace::FromStart(place)) => {
                Ok(ConfigSlot { class: class.into(), method: method.into(), place })
            }
            _ => Err(format!("a config goes to a `Method`'s parameter, counted `from_start`, not {self:?}")),
        }
    }

    /// A place that no argument is ever at says nothing.
    pub(crate) fn check(&self) -> Result<(), String> {
        match (self.place, &self.target) {
            (SlotPlace::Any(false), _) => Err(format!("`any: false` names no argument of {:?}", self.target)),
            (SlotPlace::NamesAfter(_), OverrideTarget::Method { .. }) => {
                Err(format!("`names_after` is for a keyword an import installs, not {:?}", self.target))
            }
            _ => Ok(()),
        }
    }
}

/// What an override or a manifest entry names. Its names are borrowed where
/// the language's own conventions write the entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverrideTarget {
    /// Method `name` defined on the package `class`. Match is by exact
    /// package name on the symbol — does NOT walk the inheritance chain
    /// (override the home class, not its callers).
    Method { class: Cow<'static, str>, name: Cow<'static, str> },
    /// Free-standing sub `name` in `package`. `package: None` matches
    /// top-level/script subs (symbols without an enclosing package).
    Sub {
        #[serde(default)]
        package: Option<Cow<'static, str>>,
        name: Cow<'static, str>,
    },
}

impl OverrideTarget {
    /// The class whose method the target is.
    pub fn class(&self) -> Option<&str> {
        match self {
            OverrideTarget::Method { class, .. } => Some(class),
            OverrideTarget::Sub { .. } => None,
        }
    }

    /// The callable's own name.
    pub fn name(&self) -> &str {
        let (OverrideTarget::Method { name, .. } | OverrideTarget::Sub { name, .. }) = self;
        name
    }
}
