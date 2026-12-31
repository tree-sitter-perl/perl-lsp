//! What a documentation comment says of the declaration it documents.

#[cfg(any(test, feature = "php"))]
use std::collections::HashMap;
use std::ops::Range;

use super::WrittenType;

/// Names that mean something other than a class where a comment's types are
/// read, each with the type it stands for where one is said: a template
/// parameter is its bound, an alias what it spells.
#[derive(Debug, Clone, Default)]
pub struct DocNames(#[cfg(any(test, feature = "php"))] pub HashMap<String, Option<WrittenType>>);

/// A documentation comment, read once by its language's `LangPack::doc`. A
/// type nothing reads is not in it.
#[derive(Debug, Clone, Default)]
pub struct Doc {
    /// The description.
    pub text: Option<String>,
    /// The type parameters it declares.
    #[cfg(any(test, feature = "php"))]
    pub templates: Vec<String>,
    /// Each class above the one it documents that it names (`@extends
    /// C<User>`), and where.
    #[cfg(any(test, feature = "php"))]
    pub above: Vec<NamedAbove>,
    /// What the callable returns.
    pub returns: Option<WrittenType>,
    /// Each parameter it types, by name.
    pub params: Vec<(String, WrittenType)>,
    /// What each parameter taken by reference holds past the call: `None`
    /// where the type it names is one nothing reads (`mixed`), so it holds
    /// anything.
    #[cfg(any(test, feature = "php"))]
    pub left: Vec<(String, Option<WrittenType>)>,
    /// What each variable it types holds.
    pub vars: Vec<Claim>,
    /// What each global the callable reads holds.
    pub globals: Vec<Claim>,
    /// The members it declares on the class it documents.
    pub members: Vec<DocMember>,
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

    /// What it says the parameter `name` holds past the call.
    #[cfg(any(test, feature = "php"))]
    pub fn leaves(&self, name: &str) -> Option<Option<&WrittenType>> {
        self.left.iter().find(|(n, _)| n == name).map(|(_, t)| t.as_ref())
    }

    /// What it says the variable `name`, which it documents, holds.
    pub fn var(&self, name: &str) -> Option<&WrittenType> {
        self.vars.iter().find(|c| c.name.as_ref().is_none_or(|(n, _)| n == name)).map(|c| &c.ty)
    }
}

/// A class above the one a comment documents.
#[cfg(any(test, feature = "php"))]
#[derive(Debug, Clone)]
pub struct NamedAbove {
    pub ty: WrittenType,
    /// Whether the comment alone makes it one (php's `@mixin`), a class its
    /// members are looked for in.
    pub forwards: bool,
    pub at: Range<usize>,
}

/// A member a class's documentation declares, which answers with no
/// declaration in the code (php's `@method`, `@property`).
#[derive(Debug, Clone)]
pub struct DocMember {
    pub name: Range<usize>,
    /// The name, and as a declaration spells it (`$x`).
    pub written: String,
    pub spelled_as: String,
    /// The whole of what declares it.
    pub at: Range<usize>,
    /// What it returns or holds.
    pub ty: Option<WrittenType>,
    pub text: Option<String>,
    /// The parameters of a method; none of a property.
    pub params: Option<Vec<crate::model::file_analysis::ParamInfo>>,
    pub is_static: bool,
}

/// `T $x` in a comment: the variable holds a `T`.
#[derive(Debug, Clone)]
pub struct Claim {
    /// The variable, and where the comment names it, where it does.
    pub name: Option<(String, Range<usize>)>,
    pub ty: WrittenType,
    /// The whole of it, in the comment.
    pub at: Range<usize>,
}
