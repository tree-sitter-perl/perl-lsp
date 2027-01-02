//! What a language gives every class without anyone declaring it: Perl's
//! `UNIVERSAL` methods, Python's `object.__init__`, PHP's implicit
//! constructor. Part of the language's conventions, so no file carries it.
//!
//! A root member answers only once the whole MRO has missed
//! (`FileAnalysis::root_member`), so a declaration anywhere in the chain
//! wins. It has no declaration of its own: there is nowhere to jump to and
//! nothing to rename.

use super::file_analysis::{MemberKey, ParamInfo, ParamPass};

/// How a call reaches a root member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootReach {
    /// By its name only.
    Name,
    /// By constructing its class only: naming it is an error
    /// (`parent::__construct()` where no class above declares one).
    Construction,
    /// Either way.
    Both,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RootMember {
    pub name: &'static str,
    pub reach: RootReach,
    /// What a caller writes, the receiver left out.
    pub params: &'static [&'static str],
    pub doc: &'static str,
}

impl RootMember {
    fn answers(&self, key: MemberKey<'_>) -> bool {
        match key {
            MemberKey::Named(name) => self.is_named() && self.name == name,
            MemberKey::Constructor => matches!(self.reach, RootReach::Construction | RootReach::Both),
        }
    }

    /// Whether code can spell it.
    pub fn is_named(&self) -> bool {
        matches!(self.reach, RootReach::Name | RootReach::Both)
    }

    pub fn params(&self) -> Vec<ParamInfo> {
        let param = |name: &&str| ParamInfo {
            name: name.to_string(),
            default: None,
            pass: ParamPass::Positional,
            key: None,
            invocant: Default::default(),
            binding_site: None,
        };
        self.params.iter().map(param).collect()
    }

    /// What it says of itself on `class`, as Markdown.
    pub fn hover(&self, class: &str, language: &str) -> String {
        // What only constructing reaches is written as the class is.
        let shown = if self.is_named() { self.name } else { crate::model::conventions::last_word(class) };
        format!("```{language}\n{shown}({})\n```\n\n*class {class}*\n\n{}", self.params.join(", "), self.doc)
    }
}

/// A language's root surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootSurface {
    /// The class every class inherits from unsaid, where source can add to
    /// it (`sub UNIVERSAL::dump`). Its declarations go before `members`.
    pub class: Option<&'static str>,
    pub members: &'static [RootMember],
    /// What it gives only a class declared with its keyword for one: Perl's
    /// `class Point { … }` has a `new`, and `package Point` has none.
    pub keyword_members: &'static [RootMember],
}

impl RootSurface {
    pub const NONE: RootSurface = RootSurface { class: None, members: &[], keyword_members: &[] };

    pub fn member(&self, key: MemberKey<'_>) -> Option<&'static RootMember> {
        self.members.iter().find(|m| m.answers(key))
    }

    pub fn keyword_member(&self, key: MemberKey<'_>) -> Option<&'static RootMember> {
        self.keyword_members.iter().find(|m| m.answers(key))
    }
}
