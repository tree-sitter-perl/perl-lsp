//! The types a language spells out of others, or by where they stand.

use super::super::vocab::{class_by_site, RelativeClass};
use super::{WrittenAt, WrittenType};
use crate::model::file_analysis::{ListForm, TypeOrder};
use crate::model::witnesses::{StatedReturn, StatedType};

#[derive(Debug, Clone, PartialEq)]
pub enum Composed {
    /// The class the site gives the word.
    Relative(RelativeClass),
    /// One of these.
    AnyOf(Vec<WrittenType>),
    /// An object of every one of these.
    AllOf(Vec<WrittenType>),
    List(Box<WrittenType>),
    /// Of these keys and these values.
    Map(Box<(WrittenType, WrittenType)>),
    /// These values, in order.
    Tuple(Vec<WrittenType>),
    /// Each key, whether it may be missing, and its value; `open` where
    /// there may be others.
    Shape { keys: Vec<(String, bool, WrittenType)>, open: bool },
    /// A class with its type arguments.
    Generic(String, Vec<WrittenType>),
}

impl WrittenType {
    pub fn relative(to: RelativeClass) -> WrittenType {
        WrittenType::Composed(Composed::Relative(to))
    }

    /// One of `arms`. One nothing reads leaves the whole unread, rather than
    /// claiming the ones that were.
    pub fn any_of(arms: Vec<Option<WrittenType>>) -> Option<WrittenType> {
        joined(arms, Composed::AnyOf)
    }

    /// Every one of `parts`, under the same rule.
    pub fn all_of(parts: Vec<Option<WrittenType>>) -> Option<WrittenType> {
        joined(parts, Composed::AllOf)
    }

    pub fn list(of: WrittenType) -> WrittenType {
        WrittenType::Composed(Composed::List(Box::new(of)))
    }

    pub fn map(key: WrittenType, value: WrittenType) -> WrittenType {
        WrittenType::Composed(Composed::Map(Box::new((key, value))))
    }

    pub fn tuple(of: Vec<WrittenType>) -> WrittenType {
        WrittenType::Composed(Composed::Tuple(of))
    }

    pub fn shape(keys: Vec<(String, bool, WrittenType)>, open: bool) -> WrittenType {
        WrittenType::Composed(Composed::Shape { keys, open })
    }

    pub fn generic(class: &str, args: Vec<WrittenType>) -> WrittenType {
        WrittenType::Composed(Composed::Generic(class.to_string(), args))
    }

    /// The value of a part of a type, any value where its site says nothing.
    fn part_at(self, home: Option<&str>, site: &dyn WrittenAt, order: &dyn TypeOrder) -> StatedType {
        self.at(home, site, order).and_then(|t| t.at_the_site(order)).unwrap_or_else(StatedType::unknown)
    }
}

fn joined(parts: Vec<Option<WrittenType>>, of: fn(Vec<WrittenType>) -> Composed) -> Option<WrittenType> {
    let mut parts = parts.into_iter().collect::<Option<Vec<_>>>()?;
    match parts.len() {
        1 => parts.pop(),
        _ => Some(WrittenType::Composed(of(parts))),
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
    /// [`WrittenType::is_relative`].
    pub(super) fn is_relative(&self) -> bool {
        match self {
            Composed::Relative(_) => true,
            Composed::AnyOf(parts) | Composed::AllOf(parts) | Composed::Tuple(parts) | Composed::Generic(_, parts) => {
                parts.iter().any(WrittenType::is_relative)
            }
            Composed::List(of) => of.is_relative(),
            Composed::Map(of) => of.0.is_relative() || of.1.is_relative(),
            Composed::Shape { keys, .. } => keys.iter().any(|(_, _, t)| t.is_relative()),
        }
    }

    /// [`WrittenType::at`].
    pub(super) fn at(self, home: Option<&str>, site: &dyn WrittenAt, order: &dyn TypeOrder) -> Option<StatedReturn> {
        let part = |t: WrittenType| t.part_at(home, site, order);
        let says = match self {
            Composed::Relative(rel) => return site.relative(rel, home?).map(|c| rel.returns(c)),
            Composed::AnyOf(arms) => {
                return StatedReturn::any_of(arms.into_iter().map(|a| a.at(home, site, order)).collect(), order);
            }
            Composed::AllOf(parts) => {
                StatedType::all_of(parts.into_iter().map(|p| p.at(home, site, order)?.at_the_site(order)), order)?
            }
            Composed::List(of) => StatedType::list_of(part(*of), ListForm::Ref),
            Composed::Map(of) => StatedType::map_of(part(of.0), part(of.1), ListForm::Ref),
            Composed::Tuple(of) => StatedType::tuple_of(of.into_iter().map(part).collect(), ListForm::Ref),
            Composed::Shape { keys, open } => {
                let keys = keys
                    .into_iter()
                    .map(|(key, optional, t)| {
                        let t = part(t);
                        (key, if optional { t.maybe_absent() } else { t })
                    })
                    .collect();
                let rest = open.then(|| (StatedType::unknown(), StatedType::unknown()));
                StatedType::shape_of(keys, rest, ListForm::Ref)
            }
            Composed::Generic(class, args) => {
                let class = site.resolve(StatedType::class(class));
                StatedType::generic(class.bare_class()?, args.into_iter().map(part).collect())
            }
        };
        Some(StatedReturn::Type(says))
    }
}
