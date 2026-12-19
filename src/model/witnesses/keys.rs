//! The portable names a chase asks by: a member or type key any file can
//! read (`ConclusionKey`), and the places a chase would leave its file
//! (`Exit`). Strings only, so a key means the same in every analysis — what a
//! stored system (`solver::stored`) is keyed by and a Surface's exits name.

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
}

/// Where a chase would leave its file: what a file's answer depends on in
/// another file. A closed set: every site that would consult the index names
/// one (`QueryState::note_exit`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Exit {
    /// The files that declare this member or type answer it.
    Declarers(ConclusionKey),
    /// A parent's member, reached up the MRO from a class this file names.
    Parent(ConclusionKey),
    /// A plain function or free value by name, with the name it falls back
    /// to when the first is not found.
    Free { name: String, fallback: Option<String> },
    /// What the index holds under a class or module name: its files, its
    /// parents and children, the members another file bridges to it.
    Named(String),
    /// The whole index: an enumeration of everything it holds.
    Whole,
}

impl Exit {
    /// The ladder rung this exit is, when it is one.
    pub fn rung(&self) -> Option<&ConclusionKey> {
        match self {
            Exit::Declarers(k) | Exit::Parent(k) => Some(k),
            Exit::Free { .. } | Exit::Named(_) | Exit::Whole => None,
        }
    }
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
            Self::SubByName(_) => None,
        }
    }
}

/// `PERL_LSP_EAGER_DEPS`: a dependency is solved where it lands (its
/// members' returns projected), as before demand
/// solving. The kill switch and the A/B control.
pub fn eager_deps() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PERL_LSP_EAGER_DEPS").is_some())
}

