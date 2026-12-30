//! The types a language spells out of others, or by where they stand.

use super::super::vocab::{class_by_site, RelativeClass};
use super::{WrittenAt, WrittenType};
use crate::model::file_analysis::TypeOrder;
use crate::model::witnesses::{StatedReturn, StatedType};

#[derive(Debug, Clone, PartialEq)]
pub enum Composed {
    /// The class the site gives the word.
    Relative(RelativeClass),
    /// One of these.
    AnyOf(Vec<WrittenType>),
    /// An object of every one of these.
    AllOf(Vec<WrittenType>),
}

impl WrittenType {
    pub fn relative(to: RelativeClass) -> WrittenType {
        WrittenType::Composed(Composed::Relative(to))
    }

    /// One of `arms`. One nothing reads leaves the whole unread, rather than
    /// claiming the ones that were.
    pub fn any_of(arms: Vec<Option<WrittenType>>, order: &dyn TypeOrder) -> Option<WrittenType> {
        joined(arms, Composed::AnyOf, |says| StatedType::any_of(says, order))
    }

    /// Every one of `parts`, under the same rule.
    pub fn all_of(parts: Vec<Option<WrittenType>>, order: &dyn TypeOrder) -> Option<WrittenType> {
        joined(parts, Composed::AllOf, |says| StatedType::all_of(says, order))
    }
}

fn joined(
    parts: Vec<Option<WrittenType>>,
    open: fn(Vec<WrittenType>) -> Composed,
    join: impl Fn(Vec<Option<StatedType>>) -> Option<StatedType>,
) -> Option<WrittenType> {
    let parts = parts.into_iter().collect::<Option<Vec<_>>>()?;
    match parts.iter().any(WrittenType::is_relative) {
        true => Some(WrittenType::Composed(open(parts))),
        false => join(parts.into_iter().map(WrittenType::stated).collect()).map(WrittenType::Says),
    }
}

impl RelativeClass {
    /// What a callable declaring this return returns, given the class the
    /// mark resolves to.
    fn returns(self, class: String) -> StatedReturn {
        class_by_site(class, self == RelativeClass::Called)
    }
}

impl Composed {
    /// [`WrittenType::at`].
    pub(super) fn at(self, home: Option<&str>, site: &dyn WrittenAt, order: &dyn TypeOrder) -> Option<StatedReturn> {
        match self {
            Composed::Relative(rel) => site.relative(rel, home?).map(|c| rel.returns(c)),
            Composed::AnyOf(arms) => StatedReturn::any_of(arms.into_iter().map(|a| a.at(home, site, order)).collect(), order),
            Composed::AllOf(parts) => {
                StatedType::all_of(parts.into_iter().map(|p| p.at(home, site, order)?.at_the_site(order)), order).map(StatedReturn::Type)
            }
        }
    }
}
