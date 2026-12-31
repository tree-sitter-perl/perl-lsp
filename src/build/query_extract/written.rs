//! A type as the code writes it, before its site is known: what a pack's
//! `annot_type` reads out of a spelling.

#[cfg(any(test, feature = "php"))]
use super::vocab::RelativeClass;
use crate::model::file_analysis::TypeOrder;
use crate::model::witnesses::{StatedReturn, StatedType};

#[cfg(any(test, feature = "php"))]
mod composed;
#[cfg(any(test, feature = "php"))]
use composed::Composed;
#[cfg(any(test, feature = "php"))]
pub use composed::{ArrayKeys, Choice, PickedAt, Subject};

/// What a written type says. Class names stand as spelled, and a class named
/// by where it is written (php's `self`) stands open: [`WrittenType::at`]
/// closes both.
#[derive(Debug, Clone, PartialEq)]
pub enum WrittenType {
    Says(StatedType),
    /// A type a language spells out of others, or by where it stands.
    #[cfg(any(test, feature = "php"))]
    Composed(Composed),
}

/// Where a type is written.
pub trait WrittenAt {
    /// `t`, each class it spells named as the code there names it.
    fn resolve(&self, t: StatedType) -> StatedType;
    /// The class a relative word names, written in the class `home`.
    #[cfg(any(test, feature = "php"))]
    fn relative(&self, rel: RelativeClass, home: &str) -> Option<String>;
    /// What a call of the callable declaring it says of its type parameter
    /// `name`; nothing where it is no callable's own.
    #[cfg(any(test, feature = "php"))]
    fn picks(&self, name: &str) -> Vec<crate::model::witnesses::ReturnExpr>;
    /// Whether a call of that callable counts its object among what it is
    /// passed (`ArgCount::with_object`).
    #[cfg(any(test, feature = "php"))]
    fn on_an_object(&self) -> bool;
    /// What a call of that callable gives its parameter `name`.
    #[cfg(any(test, feature = "php"))]
    fn given(&self, name: &str) -> Option<crate::model::witnesses::ReturnExpr>;
}

impl WrittenType {
    /// Whether where it is written decides a class of it.
    pub fn is_relative(&self) -> bool {
        match self {
            WrittenType::Says(_) => false,
            #[cfg(any(test, feature = "php"))]
            WrittenType::Composed(of) => of.is_relative(),
        }
    }

    /// What a callable of this type is called with, in order; nothing where
    /// it does not say.
    #[cfg(any(test, feature = "php"))]
    pub fn hands(&self) -> Vec<WrittenType> {
        match self {
            WrittenType::Says(_) => Vec::new(),
            WrittenType::Composed(of) => of.hands(),
        }
    }

    /// The type, where the spelling alone says it.
    pub fn stated(self) -> Option<StatedType> {
        match self {
            WrittenType::Says(t) => Some(t),
            #[cfg(any(test, feature = "php"))]
            WrittenType::Composed(_) => None,
        }
    }

    /// What a callable declaring it at `site`, in the class `home`, returns.
    pub fn at(self, home: Option<&str>, site: &dyn WrittenAt, order: &dyn TypeOrder) -> Option<StatedReturn> {
        #[cfg(not(any(test, feature = "php")))]
        let _ = (home, order);
        match self {
            WrittenType::Says(t) => Some(StatedReturn::Type(site.resolve(t))),
            #[cfg(any(test, feature = "php"))]
            WrittenType::Composed(parts) => parts.at(home, site, order),
        }
    }
}
