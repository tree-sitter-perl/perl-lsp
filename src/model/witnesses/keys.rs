//! The portable names a chase asks by: a member or type key any file can
//! read (`ConclusionKey`). Strings only, so a key means the same in every
//! analysis: what a stored system (`solver::stored`) and a Surface's digests
//! are keyed by.

use super::types::WitnessAttachment;
use serde::{Deserialize, Serialize};

/// A portable key: strings only, so it can be looked up in a file that has
/// never heard of this file's `SymbolId`s or `RefIdx`es.
///
/// The internal attachments (`Symbol`, `Expression`, `Expr`, `Variable`,
/// `SymbolReturnArm`, `BranchArm`) are deliberately absent. They index into
/// one analysis's tables, so a cross-file consumer cannot resolve them.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ConclusionKey {
    /// A member's identity and the question asked of it
    /// (`WitnessAttachment::Member`).
    Member {
        owner: String,
        space: crate::model::file_analysis::NamespaceId,
        name: String,
        aspect: super::types::MemberAspect,
    },
    SubByName(String),
    TypeName(String),
    /// The value the file writes there, asked by a reader that holds the place
    /// from the file itself (`HandedTo::OnValue`). A row lives as long as the
    /// file's equations, and so does the place.
    Written(crate::model::file_analysis::Span),
}

impl ConclusionKey {
    /// The key of what a call of `owner`'s callable `name` returns.
    pub fn returns_of(owner: impl Into<String>, name: impl Into<String>) -> Self {
        Self::Member {
            owner: owner.into(),
            space: crate::model::file_analysis::NamespaceId::CALLABLES,
            name: name.into(),
            aspect: super::types::MemberAspect::Returns,
        }
    }

    /// The portable projection of an attachment, or `None` when the
    /// attachment is file-internal.
    pub fn from_attachment(att: &WitnessAttachment) -> Option<Self> {
        match att {
            // A key names a type question; how a call ends is not one.
            WitnessAttachment::Member { aspect: super::types::MemberAspect::Effects, .. } => None,
            WitnessAttachment::Member { owner, space, name, aspect } => Some(Self::Member {
                owner: owner.clone(),
                space: *space,
                name: name.clone(),
                aspect: *aspect,
            }),
            WitnessAttachment::TypeName(n) => Some(Self::TypeName(n.clone())),
            _ => None,
        }
    }

    /// The attachment this key projects — `from_attachment`'s inverse, or
    /// `None` for a key no attachment names.
    pub fn to_attachment(&self) -> Option<WitnessAttachment> {
        match self {
            Self::Member { owner, space, name, aspect } => Some(WitnessAttachment::Member {
                owner: owner.clone(),
                space: *space,
                name: name.clone(),
                aspect: *aspect,
            }),
            Self::TypeName(n) => Some(WitnessAttachment::TypeName(n.clone())),
            Self::Written(at) => Some(WitnessAttachment::Expr(*at)),
            Self::SubByName(_) => None,
        }
    }
}

