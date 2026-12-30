//! What a documentation comment says of the declaration it documents.

use std::collections::HashMap;
use std::ops::Range;

use super::WrittenType;

/// Names that mean something other than a class where a comment's types are
/// read, each with the type it stands for where one is said: a template
/// parameter is its bound, an alias what it spells.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DocNames(pub HashMap<String, Option<WrittenType>>);

/// A documentation comment, read once by its language's `LangPack::doc`. A
/// type nothing reads is not in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Doc {
    /// The description.
    pub text: Option<String>,
    /// What the callable returns.
    pub returns: Option<WrittenType>,
    /// Each parameter it types, by name.
    pub params: Vec<(String, WrittenType)>,
    /// What the variable holds, by its name where the comment gives one.
    pub vars: Vec<(Option<String>, WrittenType)>,
    /// Every class its types and tags name, each where the comment spells it
    /// (a byte range of the comment), in order.
    pub classes: Vec<Range<usize>>,
    /// Every parameter it names, as `classes`.
    pub mentioned: Vec<Range<usize>>,
    /// The names in force where the declaration's own comments are read:
    /// the ones around it and the ones this one adds.
    pub names: DocNames,
}

impl Doc {
    /// What it says the parameter `name` takes.
    pub fn param(&self, name: &str) -> Option<&WrittenType> {
        self.params.iter().find(|(n, _)| n == name).map(|(_, t)| t)
    }

    /// What it says the variable `name`, which it documents, holds.
    pub fn var(&self, name: &str) -> Option<&WrittenType> {
        self.vars.iter().find(|(n, _)| n.as_deref().is_none_or(|n| n == name)).map(|(_, t)| t)
    }
}
