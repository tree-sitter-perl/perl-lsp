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

    /// Whether it goes into a package the source computes, under a name with
    /// a part that is fixed: any package may be the one that gets it.
    pub fn is_unplaced(&self) -> bool {
        self.package.is_none() && self.name.has_text()
    }
}

/// The classes one file names, its own among them.
pub type NamedClasses = std::sync::Arc<HashSet<String>>;

impl FileAnalysis {
    /// Every class this file names, those it declares or puts subs in included.
    pub fn named_classes(&self) -> NamedClasses {
        let own = self.packages.every().map(|(package, _)| package.clone());
        let installing = self.computed_subs.iter().map(|s| s.written_in.clone());
        std::sync::Arc::new(own.chain(installing).chain(self.used_identities()).collect())
    }
}

/// Whether what is of `class` or a child may run a `name` no class shows: a
/// project file puts one into a package it computes (`*{"${into}::name"} =
/// sub {…}`), and which class that is only a run says.
///
/// The file has to name a class that has the method, up to the one it comes
/// from: whoever writes an override knows what it overrides. Any other puts a
/// function or an unrelated method of that name somewhere (`new` in a class it
/// generates), and taking it for an override would open every `->new`.
pub fn may_run_unseen_version(
    class: &str,
    name: &str,
    local: &dyn LocalParents,
    index: &dyn CrossFileLookup,
    declares_here: impl Fn(&str) -> bool,
) -> bool {
    let installs = index.unplaced_installs(name);
    if installs.is_empty() {
        return false;
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut above = vec![class.to_string()];
    while let Some(class) = above.pop() {
        if !seen.insert(class.clone()) {
            continue;
        }
        if installs.iter().any(|names| names.contains(&class)) {
            return true;
        }
        if !declares_here(&class) && declared_in_package(index, &class, name).is_none() {
            above.extend(real_parents_of(&class, local, Some(index)));
        }
    }
    false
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
    /// `$o->can('m')`: the calls of `m` on a receiver written the same.
    Calls(Vec<Span>),
}

/// Why a package may hold a name nothing lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCause {
    /// `package` has a sub that answers for the ones it lacks.
    CatchAll { package: String, method: String },
    /// The object may be of a class below the one it is known by, and this
    /// one has the method or may have it.
    Below { class: String },
    /// A newer version of the language than the project's gives it to `class`.
    LaterVersion { class: String },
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
            OpenCause::CatchAll { .. } => "catch-all",
            OpenCause::Below { .. } => "below",
            OpenCause::LaterVersion { .. } => "later-version",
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
            OpenCause::CatchAll { package, method } => write!(f, "{package} has {method}, which answers any name"),
            OpenCause::LaterVersion { class } => write!(f, "a newer version of the language has it in {class}"),
            OpenCause::Below { class } => write!(f, "the object may be of a class below, as {class}"),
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

impl FileAnalysis {
    /// Why a call of the function `name` in `scope` may be answered by a sub
    /// nothing lists; `None` where every sub of the package is known.
    pub fn function_may_exist(&self, scope: ImportScope<'_>, name: &str, index: &ScopedLookup<'_>) -> Option<OpenCause> {
        let package = scope.package();
        self.computed_as(package, name, Some(index))
            .or_else(|| {
                self.catch_all(package, |method| self.declares_callable(package, method, Some(index)))
            })
            .or_else(|| self.import_may_bring(scope, name, index))
            .or_else(|| self.missing_import(scope, index))
            .or_else(|| (package == PERL_ROOT_PACKAGE && index.is_unloaded_module()).then_some(OpenCause::UnloadedModule))
    }

    /// Whether a test says that `name` exists where the code at `at` runs, on `package`
    /// or on that call's own receiver.
    pub fn guarded_name(&self, name: &str, package: &str, at: Span, index: &dyn CrossFileLookup) -> Option<OpenCause> {
        let mut guards = self.name_guards.iter().filter(|g| {
            let on = match &g.on {
                GuardedOn::Package(p) => p == package,
                GuardedOn::Calls(calls) => calls.contains(&at),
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
                    if sub.is_unplaced() {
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
        self.catch_all(class, |method| self.resolve_method_in_ancestors(class, method, index).is_some())
            .or_else(|| self.can_may_find(class, name, index))
            .or_else(|| self.later_method(class, name, index?))
            .or_else(|| self.use_may_bring(class, name, index?))
    }

    /// Why a `use` line of `class`, or of one it inherits from, may bring the
    /// method: a sub put into a package is a method of it, whoever puts it.
    fn use_may_bring(&self, class: &str, name: &str, index: &dyn CrossFileLookup) -> Option<OpenCause> {
        let mut found = None;
        self.for_each_ancestor_class(class, Some(index), |c| {
            let scope = ImportScope::in_package(c);
            // A plugin says what its framework brings, installed or not.
            let missing = |file: &FileAnalysis| {
                let import = file.missing_imports(scope, index).find(|i| !file.imports.plugin_speaks_for(scope, i.module_name()))?;
                Some(OpenCause::MissingImport { module: import.module_name().to_string() })
            };
            let of = |file: &FileAnalysis| file.import_may_bring(scope, name, index).or_else(|| missing(file));
            found = of(self).or_else(|| index.visible_def_candidates(c, Acquire::Land).iter().find_map(|m| of(&m.analysis)));
            if found.is_some() { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        });
        found
    }

    /// Whether only a newer version of the language than the project's gives
    /// `name` to `class` or a class above.
    fn later_method(&self, class: &str, name: &str, index: &dyn CrossFileLookup) -> Option<OpenCause> {
        let later = index.names_seen().language.filter(|l| l.methods.iter().any(|(_, m)| m == name))?;
        let mut found = None;
        self.for_each_ancestor_class(class, Some(index), |c| {
            let has = later.methods.iter().any(|(of, m)| of == c && m == name);
            found = has.then(|| OpenCause::LaterVersion { class: c.to_string() });
            if has { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        });
        found
    }

    /// How each callable of the file is spelled, by its class and its name
    /// in lower case. One pass over the file, for a caller that keeps it.
    pub fn callables_ignoring_case(&self) -> std::collections::HashMap<(String, String), String> {
        let callables = self.symbols().every().filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method));
        callables.filter_map(|s| Some(((s.package.clone()?, s.name.to_ascii_lowercase()), s.name.clone()))).collect()
    }

    /// The method that answers for the ones `package` doesn't have, where it
    /// `has` one.
    fn catch_all(&self, package: &str, has: impl Fn(&str) -> bool) -> Option<OpenCause> {
        let method = self.names().called_missing.iter().find(|m| has(m))?;
        Some(OpenCause::CatchAll { package: package.to_string(), method: method.to_string() })
    }

    /// The same for a call on an object that may be of a class below `class`:
    /// one that `has` the method, or may, is enough. A trait or role nobody
    /// uses here runs on objects of classes nobody shows, unless it says what
    /// it needs of them (`requires`): then what it leaves out is missing.
    pub fn method_may_exist_below(&self, class: &str, index: Option<&dyn CrossFileLookup>, has: impl Fn(&str) -> bool) -> Option<OpenCause> {
        use crate::model::graph::{EdgeKindMask, GraphView, Node, WalkControl};
        let (mut below, mut found) = (false, None);
        let cut = GraphView::new(self, index).walk(Node::Class(class.to_string()), EdgeKindMask::INHERITS_INV, &mut |n| {
            let Node::Class(child) = n else { return WalkControl::Continue };
            below = true;
            if !has(child) {
                return WalkControl::Continue;
            }
            found = Some(OpenCause::Below { class: child.clone() });
            WalkControl::Stop
        });
        let unused = || !below && self.is_composed(class, index) && self.role_requires(class).is_empty();
        found.or_else(|| (cut || unused()).then(|| OpenCause::Below { class: class.to_string() }))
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
        out.extend(self.catch_all(package, |method| self.resolve_method_in_ancestors(package, method, index).is_some()));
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

    /// The first of `missing_imports`, as the cause it is.
    pub fn missing_import(&self, scope: ImportScope<'_>, index: &dyn CrossFileLookup) -> Option<OpenCause> {
        let missing = self.missing_imports(scope, index).next();
        missing.map(|import| OpenCause::MissingImport { module: import.module_name().to_string() })
    }

    /// The `use` lines of `scope` that take the defaults or a tag of a module
    /// no file provides: which names they bring can't be told.
    pub fn missing_imports<'s>(
        &'s self,
        scope: ImportScope<'s>,
        index: &'s dyn CrossFileLookup,
    ) -> impl Iterator<Item = ScopedImport<'s>> + 's {
        self.imports
            .in_scope(scope)
            .filter(|import| !import.empty_import && import.needs_surface())
            .filter(|import| index.exports_of(import.module_name()).is_none() && !index.project_file_at(import.module_name()))
            .filter(|import| !self.brings_words_only(import.module_name()))
    }

    /// Whether `module` is the language's own and takes words, none of them a
    /// sub (`use strict`): it brings nothing, found on disk or not.
    fn brings_words_only(&self, module: &str) -> bool {
        use crate::model::conventions::{conventions_of, RuntimeVocabulary};
        !conventions_of(&self.language).runtime_words(&RuntimeVocabulary::PragmaWords(module.to_string())).is_empty()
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
