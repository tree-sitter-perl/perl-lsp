//! A type as the code writes it, before its site is known: what a pack's
//! `annot_type` reads out of a spelling.

use super::vocab::RelativeClass;
use crate::model::file_analysis::TypeOrder;
use crate::model::witnesses::{StatedReturn, StatedType};

/// What a written type says. Class names stand as spelled, and a class named
/// by where it is written (php's `self`) stands open: [`WrittenType::at`]
/// closes both.
#[derive(Debug, Clone, PartialEq)]
pub enum WrittenType {
    Says(StatedType),
    /// The class the site gives the word.
    Relative(RelativeClass),
    /// One of these.
    AnyOf(Vec<WrittenType>),
    /// An object of every one of these.
    AllOf(Vec<WrittenType>),
}

/// Where a type is written.
pub trait WrittenAt {
    /// `t`, each class it spells named as the code there names it.
    fn resolve(&self, t: StatedType) -> StatedType;
    /// The class a relative word names; none outside a class.
    fn relative(&self, rel: RelativeClass) -> Option<String>;
}

impl WrittenType {
    /// One of `arms`. One nothing reads leaves the whole unread, rather than
    /// claiming the ones that were.
    pub fn any_of(arms: Vec<Option<WrittenType>>, order: &dyn TypeOrder) -> Option<WrittenType> {
        Self::joined(arms, WrittenType::AnyOf, |says| StatedType::any_of(says, order))
    }

    /// Every one of `parts`, under the same rule.
    pub fn all_of(parts: Vec<Option<WrittenType>>, order: &dyn TypeOrder) -> Option<WrittenType> {
        Self::joined(parts, WrittenType::AllOf, |says| StatedType::all_of(says, order))
    }

    fn joined(
        parts: Vec<Option<WrittenType>>,
        open: fn(Vec<WrittenType>) -> WrittenType,
        join: impl Fn(Vec<Option<StatedType>>) -> Option<StatedType>,
    ) -> Option<WrittenType> {
        let parts = parts.into_iter().collect::<Option<Vec<_>>>()?;
        match parts.iter().any(WrittenType::is_relative) {
            true => Some(open(parts)),
            false => join(parts.into_iter().map(WrittenType::stated).collect()).map(WrittenType::Says),
        }
    }

    /// Whether where it is written decides a class of it.
    pub fn is_relative(&self) -> bool {
        !matches!(self, WrittenType::Says(_))
    }

    /// The type, where the spelling alone says it.
    pub fn stated(self) -> Option<StatedType> {
        match self {
            WrittenType::Says(t) => Some(t),
            WrittenType::Relative(_) | WrittenType::AnyOf(_) | WrittenType::AllOf(_) => None,
        }
    }

    /// What a callable declaring it at `site` returns.
    pub fn at(self, site: &dyn WrittenAt, order: &dyn TypeOrder) -> Option<StatedReturn> {
        match self {
            WrittenType::Says(t) => Some(StatedReturn::Type(site.resolve(t))),
            WrittenType::Relative(rel) => site.relative(rel).map(|c| rel.returns(c)),
            WrittenType::AnyOf(arms) => StatedReturn::any_of(arms.into_iter().map(|a| a.at(site, order)).collect(), order),
            WrittenType::AllOf(parts) => {
                StatedType::all_of(parts.into_iter().map(|p| p.value_at(site, order)), order).map(StatedReturn::Type)
            }
        }
    }

    /// The value of a name declared with it at `site`, where no call is made.
    pub fn value_at(self, site: &dyn WrittenAt, order: &dyn TypeOrder) -> Option<StatedType> {
        self.at(site, order)?.at_the_site(order)
    }
}
