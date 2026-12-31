//! The names a file uses that something may or may not declare.

use super::*;
use crate::model::conventions::MethodToken;
use crate::model::file_analysis::{surely_declared, Importer, Unseen, some_class_declares, Acquire, FileRole, CrossFileLookup, ImportScope, MemberKind, OpenCause, Ref, ReceiverClasses};
use crate::model::file_analysis::AccessKind;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

/// Each plain function call that reaches no sub: what is known of it.
pub(in super::super) struct Calls<'a>(Vec<Call<'a>>);

pub(in super::super) struct Call<'a> {
    pub(in super::super) name: &'a str,
    pub(in super::super) span: Span,
    /// The package it is written in.
    pub(in super::super) package: &'a str,
    pub(in super::super) reaches: Reaches<'a>,
}

pub(in super::super) enum Reaches<'a> {
    /// A module the file uses exports it, but the `use` does not ask for it.
    /// Those of `maybe_by` do, and none is sure to be loaded with this file.
    NotImported { module: &'a str, maybe_by: Vec<std::sync::Arc<std::path::Path>> },
    /// A module that is not there may bring it.
    MaybeMissingModule,
    /// Nothing the file uses; these modules export it.
    Nothing { exporters: Vec<String> },
}

impl<'a> Calls<'a> {
    pub(super) fn work_out(file: &'a File<'a>) -> Self {
        let analysis = file.analysis;
        let calls = analysis.refs().every().filter(|r| matches!(r.kind, RefKind::FunctionCall { .. }));
        Calls(
            calls
                .filter_map(|r| {
                    let package = analysis.import_scope_at(r.span.start).package();
                    Some(Call { name: &r.target_name, span: r.span, package, reaches: file.reach_of(r)? })
                })
                .collect(),
        )
    }

    pub(in super::super) fn iter(&self) -> impl Iterator<Item = &Call<'a>> {
        self.0.iter()
    }
}

impl<'a> File<'a> {
    /// `None` when a sub answers the call, or may.
    fn reach_of(&self, r: &'a Ref) -> Option<Reaches<'a>> {
        let File { analysis, module_index, scoped } = self;
        let name = &r.target_name;
        // `Foo::bar()` names its package, and `&{$var}()` no sub at all.
        if crate::model::file_analysis::split_qualified(name, analysis.names()).0.is_some() || name.starts_with('&') {
            return None;
        }
        // A name the language owns, and `new Foo(...)`, which parses as a
        // call named `new`.
        if crate::model::builtins::is_builtin(name) || crate::model::conventions::is_constructor_name(name) {
            return None;
        }
        if analysis.symbols().declares(name) {
            return None;
        }
        let open = |cause: OpenCause| crate::util::ghost_stats::count_by(&format!("diag.open_function.{}", cause.key()), 1);
        let scope = analysis.import_scope_at(r.span.start);
        if let Some(cause) = analysis.guarded_name(name, scope.package(), r.span, scoped) {
            open(cause);
            return None;
        }
        // The verdict goto-def reads, so a name it can jump to is never
        // reported. A bare `use` counts as bringing what is in `export_ok`:
        // a runtime exporter's names are recorded there, since the build
        // can't tell its defaults from its opt-ins.
        match analysis.import_of(name, r.span.start, *module_index) {
            Some((_, _, ImportResolution::Brought)) => return None,
            Some((import, _, ImportResolution::ExportedNotBrought)) => {
                // The file's own `use` says it is left out, so another file
                // answers for it only where it is sure to be there.
                let package = scope.package();
                let declared = !scoped.declaring_files(package, name).is_empty();
                if declared && surely_declared(scoped, analysis.names(), analysis.origin(), package, name, Unseen::LeftOut) {
                    return None;
                }
                let maybe_by = match scoped.importer(package, name) {
                    Some(Importer::SurelyThere) => return None,
                    Some(Importer::MaybeThere(files)) => files,
                    None => Vec::new(),
                };
                return Some(Reaches::NotImported { module: import.module_name(), maybe_by });
            }
            None => {}
        }
        // Another file declares it in this call's package, or brings it there.
        if analysis.call_package(r, Some(scoped)).is_some() || self.imported_elsewhere(r, name) {
            return None;
        }
        if let Some(cause) = analysis.function_may_exist(scope, name, scoped) {
            let missing = matches!(cause, OpenCause::MissingImport { .. });
            open(cause);
            return missing.then_some(Reaches::MaybeMissingModule);
        }
        Some(Reaches::Nothing { exporters: module_index.find_exporters(name) })
    }

    /// Whether another file's `use` brings `name` into the package `r` is in.
    fn imported_elsewhere(&self, r: &Ref, name: &str) -> bool {
        self.scoped.imported_elsewhere(self.analysis.import_scope_at(r.span.start).package(), name).is_some()
    }
}

/// Each use of a variable nothing declares, where `use strict 'vars'` asks
/// for a declaration.
pub(in super::super) struct Undeclared<'a>(Vec<UndeclaredUse<'a>>);

pub(in super::super) struct UndeclaredUse<'a> {
    pub(in super::super) name: &'a str,
    pub(in super::super) span: Span,
    pub(in super::super) package: &'a str,
    /// A module that is not there may bring it.
    pub(in super::super) maybe_missing_module: bool,
}

impl<'a> Undeclared<'a> {
    pub(super) fn work_out(file: &'a File<'a>) -> Self {
        let File { analysis, module_index, scoped } = file;
        let mut out = Vec::new();
        for r in analysis.undeclared_variable_uses(Some(scoped)) {
            let scope = analysis.import_scope_at(r.span.start);
            // An import whose module is known but not read yet may bring any
            // variable, so its package waits until it is.
            if analysis.import_may_bring(scope, &r.target_name, scoped).is_some() {
                continue;
            }
            let maybe_missing_module = analysis.missing_import(scope, scoped).is_some();
            if !maybe_missing_module {
                let glob = crate::model::conventions::glob_of_variable(&r.target_name);
                let brought = |n: &str| {
                    matches!(analysis.import_of(n, r.span.start, *module_index), Some((_, _, ImportResolution::Brought)))
                        || file.imported_elsewhere(r, n)
                };
                if brought(&r.target_name) || brought(&glob) {
                    continue;
                }
            }
            out.push(UndeclaredUse { name: &r.target_name, span: r.span, package: scope.package(), maybe_missing_module });
        }
        Undeclared(out)
    }

    pub(in super::super) fn iter(&self) -> impl Iterator<Item = &UndeclaredUse<'a>> {
        self.0.iter()
    }
}

/// The modules the file uses that are not installed, asked a package at a
/// time: most packages have no name to explain.
pub(in super::super) struct MissingModules<'a>(&'a File<'a>);

impl<'a> MissingModules<'a> {
    pub(super) fn work_out(file: &'a File<'a>) -> Self {
        MissingModules(file)
    }

    /// Each once, with the place its `use` names it.
    pub(in super::super) fn of(&self, package: &str) -> Vec<(String, Span)> {
        let _part = timings::check_part(Self::NAME);
        let File { analysis, module_index, scoped } = &self.0;
        let mut said = HashSet::new();
        analysis
            .missing_imports(ImportScope::in_package(package), scoped)
            .filter(|import| said.insert(import.module_name().to_string()) && module_index.is_not_installed(import.module_name()))
            .map(|import| {
                let module = import.module_name();
                let spelled = analysis.refs().inside(import.span).find(|r| r.target_name == module);
                (module.to_string(), spelled.map_or(import.span, |r| r.span))
            })
            .collect()
    }
}

/// Each method call whose receiver the code writes, with the classes that
/// receiver is known to be. An enclosing-class guess is not one: it would
/// warn on any untyped invocant.
pub(in super::super) struct MethodCalls<'a> {
    file: &'a File<'a>,
    /// What a plugin says its framework adds to every class (`meta_methods()`),
    /// and `new` (`TODO(perl-missing-new)`). What the language itself adds
    /// is resolution's answer (`model::roots`).
    answered: HashSet<&'a str>,
    /// The packages this file gives a method. One it opens without any is
    /// likely another file's.
    with_methods: HashSet<&'a str>,
    calls: Vec<(&'a Ref, ReceiverClasses)>,
    /// The methods the file asks for by name (php's `method_exists($o, 'm')`).
    asked: HashSet<&'a str>,
    /// `callables_ignoring_case` of the files asked, by path; `None` is this
    /// file.
    cases: RefCell<HashMap<Option<CanonicalPath>, HashMap<(String, String), String>>>,
    /// Whether some class has a method of the name, by name.
    elsewhere: RefCell<HashMap<String, bool>>,
}

pub(in super::super) struct MethodCall<'c> {
    calls: &'c MethodCalls<'c>,
    r: &'c Ref,
    pub(in super::super) method: &'c str,
    pub(in super::super) span: Span,
    pub(in super::super) classes: &'c ReceiverClasses,
}

/// Which classes a missing method is reported on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Seen {
    /// Those this file defines.
    Here,
    /// Any class whose file is found, too. Those hide more methods from us
    /// (XS, generated code).
    Anywhere,
}

impl<'a> MethodCalls<'a> {
    pub(super) fn work_out(file: &'a File<'a>) -> Self {
        let analysis = file.analysis;
        // Where the language's own classes are not listed (Python's `object`),
        // no class is one we see all of.
        let unlisted = LanguageRegistry::is_pack_language(&analysis.language) && file.scoped.names_seen().language.is_none();
        let calls = analysis
            .refs()
            .every()
            .filter(|_| !unlisted)
            .filter(|r| match &r.kind {
                // `$self->SUPER::foo` and `$x->Class::foo` say where to look.
                RefKind::MethodCall { invocant, .. } => {
                    invocant.is_stated_by_code() && matches!(MethodToken::parse(&r.target_name), MethodToken::Bare(_))
                }
                _ => false,
            })
            .map(|r| (r, analysis.receiver_classes(r, Some(file.module_index), ReceiverPolicy::Stated)))
            .collect();
        let answered = std::iter::once("new").chain(analysis.plugin.meta_methods.iter().map(String::as_str)).collect();
        let with_methods = analysis
            .symbols()
            .every()
            .filter(|s| matches!(s.kind, FaSymKind::Sub | FaSymKind::Method))
            .filter_map(|s| s.package.as_deref())
            .collect();
        let asked = analysis.refs().every().filter(|r| r.access == AccessKind::Test && matches!(r.kind, RefKind::MethodCall { .. }));
        let asked = asked.map(|r| r.target_name.as_str()).collect();
        MethodCalls { file, answered, with_methods, calls, asked, cases: RefCell::default(), elsewhere: RefCell::default() }
    }

    pub(in super::super) fn iter(&self) -> impl Iterator<Item = MethodCall<'_>> {
        self.calls.iter().map(|(r, classes)| MethodCall { calls: self, r, method: &r.target_name, span: r.span, classes })
    }

    /// Whether `class` is one we see all of, and nothing it inherits from
    /// answers `method`.
    fn lacks(&self, r: &Ref, class: &str, method: &str, seen: Seen) -> bool {
        let File { analysis, module_index, scoped } = self.file;
        let elsewhere = || seen == Seen::Anywhere && module_index.holds_class(class, Acquire::Land);
        let here = || analysis.symbols().types_named(class).next().is_some() && self.with_methods.contains(class);
        if !here() && !elsewhere() {
            return false;
        }
        // The class has it, or may: an `AUTOLOAD`, a name the source
        // computes, a parent nobody can see.
        let has = |class: &str| {
            analysis.resolve_member_key_in_ancestors(class, r.member_key(analysis.names()), Some(*module_index), MemberKind::CALLABLE).is_some()
                || analysis.method_may_exist(class, method, Some(scoped)).inspect(|cause| Self::open(cause)).is_some()
                || self.in_another_case(class, method)
        };
        !has(class)
            && !analysis
                .method_may_exist_below(class, Some(scoped), has)
                .filter(|_| !analysis.receiver_is_exactly(r, class, Some(*module_index)))
                .inspect(Self::open)
                .is_some()
    }

    fn open(cause: &OpenCause) {
        crate::util::ghost_stats::count_by(&format!("diag.open_method.{}", cause.key()), 1);
    }

    /// Whether `class` or one above declares `method` in another case, which
    /// the language's calls don't mind.
    fn in_another_case(&self, class: &str, method: &str) -> bool {
        let File { analysis, scoped, .. } = self.file;
        if !analysis.names().calls_ignore_case {
            return false;
        }
        let wanted = method.to_ascii_lowercase();
        let mut cases = self.cases.borrow_mut();
        let mut found = false;
        analysis.for_each_ancestor_class(class, Some(scoped), |c| {
            let wanted = (c.to_string(), wanted.clone());
            found = cases.entry(None).or_insert_with(|| analysis.callables_ignoring_case()).contains_key(&wanted)
                || scoped.visible_def_candidates(c, Acquire::Land).iter().any(|m| {
                    let read = || scoped.symbols_present(m).callables_ignoring_case();
                    cases.entry(Some(m.path.clone())).or_insert_with(read).contains_key(&wanted)
                });
            if found { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        });
        found
    }
}

impl MethodCall<'_> {
    /// The classes the receiver may be that have no such method; none where
    /// one may have it unseen. A value of several classes at once lacks what
    /// all of them lack, and each value the receiver may be is asked on its
    /// own: the call dies for exactly those.
    pub(in super::super) fn missing_in(&self, seen: Seen) -> Vec<&str> {
        let _part = timings::check_part(MethodCalls::NAME);
        let RefKind::MethodCall { invocant, named_by_string: false, .. } = &self.r.kind else { return Vec::new() };
        // A plugin says what a bridged call reaches.
        if invocant.is_bridged() || self.calls.answered.contains(self.method) || self.calls.asked.contains(self.method) {
            return Vec::new();
        }
        let mut missing: Vec<&str> = Vec::new();
        for value in self.classes.values_that_lack(|value| value.iter().all(|c| self.calls.lacks(self.r, c, self.method, seen))) {
            for class in value {
                if !missing.contains(&class.as_str()) {
                    missing.push(class);
                }
            }
        }
        let File { analysis, scoped, .. } = &self.calls.file;
        if let Some(cause) = missing.iter().find_map(|c| analysis.guarded_name(self.method, c, self.span, scoped)) {
            crate::util::ghost_stats::count_by(&format!("diag.open_method.{}", cause.key()), 1);
            return Vec::new();
        }
        missing
    }

    /// Whether the call may run on an object that has the method, though
    /// none of `classes`, all its receiver is said to be, does: the receiver
    /// may be bound to another object, or be of a class below that no file
    /// here declares. A mock is, where some class has a method of the name;
    /// an installed package's own is, whose files are read as they are asked
    /// for.
    pub(in super::super) fn may_reach_another(&self, classes: &[&str]) -> bool {
        let File { analysis, module_index, .. } = self.calls.file;
        let elsewhere = || {
            let mut kept = self.calls.elsewhere.borrow_mut();
            *kept.entry(self.method.to_string()).or_insert_with(|| {
                analysis.symbols().named(self.method).any(|s| s.kind == FaSymKind::Method) || some_class_declares(*module_index, self.method)
            })
        };
        let installed = |class: &str| {
            let files = module_index.def_candidates(class, Acquire::Held);
            files.iter().any(|m| module_index.file_role(&m.path) == Some(FileRole::Dependency))
        };
        let mut inexact = classes.iter().filter(|class| !analysis.receiver_is_exactly(self.r, class, Some(*module_index))).peekable();
        analysis.receiver_is_captured(self.r) || inexact.peek().is_some() && (inexact.any(|class| installed(class)) || elsewhere())
    }

    /// The receiver as a message names it.
    pub(in super::super) fn receiver(&self) -> String {
        let _part = timings::check_part(MethodCalls::NAME);
        self.calls.file.analysis.receiver_label(self.r)
    }

    /// The project module that adds the method to one of `classes`, where
    /// nothing in the project loads it. An installed one is taken as meant.
    pub(in super::super) fn unloaded_helper(&self, classes: &[&str]) -> Option<String> {
        let _part = timings::check_part(MethodCalls::NAME);
        let File { analysis, module_index, .. } = &self.calls.file;
        let provider = classes.iter().find_map(|c| analysis.bridged_helper_provider(c, self.method, Some(*module_index)))?;
        let loaded = || analysis.imports.iter().any(|i| i.module_name == provider) || module_index.is_module_loaded(&provider);
        (module_index.is_workspace_module(&provider) && !loaded()).then_some(provider)
    }
}
