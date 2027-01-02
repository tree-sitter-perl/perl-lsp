//! Import/export surface types: `Import`, `ImportedSymbol`, `ExportSurface`
//! and what a `use` binds.

use super::*;
use crate::model::conventions::{import_entry, ImportEntry};

// ---- Import ----

/// One name brought into scope by a `use` statement.
///
/// `local_name` is how the name appears at call sites in this file.
/// `remote_name` is the sub's real name in the source module — usually
/// identical to `local_name` (the common case, encoded as `None` to
/// keep the serialized form compact) and different only for renaming
/// imports: `del` in Mojolicious::Lite is really `delete` on
/// Mojolicious::Routes::Route, `use Exporter::Tiny ( foo => { -as => 'bar' } )`
/// gives a `bar` locally pointing at the real `foo`, etc.
///
/// Cross-file lookups always resolve via `remote()` so hover, gd, sig
/// help, and return-type inference use the real module's `sub_info`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct ImportedSymbol {
    pub local_name: String,
    /// `None` means the local and remote names are the same.
    ///
    /// No `skip_serializing_if` — bincode is a non-self-describing
    /// format and needs the field present on the wire regardless.
    /// Self-describing formats (JSON, YAML) happily encode `null`
    /// for None too, so keeping it always-serialized is fine
    /// everywhere.
    #[serde(default)]
    pub remote_name: Option<String>,
    /// A keyword the `use` installs with no producer sub behind it (Moo's
    /// `has`, Dancer2's `get`): the name binds, and nothing the module
    /// declares answers for it.
    #[serde(default)]
    pub keyword: bool,
    /// Where a keyword's names begin among a call's values, when a plugin's
    /// `input_keys()` states it (`has name => (is => 'ro')`: after one).
    #[serde(default)]
    pub names_at: Option<u32>,
}

impl ImportedSymbol {
    /// Same-name import — the overwhelmingly common case.
    pub fn same(name: impl Into<String>) -> Self {
        Self { local_name: name.into(), remote_name: None, keyword: false, names_at: None }
    }

    /// A keyword the `use` installs, taking its names from `names_at`.
    pub fn keyword(name: impl Into<String>, names_at: Option<u32>) -> Self {
        Self { keyword: true, names_at, ..Self::same(name) }
    }
    /// Renaming import — local name differs from the real sub's name
    /// (a glob alias, or a plugin's `#{ local_name, remote_name }` map).
    pub fn renamed(local: impl Into<String>, remote: impl Into<String>) -> Self {
        let remote = remote.into();
        let local = local.into();
        // Collapse `remote == local` to the same-name shape so downstream
        // code doesn't need to handle both representations.
        if remote == local {
            Self::same(local)
        } else {
            Self { remote_name: Some(remote), ..Self::same(local) }
        }
    }
    /// Real name in the source module — used for cross-file sub_info lookup.
    pub fn remote(&self) -> &str {
        self.remote_name.as_deref().unwrap_or(&self.local_name)
    }
}

/// A `use Foo::Bar qw(func1 func2)` statement parsed from the source.
///
/// The names it binds are private: they bind in [`Import::package`] only, so
/// the one way to ask what a name binds to is through an [`ImportScope`]
/// (`ImportTable::binding` / `in_scope`). A whole-file walk sees the
/// statement — module, span, package — and never the names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Import {
    /// Module name, e.g. "List::Util".
    pub module_name: String,
    /// Explicitly imported names from `qw(...)`. Empty = bare `use Foo;`.
    /// Each entry carries local + (optional) remote name for renaming imports.
    imported_symbols: Vec<ImportedSymbol>,
    /// Span of the entire `use` statement.
    pub span: Span,
    /// Position of the closing delimiter of the `qw()` list (the `)` character).
    /// Used to insert new imports into an existing qw list.
    #[serde(with = "point_opt_serde")]
    pub qw_close_paren: Option<Point>,
    /// `use Foo ();` — explicit empty parens. Suppresses even `@EXPORT`
    /// (binds nothing), distinct from bare `use Foo;` (empty `imported_symbols`
    /// too, but auto-imports the defaults).
    #[serde(default)]
    pub empty_import: bool,
    /// The package the names land in: the one in force at the `use`, minted
    /// by the walk that saw it.
    pub package: String,
    /// Whether the module is loaded whenever the file runs.
    pub runs: super::LoadRuns,
}

impl Import {
    /// A statement binding `imported_symbols` into `package`.
    pub fn new(
        module_name: String,
        imported_symbols: Vec<ImportedSymbol>,
        span: Span,
        package: String,
    ) -> Self {
        Self { module_name, imported_symbols, span, qw_close_paren: None, empty_import: false, package, runs: super::LoadRuns::default() }
    }

    pub fn with_qw_close(mut self, qw_close_paren: Option<Point>) -> Self {
        self.qw_close_paren = qw_close_paren;
        self
    }

    /// `use Foo ();` / `require Foo` — loads the module, binds nothing.
    pub fn binding_nothing(mut self, empty: bool) -> Self {
        self.empty_import = empty;
        self
    }

    /// Whether what this statement binds is known only from the producer's
    /// export surface: a bare `use` (its defaults), a selector (`:tag`,
    /// `/pattern/`, `!name`), or a list with no name in it (`use M "1.02"`).
    pub fn needs_surface(&self) -> bool {
        let mut entries = self.imported_symbols.iter().map(|s| import_entry(&s.local_name));
        !self.empty_import
            && (entries.clone().all(|e| e == ImportEntry::Argument)
                || entries.any(|e| matches!(e, ImportEntry::Tag(_) | ImportEntry::Pattern | ImportEntry::Not(_))))
    }

    /// The module and names, which with the package say what the statement
    /// binds wherever it is written.
    pub(crate) fn brings(&self) -> (&str, &[ImportedSymbol]) {
        (&self.module_name, &self.imported_symbols)
    }

    /// The names as written, for a dump that prints the statement. A binding
    /// question asks `ImportTable::binding`, which knows the package.
    pub fn names_as_written(&self) -> impl Iterator<Item = &str> {
        self.imported_symbols.iter().map(|s| s.local_name.as_str())
    }

    /// The name the module declares that this statement binds `local` to,
    /// read off the module's exports through the index. The statement is
    /// read from inside its own scope: the caller chose it.
    pub(crate) fn binds_through(&self, local: &str, index: &dyn CrossFileLookup) -> Option<String> {
        let exports = index.exports_of(&self.module_name)?;
        ScopedImport(self).binds(local, Some(&exports)).map(str::to_string)
    }

    #[cfg(test)]
    pub fn imported_symbols(&self) -> &[ImportedSymbol] {
        &self.imported_symbols
    }
}

/// Where a binding question is asked: the package in force, and optionally
/// only the `use`s Perl has compiled by a point. Built by
/// `FileAnalysis::import_scope_at` or `Builder::import_scope[_at]`.
#[derive(Debug, Clone, Copy)]
pub struct ImportScope<'a> {
    package: &'a str,
    before: Option<Point>,
}

impl<'a> ImportScope<'a> {
    pub(crate) fn in_package(package: &'a str) -> Self {
        Self { package, before: None }
    }

    /// Narrow to the `use`s textually before `point`: the compile-order
    /// question (a parenless call parses as a call only once the sub is
    /// known), not the runtime one.
    pub fn parsed_before(self, point: Point) -> Self {
        Self { before: Some(point), ..self }
    }

    pub fn package(&self) -> &'a str {
        self.package
    }

    fn admits(&self, import: &Import) -> bool {
        import.package == self.package && self.before.map_or(true, |p| import.span.start < p)
    }
}

/// An `Import` read from inside its scope: the only view that names what the
/// statement binds.
#[derive(Debug, Clone, Copy)]
pub struct ScopedImport<'a>(&'a Import);

impl<'a> std::ops::Deref for ScopedImport<'a> {
    type Target = Import;
    fn deref(&self) -> &Import {
        self.0
    }
}

impl<'a> ScopedImport<'a> {
    /// `import` read for its own package: the caller found it by that.
    pub(crate) fn of(import: &'a Import) -> Self {
        ScopedImport(import)
    }

    /// What the statement makes `local` for the other files of its package.
    pub(crate) fn shared(&self, local: &str, index: &dyn CrossFileLookup) -> Option<SharedImport> {
        let keyword = self.explicit(local).is_some_and(|s| s.keyword);
        let remote = self.binds(local, index.exports_of(&self.0.module_name).as_deref())?.to_string();
        Some(SharedImport { module: self.0.module_name.clone(), remote, keyword })
    }

    /// The explicitly named binding for `local`, if this statement names it.
    pub fn explicit(&self, local: &str) -> Option<&'a ImportedSymbol> {
        self.0.imported_symbols.iter().find(|s| s.local_name == local)
    }

    /// The name the module declares that this statement binds `local` to.
    /// The one reader of what a `use` binds:
    ///   - bare `use M;`                    → its default exports.
    ///   - `use M ();`                      → nothing.
    ///   - `use M qw(a b);`                 → those, exported or not.
    ///   - `use M qw(:tag);` / `-tag`       → the tag's members.
    ///   - `use M foo => { -as => 'bar' };` → local `bar`, origin `foo`.
    ///   - `use M qw(/^is_/ !is_deeply);`   → any exported name, without that one.
    ///     Entries apply in order; a list that starts by taking out starts
    ///     from the defaults.
    ///   - `use M tests => 3;`              → its default exports: a list that
    ///     asks for nothing the module exports is arguments to its `import`,
    ///     not names (Exporter would die on it).
    ///
    /// Without `exports` (the module isn't held yet) only a name the
    /// statement spells can be told.
    ///
    /// Pure Perl binds `@EXPORT` alone on a bare `use`. `@EXPORT_OK` binds
    /// too, because the builder files there every name a runtime exporter
    /// (Moose::Exporter, Sub::Exporter) installs by default: it has no
    /// parse-time signal that tells those from an opt-in list.
    pub fn binds<'n>(&self, local: &'n str, exports: Option<&ModuleExports>) -> Option<&'n str>
    where
        'a: 'n,
    {
        if self.0.empty_import {
            return None;
        }
        let entries = &self.0.imported_symbols;
        if entries.is_empty() {
            return exports.is_some_and(|e| e.default.contains(local) || e.optional.contains(local)).then_some(local);
        }
        let by_default = || exports.is_some_and(|e| e.default.contains(local)).then_some(local);
        let takes = |entry: &ImportEntry<'_>| match entry {
            // A glob brings the sub of its name with the rest. A word that is
            // a tag and no name asks for the tag (`use POSIX qw(locale_h)`).
            ImportEntry::Name(name) => {
                *name == local
                    || name.strip_prefix('*') == Some(local)
                    || exports.is_some_and(|e| e.tagged(name, local) && !e.exports(name))
            }
            ImportEntry::Tag(tag) => exports.is_some_and(|e| e.tagged(tag, local)),
            // Any exported name may match: nothing here runs a Perl pattern.
            ImportEntry::Pattern => exports.is_some_and(|e| e.exports(local)),
            ImportEntry::Not(_) | ImportEntry::Argument => false,
        };
        let mut brought = None;
        for (i, s) in entries.iter().enumerate() {
            if s.remote_name.is_some() || s.keyword {
                if s.local_name == local {
                    brought = Some(s.remote());
                }
                continue;
            }
            match import_entry(&s.local_name) {
                ImportEntry::Not(out) => {
                    if i == 0 {
                        brought = by_default();
                    }
                    if takes(&import_entry(out)) {
                        brought = None;
                    }
                }
                entry if takes(&entry) => brought = Some(local),
                _ => {}
            }
        }
        // Only a miss pays for reading the whole list as arguments.
        brought.or_else(|| by_default().filter(|_| exports.is_some_and(|e| entries.iter().all(|s| e.is_argument(s)))))
    }

    /// Whether the statement asks for part of a list `exports` can't read, so
    /// it may bring names nothing here lists.
    pub fn asks_unread(&self, exports: &ModuleExports) -> bool {
        let unread = exports.unread;
        let asks = |s: &ImportedSymbol| match import_entry(&s.local_name) {
            ImportEntry::Tag(tag) if tag.eq_ignore_ascii_case("DEFAULT") => unread.default,
            // A tag the module reads whole is no less known for another's sake,
            // but which tag an unread part belongs to isn't kept.
            ImportEntry::Tag(_) => unread.tags,
            ImportEntry::Name(name) => unread.tags && !exports.exports(name) && !s.keyword,
            ImportEntry::Pattern => unread.any(),
            ImportEntry::Not(_) => unread.default,
            ImportEntry::Argument => false,
        };
        let entries = &self.0.imported_symbols;
        !self.0.empty_import && (entries.iter().any(asks) || unread.default && entries.iter().all(|s| exports.is_argument(s)))
    }

    /// How this statement relates to `local`, with the name it is declared
    /// under in the module.
    pub fn resolve<'n>(&self, local: &'n str, exports: Option<&ModuleExports>) -> Option<(ImportResolution, &'n str)>
    where
        'a: 'n,
    {
        self.binds(local, exports)
            .map(|remote| (ImportResolution::Brought, remote))
            .or_else(|| exports?.exports(local).then_some((ImportResolution::ExportedNotBrought, local)))
    }

    /// Every explicitly named binding (empty for a bare `use`).
    pub fn explicit_symbols(&self) -> &'a [ImportedSymbol] {
        &self.0.imported_symbols
    }

    /// The module the statement imports from, borrowed for the table's
    /// lifetime rather than this view's.
    pub fn module_name(&self) -> &'a str {
        &self.0.module_name
    }
}

/// Perl's import lane: every `use` / `require` statement, and every row a
/// `use` lands as (`use Moose;` also binds `has`, `extends`, … as keywords),
/// each bound in the package it was minted in.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportTable {
    rows: Vec<Import>,
    cleans: Vec<ImportClean>,
}

/// A `use` that removes a package's imported names once the file is compiled
/// (`use namespace::autoclean`): a plain call was bound while the name was
/// there, and a method call finds it gone.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImportClean {
    pub package: String,
    pub reach: CleanReach,
    pub names: CleanedNames,
    pub span: Span,
}

/// Which of its package's imports a cleaning `use` reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanReach {
    /// Every one the file writes (`namespace::autoclean`).
    All,
    /// The ones written above it (`namespace::clean`).
    Above,
}

/// Which names a cleaning `use` removes of those it reaches.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CleanedNames {
    AllBut(Vec<String>),
    Only(Vec<String>),
}

impl CleanedNames {
    fn holds(&self, name: &str) -> bool {
        match self {
            CleanedNames::AllBut(kept) => !kept.iter().any(|k| k == name),
            CleanedNames::Only(gone) => gone.iter().any(|g| g == name),
        }
    }
}

impl ImportClean {
    fn reaches(&self, import: &Import) -> bool {
        import.package == self.package
            && match self.reach {
                CleanReach::All => true,
                CleanReach::Above => import.span.start < self.span.start,
            }
    }
}

impl ImportTable {
    pub fn push(&mut self, import: Import) {
        self.rows.push(import);
    }

    /// `use namespace::clean ();` loads the module and cleans nothing.
    pub fn clean(&mut self, clean: ImportClean) {
        if !self.rows.iter().any(|i| i.span == clean.span && i.empty_import) {
            self.cleans.push(clean);
        }
    }

    /// What is cleaned of the names `import` brought.
    pub fn cleaned_of<'s>(&'s self, import: &'s Import) -> impl Iterator<Item = &'s CleanedNames> + 's {
        self.cleans.iter().filter(|c| c.reaches(import)).map(|c| &c.names)
    }

    /// The statements that leave `name` in the package `cls` for a method
    /// call to find, the later one first.
    fn left_as_method<'s>(&'s self, cls: &'s str, name: &'s str) -> impl Iterator<Item = ScopedImport<'s>> + 's {
        self.in_scope(ImportScope::in_package(cls))
            .rev()
            .filter(move |i| !self.cleaned_of(i.0).any(|names| names.holds(name)))
    }

    /// The keyword a `use` installed into `scope`'s package as `name`, with
    /// the module whose `use` installed it: the first one. A framework's
    /// `use` lists the keywords it brings along (MooX::Options lists Moo's
    /// `has`); where one is already installed, its installer still answers.
    /// A plugin may also bind the name to the method the keyword forwards
    /// to (Mojolicious::Lite's `get`): [`Self::binding`] answers that.
    pub fn keyword<'s>(&'s self, scope: ImportScope<'s>, name: &str) -> Option<(&'s str, &'s ImportedSymbol)> {
        self.in_scope(scope)
            .find_map(|i| i.explicit(name).filter(|s| s.keyword).map(|s| (i.module_name(), s)))
    }

    /// Whether a plugin says which keywords the `use` of `module` in `scope`
    /// installs: those are a row of their own beside the statement's.
    pub fn plugin_speaks_for(&self, scope: ImportScope<'_>, module: &str) -> bool {
        self.in_scope(scope).any(|i| i.module_name == module && i.imported_symbols.iter().any(|s| s.keyword))
    }

    /// Every statement in source order. The statement, not its names: a
    /// walk that needs the modules a file loads or where its `use` lines sit.
    pub fn iter(&self) -> std::slice::Iter<'_, Import> {
        self.rows.iter()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The statements that bind in `scope`, in source order (`.rev()` for
    /// "later `use` wins").
    pub fn in_scope<'s>(
        &'s self,
        scope: ImportScope<'s>,
    ) -> impl DoubleEndedIterator<Item = ScopedImport<'s>> + 's {
        self.rows.iter().filter(move |i| scope.admits(i)).map(ScopedImport)
    }

    /// Every statement read in its own package — for a sweep whose answer
    /// is keyed by that package, never joined against another scope.
    pub fn in_own_scopes(&self) -> impl Iterator<Item = ScopedImport<'_>> {
        self.rows.iter().map(ScopedImport)
    }

    /// The producer `local` binds to by name in `scope`: the latest statement
    /// naming it and its binding (local + remote). A bare or `:tag` `use`
    /// needs the producer's exports: `ScopedImport::binds` over `in_scope`
    /// answers those. A keyword binds no producer: [`Self::keyword`] answers
    /// it.
    pub fn binding<'s>(
        &'s self,
        scope: ImportScope<'s>,
        local: &str,
    ) -> Option<(ScopedImport<'s>, &'s ImportedSymbol)> {
        self.in_scope(scope).rev().find_map(|i| i.explicit(local).filter(|s| !s.keyword).map(|s| (i, s)))
    }

    /// What a call of `called` in `scope` may run as far as the file's `use`s
    /// say, each a package and the name of its sub: the one a qualified name
    /// spells, else the one a `use` binds the name to, else the module that
    /// installed it as a keyword. A bare `use` binds what its module exports,
    /// which the statement does not say, so each may be the one.
    pub fn callees<'s>(&'s self, scope: ImportScope<'s>, called: &'s str, names: &NameSpellings) -> Vec<(&'s str, &'s str)> {
        if let (Some(package), leaf) = split_qualified(called, names) {
            return vec![(package, leaf)];
        }
        if let Some((import, symbol)) = self.binding(scope, called) {
            return vec![(import.module_name(), symbol.remote())];
        }
        if let Some((module, _)) = self.keyword(scope, called) {
            return vec![(module, called)];
        }
        self.in_scope(scope).filter(|i| i.needs_surface()).map(|i| (i.module_name(), called)).collect()
    }

    /// The modules `use`d in `scope`.
    pub fn modules<'s>(&'s self, scope: ImportScope<'s>) -> impl Iterator<Item = &'s str> + 's {
        self.in_scope(scope).map(|i| i.0.module_name.as_str())
    }

    /// Every keyword name the file's `use`s installed, in any package, in
    /// the order they were installed: for a dump that diffs two analyses.
    pub fn keyword_names_as_written(&self) -> impl Iterator<Item = &str> {
        self.rows
            .iter()
            .flat_map(|i| i.imported_symbols.iter().filter(|s| s.keyword).map(|s| s.local_name.as_str()))
    }

    /// Every keyword name the file's `use`s installed, in any package.
    #[cfg(test)]
    pub fn keyword_names(&self) -> std::collections::BTreeSet<&str> {
        self.keyword_names_as_written().collect()
    }

    /// Sets when each statement loads its module, in the order they stand.
    pub(crate) fn set_runs(&mut self, runs: Vec<super::LoadRuns>) {
        self.rows.iter_mut().zip(runs).for_each(|(row, runs)| row.runs = runs);
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.rows.capacity() * std::mem::size_of::<Import>()
            + self.rows.iter().map(|i| {
                i.module_name.capacity() + i.package.capacity()
                    + i.imported_symbols.capacity() * std::mem::size_of::<ImportedSymbol>()
            }).sum::<usize>()
    }
}

impl std::ops::Index<usize> for ImportTable {
    type Output = Import;
    fn index(&self, i: usize) -> &Import {
        &self.rows[i]
    }
}

impl<'a> IntoIterator for &'a ImportTable {
    type Item = &'a Import;
    type IntoIter = std::slice::Iter<'a, Import>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter()
    }
}

/// A producer module's resolved export surface — see
/// `FileAnalysis::export_surface`. `ModuleExports` collects it; it never sees whether a name is the module's own or re-exported.
///
/// **Transitivity.** A module's surface can fold in other modules' surfaces via
/// `reexport_modules` (static `@Other::EXPORT` splice, loop-push, declarative
/// `also`). When built with a `ModuleIndex` (`export_surface_with_index`), the
/// re-export edges are walked transitively (cross-file, seen-set bounded for
/// cycles, fan-out budget) and the producer's default / optional / tag sets are
/// **materialized** to include the re-exported names. The closure is computed
/// here at query time, never baked into `FileAnalysis` — depth stays a
/// query-time edge property, exactly like the inheritance `parents_of` walk.
/// Without an index (`export_surface`, the back-compat path) only the module's
/// own surface is visible.
pub struct ExportSurface<'a> {
    pub(super) analysis: &'a FileAnalysis,
    /// `@EXPORT` ∪ re-exported defaults. `None` = own-only (no index walk).
    pub(super) default_set: Option<Vec<String>>,
    /// `@EXPORT_OK` ∪ re-exported optionals.
    pub(super) optional_set: Option<Vec<String>>,
    /// `%EXPORT_TAGS` ∪ re-exported tag members (per tag name).
    pub(super) tags: Option<HashMap<String, Vec<String>>>,
    /// Union of all names on the (transitive) surface for `exports()`.
    pub(super) all_names: Option<HashSet<String>>,
    pub(super) unread: UnreadExports,
}


impl<'a> ExportSurface<'a> {
    /// `@EXPORT` (∪ re-exported defaults when index-walked) — auto-imported by a
    /// bare `use M;`.
    pub fn default_set(&self) -> &[String] {
        self.default_set.as_deref().unwrap_or(&self.analysis.export)
    }

    /// `@EXPORT_OK` (∪ re-exported optionals) — opt-in only; never auto-imported.
    pub fn optional_set(&self) -> &[String] {
        self.optional_set.as_deref().unwrap_or(&self.analysis.export_ok)
    }

    /// Members of a `%EXPORT_TAGS` tag, with `:DEFAULT` synthesized as
    /// `@EXPORT` (the Exporter special-case). The `tag` argument is the bare
    /// tag name (no `:`/`-` prefix). `None` if the tag is unknown.
    pub fn tag_members(&self, tag: &str) -> Option<Vec<&str>> {
        if tag.eq_ignore_ascii_case("DEFAULT") {
            return Some(self.default_set().iter().map(|s| s.as_str()).collect());
        }
        if let Some(tags) = &self.tags {
            return tags.get(tag).map(|v| v.iter().map(|s| s.as_str()).collect());
        }
        self.analysis
            .export_tags
            .get(tag)
            .map(|v| v.iter().map(|s| s.as_str()).collect())
    }

    /// True if `name` is anywhere on the (transitive) surface (default ∪
    /// optional ∪ tags) — "the module exports it," independent of any
    /// consumer's `use`.
    pub fn exports(&self, name: &str) -> bool {
        if let Some(all) = &self.all_names {
            return all.contains(name);
        }
        self.analysis.exports_name(name)
    }
}

/// A name a `use` in another file brings into a package: the module, the name
/// it declares it under, and whether it is a keyword no sub stands behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedImport {
    pub module: String,
    pub remote: String,
    pub keyword: bool,
}

/// Another file whose `use` brings a name into the asker's package.
pub enum Importer {
    /// Every run of the project's files that has the asker has one of them.
    SurelyThere,
    /// None is sure to be there; those that may be, in path order.
    MaybeThere(Vec<std::sync::Arc<std::path::Path>>),
}

/// How a name relates to an importing `use` statement. Go to definition and
/// the unknown-function warning read this one verdict, so they never
/// disagree on whether a name is imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportResolution {
    /// The `use` brings the name into the caller's namespace.
    Brought,
    /// The module exports the name but this `use` leaves it out: go to
    /// definition may still jump, and the warning says how to import it.
    ExportedNotBrought,
}

/// Everything a module exports, over every file that declares it (a split
/// exporter's lists live across its candidates), re-exports and an inherited
/// `import` included (`FileAnalysis::export_surface_with_index`). Asked
/// through `CrossFileLookup::exports_of`, which the index remembers.
#[derive(Debug, Default)]
pub struct ModuleExports {
    default: HashSet<String>,
    optional: HashSet<String>,
    tags: HashMap<String, HashSet<String>>,
    unread: UnreadExports,
}

/// Which of a module's export lists hold a name the source does not fix
/// (`@EXPORT = grep { ... } keys %Pkg::`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreadExports {
    pub default: bool,
    pub optional: bool,
    pub tags: bool,
}

impl UnreadExports {
    pub fn add(&mut self, other: UnreadExports) {
        self.default |= other.default;
        self.optional |= other.optional;
        self.tags |= other.tags;
    }

    fn any(self) -> bool {
        self.default || self.optional || self.tags
    }
}

impl ModuleExports {
    /// Whether one of its lists holds a name the source does not fix.
    pub fn has_unread(&self) -> bool {
        self.unread.any()
    }

    pub fn of(module: &str, files: &[std::sync::Arc<super::CachedModule>], index: &dyn CrossFileLookup) -> Self {
        let mut out = Self::default();
        for file in files {
            out.add(&file.analysis.export_surface_with_index(module, index));
        }
        out
    }

    pub fn add(&mut self, surface: &ExportSurface<'_>) {
        self.default.extend(surface.default_set().iter().cloned());
        self.optional.extend(surface.optional_set().iter().cloned());
        self.unread.add(surface.unread);
        for (tag, members) in surface.tags.as_ref().unwrap_or(&surface.analysis.export_tags) {
            self.tags.entry(tag.clone()).or_default().extend(members.iter().cloned());
        }
    }

    /// Whether the tag (no `:` or `-`) brings `name`; `DEFAULT` is `@EXPORT`,
    /// as Exporter reads it.
    fn tagged(&self, tag: &str, name: &str) -> bool {
        if tag.eq_ignore_ascii_case("DEFAULT") {
            return self.default.contains(name);
        }
        self.tags.get(tag).is_some_and(|members| members.contains(name))
    }

    /// Whether `entry` of a `use` list picks nothing the module exports.
    fn is_argument(&self, entry: &ImportedSymbol) -> bool {
        if entry.remote_name.is_some() || entry.keyword {
            return false;
        }
        match import_entry(&entry.local_name) {
            ImportEntry::Name(name) => !self.exports(name) && !self.tags.contains_key(name),
            ImportEntry::Tag(tag) => !tag.eq_ignore_ascii_case("DEFAULT") && !self.tags.contains_key(tag),
            ImportEntry::Pattern | ImportEntry::Not(_) => false,
            ImportEntry::Argument => true,
        }
    }

    /// Whether the module exports `name` in any way.
    pub fn exports(&self, name: &str) -> bool {
        self.default.contains(name) || self.optional.contains(name) || self.tags.values().any(|t| t.contains(name))
    }
}

/// The sub a package has under a name because a `use` brought it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedMethod {
    pub module: String,
    /// Its name in `module`.
    pub remote: String,
    /// The `use` that brought it.
    pub span: Span,
}

/// What it takes for a name to count as imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportEvidence {
    /// The module's export lists say the `use` binds the name.
    Listed,
    /// Or the `use` names it, or a list the module may export by default
    /// holds it (`imported_names`): a word can be an option of the module's
    /// `import`, and a module nobody indexed lists nothing.
    Likely,
}

/// The import a method call of `name` on `cls` runs ahead of what the class
/// inherits, over every file that writes the package: Perl looks a method up
/// in the package, where an import lands beside its own subs, so the caller
/// asks once the package itself declares no `name`. `own` and `roles` are
/// the asking file's. A role's imports stay its own: a class composing it
/// gets the subs the role declares.
pub(crate) fn import_run_as_method(
    own: &ImportTable,
    roles: &dyn LocalParents,
    cls: &str,
    name: &str,
    index: &dyn CrossFileLookup,
) -> Option<ImportedMethod> {
    let brought = |cls: &str, name: &str| {
        let candidates = index.visible_def_candidates(cls, Acquire::Land);
        let tables = std::iter::once(own).chain(candidates.iter().map(|c| &c.analysis.imports));
        let found = imported_method(tables, cls, name, ImportEvidence::Listed, index)?;
        let role = roles.is_role(cls) || candidates.iter().any(|c| c.analysis.is_role_package(cls));
        (!role).then_some(found)
    };
    let found = brought(cls, name)?;
    // `package M; use M;` hands the package its own missing name, and two
    // modules may hand one to each other: no `use` on the way brings a sub.
    let mut seen = vec![(cls.to_string(), name.to_string())];
    let mut at = (found.module.clone(), found.remote.clone());
    while index.declaring_files(&at.0, &at.1).is_empty() {
        if seen.contains(&at) {
            return None;
        }
        let Some(next) = brought(&at.0, &at.1) else { break };
        seen.push(std::mem::replace(&mut at, (next.module, next.remote)));
    }
    Some(found)
}

/// The sub a method call of `name` finds in the package `cls` because a
/// `use` of `files` imported it and nothing cleaned it away; the later `use`
/// wins. A keyword a `use` installed is declared nowhere, so it answers none.
pub(crate) fn imported_method<'a>(
    files: impl Iterator<Item = &'a ImportTable>,
    cls: &str,
    name: &str,
    evidence: ImportEvidence,
    index: &dyn CrossFileLookup,
) -> Option<ImportedMethod> {
    // Many files of one package `use` the same modules bare (FHEM's `main`):
    // each module's exports are asked for once.
    let mut asked: HashSet<&str> = HashSet::new();
    for table in files {
        for import in table.left_as_method(cls, name) {
            let module = import.module_name();
            let named = import.explicit(name);
            if named.is_some_and(|s| s.keyword) {
                continue;
            }
            let bare = import.explicit_symbols().is_empty();
            let remote = match (named, evidence) {
                (Some(s), ImportEvidence::Likely) => Some(s.remote().to_string()),
                (Some(s), ImportEvidence::Listed) => surface_of(module, index, |x| x.exports(s.remote())).then(|| s.remote().to_string()),
                (None, _) if !import.needs_surface() || (bare && !asked.insert(module)) => None,
                (None, ImportEvidence::Likely) => import.binds_through(name, index),
                (None, ImportEvidence::Listed) => surface_of(module, index, |x| match bare {
                    true => x.default_set().iter().any(|n| n == name),
                    false => import
                        .explicit_symbols()
                        .iter()
                        .filter_map(|s| s.local_name.strip_prefix([':', '-']))
                        .any(|tag| x.tag_members(tag).is_some_and(|m| m.contains(&name))),
                })
                .then(|| name.to_string()),
            };
            if let Some(remote) = remote {
                return Some(ImportedMethod { module: module.to_string(), remote, span: import.span });
            }
        }
    }
    None
}

/// Whether what some file declaring `module` exports satisfies `says`.
fn surface_of(module: &str, index: &dyn CrossFileLookup, says: impl Fn(&ExportSurface) -> bool) -> bool {
    index
        .visible_def_candidates(module, Acquire::Land)
        .iter()
        .any(|c| says(&c.analysis.export_surface_with_index(module, index)))
}

/// Whether nobody has a name for `module`'s import list
/// (`import_list_candidates`): it is loaded and exports none, so what a `use`
/// hands it is whatever its `import` makes of it (`use overload '+' =>
/// 'add'`), or it is nowhere to be found. Not while it is still looked for.
pub fn exports_nothing(module: &str, index: &dyn CrossFileLookup) -> bool {
    if index.visible_def_candidates(module, Acquire::Land).is_empty() {
        return index.looked_for_in_vain(module);
    }
    !surface_of(module, index, |x| !x.default_set().is_empty() || !x.optional_set().is_empty())
}

/// A name a class imported that one of its ancestors declares as a method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidingImport {
    pub package: String,
    pub name: String,
    /// The module whose sub now answers a method call of the name.
    pub module: String,
    /// The ancestor whose method it no longer reaches.
    pub hidden_on: String,
    /// The `use`.
    pub span: Span,
}

impl FileAnalysis {
    /// The imports of this file's classes that run in place of a method the
    /// class inherits: `use Util 'escape'` in a child of a class declaring
    /// `escape`, so `$child->escape` calls the utility.
    pub fn imports_hiding_methods(&self, index: &dyn CrossFileLookup) -> Vec<HidingImport> {
        let mut out = Vec::new();
        let mut classes: Vec<&String> = self.package_parent_edges().filter(|(_, parents)| !parents.is_empty()).map(|(p, _)| p).collect();
        classes.sort();
        for class in classes {
            let mut above: Vec<String> = Vec::new();
            self.for_each_ancestor_class(class, Some(index), |c| {
                if c != class {
                    above.push(c.to_string());
                }
                std::ops::ControlFlow::<()>::Continue(())
            });
            let mut asked: HashSet<String> = HashSet::new();
            for import in self.imports.in_scope(ImportScope::in_package(class)) {
                for name in listed_names(import, index) {
                    let declared_above = |c: &String| {
                        index.module_has_symbol(&name, c)
                            || self.symbols().callables_named(&name).any(|s| s.package.as_deref() == Some(c))
                    };
                    if !above.iter().any(declared_above) || !asked.insert(name.clone()) {
                        continue;
                    }
                    let own = self.method_resolution_on_class(class, MemberKey::Named(&name), Some(index), MemberKind::CALLABLE);
                    let Some(runs) = own.is_none().then(|| import_run_as_method(&self.imports, &self.packages, class, &name, index)).flatten() else { continue };
                    // The first ancestor that has the name: an import of its
                    // own there is a function too, and hides nothing.
                    let hidden = self.declared_parents(class).iter().find_map(|p| {
                        self.resolve_method_declared_up_from(p, &name, index)
                    });
                    if let Some(hidden_on) = hidden.filter(|c| *c != runs.module) {
                        out.push(HidingImport { package: class.clone(), name, module: runs.module, hidden_on, span: runs.span });
                    }
                }
            }
        }
        out
    }
}

/// The names `import` binds by its module's own lists: what it names of
/// them, or the defaults of a bare `use`.
fn listed_names(import: ScopedImport<'_>, index: &dyn CrossFileLookup) -> Vec<String> {
    let named = import.explicit_symbols();
    let mut out: Vec<String> = named.iter().filter(|s| !s.keyword).map(|s| s.local_name.clone()).collect();
    if import.needs_surface() {
        for c in index.visible_def_candidates(import.module_name(), Acquire::Land).iter() {
            let surface = c.analysis.export_surface_with_index(import.module_name(), index);
            match named {
                [] => out.extend(surface.default_set().iter().cloned()),
                _ => out.extend(named.iter().filter_map(|s| surface.tag_members(s.local_name.strip_prefix([':', '-'])?)).flatten().map(str::to_string)),
            }
        }
    }
    out
}
