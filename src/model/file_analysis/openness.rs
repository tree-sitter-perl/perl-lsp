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

/// A stretch of code where a test says a sub or method exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameGuard {
    pub name: String,
    pub on: GuardedOn,
    pub region: Span,
    /// For code past the test (`return unless defined &f;`), what the arm that
    /// leaves runs last: the guard counts only where that doesn't come back.
    pub exit: Option<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuardedOn {
    /// `defined &P::f`, `P->can('f')`.
    Package(String),
    /// `$o->can('m')`, by the invocant as written.
    Invocant(String),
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
    /// The file `use`s a module that is in no file, for whatever it exports.
    MissingImport { module: String },
    /// The file asks `module` for part of an export list that can't be read.
    UnreadImport { module: String },
    /// The code is in the `main` of a module nothing loads.
    UnloadedModule,
    /// The code runs only where a test found it.
    Guarded,
}

impl OpenCause {
    fn computed(package: &str, sub: &ComputedSub) -> Self {
        OpenCause::Computed { package: package.to_string(), name: sub.name.clone(), by: sub.by }
    }

    /// Whether `name` is one this leaves open.
    fn covers(&self, name: &str) -> bool {
        match self {
            OpenCause::Computed { name: spelled, .. } => spelled.may_spell(name),
            _ => true,
        }
    }

    /// The cause's short name, for counts.
    pub fn key(&self) -> &'static str {
        match self {
            OpenCause::Autoload { .. } => "autoload",
            OpenCause::Computed { by: NamedBy::Glob, .. } => "computed-glob",
            OpenCause::Computed { by: NamedBy::Eval, .. } => "computed-eval",
            OpenCause::UnseenParent => "unseen-parent",
            OpenCause::MissingImport { .. } => "missing-import",
            OpenCause::UnreadImport { .. } => "unread-import",
            OpenCause::UnloadedModule => "unloaded-module",
            OpenCause::Guarded => "guarded",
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
            OpenCause::MissingImport { module } => write!(f, "{module} can't be found"),
            OpenCause::UnreadImport { module } => write!(f, "{module} exports names that can't be read"),
            OpenCause::Guarded => f.write_str("a test found it"),
            OpenCause::UnloadedModule => f.write_str("nothing loads this module, so whose main it runs in is unknown"),
        }
    }
}

const AUTOLOAD: &str = "AUTOLOAD";

impl FileAnalysis {
    /// Why a call of the function `name` in `scope` may be answered by a sub
    /// nothing lists; `None` where every sub of the package is known.
    pub fn function_may_exist(&self, scope: ImportScope<'_>, name: &str, index: &ScopedLookup<'_>) -> Option<OpenCause> {
        let package = scope.package();
        self.computed_as(package, name, Some(index))
            .or_else(|| {
                self.declares_callable(package, AUTOLOAD, Some(index)).then(|| OpenCause::Autoload { package: package.to_string() })
            })
            .or_else(|| self.import_may_bring(scope, name, index))
            .or_else(|| self.missing_import(scope, index))
            .or_else(|| (package == PERL_ROOT_PACKAGE && index.is_unloaded_module()).then_some(OpenCause::UnloadedModule))
    }

    /// Whether a test says that `name` exists where the code at `at` runs, on `package` or
    /// on the invocant written `invocant`.
    pub fn guarded_name(&self, name: &str, package: &str, invocant: Option<&str>, at: Span, index: &dyn CrossFileLookup) -> Option<OpenCause> {
        let mut guards = self.name_guards.iter().filter(|g| {
            let on = match &g.on {
                GuardedOn::Package(p) => p == package,
                GuardedOn::Invocant(i) => invocant == Some(i.as_str()),
            };
            on && g.name == name && g.region.contains(&at)
        });
        let holds = guards.any(|g| {
            g.exit.is_none_or(|exit| {
                let exit = crate::model::witnesses::WitnessAttachment::Expr(exit);
                !crate::model::witnesses::query_expr_ends(&self.witnesses, &exit, Some(&self.bag_context(Some(index)))).completes()
            })
        });
        holds.then_some(OpenCause::Guarded)
    }

    /// Why a `use` line of `scope` may bring `name`, a sub or a variable,
    /// though nothing says it does.
    pub fn import_may_bring(&self, scope: ImportScope<'_>, name: &str, index: &dyn CrossFileLookup) -> Option<OpenCause> {
        let mut found = None;
        self.each_open_import(scope, index, &mut |cause| {
            if !cause.covers(name) {
                return ControlFlow::Continue(());
            }
            found = Some(cause);
            ControlFlow::Break(())
        });
        found
    }

    /// What the `use` lines of `scope` leave open.
    fn each_open_import(&self, scope: ImportScope<'_>, index: &dyn CrossFileLookup, visit: &mut dyn FnMut(OpenCause) -> ControlFlow<()>) {
        let _ = self.imports.in_scope(scope).filter(|import| !import.empty_import).try_for_each(|import| {
            let module = import.module_name();
            if index.exports_of(module).is_some_and(|exports| import.asks_unread(&exports)) {
                visit(OpenCause::UnreadImport { module: module.to_string() })?;
            }
            // Its own `import`, or the one it inherits, may install subs in
            // the package that asks. A name with no fixed part is whatever
            // the `use` line lists (`use constant X => 1`), so it says
            // nothing about a missing one.
            let mut flow = ControlFlow::Continue(());
            self.for_each_ancestor_class(module, Some(index), |c| {
                self.each_computed_in(c, Some(index), &mut |sub| {
                    if sub.package.is_none() && sub.name.has_text() {
                        flow = visit(OpenCause::computed(c, sub));
                    }
                    flow
                });
                flow
            });
            flow
        });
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

    /// Every reason `package` may hold a name nothing lists, this file's `use`
    /// lines among them.
    pub fn open_causes(&self, package: &str, index: Option<&dyn CrossFileLookup>) -> Vec<OpenCause> {
        let mut out = Vec::new();
        let add = |out: &mut Vec<OpenCause>, cause: OpenCause| {
            if !out.contains(&cause) {
                out.push(cause);
            }
        };
        if self.resolve_method_in_ancestors(package, AUTOLOAD, index).is_some() {
            out.push(OpenCause::Autoload { package: package.to_string() });
        }
        self.for_each_ancestor_class(package, index, |c| {
            self.each_computed_in(c, index, &mut |sub| {
                add(&mut out, OpenCause::computed(c, sub));
                ControlFlow::Continue(())
            });
            ControlFlow::Continue(())
        });
        if self.class_has_unresolved_ancestor(package, index) {
            out.push(OpenCause::UnseenParent);
        }
        if let Some(index) = index {
            self.each_open_import(ImportScope::in_package(package), index, &mut |cause| {
                add(&mut out, cause);
                ControlFlow::Continue(())
            });
        }
        out
    }

    /// A `use` line of `scope` that takes the defaults or a tag of a module no
    /// file provides.
    pub fn missing_import(&self, scope: ImportScope<'_>, index: &dyn CrossFileLookup) -> Option<OpenCause> {
        self.imports
            .in_scope(scope)
            .find(|import| asks_missing_module(import, index))
            .map(|import| OpenCause::MissingImport { module: import.module_name().to_string() })
    }

    /// Every such line of the file, the first for each module.
    pub fn missing_imports(&self, index: &dyn CrossFileLookup) -> Vec<ScopedImport<'_>> {
        let mut seen = std::collections::HashSet::new();
        self.imports.in_own_scopes().filter(|i| asks_missing_module(i, index) && seen.insert(i.module_name())).collect()
    }

    fn computed_as(&self, package: &str, name: &str, index: Option<&dyn CrossFileLookup>) -> Option<OpenCause> {
        let mut found = None;
        self.each_computed_in(package, index, &mut |sub| {
            if !sub.name.may_spell(name) {
                return ControlFlow::Continue(());
            }
            found = Some(OpenCause::computed(package, sub));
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

/// Whether the names `import` brings can't be told because no file provides
/// its module: `use CGI;` does, `use CGI qw(param);` says what it brings.
fn asks_missing_module(import: &ScopedImport<'_>, index: &dyn CrossFileLookup) -> bool {
    !import.empty_import && import.needs_surface() && index.exports_of(import.module_name()).is_none()
}
