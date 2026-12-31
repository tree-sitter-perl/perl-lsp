//! A symbol another file declares, and the one way to find it.
//!
//! A package lives in any number of files and a file holds any number of
//! packages, so neither a package's name nor a file is enough to say which
//! symbol a name runs. Whoever finds the symbol hands it on as a `Declared`,
//! and a reader reads that one: nobody picks a file by the package's name, or
//! a symbol by its name in a file, a second time
//! (`docs/adr/program-boundaries.md`).

use super::*;
use std::ops::ControlFlow;
use std::sync::Arc;

/// A symbol another file declares: the file, and which of its symbols.
#[derive(Debug, Clone)]
pub struct Declared {
    pub module: Arc<CachedModule>,
    /// The package the symbol is declared in.
    pub package: Option<String>,
    pub name: String,
    kind: SymKind,
    /// Only declared there (`sub NAME;`): a definition in any file answers
    /// before it.
    bodiless: bool,
    /// The declaration whose body a call runs (`FileAnalysis::body_of`).
    pub decl_span: Span,
    /// Its name.
    pub span: Span,
}

impl Declared {
    /// `sym` of `view`, a copy of `module`'s file.
    pub fn new(module: &Arc<CachedModule>, view: &FileAnalysis, sym: &Symbol) -> Self {
        Declared {
            module: Arc::clone(module),
            package: sym.package.clone(),
            name: sym.name.clone(),
            kind: sym.kind,
            bodiless: sym.flags.contains(SymbolFlags::BODILESS),
            decl_span: view.body_of(sym).span,
            span: sym.selection_span,
        }
    }

    pub fn is_callable(&self) -> bool {
        matches!(self.kind, SymKind::Sub | SymKind::Method)
    }

    pub fn is_bodiless(&self) -> bool {
        self.bodiless
    }

    /// The symbol in `view`, the copy of its file a reader asked the index
    /// for with the axes it reads (`symbols_present`, `whole_present`, …).
    /// `None` when the file was read again since and no longer declares it
    /// there.
    pub fn symbol<'a>(&self, view: &'a FileAnalysis) -> Option<&'a Symbol> {
        view.symbols()
            .declared_at(self.span.start)
            .find(|s| s.selection_span == self.span && s.kind == self.kind && s.name == self.name && s.package == self.package)
    }

    /// `symbol`, as the callable it is.
    pub fn sub_info<'a>(&self, view: &'a FileAnalysis) -> Option<SubInfo<'a>> {
        self.is_callable().then(|| self.symbol(view)).flatten().map(|sym| view.sub_info(sym))
    }
}

/// The callable `name` that `package` itself declares, in the first file the
/// asker reads that defines it, else the first that only declares it
/// (`sub NAME;`).
pub fn declared_in_package(index: &dyn CrossFileLookup, package: &str, name: &str) -> Option<Declared> {
    let first = |files: Vec<Arc<CachedModule>>| files.iter().find_map(|file| declared_by(index, file, package, name));
    first(index.declaring_files(package, name)).or_else(|| first(index.bodiless_files(package, name)))
}

/// The callable `name` that `file` declares in `package`.
fn declared_by(index: &dyn CrossFileLookup, file: &Arc<CachedModule>, package: &str, name: &str) -> Option<Declared> {
    // A gated emission files its name before anyone knows that it applies, so
    // the file's own view has the last word.
    let view = index.symbols_present(file);
    let sym = view.symbols().qualified_callables(name, package).next()?;
    Some(Declared::new(file, &view, sym))
}

/// The other files whose `package::name` a call that finds the one in
/// `known` may run instead. Nothing says which file that only opens a package
/// a program loads (`do "$os-lib.pl"`), so each of a group stands beside the
/// others, as its types do (`Declarers::openers`); a copy of the module
/// stands alone.
pub fn other_declarations(index: &dyn CrossFileLookup, package: &str, name: &str, known: Option<&std::path::Path>) -> Vec<Declared> {
    let (copies, openers): (Vec<_>, Vec<_>) = index.declaring_files(package, name).into_iter().partition(|f| f.loads_as(package));
    let declared = |files: Vec<Arc<CachedModule>>| files.iter().filter_map(|f| declared_by(index, f, package, name)).collect::<Vec<_>>();
    if openers.is_empty() || !declared(copies).is_empty() {
        return Vec::new();
    }
    let mut group = index.by_program(openers).into_iter().map(declared).find(|found| !found.is_empty()).unwrap_or_default();
    group.retain(|at| Some(at.module.path.as_path()) != known);
    group
}

impl Declared {
    /// `other_declarations` beside this one.
    pub fn others(&self, index: &dyn CrossFileLookup) -> Vec<Declared> {
        self.package.as_deref().map_or_else(Vec::new, |package| other_declarations(index, package, &self.name, Some(self.module.path.as_path())))
    }
}

impl FileAnalysis {
    /// `other_declarations` beside `sym`, a callable of this file.
    pub fn others_of(&self, sym: &Symbol, index: Option<&dyn CrossFileLookup>) -> Vec<Declared> {
        // A lexical sub (`my sub`) is in no package.
        let shared = self.names().packages_are_open() && !matches!(sym.detail, SymbolDetail::Sub { lexical: true, .. });
        let Some(index) = index.filter(|_| shared) else { return Vec::new() };
        let package = sym.package.as_deref().or(self.names().root_package.as_deref()).unwrap_or_default();
        other_declarations(index, package, &sym.name, self.origin())
    }
}

impl FileAnalysis {
    /// The declarations the free-name reference `r` may reach beside the one
    /// it resolves to, in a language whose files share one table of functions
    /// and constants (PHP's `require $driver . '.php'`): those of the files
    /// that run with this one, or, when none that does declares the name, of
    /// the others.
    pub fn other_free_declarations(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> Vec<Declared> {
        let identities = self.free_name_lookup().files_identities();
        let (Some(index), Some(table)) = (index, r.free_name_table().filter(|_| identities)) else { return Vec::new() };
        let here = self.free_name_symbol(r);
        let named = here.map_or_else(|| self.free_name_identities(r), |sym| vec![self.linkage_identity(sym).into_owned()]);
        let (found, widened) = callee_declarations(index, table, &named, self.names(), self.free_name_lookup());
        if widened {
            return Vec::new();
        }
        let resolved = here.map_or_else(|| found.first().map(|d| d.at.module.path.to_path_buf()), |_| self.origin().map(std::path::Path::to_path_buf));
        // Files that share one name are told apart by what runs together; two
        // names an import may bind are both there.
        let runs = |identity: &str| {
            let files = found.iter().filter(|d| d.identity == identity).map(|d| Arc::clone(&d.at.module)).collect();
            index.by_program(files).into_iter().find(|g| !g.is_empty()).unwrap_or_default()
        };
        let mut groups: HashMap<&str, Vec<Arc<CachedModule>>> = HashMap::new();
        for d in &found {
            groups.entry(&d.identity).or_insert_with(|| runs(&d.identity));
        }
        let shown = |d: &&super::CalleeDecl| {
            Some(d.at.module.path.as_path()) != resolved.as_deref() && groups[d.identity.as_str()].iter().any(|f| f.path == d.at.module.path)
        };
        found.iter().filter(shown).map(|d| d.at.clone()).collect()
    }
}

/// Whether a call `asker` makes of `package`'s own `name` is sure to run one
/// of the declarations the index holds: a copy of the module, or files one of
/// which runs in every program the asker does. What an unsure one says holds
/// for a reader to look at, and proves nothing of the call. A language whose
/// packages are closed has the whole declaration in the file that was found.
pub fn surely_declared(index: &dyn CrossFileLookup, names: &super::NameSpellings, asker: Option<&std::path::Path>, package: &str, name: &str, unseen: Unseen) -> bool {
    let Some(asker) = asker.filter(|_| names.packages_are_open()) else { return true };
    let files = index.declaring_files(package, name);
    files.iter().any(|f| f.loads_as(package)) || index.always_runs_one_of(asker, &files, unseen)
}

/// The declarations one call may run.
pub struct MayRun {
    /// None where none of them ever runs in a program with the call.
    pub all: Vec<Declared>,
    /// Whether the call is sure to run one of them.
    pub sure: bool,
}

impl Declared {
    /// What a call `asker` makes of this one may run: it alone where it is a
    /// copy of the module, else those of the files that open the package and
    /// are there with the asker for sure, else of those that may be.
    pub fn may_run(self, index: &dyn CrossFileLookup, names: &super::NameSpellings, asker: Option<&std::path::Path>) -> MayRun {
        let package = self.package.clone().or_else(|| names.root_package.as_deref().map(str::to_string)).unwrap_or_default();
        let alone = !names.packages_are_open() || self.module.loads_as(&package);
        let mut all = if alone { Vec::new() } else { other_declarations(index, &package, &self.name, Some(self.module.path.as_path())) };
        let sure = alone || surely_declared(index, names, asker, &package, &self.name, Unseen::MayRun);
        // One no program runs with the asker says nothing of its calls.
        if sure || index.by_program(vec![Arc::clone(&self.module)]).first().is_some_and(|near| !near.is_empty()) {
            all.insert(0, self);
        } else {
            all.clear();
        }
        // One that is there whichever of the project's files run is what the
        // call was written for. A file that only may be there could put its
        // own in the place of it, and `main` holds many a sub of one name
        // that never does.
        let certain = |d: &Declared| asker.is_none_or(|asker| index.always_runs_one_of(asker, std::slice::from_ref(&d.module), Unseen::LeftOut));
        if all.iter().any(certain) {
            all.retain(certain);
        }
        MayRun { all, sure }
    }
}

/// The callable `package::name` runs, where it is declared: by `package`, by
/// a module it re-exports, or by the one it has the name from. A definition
/// any of them holds answers before a bodiless declaration.
pub fn declaration_of(index: &dyn CrossFileLookup, package: &str, name: &str) -> Option<Declared> {
    let (mut found, mut bodiless) = (None, None);
    walk_reexports(index, [package.to_string()], &mut |module, _| match declared_in_package(index, module, name) {
        Some(at) if !at.is_bodiless() => {
            found = Some(at);
            ControlFlow::Break(())
        }
        at => {
            bodiless = bodiless.take().or(at);
            ControlFlow::Continue(())
        }
    });
    found
        .or_else(|| declared_in_package(index, &declaring_package(index, package, name)?, name))
        .or(bodiless)
}

/// Breadth-first over the modules `start` names and whatever each re-exports
/// (`FileAnalysis::reexport_modules`), every module once with its files as
/// the asker sees them. A module of a split package re-exports what any of
/// its files does. Bounded by the modules seen and a cap on how many.
pub fn walk_reexports(
    index: &dyn CrossFileLookup,
    start: impl IntoIterator<Item = String>,
    visit: &mut dyn FnMut(&str, &[Arc<CachedModule>]) -> ControlFlow<()>,
) {
    const MAX: usize = 256;
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: std::collections::VecDeque<String> = start.into_iter().collect();
    while let Some(module) = queue.pop_front() {
        if seen.contains(&module) {
            continue;
        }
        if seen.len() == MAX {
            break;
        }
        // `main` is no module: nothing loads it, and whose `main` the asker
        // shares is its scope's to say (`CrossFileLookup::declaring_files`).
        let files = match module == crate::model::conventions::PERL_ROOT_PACKAGE {
            true => Vec::new(),
            false => index.visible_def_candidates(&module, Acquire::Land),
        };
        if visit(&module, &files).is_break() {
            return;
        }
        let next = files.iter().flat_map(|f| &f.analysis.reexport_modules);
        queue.extend(next.filter(|m| !seen.contains(*m)).cloned());
        seen.insert(module);
    }
}
