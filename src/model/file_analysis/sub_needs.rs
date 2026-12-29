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
    pub needs: Box<[Need]>,
}

/// One need. It holds no place in the file: an edit that only moves a sub
/// leaves what other files see of it alone.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Need {
    /// The argument's place in `@_`, a receiver counted.
    pub slot: u16,
    pub kind: NeedKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NeedKind {
    /// The body itself uses it so.
    Used(ArgumentUse),
    /// It is handed on as argument `to` of another call, whose sub needs it
    /// in turn.
    HandedOn { on: HandedTo, to: u16 },
}

/// How a body uses an argument.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ArgumentUse {
    /// As a reference.
    Reference(UseNeeds),
    /// The method is called on it.
    Method(Box<str>),
}

/// The sub an argument is handed on to, as far as the call site says it. A
/// method on a value is left out: which it is takes the value's type, and
/// typing it takes the whole file.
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
}

impl FileAnalysis {
    /// Which row the body declared at `at` has; none for one that needs
    /// nothing.
    pub fn needs_row(&self, at: Point) -> Option<u32> {
        self.sub_needs.binary_search_by_key(&at, |s| s.at).ok().map(|i| i as u32)
    }

    /// The body `on` names in another file or class, asked of this file or a
    /// stripped copy of it; none where a wrapper runs in its place.
    pub fn handed_to(&self, on: &HandedTo, index: &dyn CrossFileLookup) -> Option<CalleeAt> {
        let at = match on {
            HandedTo::Here(_) => return None,
            HandedTo::Function { name, package, written: true, .. } => self.packaged_callee(package.as_deref()?, name, Some(index)).at?,
            HandedTo::Function { name, package, from, .. } => {
                self.elsewhere_callee(name, ImportScope::in_package(from), package.as_deref(), Some(index))?.at?
            }
            HandedTo::Method { class, name } => self.member_at(class, name, Some(index))?,
        };
        let wrapped = match on {
            HandedTo::Method { class, name } => self.is_wrapped(class, name, index),
            _ => self.runs_wrapped(&at, index),
        };
        (!wrapped).then_some(at)
    }

    /// The one body `call` runs. None for a method on what may be of a class
    /// below the one it names, whose own method may run, and none where a
    /// wrapper (`around`) runs in its place. `types` is the lookup the
    /// receiver's type is asked under, `scope` the file's own view, which
    /// says whose `main` a plain call runs.
    pub fn body_run(&self, call: &Ref, types: &dyn CrossFileLookup, scope: &ScopedLookup<'_>) -> Option<CalleeAt> {
        if let RefKind::MethodCall { invocant_span, .. } = &call.kind {
            let on = self.expr_top((*invocant_span)?, Some(types))?;
            let class = on.exact_class()?;
            let at = self.callee_of(call, Some(types))?.at?;
            return (!self.is_wrapped(class, call.unqualified_target_name(self.names()), types)).then_some(at);
        }
        let at = self.callee_of(call, Some(scope))?.at?;
        (!self.runs_wrapped(&at, scope)).then_some(at)
    }

    fn is_wrapped(&self, class: &str, name: &str, index: &dyn CrossFileLookup) -> bool {
        crate::model::witnesses::is_wrapped(&self.witnesses, &self.bag_context(Some(index)), class, name)
    }

    /// Whether a wrapper runs in the place of the function at `at`.
    fn runs_wrapped(&self, at: &CalleeAt, index: &dyn CrossFileLookup) -> bool {
        match at {
            CalleeAt::Here(id) => {
                let sub = self.symbol(*id);
                sub.package.as_deref().is_some_and(|package| self.is_wrapped(package, &sub.name, index))
            }
            CalleeAt::There(at) => at.package.as_deref().is_some_and(|package| self.is_wrapped(package, &at.name, index)),
            CalleeAt::Installed { .. } => false,
        }
    }

    /// Whether the body of row `row` is run through a wrapper.
    pub fn row_is_wrapped(&self, row: &SubNeeds, index: &dyn CrossFileLookup) -> bool {
        self.package_at(row.at).is_some_and(|package| self.is_wrapped(package, &row.names[0], index))
    }
}
