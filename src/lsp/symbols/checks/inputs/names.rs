//! The names a file uses that something may or may not declare.

use super::*;
use crate::model::conventions::MethodToken;
use crate::model::file_analysis::{Acquire, CrossFileLookup, ImportScope, OpenCause, Ref, ReceiverClasses};
use std::collections::HashSet;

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
    NotImported { module: &'a str },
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
                return Some(Reaches::NotImported { module: import.module_name() });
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
    /// What every class answers without declaring it: `UNIVERSAL`'s own, and
    /// what a plugin says its framework adds (`meta_methods()`).
    answered: HashSet<&'a str>,
    /// The packages this file gives a method. One it opens without any is
    /// likely another file's.
    with_methods: HashSet<&'a str>,
    calls: Vec<(&'a Ref, ReceiverClasses)>,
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
        let calls = analysis
            .refs()
            .every()
            .filter(|r| match &r.kind {
                // `$self->SUPER::foo` and `$x->Class::foo` say where to look.
                RefKind::MethodCall { invocant, .. } => {
                    invocant.is_stated_by_code() && matches!(MethodToken::parse(&r.target_name), MethodToken::Bare(_))
                }
                _ => false,
            })
            .map(|r| (r, analysis.receiver_classes(r, Some(file.module_index), ReceiverPolicy::Stated)))
            .collect();
        let answered = ["new", "AUTOLOAD", "DESTROY", "can", "isa", "DOES", "VERSION"]
            .into_iter()
            .chain(analysis.plugin.meta_methods.iter().map(String::as_str))
            .collect();
        let with_methods = analysis
            .symbols()
            .every()
            .filter(|s| matches!(s.kind, FaSymKind::Sub | FaSymKind::Method))
            .filter_map(|s| s.package.as_deref())
            .collect();
        MethodCalls { file, answered, with_methods, calls }
    }

    pub(in super::super) fn iter(&self) -> impl Iterator<Item = MethodCall<'_>> {
        self.calls.iter().map(|(r, classes)| MethodCall { calls: self, r, method: &r.target_name, span: r.span, classes })
    }

    /// Whether `class` is one we see all of, and nothing it inherits from
    /// answers `method`.
    fn lacks(&self, class: &str, method: &str, seen: Seen) -> bool {
        let File { analysis, module_index, scoped } = self.file;
        let elsewhere = || seen == Seen::Anywhere && module_index.holds_class(class, Acquire::Land);
        let here = || analysis.symbols().types_named(class).next().is_some() && self.with_methods.contains(class);
        if !here() && !elsewhere() {
            return false;
        }
        if analysis.resolve_method_in_ancestors(class, method, Some(*module_index)).is_some() {
            return false;
        }
        // An `AUTOLOAD`, a name the source computes, a parent nobody can see.
        analysis.method_may_exist(class, method, Some(scoped)).is_none_or(|cause| {
            crate::util::ghost_stats::count_by(&format!("diag.open_method.{}", cause.key()), 1);
            false
        })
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
        // A plugin says what a bridged call reaches. A class with no
        // constructor still constructs.
        if invocant.is_bridged() || self.r.constructs() || self.calls.answered.contains(self.method) {
            return Vec::new();
        }
        let mut missing: Vec<&str> = Vec::new();
        for value in self.classes.each_value().filter(|value| value.iter().all(|c| self.calls.lacks(c, self.method, seen))) {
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
