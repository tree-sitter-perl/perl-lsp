//! Whether a package may hold a name nothing lists. A missing name is worth a
//! warning only where every name of the package is known, so each way a
//! package can gain a name the source does not spell is a stated cause
//! (`OpenCause`), and one question answers for functions and methods alike.
//! Design: `docs/adr/openness.md`.

use std::ops::ControlFlow;

use super::*;
use crate::model::conventions::{PERL_ROOT_PACKAGE, PERL_SEP};

/// How a sub got a name the source computes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NamedBy {
    /// `*{"get_$x"} = sub { … }`.
    Glob,
    /// `eval "sub get_$x { … }"`.
    Eval,
}

/// A sub installed under a name, or into a package, the source does not fully
/// spell, or spells inside a string: no symbol stands for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputedSub {
    pub name: StringPattern,
    /// The package it goes into, where the source fixes all of it.
    pub package: Option<String>,
    /// The package in force where it is installed.
    pub written_in: String,
    pub by: NamedBy,
    pub span: Span,
}

impl ComputedSub {
    /// `full` is the name as installed, `Package::name` or `name`.
    pub fn new(full: &StringPattern, written_in: String, by: NamedBy, span: Span) -> Self {
        let (package, name) = match full.around_last(PERL_SEP) {
            Some((package, name)) => match package.complete() {
                Some("") => (Some(PERL_ROOT_PACKAGE.to_string()), name),
                complete => (complete.map(str::to_string), name),
            },
            None => (Some(written_in.clone()), full.clone()),
        };
        ComputedSub { name, package, written_in, by, span }
    }

    /// The package it may fill, as far as the source says. One that goes into
    /// a package the source computes is a helper that adds subs for its
    /// callers, and the package it is written in is the first of them.
    pub fn fills(&self) -> &str {
        self.package.as_deref().unwrap_or(&self.written_in)
    }
}

/// Why a package may hold a name nothing lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCause {
    /// `package` has a sub that answers for the ones it lacks.
    Autoload { package: String },
    /// A sub is installed in `package` under a name that may be this one.
    Computed { package: String, name: StringPattern, by: NamedBy },
    /// A parent of the class is in no file, or is computed.
    UnseenParent,
}

impl OpenCause {
    /// The cause's short name, for counts.
    pub fn key(&self) -> &'static str {
        match self {
            OpenCause::Autoload { .. } => "autoload",
            OpenCause::Computed { by: NamedBy::Glob, .. } => "computed-glob",
            OpenCause::Computed { by: NamedBy::Eval, .. } => "computed-eval",
            OpenCause::UnseenParent => "unseen-parent",
        }
    }
}

impl std::fmt::Display for OpenCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenCause::Autoload { package } => write!(f, "{package} has an AUTOLOAD"),
            OpenCause::Computed { package, name, by: NamedBy::Glob } => write!(f, "{package} installs subs named {name}"),
            OpenCause::Computed { package, name, by: NamedBy::Eval } => write!(f, "{package} evals a string that declares {name}"),
            OpenCause::UnseenParent => f.write_str("a parent of the class can't be found"),
        }
    }
}

const AUTOLOAD: &str = "AUTOLOAD";

impl FileAnalysis {
    /// Why a call of the function `name` in `package` may be answered by a
    /// sub nothing lists; `None` where every sub of the package is known.
    pub fn function_may_exist(&self, package: &str, name: &str, index: &dyn CrossFileLookup) -> Option<OpenCause> {
        self.computed_as(package, name, Some(index)).or_else(|| {
            self.declares_callable(package, AUTOLOAD, Some(index)).then(|| OpenCause::Autoload { package: package.to_string() })
        })
    }

    /// The same for a method of `class`: every class of its MRO may hold it,
    /// and so may a parent nobody can see.
    pub fn method_may_exist(&self, class: &str, name: &str, index: Option<&dyn CrossFileLookup>) -> Option<OpenCause> {
        if self.resolve_method_in_ancestors(class, AUTOLOAD, index).is_some() {
            return Some(OpenCause::Autoload { package: class.to_string() });
        }
        self.can_may_find(class, name, index)
    }

    /// `method_may_exist` as `->can(name)` answers it, which no `AUTOLOAD`
    /// does. A role's `requires` is checked with it.
    pub fn can_may_find(&self, class: &str, name: &str, index: Option<&dyn CrossFileLookup>) -> Option<OpenCause> {
        let mut found = None;
        self.for_each_ancestor_class(class, index, |c| {
            found = self.computed_as(c, name, index);
            if found.is_some() { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        });
        found.or_else(|| self.class_has_unresolved_ancestor(class, index).then_some(OpenCause::UnseenParent))
    }

    /// Every reason `package` may hold a name nothing lists.
    pub fn open_causes(&self, package: &str, index: Option<&dyn CrossFileLookup>) -> Vec<OpenCause> {
        let mut out = Vec::new();
        if self.resolve_method_in_ancestors(package, AUTOLOAD, index).is_some() {
            out.push(OpenCause::Autoload { package: package.to_string() });
        }
        self.for_each_ancestor_class(package, index, |c| {
            self.each_computed_in(c, index, &mut |sub| {
                let cause = OpenCause::Computed { package: c.to_string(), name: sub.name.clone(), by: sub.by };
                if !out.contains(&cause) {
                    out.push(cause);
                }
                ControlFlow::Continue(())
            });
            ControlFlow::Continue(())
        });
        if self.class_has_unresolved_ancestor(package, index) {
            out.push(OpenCause::UnseenParent);
        }
        out
    }

    fn computed_as(&self, package: &str, name: &str, index: Option<&dyn CrossFileLookup>) -> Option<OpenCause> {
        let mut found = None;
        self.each_computed_in(package, index, &mut |sub| {
            if !sub.name.may_spell(name) {
                return ControlFlow::Continue(());
            }
            found = Some(OpenCause::Computed { package: package.to_string(), name: sub.name.clone(), by: sub.by });
            ControlFlow::Break(())
        });
        found
    }

    fn each_computed_in(&self, package: &str, index: Option<&dyn CrossFileLookup>, visit: &mut dyn FnMut(&ComputedSub) -> ControlFlow<()>) {
        let mut each = |subs: &[ComputedSub]| subs.iter().filter(|s| s.fills() == package).try_for_each(&mut *visit);
        if each(&self.computed_subs).is_break() {
            return;
        }
        let files = index.map_or_else(Vec::new, |i| i.files_computing_subs(package));
        let _ = files.iter().try_for_each(|f| each(&f.analysis.computed_subs));
    }
}
