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

use crate::model::conventions::perl_module_rel_path;
use crate::model::file_analysis::{CachedModule, CrossFileLookup, FileAnalysis, FileRole, Piece, SharedImport, StringPattern};
use crate::util::canonical_path::CanonicalPath;

/// Every held file by canonical path, and the load graph over the project's
/// share of them. The graph lives with the files it is read from, so no
/// writer of one can forget the other.
pub(crate) struct HeldFiles {
    files: DashMap<CanonicalPath, Arc<CachedModule>>,
    graph: std::sync::RwLock<Option<Arc<LoadGraph>>>,
}

impl HeldFiles {
    pub(crate) fn new() -> Self {
        HeldFiles { files: DashMap::new(), graph: Default::default() }
    }

    pub(crate) fn insert(&self, file: Arc<CachedModule>, role: FileRole) {
        let path = file.path.clone();
        let now = Arc::clone(&file);
        let before = self.files.insert(path, file);
        if role == FileRole::Workspace && !before.is_some_and(|b| same_loads(&b.analysis, &now.analysis)) {
            self.forget_graph();
        }
    }

    pub(crate) fn remove(&self, path: &CanonicalPath) -> Option<(CanonicalPath, Arc<CachedModule>)> {
        let gone = self.files.remove(path);
        if gone.is_some() {
            self.forget_graph();
        }
        gone
    }

    pub(crate) fn get(&self, path: &CanonicalPath) -> Option<dashmap::mapref::one::Ref<'_, CanonicalPath, Arc<CachedModule>>> {
        self.files.get(path)
    }

    pub(crate) fn contains_key(&self, path: &CanonicalPath) -> bool {
        self.files.contains_key(path)
    }

    pub(crate) fn iter(&self) -> dashmap::iter::Iter<'_, CanonicalPath, Arc<CachedModule>> {
        self.files.iter()
    }

    pub(crate) fn len(&self) -> usize {
        self.files.len()
    }

    fn forget_graph(&self) {
        *self.graph.write().unwrap_or_else(|e| e.into_inner()) = None;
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
}

/// Whether two analyses of one file load the same things and import the same
/// names.
fn same_loads(a: &FileAnalysis, b: &FileAnalysis) -> bool {
    a.lib_roots == b.lib_roots
        && a.file_loads.iter().map(|l| (&l.path, &l.package)).eq(b.file_loads.iter().map(|l| (&l.path, &l.package)))
        && modules_loaded(a) == modules_loaded(b)
        && a.imports.iter().map(|i| (&i.package, i.empty_import, i.brings())).eq(b.imports.iter().map(|i| (&i.package, i.empty_import, i.brings())))
}

/// The modules a file loads by name: what it imports, and the parents its
/// packages declare (`use parent 'Shop::Base'` loads the class it names).
fn modules_loaded(analysis: &FileAnalysis) -> std::collections::BTreeSet<&str> {
    let parents = analysis.package_parent_edges().flat_map(|(_, parents)| parents.iter().map(String::as_str));
    analysis.imports.iter().map(|i| i.module_name.as_str()).chain(parents).collect()
}

/// Where a relative path or a module name is looked for, past the loading
/// file's own directory and `use lib` lines.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct LoadRoots {
    pub(crate) workspace: Option<PathBuf>,
    pub(crate) search: Arc<Vec<PathBuf>>,
}

/// Where a load's path starts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Anchor {
    /// `/etc/app/config.pl`.
    Root,
    /// `./web-lib.pl`, `../web-lib.pl`: this many directories up.
    Relative { up: usize },
    /// `"$dir/web-lib.pl"`: a directory the source does not name.
    Anywhere,
}

/// A load's path by component, each as far as the source fixes it. A gap
/// stays inside its component, except at the front, where it stands for any
/// directory.
struct PathShape {
    anchor: Anchor,
    parts: Vec<StringPattern>,
}

impl PathShape {
    fn of(path: &StringPattern) -> PathShape {
        let mut shape = PathShape {
            anchor: match path.pieces().first() {
                Some(Piece::Gap) => Anchor::Anywhere,
                Some(Piece::Text(t)) if t.starts_with('/') => Anchor::Root,
                _ => Anchor::Relative { up: 0 },
            },
            parts: Vec::new(),
        };
        let mut part = StringPattern::default();
        for piece in path.pieces() {
            match piece {
                Piece::Gap => part.push(Piece::Gap),
                Piece::Text(text) => {
                    for (i, word) in text.split('/').enumerate() {
                        if i > 0 {
                            shape.close(std::mem::take(&mut part));
                        }
                        part.push(Piece::Text(word.to_string()));
                    }
                }
            }
        }
        shape.close(part);
        shape
    }

    fn close(&mut self, part: StringPattern) {
        let leads = self.parts.is_empty() && self.anchor == Anchor::Anywhere;
        match part.complete() {
            Some("" | ".") => {}
            Some("..") => {
                if self.parts.pop().is_none() {
                    if let Anchor::Relative { up } = &mut self.anchor {
                        *up += 1;
                    }
                }
            }
            None if leads && !part.fixes_text() => {}
            _ => self.parts.push(part),
        }
    }

    /// The directory the parts start in, when they are how `path` ends.
    fn start_in<'p>(&self, path: &'p Path) -> Option<&'p Path> {
        let mut names = path.components().rev();
        for part in self.parts.iter().rev() {
            if !spells(part, names.next()?.as_os_str().to_str()?) {
                return None;
            }
        }
        path.ancestors().nth(self.parts.len())
    }
}

/// Whether `pattern` may spell `text`.
fn spells(pattern: &StringPattern, text: &str) -> bool {
    fn at(pieces: &[Piece], text: &str) -> bool {
        match pieces {
            [] => text.is_empty(),
            [Piece::Text(t), rest @ ..] => text.strip_prefix(t.as_str()).is_some_and(|tail| at(rest, tail)),
            [Piece::Gap] => true,
            // The next piece is text: try each place it occurs.
            [Piece::Gap, rest @ ..] => match rest.first() {
                Some(Piece::Text(t)) => text.match_indices(t.as_str()).any(|(i, _)| at(rest, &text[i..])),
                _ => at(rest, text),
            },
        }
    }
    at(pattern.pieces(), text)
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
    loads: Vec<Vec<u32>>,
    programs: Programs,
    imports: Arc<super::shared_imports::SharedImports>,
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

impl LoadGraph {
    fn build(mut files: Vec<Arc<CachedModule>>, roots: LoadRoots) -> LoadGraph {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut graph = LoadGraph {
            roots,
            files: Vec::with_capacity(files.len()),
            index: HashMap::with_capacity(files.len()),
            by_name: HashMap::new(),
            loads: Vec::new(),
            programs: Programs::default(),
            imports: Arc::new(super::shared_imports::SharedImports::of(&files)),
        };
        for file in &files {
            graph.add(&file.path);
        }
        let mut found = HashMap::new();
        for (i, file) in files.iter().enumerate() {
            graph.loads[i] = graph.loads_of(&file.path, &file.analysis, &mut found);
        }
        graph.programs = Programs::of(&graph.loads);
        graph
    }

    fn add(&mut self, path: &CanonicalPath) -> u32 {
        let id = self.files.len() as u32;
        self.files.push(path.clone());
        self.index.insert(path.clone(), id);
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            self.by_name.entry(name.to_string()).or_default().push(id);
        }
        self.loads.push(Vec::new());
        id
    }

    /// The graph as it stands with `path` loading what `analysis` says: an
    /// open file's buffer loads what it says now, not what it said when it
    /// was saved. The graph itself when the two agree.
    pub(crate) fn as_edited(self: &Arc<Self>, path: &CanonicalPath, analysis: &FileAnalysis) -> Arc<LoadGraph> {
        let loads = self.loads_of(path, analysis, &mut HashMap::new());
        match self.index.get(path) {
            Some(&id) if self.loads[id as usize] == loads => Arc::clone(self),
            known => {
                let mut graph = LoadGraph::clone(self);
                let id = known.copied().unwrap_or_else(|| graph.add(path));
                graph.loads[id as usize] = loads;
                graph.programs = Programs::of(&graph.loads);
                Arc::new(graph)
            }
        }
    }

    /// The files `analysis`, read from `path`, loads: sorted, each once.
    /// `found` keeps which files a path may spell, since hundreds of files
    /// load one library by one spelling.
    fn loads_of(
        &self,
        path: &CanonicalPath,
        analysis: &FileAnalysis,
        found: &mut HashMap<StringPattern, Arc<(PathShape, Vec<u32>)>>,
    ) -> Vec<u32> {
        let modules = modules_loaded(analysis);
        if analysis.file_loads.is_empty() && modules.is_empty() {
            return Vec::new();
        }
        let roots = &self.roots;
        let dir = path.parent().map(Path::to_path_buf);
        let mut libs: Vec<PathBuf> = Vec::new();
        for lib in &analysis.lib_roots {
            // A join keeps an absolute `lib` as it is.
            libs.extend(roots.workspace.iter().chain(&dir).map(|base| lexical(&base.join(lib))));
        }
        let libs = libs.iter().chain(roots.search.iter()).chain(&roots.workspace);
        // `do './x.pl'` starts from the working directory, which for a script
        // tree is the script's own; a module starts from `@INC`.
        let for_paths: Vec<&PathBuf> = dir.iter().chain(libs.clone()).collect();
        let for_modules: Vec<&PathBuf> = libs.chain(&dir).collect();

        let mut out = Vec::new();
        let mut load = |spelled: &StringPattern, bases: &[&PathBuf]| {
            let hit = found.entry(spelled.clone()).or_insert_with(|| {
                let shape = PathShape::of(spelled);
                let files = self.ending_in(&shape);
                Arc::new((shape, files))
            });
            let (shape, files) = &**hit;
            out.extend(self.from_bases(shape, files, bases).into_iter().filter(|&f| self.files[f as usize] != *path));
        };
        for l in &analysis.file_loads {
            load(&l.path, &for_paths);
        }
        for module in modules {
            load(&StringPattern::text(perl_module_rel_path(module)), &for_modules);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Every file whose path ends the way `shape` does.
    fn ending_in(&self, shape: &PathShape) -> Vec<u32> {
        let ends = |f: &u32| shape.start_in(&self.files[*f as usize]).is_some();
        match shape.parts.last().map(StringPattern::complete) {
            None => Vec::new(),
            Some(Some(name)) => self.by_name.get(name).into_iter().flatten().copied().filter(ends).collect(),
            Some(None) => (0..self.files.len() as u32).filter(ends).collect(),
        }
    }

    /// Which of `files` a load of `shape` runs. A relative path runs the one
    /// under the first base that has it. When no base has it, the program is
    /// started from a directory nothing here names, and any of them may be
    /// the one.
    fn from_bases(&self, shape: &PathShape, files: &[u32], bases: &[&PathBuf]) -> Vec<u32> {
        let under = |dir: &Path| -> Vec<u32> {
            files.iter().copied().filter(|&f| shape.start_in(&self.files[f as usize]) == Some(dir)).collect()
        };
        match shape.anchor {
            Anchor::Anywhere => files.to_vec(),
            Anchor::Root => under(Path::new("/")),
            Anchor::Relative { up } => bases
                .iter()
                .filter_map(|base| base.ancestors().nth(up))
                .map(under)
                .find(|hits| !hits.is_empty())
                .unwrap_or_else(|| files.to_vec()),
        }
    }

    /// Whether some program runs both files.
    pub(crate) fn run_together(&self, a: &CanonicalPath, b: &CanonicalPath) -> bool {
        if a == b {
            return true;
        }
        let (Some(&a), Some(&b)) = (self.index.get(a), self.index.get(b)) else { return false };
        let (a, b) = (self.programs.starts_of(a), self.programs.starts_of(b));
        let (few, many) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        few.iter().any(|s| many.binary_search(s).is_ok())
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
        self.index.get(path).map(|&i| self.loads[i as usize].iter().map(|&f| &self.files[f as usize]).collect()).unwrap_or_default()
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

    fn tied(&self, files: &[CanonicalPath]) -> HashSet<CanonicalPath> {
        self.graph.tied(&self.file, files)
    }

    fn imported_elsewhere(&self, package: &str, name: &str, index: &dyn CrossFileLookup) -> Option<SharedImport> {
        let main = package == crate::model::conventions::PERL_ROOT_PACKAGE;
        self.graph.imports.bring(package, name, index, |id| {
            let path = &self.graph.files[id as usize];
            *path != self.file && (!main || self.runs(path))
        })
    }
}

impl Programs {
    fn of(loads: &[Vec<u32>]) -> Programs {
        let n = loads.len();
        let mut loaders: Vec<Vec<u32>> = vec![Vec::new(); n];
        for (from, to) in loads.iter().enumerate() {
            for &t in to {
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
                match loads[file as usize].get(next) {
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
