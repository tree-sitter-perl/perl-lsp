//! What a sub's body needs of the arguments it is called with
//! (`docs/adr/argument-needs.md`): facts of the body, kept when the bag, the
//! refs and the symbols are stripped, so a call is checked against a sub of
//! another file without reading that file back.

use super::*;
use crate::model::witnesses::UseNeeds;

/// The needs of one body. A body that needs nothing has no row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubNeeds {
    /// Where the body's declaration starts (`FileAnalysis::body_of`), by which
    /// a callee finds its row.
    #[serde(with = "PointDef")]
    pub at: Point,
    /// The names a call may run it by: its own, then each a typeglob gives it.
    pub names: Box<[Box<str>]>,
    /// How it uses an argument itself, by the argument's place in `@_`, a
    /// receiver counted.
    pub uses: Box<[(u16, ArgumentUse)]>,
    /// The calls it hands arguments on to, whose subs need them in turn.
    pub hands: Box<[HandsOn]>,
}

/// One call a body hands arguments on to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HandsOn {
    pub on: HandedTo,
    /// Each argument handed on: its place in the body's `@_`, and in the
    /// callee's.
    pub args: Box<[(u16, u16)]>,
}

/// How a body uses an argument.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArgumentUse {
    /// As a reference.
    Reference(UseNeeds),
    /// The method is called on it.
    Method(Box<str>),
}

/// The sub an argument is handed on to, as far as the call site says it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HandedTo {
    /// The body of this file with that row (`FileAnalysis::sub_needs`).
    Here(u32),
    /// A plain call, written in package `from`, of a name this file declares
    /// no sub for. `package` is the one the build pinned it to, and `written`
    /// says the name spells it.
    Function { name: Box<str>, package: Option<Box<str>>, written: bool, from: Box<str> },
    /// A method of a class the call names (`Foo->m`, `__PACKAGE__->m`).
    Method { class: Box<str>, name: Box<str> },
    /// A method of an argument: whoever passes it knows its class.
    OnArgument { slot: u16, name: Box<str> },
    /// A method of the value the file writes at `at`, whose class is asked of
    /// the file.
    OnValue { at: Span, name: Box<str> },
}
