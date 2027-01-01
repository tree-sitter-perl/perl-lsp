//! What a sub's body needs of the arguments it is called with
//! (`docs/adr/argument-needs.md`): facts of the body, kept when the bag, the
//! refs and the symbols are stripped, so a call is checked against a sub of
//! another file without reading that file back.

use super::*;
use crate::model::witnesses::{BagType, UseNeeds};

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

/// What an object a method is called on is known to be of.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OnClass {
    pub class: Box<str>,
    /// It is of no class below that one.
    pub exact: bool,
}

/// How a body uses an argument.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ArgumentUse {
    /// As a reference.
    Reference(UseNeeds),
    /// The method is called on it.
    Method(Box<str>),
    /// As a parameter declared of this type, by a language that refuses the
    /// call for any other.
    Declared(Box<BagType>),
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
    /// the file (`Top::written_in`).
    OnValue { at: Span, name: Box<str> },
}

/// What the bare names one file calls run, for the length of one pass over its
/// calls: a file calls one name many times (`Log3` in FHEM), and finding a
/// sub in another file is most of what a call costs.
#[derive(Default)]
pub struct NamesRun {
    /// By name, the package it is called in, and the package the build pinned.
    elsewhere: std::collections::HashMap<(Box<str>, Box<str>, Option<Box<str>>), Option<Callee>>,
    /// Whether a wrapper runs in the place of a function, by package and name.
    wrapped: std::collections::HashMap<(Box<str>, Box<str>), bool>,
}

impl FileAnalysis {
    /// Which row the body declared at `at` has; none for one that needs
    /// nothing.
    pub fn needs_row(&self, at: Point) -> Option<u32> {
        self.sub_needs.binary_search_by_key(&at, |s| s.at).ok().map(|i| i as u32)
    }

    /// The one body method `name` runs on what is of class `on`, whichever of
    /// the classes at or below it that is: none where one of them answers with
    /// another or may, or a wrapper runs in its place.
    pub fn method_run(&self, on: &OnClass, name: &str, index: &dyn CrossFileLookup) -> Option<CalleeAt> {
        let at = |class: &str| self.member_at(class, name, Some(index)).filter(|_| !self.is_wrapped(class, name, index));
        let runs = at(&on.class)?;
        if !on.exact {
            if may_run_unseen_version(&on.class, name, &self.packages, index, |c| self.symbols().qualified_callables(name, c).next().is_some()) {
                return None;
            }
            let same = |below: &String| {
                crate::util::ghost_stats::count("needs.children_asked");
                at(below).is_some_and(|theirs| theirs.is_where(&runs))
            };
            if !self.descendants(&on.class, Some(index)).iter().all(same) {
                return None;
            }
        }
        Some(runs)
    }

    /// The one class what is written at `at` is of (`Top::one_class`).
    pub fn class_written_at(&self, at: Span, index: &dyn CrossFileLookup) -> Option<OnClass> {
        self.expr_top(at, Some(index))?.one_class(&self.bag_context(Some(index)))
    }

    /// What a call of `name` runs on what is of class `on`, or what making an
    /// object of it runs, its constructor (`method_run`).
    pub fn member_run(&self, on: &OnClass, name: Option<&str>, index: &dyn CrossFileLookup) -> Option<CalleeAt> {
        match name {
            Some(name) => self.method_run(on, name, index),
            None => self.method_run(on, &self.constructor_of(&on.class, Some(index))?.1, index),
        }
    }

    /// The type a use declares, to show.
    pub fn shown_need(&self, by: &ArgumentUse, index: Option<&dyn CrossFileLookup>) -> Option<Shown> {
        match by {
            ArgumentUse::Declared(t) => self.shown(t.handed_on().clone(), index),
            ArgumentUse::Reference(_) | ArgumentUse::Method(_) => None,
        }
    }

    /// The body `on` names in another file or class, asked of this file or a
    /// stripped copy of it; none where a wrapper runs in its place.
    pub fn handed_to(&self, on: &HandedTo, index: &dyn CrossFileLookup) -> Option<CalleeAt> {
        let at = match on {
            HandedTo::Here(_) | HandedTo::OnArgument { .. } | HandedTo::OnValue { .. } => return None,
            HandedTo::Function { name, package, written: true, .. } => self.packaged_callee(package.as_deref()?, name, Some(index)).at?,
            HandedTo::Function { name, package, from, .. } => {
                self.elsewhere_callee(name, ImportScope::in_package(from), package.as_deref(), Some(index))?.at?
            }
            HandedTo::Method { class, name } => return self.method_run(&OnClass { class: class.clone(), exact: true }, name, index),
        };
        (!self.runs_wrapped(&at, index)).then_some(at)
    }

    /// The one body `call` runs, and the class a method was found on
    /// (`method_run`). None where a wrapper (`around`) runs in its place.
    /// `types` is the lookup the receiver's type is asked under, `scope` the
    /// file's own view, which says whose `main` a plain call runs.
    pub fn body_run(&self, call: &Ref, types: &dyn CrossFileLookup, scope: &ScopedLookup<'_>, known: &mut NamesRun) -> Option<(CalleeAt, Option<OnClass>)> {
        if let RefKind::MethodCall { invocant_span, .. } = &call.kind {
            let on = self.class_written_at((*invocant_span)?, types)?;
            let (qualifier, name) = split_qualified(&call.target_name, self.names());
            // `$o->Other::m`, `$o->SUPER::m`: the name says whose, whatever
            // the object is.
            if qualifier.is_some() {
                let at = self.callee_of(call, Some(types))?.at.filter(|at| !self.runs_wrapped(at, types))?;
                return Some((at, Some(on)));
            }
            return self.method_run(&on, name, types).map(|at| (at, Some(on)));
        }
        let callee = self.callee_by(call, Some(scope), |name, from, pinned| {
            let key = (name.into(), from.package().into(), pinned.map(Into::into));
            known.elsewhere.entry(key).or_insert_with(|| self.elsewhere_callee(name, from, pinned, Some(scope))).clone()
        });
        let at = callee?.at?;
        let wrapped = match self.named_there(&at) {
            Some((package, name)) => {
                *known.wrapped.entry((package.into(), name.into())).or_insert_with(|| self.is_wrapped(package, name, scope))
            }
            None => false,
        };
        (!wrapped).then_some((at, None))
    }

    fn is_wrapped(&self, class: &str, name: &str, index: &dyn CrossFileLookup) -> bool {
        crate::model::witnesses::is_wrapped(&self.witnesses, &self.bag_context(Some(index)), class, name)
    }

    /// Whether a wrapper runs in the place of the function at `at`.
    fn runs_wrapped(&self, at: &CalleeAt, index: &dyn CrossFileLookup) -> bool {
        self.named_there(at).is_some_and(|(package, name)| self.is_wrapped(package, name, index))
    }

    /// The package and name the function at `at` is declared by.
    fn named_there<'s>(&'s self, at: &'s CalleeAt) -> Option<(&'s str, &'s str)> {
        match at {
            CalleeAt::Here(id) => {
                let sub = self.symbol(*id);
                Some((sub.package.as_deref()?, &sub.name))
            }
            CalleeAt::There(at) => Some((at.package.as_deref()?, &at.name)),
            CalleeAt::Installed { .. } | CalleeAt::Root(_) => None,
        }
    }

    /// Whether the body of row `row` is run through a wrapper.
    pub fn row_is_wrapped(&self, row: &SubNeeds, index: &dyn CrossFileLookup) -> bool {
        self.package_at(row.at).is_some_and(|package| self.is_wrapped(package, &row.names[0], index))
    }
}
