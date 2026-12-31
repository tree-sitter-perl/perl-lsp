//! Which project files run in one program.
//!
//! An edge is a load: `do FILE`, `require FILE`, `use Foo::Bar`. A file no
//! other file loads starts a program, and the program is everything it
//! reaches. Two files run together when one program holds both, and only
//! then does a package they both fill (`main` above all) hold what either
//! declares: two scripts that never load each other each have a `main` of
//! their own, whatever they are called.
//!
//! Derived from the files' own facts and never stored. `HeldFiles` drops it
//! when a project file comes, goes, or changes what it loads or imports.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use dashmap::DashMap;

use crate::model::conventions::{perl_module_rel_path, FileIdentity};
use crate::model::file_analysis::{Anchor, CachedModule, CrossFileLookup, FileAnalysis, FileRole, Importer, LibFolder, LoadRuns, NamedClasses, PathShape, SharedImport, StringPattern, Unseen};
use crate::model::witnesses::SourceMark;
use crate::util::canonical_path::CanonicalPath;

use super::joined_packages::Joins;
use super::sure_loads::{SureLoads, SureLoadsBuilder, SurelyRun};

/// Every held file by canonical path, and the load graph over the project's
/// share of them. The graph lives with the files it is read from, so no
/// writer of one can forget the other.
pub(crate) struct HeldFiles {
    files: DashMap<CanonicalPath, Arc<CachedModule>>,
    /// The same files by the text they were read from, which is how a value
    /// names the file that wrote it. Files of one text share an entry.
    sources: DashMap<SourceMark, Vec<Arc<CachedModule>>>,
    graph: std::sync::RwLock<Option<Arc<LoadGraph>>>,
    /// The graph the last change dropped: who ran with the changed file
    /// before it, which is who a dropped load leaves behind.
    before: std::sync::RwLock<Option<Arc<LoadGraph>>>,
    /// Told of every change but a re-reading: a prototype a file brings or
    /// takes away changes how others read (`rereads`).
    queue: Arc<super::ResolveQueue>,
}

impl HeldFiles {
    pub(crate) fn new(queue: Arc<super::ResolveQueue>) -> Self {
        HeldFiles { files: DashMap::new(), sources: DashMap::new(), graph: Default::default(), before: Default::default(), queue }
    }

    pub(crate) fn insert(&self, file: Arc<CachedModule>, role: FileRole) {
        let path = file.path.clone();
        self.put(file, role);
        self.queue.file_moved(&path, false);
    }

    /// Put `file`, the held text read again with other prototypes, in place of
    /// the reading held. What the file says of prototypes is as before, so it
    /// makes no file owe a reading.
    pub(crate) fn replace_reading(&self, file: Arc<CachedModule>, role: FileRole) {
        self.put(file, role);
    }

    fn put(&self, file: Arc<CachedModule>, role: FileRole) {
        let now = Arc::clone(&file);
        let before = self.files.insert(file.path.clone(), file);
        if let Some(gone) = &before {
            self.forget_source(gone);
        }
        if let Some(source) = now.analysis.witnesses.source() {
            self.sources.entry(source).or_default().push(Arc::clone(&now));
        }
        if role == FileRole::Workspace && !before.is_some_and(|b| same_loads(&b.analysis, &now.analysis)) {
            self.forget_graph();
        }
    }

    pub(crate) fn remove(&self, path: &CanonicalPath) -> Option<(CanonicalPath, Arc<CachedModule>)> {
        let gone = self.files.remove(path);
        if let Some((_, gone)) = &gone {
            self.forget_source(gone);
            self.forget_graph();
            self.queue.file_moved(path, true);
        }
        gone
    }

    pub(crate) fn get(&self, path: &CanonicalPath) -> Option<dashmap::mapref::one::Ref<'_, CanonicalPath, Arc<CachedModule>>> {
        self.files.get(path)
    }

    /// A file whose text is `source`; the first by path, where several are.
    pub(crate) fn of_source(&self, source: SourceMark) -> Option<Arc<CachedModule>> {
        self.sources.get(&source)?.iter().min_by(|a, b| a.path.cmp(&b.path)).map(Arc::clone)
    }

    fn forget_source(&self, gone: &Arc<CachedModule>) {
        let Some(source) = gone.analysis.witnesses.source() else { return };
        if let dashmap::mapref::entry::Entry::Occupied(mut held) = self.sources.entry(source) {
            held.get_mut().retain(|f| !Arc::ptr_eq(f, gone));
            if held.get().is_empty() {
                held.remove();
            }
        }
    }

    pub(crate) fn iter(&self) -> dashmap::iter::Iter<'_, CanonicalPath, Arc<CachedModule>> {
        self.files.iter()
    }

    fn forget_graph(&self) {
        if let Some(dropped) = self.graph.write().unwrap_or_else(|e| e.into_inner()).take() {
            *self.before.write().unwrap_or_else(|e| e.into_inner()) = Some(dropped);
        }
    }

    /// Whether `file` runs with one of `others`, or did before the last
    /// change.
    pub(crate) fn runs_with_any(
        &self,
        file: &CanonicalPath,
        others: &HashSet<CanonicalPath>,
        is_project: impl Fn(&CanonicalPath) -> bool,
        roots: &LoadRoots,
    ) -> bool {
        let before = self.before.read().unwrap_or_else(|e| e.into_inner()).clone();
        [Some(self.graph(is_project, roots)), before].into_iter().flatten().any(|g| others.iter().any(|o| g.run_together(file, o)))
    }

    /// The graph over the files `is_project` holds, built on the first ask
    /// after a change. The lock is held across the build, so a change that
    /// lands meanwhile waits and then drops the graph it made stale, and
    /// concurrent askers share one build.
    pub(crate) fn graph(&self, is_project: impl Fn(&CanonicalPath) -> bool, roots: &LoadRoots) -> Arc<LoadGraph> {
        let current = |slot: &Option<Arc<LoadGraph>>| slot.as_ref().filter(|g| g.roots == *roots).map(Arc::clone);
        if let Some(graph) = current(&self.graph.read().unwrap_or_else(|e| e.into_inner())) {
            return graph;
        }
        let mut slot = self.graph.write().unwrap_or_else(|e| e.into_inner());
        if let Some(graph) = current(&slot) {
            return graph;
        }
        let files = self.files.iter().filter(|e| is_project(e.key())).map(|e| Arc::clone(e.value())).collect();
        let graph = Arc::new(crate::util::ghost_stats::timed("load_graph.build", || LoadGraph::build(files, roots.clone())));
        *slot = Some(Arc::clone(&graph));
        graph
    }

    /// The graph `analysis`, read from `path`, is asked in: the project's,
    /// with the file as it is now. A sweep asks it for every file it reads,
    /// so the text that is already held costs a comparison.
    pub(crate) fn graph_with(
        &self,
        path: &CanonicalPath,
        analysis: &FileAnalysis,
        is_project: impl Fn(&CanonicalPath) -> bool,
        roots: &LoadRoots,
    ) -> Arc<LoadGraph> {
        let graph = self.graph(is_project, roots);
        let held = self.files.get(path).map(|f| Arc::clone(&f));
        if graph.index.contains_key(path) && held.is_some_and(|f| same_loads(&f.analysis, analysis)) {
            return graph;
        }
        graph.as_edited(path, analysis)
    }
}

/// Whether two analyses of one file load the same things, import the same
/// names, compute the same sub names, name `main` alike and, where they put a
/// sub into a computed package, name the same classes.
fn same_loads(a: &FileAnalysis, b: &FileAnalysis) -> bool {
    std::ptr::eq(a, b)
        || a.lib_roots == b.lib_roots
        && is_packageless(a) == is_packageless(b)
        && a.computed_subs.iter().map(|s| (s.fills(), &s.name, s.is_unplaced())).eq(b.computed_subs.iter().map(|s| (s.fills(), &s.name, s.is_unplaced())))
        && (!a.computed_subs.iter().any(|s| s.is_unplaced()) || a.named_classes() == b.named_classes())
        && a.file_loads.iter().map(|l| (&l.path, &l.package, l.runs)).eq(b.file_loads.iter().map(|l| (&l.path, &l.package, l.runs)))
        && modules_loaded(a) == modules_loaded(b)
        && a.imports.iter().map(|i| (&i.package, i.empty_import, i.brings())).eq(b.imports.iter().map(|i| (&i.package, i.empty_import, i.brings())))
}

/// The modules a file loads by name: what it imports, and the parents its
/// packages declare (`use parent 'Shop::Base'` loads the class it names),
/// each with when it is loaded, the surest first.
/// None where a name spells no path (every identity but `Packages`): which
/// file declares a PHP class, its autoloader's map says.
fn modules_loaded(analysis: &FileAnalysis) -> std::collections::BTreeSet<(&str, LoadRuns)> {
    if crate::model::conventions::conventions_of(&analysis.language).file_identity != FileIdentity::Packages {
        return Default::default();
    }
    let parents = analysis.package_parent_edges().flat_map(|(_, parents)| parents.iter().map(|p| (p.as_str(), LoadRuns::Always)));
    analysis.imports.iter().map(|i| (i.module_name.as_str(), i.runs)).chain(parents).collect()
}

/// Where a relative path or a module name is looked for, past the loading
/// file's own directory and `use lib` lines.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct LoadRoots {
    pub(crate) workspace: Option<PathBuf>,
    pub(crate) search: Arc<Vec<PathBuf>>,
}

/// A directory a load looks in.
enum Base<'a> {
    At(PathBuf),
    /// A `use lib` folder spelled in part: each folder it may be. A relative
    /// one starts from one of the directories beside it.
    Spelled(PathShape, &'a [PathBuf]),
}

impl Base<'_> {
    /// Whether a path that goes `up` directories from here starts in `dir`.
    fn is_up_from(&self, dir: &Path, up: usize) -> bool {
        match self {
            Base::At(base) => base.ancestors().nth(up) == Some(dir),
            // Which folder is above one that is spelled in part, nobody says.
            Base::Spelled(shape, from) => up == 0 && shape.names_folder(dir, from),
        }
    }
}

/// The project's files and which loads which.
#[derive(Clone)]
pub(crate) struct LoadGraph {
    roots: LoadRoots,
    files: Vec<CanonicalPath>,
    index: HashMap<CanonicalPath, u32>,
    /// The files by their own name (`web-lib.pl`), which is what finds a
    /// load whose last component is spelled out.
    by_name: HashMap<String, Vec<u32>>,
    loads: Vec<Loads>,
    /// Whether each file leaves its package to whoever loads it.
    packageless: Vec<bool>,
    programs: Programs,
    surely: SurelyRun,
    joins: Joins,
    imports: Arc<super::shared_imports::SharedImports>,
    /// package → the files that install a sub in it under a computed name.
    computing: Arc<HashMap<String, Vec<u32>>>,
    unplaced: Arc<Unplaced>,
}

/// The subs the files put into packages the source computes
/// (`ComputedSub::is_unplaced`): by name, the classes each such file names.
#[derive(Default)]
struct Unplaced {
    whole: HashMap<String, Vec<NamedClasses>>,
    /// Those whose name is spelled in part.
    in_part: Vec<(StringPattern, NamedClasses)>,
}

impl Unplaced {
    fn of(files: &[Arc<CachedModule>]) -> Self {
        let mut out = Unplaced::default();
        for file in files {
            let mut subs = file.analysis.computed_subs.iter().filter(|s| s.is_unplaced()).peekable();
            if subs.peek().is_none() {
                continue;
            }
            let classes = file.analysis.named_classes();
            for sub in subs {
                match sub.name.complete() {
                    Some(name) => out.whole.entry(name.to_string()).or_default().push(classes.clone()),
                    None => out.in_part.push((sub.name.clone(), classes.clone())),
                }
            }
        }
        out
    }

    fn installs(&self, name: &str) -> Vec<NamedClasses> {
        let in_part = self.in_part.iter().filter(|(p, _)| p.may_spell(name)).map(|(_, classes)| classes);
        self.whole.get(name).into_iter().flatten().chain(in_part).cloned().collect()
    }
}

/// What one file loads.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Loads {
    /// The files, sorted, each once.
    pub(super) files: Vec<u32>,
    /// Those loaded from a package with a name of its own, with it.
    pub(super) named: Vec<(u32, Arc<str>)>,
    /// What is sure to be loaded whenever the file runs.
    pub(super) sure: SureLoads,
}

/// The graph's loops collapsed: files that load each other in a circle start
/// and end together, so they are one group.
#[derive(Clone, Default)]
struct Programs {
    group: Vec<u32>,
    /// Whether any file loads this one.
    loaded: Vec<bool>,
    /// group → the groups that load it.
    loaders: Vec<Vec<u32>>,
    /// group → the starting groups it runs under, sorted. Read on demand: a
    /// library every script loads runs under all of them, and most files are
    /// never asked about.
    starts: Vec<OnceLock<Box<[u32]>>>,
}

fn computing(files: &[Arc<CachedModule>]) -> HashMap<String, Vec<u32>> {
    let mut out: HashMap<String, Vec<u32>> = HashMap::new();
    for (id, file) in files.iter().enumerate() {
        for sub in &file.analysis.computed_subs {
            let ids = out.entry(sub.fills().to_string()).or_default();
            if ids.last() != Some(&(id as u32)) {
                ids.push(id as u32);
            }
        }
    }
    out
}

impl LoadGraph {
    /// The project's files that install a sub in `package` under a name the
    /// source computes.
    pub(super) fn computing_subs(&self, package: &str) -> impl Iterator<Item = &CanonicalPath> {
        self.computing.get(package).into_iter().flatten().map(|&id| &self.files[id as usize])
    }

    /// The classes named by each file that puts a sub `name` into a package
    /// the source computes.
    pub(super) fn unplaced_installs(&self, name: &str) -> Vec<NamedClasses> {
        self.unplaced.installs(name)
    }

    fn build(mut files: Vec<Arc<CachedModule>>, roots: LoadRoots) -> LoadGraph {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut graph = LoadGraph {
            roots,
            files: Vec::with_capacity(files.len()),
            index: HashMap::with_capacity(files.len()),
            by_name: HashMap::new(),
            loads: Vec::new(),
            packageless: Vec::new(),
            programs: Programs::default(),
            surely: SurelyRun::default(),
            joins: Joins::default(),
            imports: Arc::new(super::shared_imports::SharedImports::of(&files)),
            computing: Arc::new(computing(&files)),
            unplaced: Arc::new(Unplaced::of(&files)),
        };
        for file in &files {
            graph.add(&file.path, &file.analysis);
        }
        let mut found = HashMap::new();
        for (i, file) in files.iter().enumerate() {
            graph.loads[i] = graph.loads_of(&file.path, &file.analysis, &mut found);
        }
        graph.relate();
        graph
    }

    /// What the loads say of the files as a whole.
    fn relate(&mut self) {
        self.programs = Programs::of(&self.loads);
        self.surely = SurelyRun::default();
        self.joins = Joins::of(&self.loads, |file| self.packageless[file as usize]);
    }

    fn add(&mut self, path: &CanonicalPath, analysis: &FileAnalysis) -> u32 {
        let id = self.files.len() as u32;
        self.files.push(path.clone());
        self.index.insert(path.clone(), id);
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            self.by_name.entry(name.to_string()).or_default().push(id);
        }
        self.loads.push(Loads::default());
        self.packageless.push(is_packageless(analysis));
        id
    }

    /// The graph as it stands with `path` loading what `analysis` says: an
    /// open file's buffer loads what it says now, not what it said when it
    /// was saved. The graph itself when the two agree.
    pub(crate) fn as_edited(self: &Arc<Self>, path: &CanonicalPath, analysis: &FileAnalysis) -> Arc<LoadGraph> {
        let loads = self.loads_of(path, analysis, &mut HashMap::new());
        match self.index.get(path) {
            Some(&id) if self.loads[id as usize] == loads && self.packageless[id as usize] == is_packageless(analysis) => Arc::clone(self),
            known => {
                let mut graph = LoadGraph::clone(self);
                let id = known.copied().unwrap_or_else(|| graph.add(path, analysis));
                graph.loads[id as usize] = loads;
                graph.packageless[id as usize] = is_packageless(analysis);
                graph.relate();
                Arc::new(graph)
            }
        }
    }

    /// The files `analysis`, read from `path`, loads.
    /// `found` keeps which files a path may spell, since hundreds of files
    /// load one library by one spelling.
    fn loads_of(
        &self,
        path: &CanonicalPath,
        analysis: &FileAnalysis,
        found: &mut HashMap<StringPattern, Arc<(PathShape, Vec<u32>)>>,
    ) -> Loads {
        let modules = modules_loaded(analysis);
        if analysis.file_loads.is_empty() && modules.is_empty() {
            return Loads::default();
        }
        let roots = &self.roots;
        let dir = path.parent().map(Path::to_path_buf);
        let from: Vec<PathBuf> = roots.workspace.iter().chain(&dir).cloned().collect();
        let libs: Vec<Base> = analysis
            .lib_folders(roots.workspace.as_deref(), dir.as_deref())
            .map(|folder| match folder {
                LibFolder::At(d) => Base::At(lexical(&d)),
                LibFolder::Spelled(path) => Base::Spelled(PathShape::of(path), &from),
            })
            .collect();
        let search: Vec<Base> = roots.search.iter().map(|d| Base::At(d.clone())).collect();
        let workspace: Option<Base> = roots.workspace.clone().map(Base::At);
        // The loader's own directory, then each one above it.
        let up: Vec<Base> = dir.iter().flat_map(|d| d.ancestors()).map(|d| Base::At(d.to_path_buf())).collect();
        let (own, above) = up.split_at(up.len().min(1));
        let libs = libs.iter().chain(&search);
        // `do './x.pl'` starts from the working directory, which for a script
        // tree is the script's own, or one above it (`perl t/run.t`); a module
        // starts from `@INC`.
        let for_paths: Vec<&Base> = own.iter().chain(libs.clone()).chain(above).chain(&workspace).collect();
        let for_modules: Vec<&Base> = libs.chain(&workspace).chain(own).collect();

        let mut out = Loads::default();
        let mut sure = SureLoadsBuilder::default();
        // `at`: the load the spelling is one of, by the statement's number.
        let mut load = |spelled: &StringPattern, bases: &[&Base], package: Option<&str>, at: usize, runs: LoadRuns| {
            let hit = found.entry(spelled.clone()).or_insert_with(|| {
                let shape = PathShape::of(spelled);
                // One that spells no name of a file is the path of any.
                let files = if spelled.names_a_file() { self.ending_in(&shape) } else { Vec::new() };
                Arc::new((shape, files))
            });
            let (shape, files) = &**hit;
            let hits = self.from_bases(shape, files, bases, dir.as_deref());
            sure.load(at, runs, &hits, shape.leaves_open());
            let hits = hits.into_iter().filter(|&f| self.files[f as usize] != *path);
            match package.filter(|p| *p != crate::model::conventions::PERL_ROOT_PACKAGE).map(Arc::from) {
                Some(package) => out.named.extend(hits.map(|f| (f, Arc::clone(&package)))),
                None => out.files.extend(hits),
            }
        };
        let mut at = 0;
        let mut before = None;
        for l in &analysis.file_loads {
            // One statement whose path has several spellings runs one of them.
            at += usize::from(before.replace(l.span).is_some_and(|b| b != l.span));
            load(&l.path, &for_paths, l.package.as_deref(), at, l.runs);
        }
        for (module, runs) in modules {
            at += 1;
            load(&StringPattern::text(perl_module_rel_path(module)), &for_modules, None, at, runs);
        }
        out.sure = sure.finish();
        out.files.extend(out.named.iter().map(|(f, _)| *f));
        out.files.sort_unstable();
        out.files.dedup();
        out.named.sort_unstable();
        out.named.dedup();
        out
    }

    /// Whether a file sits at `module`'s path, under whatever root.
    pub(crate) fn holds_module(&self, module: &str) -> bool {
        !self.ending_in(&PathShape::of(&StringPattern::text(perl_module_rel_path(module)))).is_empty()
    }

    /// Every file whose path ends the way `shape` does.
    fn ending_in(&self, shape: &PathShape) -> Vec<u32> {
        let ends = |f: &u32| shape.start_in(&self.files[*f as usize]).is_some();
        match shape.last().map(StringPattern::complete) {
            None => Vec::new(),
            Some(Some(name)) => self.by_name.get(name).into_iter().flatten().copied().filter(ends).collect(),
            Some(None) => (0..self.files.len() as u32).filter(ends).collect(),
        }
    }

    /// Which of `files` a load of `shape` runs. A relative path runs the one
    /// under the first base that has it. When no base has it, the program is
    /// started from a directory nothing here names, and any of them may be
    /// the one. `"$os-lib.pl"` is looked for the same way.
    /// `here`: the directory of the file the load is written in.
    fn from_bases(&self, shape: &PathShape, files: &[u32], bases: &[&Base], here: Option<&Path>) -> Vec<u32> {
        let starting = |from: &dyn Fn(&Path) -> bool| -> Vec<u32> {
            files.iter().copied().filter(|&f| shape.start_in(&self.files[f as usize]).is_some_and(from)).collect()
        };
        // Under the first base that has one.
        let nearest = |up: usize| {
            bases.iter().map(|base| starting(&|dir| base.is_up_from(dir, up))).find(|hits| !hits.is_empty()).unwrap_or_else(|| files.to_vec())
        };
        match shape.anchor {
            Anchor::NameOrAnywhere => nearest(0),
            Anchor::Anywhere => files.to_vec(),
            Anchor::Root => starting(&|dir| dir == Path::new("/")),
            Anchor::Here { up } => starting(&|dir| here.is_some_and(|h| h.ancestors().nth(up) == Some(dir))),
            Anchor::Relative { up } => nearest(up),
        }
    }

    /// Whether some program runs both files.
    pub(crate) fn run_together(&self, a: &CanonicalPath, b: &CanonicalPath) -> bool {
        if a == b {
            return true;
        }
        let (Some(&a), Some(&b)) = (self.index.get(a), self.index.get(b)) else { return false };
        self.programs.shared(a, b).next().is_some()
    }

    /// How many programs run both files.
    pub(crate) fn programs_shared(&self, a: &CanonicalPath, b: &CanonicalPath) -> usize {
        match (self.index.get(a), self.index.get(b)) {
            (Some(&a), Some(&b)) => self.programs.shared(a, b).count(),
            _ => 0,
        }
    }

    /// `path`'s place in the graph, where it has one: an installed file has
    /// none, nor one nobody named.
    fn id_of(&self, path: &Path) -> Option<u32> {
        self.index.get(path).copied()
    }

    /// Whether every run that has `asker` in it has one of `files` too,
    /// whichever of the loads that may be passed over it makes
    /// (`docs/adr/program-boundaries.md` §Surely there). A file the graph
    /// doesn't hold is one it says nothing of.
    pub(crate) fn always_runs_one_of(&self, asker: &Path, files: &[Arc<CachedModule>], unseen: Unseen) -> bool {
        let Some(ids) = files.iter().map(|f| self.id_of(&f.path)).collect::<Option<Vec<u32>>>() else { return true };
        self.surely_with(asker, ids, unseen)
    }

    fn surely_with(&self, asker: &Path, ids: Vec<u32>, unseen: Unseen) -> bool {
        let Some(asker) = self.id_of(asker) else { return true };
        self.surely.runs_one_of(asker, ids, unseen, &self.loads, |file| self.programs.starts(file))
    }

    /// The programs that run `asker`, as one number.
    pub(crate) fn programs_of(&self, asker: &Path) -> Option<u64> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        self.programs.starts_of(self.id_of(asker)?).hash(&mut h);
        Some(h.finish())
    }

    /// Those of `files` a chain of shared programs ties to `file`, each link
    /// of it one of `files`.
    fn tied(&self, file: &CanonicalPath, files: &[CanonicalPath]) -> HashSet<CanonicalPath> {
        let starts = |f: &CanonicalPath| self.index.get(f).map(|&id| self.programs.starts_of(id));
        let mut under: HashMap<u32, Vec<&CanonicalPath>> = HashMap::new();
        for f in files {
            for &start in starts(f).into_iter().flatten() {
                under.entry(start).or_default().push(f);
            }
        }
        let mut tied = HashSet::new();
        let mut next = vec![file];
        while let Some(f) = next.pop() {
            for start in starts(f).into_iter().flatten() {
                // Taken out: a program's files are tied once.
                for g in under.remove(start).unwrap_or_default() {
                    if tied.insert(g.clone()) {
                        next.push(g);
                    }
                }
            }
        }
        tied
    }

    /// Whether any project file loads `path`.
    pub(crate) fn is_loaded(&self, path: &CanonicalPath) -> bool {
        self.index.get(path).is_some_and(|&id| self.programs.loaded[id as usize])
    }

    #[cfg(test)]
    pub(crate) fn loaded_by(&self, path: &CanonicalPath) -> Vec<&CanonicalPath> {
        self.index.get(path).map(|&i| self.loads[i as usize].files.iter().map(|&f| &self.files[f as usize]).collect()).unwrap_or_default()
    }
}

/// The program view of one file.
pub(crate) struct ProgramOf {
    pub(crate) graph: Arc<LoadGraph>,
    pub(crate) file: CanonicalPath,
}

impl crate::model::file_analysis::Program for ProgramOf {
    fn runs(&self, path: &CanonicalPath) -> bool {
        self.graph.run_together(&self.file, path)
    }

    fn shared(&self, path: &CanonicalPath) -> usize {
        self.graph.programs_shared(&self.file, path)
    }

    fn always_runs_one_of(&self, files: &[Arc<CachedModule>], unseen: Unseen) -> bool {
        self.graph.always_runs_one_of(&self.file, files, unseen)
    }

    fn number(&self) -> Option<u64> {
        self.graph.programs_of(&self.file)
    }

    fn is_loaded(&self) -> bool {
        self.graph.is_loaded(&self.file)
    }

    fn tied(&self, files: &[CanonicalPath]) -> HashSet<CanonicalPath> {
        self.graph.tied(&self.file, files)
    }

    fn imported_elsewhere(&self, package: &str, name: &str, index: &dyn CrossFileLookup) -> Option<SharedImport> {
        if package != crate::model::conventions::PERL_ROOT_PACKAGE {
            return self.graph.brought_to(package, name, index, |path| *path != self.file);
        }
        let runs = |id: u32| {
            let path = &self.graph.files[id as usize];
            *path != self.file && self.runs(path)
        };
        self.graph.imports.bring(package, name, index, runs).or_else(|| self.from_joined(name, index))
    }

    fn importer(&self, package: &str, name: &str, index: &dyn CrossFileLookup) -> Option<Importer> {
        let path = |id: u32| &self.graph.files[id as usize];
        let mut writers = self.graph.imports.writers(package, name, index);
        writers.retain(|(id, _)| *path(*id) != self.file && self.runs(path(*id)));
        if writers.is_empty() {
            return None;
        }
        // What is left out is a guess at a mistake, so a file nobody has
        // shown us is no reason to make it.
        let always: Vec<u32> = writers.iter().filter(|(_, always)| *always).map(|(id, _)| *id).collect();
        if !always.is_empty() && self.graph.surely_with(&self.file, always, Unseen::LeftOut) {
            return Some(Importer::SurelyThere);
        }
        writers.sort_unstable();
        writers.dedup_by_key(|(id, _)| *id);
        Some(Importer::MaybeThere(writers.iter().map(|(id, _)| Arc::from(path(*id).as_path())).collect()))
    }
}

impl ProgramOf {
    /// What `name`, written in this file's package-less code, is in a package
    /// the file joins.
    fn from_joined(&self, name: &str, index: &dyn CrossFileLookup) -> Option<SharedImport> {
        let file = *self.graph.index.get(&self.file)?;
        self.graph.joins.packages_of(file).iter().find_map(|package| {
            if index.declaring_files(package, name).is_empty() {
                return self.graph.imports.bring(package, name, index, |_| true);
            }
            Some(SharedImport { module: package.to_string(), remote: name.to_string(), keyword: false })
        })
    }
}

impl LoadGraph {
    /// What `name` is in the named `package` by a `use` in a file of it that
    /// `counts` takes, or by a package-less file loaded into it. A package
    /// with a name of its own is one package in every program.
    pub(super) fn brought_to(&self, package: &str, name: &str, index: &dyn CrossFileLookup, counts: impl Fn(&CanonicalPath) -> bool) -> Option<SharedImport> {
        self.imports
            .bring(package, name, index, |id| counts(&self.files[id as usize]))
            .or_else(|| self.from_packageless(package, name, index))
    }

    /// What the package-less files that join `package` make `name` there.
    fn from_packageless(&self, package: &str, name: &str, index: &dyn CrossFileLookup) -> Option<SharedImport> {
        let files = self.joins.files_in(package);
        if files.is_empty() {
            return None;
        }
        let root = crate::model::conventions::PERL_ROOT_PACKAGE;
        let joins = |path: &CanonicalPath| self.index.get(path).is_some_and(|id| files.binary_search(id).is_ok());
        if index.declaring_files(root, name).iter().any(|f| joins(&f.path)) {
            return Some(SharedImport { module: root.to_string(), remote: name.to_string(), keyword: false });
        }
        self.imports.bring(root, name, index, |id| files.binary_search(&id).is_ok())
    }
}

/// Whether `analysis` leaves its package to whoever loads it: nothing in it
/// says `package main`.
fn is_packageless(analysis: &FileAnalysis) -> bool {
    !analysis.namespace_ranges.iter().any(|r| r.namespace == crate::model::conventions::PERL_ROOT_PACKAGE)
}

impl Programs {
    fn of(loads: &[Loads]) -> Programs {
        let n = loads.len();
        let mut loaders: Vec<Vec<u32>> = vec![Vec::new(); n];
        for (from, to) in loads.iter().enumerate() {
            for &t in &to.files {
                loaders[t as usize].push(from as u32);
            }
        }
        // Kosaraju, with its two walks on an explicit stack: files in the
        // order their loads are finished, then groups over the loaders.
        let mut finished = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        for start in 0..n as u32 {
            let mut stack = vec![(start, 0usize)];
            if std::mem::replace(&mut seen[start as usize], true) {
                continue;
            }
            while let Some((file, next)) = stack.pop() {
                match loads[file as usize].files.get(next) {
                    Some(&to) => {
                        stack.push((file, next + 1));
                        if !std::mem::replace(&mut seen[to as usize], true) {
                            stack.push((to, 0));
                        }
                    }
                    None => finished.push(file),
                }
            }
        }
        const NONE: u32 = u32::MAX;
        let mut group = vec![NONE; n];
        let mut groups = 0;
        for &start in finished.iter().rev() {
            if group[start as usize] != NONE {
                continue;
            }
            group[start as usize] = groups;
            let mut stack = vec![start];
            while let Some(file) = stack.pop() {
                for &by in &loaders[file as usize] {
                    if group[by as usize] == NONE {
                        group[by as usize] = groups;
                        stack.push(by);
                    }
                }
            }
            groups += 1;
        }
        let mut group_loaders: Vec<Vec<u32>> = vec![Vec::new(); groups as usize];
        for (file, by) in loaders.iter().enumerate() {
            let g = group[file];
            group_loaders[g as usize].extend(by.iter().map(|&b| group[b as usize]).filter(|&b| b != g));
        }
        for l in &mut group_loaders {
            l.sort_unstable();
            l.dedup();
        }
        let loaded = loaders.iter().map(|by| !by.is_empty()).collect();
        Programs { group, loaded, loaders: group_loaders, starts: vec![OnceLock::new(); groups as usize] }
    }

    /// Whether a run may begin at `file`: nothing loads it, or only files it
    /// loads in turn.
    fn starts(&self, file: u32) -> bool {
        self.loaders[self.group[file as usize] as usize].is_empty()
    }

    /// The starting groups that reach both files.
    fn shared(&self, a: u32, b: u32) -> impl Iterator<Item = &u32> {
        let (a, b) = (self.starts_of(a), self.starts_of(b));
        let (few, many) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        few.iter().filter(|s| many.binary_search(s).is_ok())
    }

    fn starts_of(&self, file: u32) -> &[u32] {
        let group = self.group[file as usize];
        self.starts[group as usize].get_or_init(|| {
            let mut starts = Vec::new();
            let mut seen = HashSet::from([group]);
            let mut stack = vec![group];
            while let Some(g) = stack.pop() {
                let by = &self.loaders[g as usize];
                if by.is_empty() {
                    starts.push(g);
                }
                stack.extend(by.iter().copied().filter(|b| seen.insert(*b)));
            }
            starts.sort_unstable();
            starts.into_boxed_slice()
        })
    }
}

/// `path` with its `.` and `..` resolved as spelled, no file system asked.
fn lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[path = "load_graph_tests.rs"]
mod tests;
