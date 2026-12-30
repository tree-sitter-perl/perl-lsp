//! A type as the code writes it, before its site is known: what a pack's
//! `annot_type` reads out of a spelling.

use super::vocab::RelativeClass;
use crate::model::file_analysis::{ListForm, TypeOrder};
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
    pub fn any_of(arms: Vec<Option<WrittenType>>) -> Option<WrittenType> {
        Self::joined(arms, WrittenType::AnyOf)
    }

    /// Every one of `parts`, under the same rule.
    pub fn all_of(parts: Vec<Option<WrittenType>>) -> Option<WrittenType> {
        Self::joined(parts, WrittenType::AllOf)
    }

    fn joined(parts: Vec<Option<WrittenType>>, of: fn(Vec<WrittenType>) -> WrittenType) -> Option<WrittenType> {
        let mut parts = parts.into_iter().collect::<Option<Vec<_>>>()?;
        match parts.len() {
            1 => parts.pop(),
            _ => Some(of(parts)),
        }
    }

    pub fn map(key: WrittenType, value: WrittenType) -> WrittenType {
        WrittenType::Map(Box::new((key, value)))
    }

    /// Whether where it is written decides a class of it.
    pub fn is_relative(&self) -> bool {
        match self {
            WrittenType::Says(_) => false,
            WrittenType::Relative(_) => true,
            WrittenType::AnyOf(parts) | WrittenType::AllOf(parts) | WrittenType::Tuple(parts) | WrittenType::Generic(_, parts) => {
                parts.iter().any(WrittenType::is_relative)
            }
            WrittenType::List(of) => of.is_relative(),
            WrittenType::Map(of) => of.0.is_relative() || of.1.is_relative(),
            WrittenType::Shape { keys, .. } => keys.iter().any(|(_, _, t)| t.is_relative()),
        }
    }

    /// The type, where the spelling alone says it.
    pub fn stated(self) -> Option<StatedType> {
        match self {
            WrittenType::Says(t) => Some(t),
            _ => None,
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
            WrittenType::List(of) => Some(StatedReturn::Type(StatedType::list_of(of.part_at(site, order), ListForm::Ref))),
            WrittenType::Map(of) => {
                let (key, value) = *of;
                Some(StatedReturn::Type(StatedType::map_of(key.part_at(site, order), value.part_at(site, order), ListForm::Ref)))
            }
            WrittenType::Tuple(of) => {
                let of = of.into_iter().map(|t| t.part_at(site, order)).collect();
                Some(StatedReturn::Type(StatedType::tuple_of(of, ListForm::Ref)))
            }
            WrittenType::Shape { keys, open } => {
                let keys = keys
                    .into_iter()
                    .map(|(key, optional, t)| {
                        let t = t.part_at(site, order);
                        (key, if optional { t.maybe_absent() } else { t })
                    })
                    .collect();
                let rest = open.then(|| (StatedType::unknown(), StatedType::unknown()));
                Some(StatedReturn::Type(StatedType::shape_of(keys, rest, ListForm::Ref)))
            }
            WrittenType::Generic(class, args) => {
                let class = site.resolve(StatedType::class(class));
                let args = args.into_iter().map(|a| a.part_at(site, order)).collect();
                class.bare_class().map(|c| StatedReturn::Type(StatedType::generic(c, args)))
            }
        }
    }

    /// The value of a name declared with it at `site`, where no call is made.
    pub fn value_at(self, site: &dyn WrittenAt, order: &dyn TypeOrder) -> Option<StatedType> {
        self.at(site, order)?.at_the_site(order)
    }

    /// The value of a part of it, any value where its site says nothing.
    fn part_at(self, site: &dyn WrittenAt, order: &dyn TypeOrder) -> StatedType {
        self.value_at(site, order).unwrap_or_else(StatedType::unknown)
    }
}
