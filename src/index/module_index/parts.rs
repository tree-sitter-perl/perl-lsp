//! Reverse-edge index bundle plus the registration tokens: `ModuleEdgeIndexes`,
//! the pre-strip Pack/Workspace registration parts, and the surface-write types.

use super::*;
use crate::model::file_analysis::{DeclKind, SymbolDetail};

/// The files declaring one name, held in path order.
///
/// Path order is the candidate order every consumer scan, union and
/// tie-break leans on. It is kept at the write so a read is a plain copy:
/// sorting per lookup made a bucket shared by hundreds of files (a script
/// tree whose files all declare into `main`) the hottest thing in a run.
/// One entry per path — a re-registered file replaces its own candidate.
#[derive(Default, Clone)]
pub struct DefCandidates {
    files: Vec<Arc<CachedModule>>,
    /// How many of `files` a load of the name finds
    /// (`CachedModule::loads_as`). Counted at the write, so a read of a name
    /// hundreds of files declare and none loads as (`main`) compares no path.
    loading: usize,
}

impl DefCandidates {
    /// Add `cand`, which declares `name`, the name this set is filed under.
    pub fn upsert(&mut self, name: &str, cand: Arc<CachedModule>) {
        match self.files.binary_search_by(|c| c.path.cmp(&cand.path)) {
            Ok(i) => {
                self.loading -= usize::from(self.files[i].loads_as(name));
                self.loading += usize::from(cand.loads_as(name));
                self.files[i] = cand;
            }
            Err(i) => {
                self.loading += usize::from(cand.loads_as(name));
                self.files.insert(i, cand);
            }
        }
    }

    pub fn remove_path(&mut self, name: &str, path: &std::path::Path) {
        if let Ok(i) = self.files.binary_search_by(|c| c.path.as_path().cmp(path)) {
            self.loading -= usize::from(self.files.remove(i).loads_as(name));
        }
    }

    pub fn to_vec(&self) -> Vec<Arc<CachedModule>> {
        self.files.clone()
    }

    /// Whether one of these files is a copy of the module, and does not only
    /// open the package.
    pub fn may_have_copies(&self) -> bool {
        self.loading != 0
    }
}

impl std::ops::Deref for DefCandidates {
    type Target = [Arc<CachedModule>];
    fn deref(&self) -> &Self::Target {
        &self.files
    }
}

/// One reverse-index bucket: the modules filed under a key, in name order,
/// each with how many files file it there.
///
/// The count is what makes a file's departure local. A package has many files,
/// and two of them may declare the same name: without the count, taking one
/// file's edges back means filing every other file of the package again, which
/// for a package of N files (`main` in a script tree) is N squared.
///
/// `new` is declared by every module, so its bucket is the workspace: a large
/// bucket is a tree, where a sorted list would move half of itself per insert.
/// Buckets are overwhelmingly tiny, and those stay a short list.
#[derive(Default, Clone)]
pub struct ModuleBucket {
    few: Vec<(String, u32)>,
    many: std::collections::BTreeMap<String, u32>,
}

/// Above this a bucket is a tree.
const BUCKET_LIST_MAX: usize = 32;

impl ModuleBucket {
    /// One more file files `module` here.
    pub fn add(&mut self, module: &str) {
        match self.count_mut(module) {
            Some(n) => *n += 1,
            None => self.join(module),
        }
    }

    /// `module` is here, however often it says so: for the edges nothing
    /// takes back, which their readers check again.
    pub fn mark(&mut self, module: &str) {
        if !self.contains(module) {
            self.join(module);
        }
    }

    /// One file that filed `module` here no longer does.
    pub fn remove(&mut self, module: &str) {
        let Some(n) = self.count_mut(module) else { return };
        *n -= 1;
        if *n > 0 {
            return;
        }
        if self.many.is_empty() {
            self.few.retain(|(m, _)| m != module);
        } else {
            self.many.remove(module);
        }
    }

    fn count_mut(&mut self, module: &str) -> Option<&mut u32> {
        if self.many.is_empty() {
            self.few.iter_mut().find(|(m, _)| m == module).map(|(_, n)| n)
        } else {
            self.many.get_mut(module)
        }
    }

    fn join(&mut self, module: &str) {
        if self.many.is_empty() && self.few.len() < BUCKET_LIST_MAX {
            let at = self.few.partition_point(|(m, _)| m.as_str() < module);
            self.few.insert(at, (module.to_string(), 1));
            return;
        }
        self.many.extend(self.few.drain(..));
        self.many.insert(module.to_string(), 1);
    }

    /// How many files file `module` here.
    pub fn files(&self, module: &str) -> u32 {
        if self.many.is_empty() {
            self.few.iter().find(|(m, _)| m == module).map_or(0, |(_, n)| *n)
        } else {
            self.many.get(module).copied().unwrap_or(0)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.few.is_empty() && self.many.is_empty()
    }

    pub fn contains(&self, module: &str) -> bool {
        self.files(module) > 0
    }

    /// The module names, in name order.
    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.few.iter().map(|(m, _)| m).chain(self.many.keys())
    }

    pub fn to_vec(&self) -> Vec<String> {
        self.iter().cloned().collect()
    }
}

/// The reverse-edge maps over the module cache, bundled so every feed
/// site updates all of them in lockstep. Every map answers "which
/// modules…" for a different edge:
///
/// - `names`: symbol/export name → modules declaring or exporting it.
///   The single generic "find me modules with symbol X" primitive —
///   hover, signature help, goto-def, auto-import, and the
///   unimported-completion path all route through it instead of
///   reinventing per-feature cache walks. Covers every module-visible
///   symbol kind (Sub, Method, Package, Class, Module, HashKeyDef,
///   Handler) plus the export/export_ok lists (XS exporters name
///   functions with no Perl body). Callers wanting narrower semantics
///   filter via per-module inspection.
/// - `bridges`: class → modules declaring a `PluginNamespace` whose
///   `bridges` list contains `Home::Class(class)`. The one reverse
///   index for plugin-synthesized content; queried through
///   `for_each_entity_bridged_to`.
/// - `children`: parent class/role → modules containing a package
///   that `isa`/composes it (inverse `PackageFacts::parents`). The
///   long-distance primitive: "who composes this role" /
///   "who subclasses this class" in O(1).
///
/// The bundle exists because the feeds must never diverge across the
/// dependency landing and workspace registration — a map fed on one path
/// but not the other serves one tier and starves the other (the twice-paid
/// B6 lesson). One `feed()` per site makes a missed map unrepresentable.
pub struct ModuleEdgeIndexes {
    pub(super) names: DashMap<String, ModuleBucket>,
    pub(super) bridges: DashMap<String, ModuleBucket>,
    pub(super) children: DashMap<String, ModuleBucket>,
    /// primary template → modules declaring a specialization of it (inverse
    /// `FileAnalysis.pack.specializes`). The `Specializes` family edge's
    /// cross-file half; member resolution never reads it.
    pub(super) specs: DashMap<String, ModuleBucket>,
    /// package → modules with a sub/method ATTRIBUTED to it
    /// (`FileAnalysis::provided_packages`): what the enrichment key of a
    /// file that reads the package is made of. A cross-package typeglob
    /// install is why the key can differ from the module's registration
    /// name. Who declares one name of a package is `declaring`'s.
    pub(super) providers: DashMap<String, ModuleBucket>,
    /// header path → paths of the files whose directives resolve to it
    /// (inverse `IncludeDirective::target`): "who includes this header"
    /// without a sweep. Keyed and membered by canonical PATH — an include
    /// names a file, not a module — so it sits outside the module-keyed
    /// purge record: an include-only file wins no name to purge. A stale
    /// member (an edit dropped the directive, the file went) is rechecked
    /// against the includer's current analysis at read.
    pub(super) includers: DashMap<String, ModuleBucket>,
    /// module member → paths of the files whose module binds it to an
    /// import (`FileAnalysis::module_members`): `click.Group` names
    /// `click.core.Group` because `click/__init__.py` imports it. Path-keyed
    /// like `includers`, for the same reason, and rechecked the same way. A
    /// file that binds every name of another module is under its own module's
    /// name: which names those are is the other module's to say.
    pub(super) members: DashMap<String, ModuleBucket>,
    /// What each FILE last said of itself, read off the WHOLE analysis: a
    /// symbol-EVICTED copy (a deferred registration after the workspace
    /// indexer strips) files this instead of reading empty vecs and silently
    /// blinding `modules_with_symbol`/`find_exporters`. Keyed by PATH, not
    /// module name: several files can fill one package (Perl reopens packages
    /// anywhere), and a name-keyed record would file one file's names for its
    /// siblings. `remove_path_record` drops it when the file itself goes.
    name_records: DashMap<std::path::PathBuf, Arc<FileEdges>>,
    /// The shared names of those records by the package they fill.
    fill: super::package_fill::PackageFill,
    /// module name → what each file under it filed there: the record a
    /// file's edges are taken back by, so a file that changes or goes costs
    /// its own edges and no other file's.
    filed: DashMap<String, std::collections::HashMap<std::path::PathBuf, Arc<Filed>>>,
    /// callable name → the modules declaring one of that name that never
    /// comes back as far as its own file can tell, with how each package's
    /// callable of the name ends (`docs/adr/cfg-tier.md` §Effects): the
    /// one-hop answer for a gate on a callable defined elsewhere, and the
    /// pre-filter that lets every other gate pass unresolved. Derived from
    /// the same feed as `names`.
    pub(super) ends: DashMap<String, std::collections::BTreeMap<String, ModuleEnds>>,
}

/// How one file's callables of one name end, by the package each is in
/// (`None`: a callable no package holds, a pack's free function), in package
/// order.
type EndsByPackage = Vec<(Option<String>, crate::model::witnesses::Ends)>;

/// One module's callables of one name, a row for each file that says how they
/// end: how each package's ends, so a call that names its package
/// (`Carp::croak`, or `croak` imported from Carp) reads that package's
/// alone, and a sibling of the name in another package (Carp's
/// `*{"warnings::$_"} = \&$_` installs) cannot widen it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ModuleEnds(std::collections::BTreeMap<std::path::PathBuf, EndsByPackage>);

impl ModuleEnds {
    /// Whether one of the `files` that file the name under the module has no
    /// row: its callable comes back without writing its arguments, in a
    /// package the name list does not say, so every package may.
    fn widened(&self, files: u32) -> bool {
        self.0.len() < files as usize
    }

    /// Every package's callable of the name, joined.
    fn joined(&self, files: u32) -> crate::model::witnesses::Ends {
        use crate::model::witnesses::Ends;
        let e = self.0.values().flatten().fold(Ends::empty(), |acc, (_, e)| acc | *e);
        if self.widened(files) { e | Ends::COMPLETES } else { e }
    }

    /// `package`'s callable of the name; `None` when the module declares
    /// none there.
    fn of_package(&self, package: &str, files: u32) -> Option<crate::model::witnesses::Ends> {
        use crate::model::witnesses::Ends;
        let here = self
            .0
            .values()
            .filter_map(|ends| {
                let at = ends.binary_search_by(|(p, _)| p.as_deref().cmp(&Some(package))).ok()?;
                Some(ends[at].1)
            })
            .reduce(|a, b| a | b);
        match here {
            Some(e) if self.widened(files) => Some(e | Ends::COMPLETES),
            None if self.widened(files) => Some(Ends::all()),
            here => here,
        }
    }
}

/// Which module names a file's edges go under.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FiledUnder {
    /// A project file is a candidate under every package it declares, so
    /// each package takes what is its own.
    EachPackage,
    /// A dependency is a candidate under the name the map placed it by, so
    /// that name takes everything.
    OneName,
}

/// What one file files under one module name, per map.
#[derive(Default, Clone, PartialEq)]
struct Filed {
    /// Every name that is not one of `callables`.
    names: Vec<String>,
    /// The subs and methods the package holds.
    callables: Vec<String>,
    providers: Vec<String>,
    bridges: Vec<String>,
    children: Vec<String>,
    specs: Vec<String>,
    /// How the file's callables of a name end, for each name one of them
    /// never comes back or writes its arguments under. Every package of the
    /// file that has the name has a row, an empty one where the name is no
    /// callable there, so a file never widens its own answer.
    ends: std::collections::BTreeMap<String, EndsByPackage>,
}

impl Filed {
    fn seal(&mut self) {
        let callables: std::collections::HashSet<&str> = self.callables.iter().map(String::as_str).collect();
        self.names.retain(|n| !callables.contains(n.as_str()));
        for keys in [&mut self.names, &mut self.callables, &mut self.providers, &mut self.bridges, &mut self.children, &mut self.specs] {
            keys.sort_unstable();
            keys.dedup();
            keys.shrink_to_fit();
        }
    }
}

/// What one FILE says for the edge maps, by the package that says it, all
/// read together off the whole analysis so a stripped copy can never file one
/// and miss another. A name is filed under its own package alone: under every
/// package of the file, a file of a thousand packages holds each of its names
/// a thousand times.
#[derive(Default)]
pub(crate) struct FileEdges {
    /// What names no package the file declares (an export list, a bridge, a
    /// sub installed into another file's package) is under the first one:
    /// one name is enough to reach the file.
    by_package: std::collections::HashMap<String, Arc<Filed>>,
    /// What each package gets past the callables filed under it: those of a
    /// package the file does not declare (`sub Other::f`, a sub installed
    /// there), which are among the first package's `names`, and the variables
    /// declared for a whole package, which no edge map holds.
    fills: std::collections::BTreeMap<String, Vec<String>>,
    /// The callables the file only declares (`sub NAME;`), by package. Kept
    /// out of every edge map: those say what a file defines, and a
    /// declaration answers only where no file does.
    bodiless: std::collections::BTreeMap<String, Vec<String>>,
    /// The analysis content these were read from: a file fed under each of
    /// its packages is read once.
    content: Option<crate::model::file_analysis::Content>,
}

impl FileEdges {
    /// The names the file shares, by the package they land in.
    fn shared(&self) -> super::package_fill::Declared<'_> {
        let mut out: super::package_fill::Declared<'_> = Default::default();
        for (p, own) in self.by_package.iter().filter(|(_, own)| !own.callables.is_empty()) {
            out.entry(p).or_default()[0] = &own.callables;
        }
        for (p, names) in &self.fills {
            out.entry(p).or_default()[1] = names;
        }
        for (p, names) in &self.bodiless {
            out.entry(p).or_default()[2] = names;
        }
        out
    }

    fn under(&self, module_name: &str, scope: FiledUnder) -> Arc<Filed> {
        if let (FiledUnder::EachPackage, Some(own)) = (scope, self.by_package.get(module_name)) {
            return Arc::clone(own);
        }
        let mut all = Filed::default();
        for own in self.by_package.values() {
            all.names.extend_from_slice(&own.names);
            all.callables.extend_from_slice(&own.callables);
            all.providers.extend_from_slice(&own.providers);
            all.bridges.extend_from_slice(&own.bridges);
            all.children.extend_from_slice(&own.children);
            all.specs.extend_from_slice(&own.specs);
            for (name, ends) in &own.ends {
                all.ends.entry(name.clone()).or_default().extend(ends.iter().cloned());
            }
        }
        all.seal();
        for ends in all.ends.values_mut() {
            ends.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        }
        Arc::new(all)
    }
}

impl ModuleEdgeIndexes {
    pub fn new() -> Self {
        ModuleEdgeIndexes {
            names: DashMap::new(),
            bridges: DashMap::new(),
            children: DashMap::new(),
            specs: DashMap::new(),
            providers: DashMap::new(),
            includers: DashMap::new(),
            members: DashMap::new(),
            name_records: DashMap::new(),
            fill: Default::default(),
            filed: DashMap::new(),
            ends: DashMap::new(),
        }
    }

    /// File what `analysis` says under `module_name`, in place of what `path`
    /// filed there before. With `file_pack_class`, the only write path into
    /// the maps `retract` takes back from.
    pub(crate) fn feed(&self, module_name: &str, path: &std::path::Path, analysis: &FileAnalysis, scope: FiledUnder) {
        let edges = if analysis.symbols_are_evicted() {
            // No record: a stripped copy never read whole. It should not
            // happen; its export names are better than nothing.
            let held = self.name_records.get(path).map(|r| Arc::clone(&r));
            held.unwrap_or_else(|| Arc::new(Self::file_edges(analysis, std::iter::empty())))
        } else {
            self.record_whole(path, analysis)
        };
        self.file(module_name, path, edges.under(module_name, scope));
    }

    /// File a pack class's parents and the primaries it specializes, in place
    /// of what `path` said of the class before.
    pub(crate) fn file_pack_class(&self, class: &str, path: &std::path::Path, parents: &[String], primaries: &[&str]) {
        let mut own = Filed {
            children: parents.to_vec(),
            specs: primaries.iter().map(|p| p.to_string()).collect(),
            ..Filed::default()
        };
        own.seal();
        self.file(class, path, Arc::new(own));
    }

    /// Take back what `path` filed under `module_name`.
    pub(crate) fn retract(&self, module_name: &str, path: &std::path::Path) {
        let gone = self.filed.get_mut(module_name).and_then(|mut files| files.remove(path));
        self.filed.remove_if(module_name, |_, files| files.is_empty());
        if let Some(gone) = gone {
            self.take_back(module_name, path, &gone);
        }
    }

    fn file(&self, module_name: &str, path: &std::path::Path, now: Arc<Filed>) {
        crate::util::ghost_stats::count_by("edges.names_fed", (now.names.len() + now.callables.len() + now.providers.len()) as u64);
        let before = self
            .filed
            .entry(module_name.to_string())
            .or_default()
            .insert(path.to_path_buf(), Arc::clone(&now));
        if let Some(before) = before {
            if before == now {
                return;
            }
            self.take_back(module_name, path, &before);
        }
        for (map, keys) in self.maps_of(&now) {
            for key in keys {
                match map.get_mut(key) {
                    Some(mut bucket) => bucket.add(module_name),
                    None => map.entry(key.clone()).or_default().add(module_name),
                }
            }
        }
        for (name, ends) in &now.ends {
            let mut modules = self.ends.entry(name.clone()).or_default();
            modules.entry(module_name.to_string()).or_default().0.insert(path.to_path_buf(), ends.clone());
        }
    }

    fn take_back(&self, module_name: &str, path: &std::path::Path, gone: &Filed) {
        for (map, keys) in self.maps_of(gone) {
            for key in keys {
                if let Some(mut bucket) = map.get_mut(key) {
                    bucket.remove(module_name);
                }
                // An emptied key reads like one never filed, so no reader
                // needs an empty-bucket arm.
                map.remove_if(key, |_, b| b.is_empty());
            }
        }
        for name in gone.ends.keys() {
            if let Some(mut modules) = self.ends.get_mut(name) {
                if let Some(rows) = modules.get_mut(module_name) {
                    rows.0.remove(path);
                    if rows.0.is_empty() {
                        modules.remove(module_name);
                    }
                }
            }
            self.ends.remove_if(name, |_, modules| modules.is_empty());
        }
    }

    /// Each map with the keys `filed` holds for it. The destructuring makes a
    /// new kind of edge say which map it goes to.
    fn maps_of<'a>(&'a self, filed: &'a Filed) -> [(&'a DashMap<String, ModuleBucket>, &'a [String]); 6] {
        let Filed { names, callables, providers, bridges, children, specs, ends: _ } = filed;
        [
            (&self.names, names),
            (&self.names, callables),
            (&self.providers, providers),
            (&self.bridges, bridges),
            (&self.children, children),
            (&self.specs, specs),
        ]
    }

    /// Publish ONE include edge (header → including file).
    pub fn publish_includer(&self, header: &str, includer: &str) {
        self.includers.entry(header.to_string()).or_default().mark(includer);
    }

    /// Publish ONE module-member edge (member → the file binding it).
    pub fn publish_member(&self, member: &str, path: &str) {
        self.members.entry(member.to_string()).or_default().mark(path);
    }

    /// Test-only: the whole edge state, canonically ordered, for comparing
    /// two purge implementations.
    #[cfg(test)]
    pub fn snapshot(&self) -> Vec<(&'static str, String, Vec<String>)> {
        let mut out = Vec::new();
        for (label, map) in [
            ("names", &self.names),
            ("bridges", &self.bridges),
            ("children", &self.children),
            ("specs", &self.specs),
            ("providers", &self.providers),
            ("includers", &self.includers),
            ("members", &self.members),
        ] {
            for e in map.iter() {
                out.push((label, e.key().clone(), e.value().to_vec()));
            }
        }
        out.sort();
        out
    }

    /// Test-only bucket readers: the maps are `pub(super)`, and these
    /// contracts are what the perf rewrite rests on.
    #[cfg(test)]
    pub fn specs_for(&self, primary: &str) -> Vec<String> {
        self.specs.get(primary).map(|b| b.to_vec()).unwrap_or_default()
    }
    #[cfg(test)]
    pub fn children_of(&self, parent: &str) -> Vec<String> {
        self.children.get(parent).map(|b| b.to_vec()).unwrap_or_default()
    }

    /// Record what `path` says from a WHOLE analysis, for a later `feed` of
    /// its stripped copy: the pre-strip half of the split workspace
    /// registration, where the filing itself waits for the blob COMMIT but
    /// only the whole analysis can spell the names. How each callable ends
    /// comes from the file's `surface`: a warm copy holds its symbols and not
    /// the bag that says so.
    pub fn record_names(&self, path: &std::path::Path, analysis: &FileAnalysis, surface: &crate::model::surface::Surface) {
        debug_assert!(!analysis.symbols_are_evicted());
        self.record(path, Arc::new(Self::file_edges(analysis, surface.callable_ends())));
    }

    /// The record of a whole copy, read once per content.
    pub(crate) fn record_whole(&self, path: &std::path::Path, analysis: &FileAnalysis) -> Arc<FileEdges> {
        let held = self.name_records.get(path).map(|r| Arc::clone(&r));
        let content = analysis.content_generation();
        held.filter(|r| content.is_some() && r.content == content).unwrap_or_else(|| {
            let read = Arc::new(Self::file_edges(analysis, crate::model::surface::callable_ends(analysis).into_iter()));
            self.record(path, Arc::clone(&read));
            read
        })
    }

    /// The one write of a file's record.
    fn record(&self, path: &std::path::Path, now: Arc<FileEdges>) {
        let before = self.name_records.insert(path.to_path_buf(), Arc::clone(&now));
        let before = before.as_deref().map(FileEdges::shared).unwrap_or_default();
        self.fill.note(path, &before, &now.shared());
    }

    /// The files defining `name`, a callable or a variable of the whole
    /// package, in `package`, in path order.
    pub(crate) fn declaring(&self, package: &str, name: &str) -> Vec<std::path::PathBuf> {
        self.stating(super::package_fill::Stating::Defined, package, name)
    }

    /// The files that only declare the callable `name` in `package`
    /// (`sub NAME;`), in path order.
    pub(crate) fn declaring_bodiless(&self, package: &str, name: &str) -> Vec<std::path::PathBuf> {
        self.stating(super::package_fill::Stating::Bodiless, package, name)
    }

    fn stating(&self, how: super::package_fill::Stating, package: &str, name: &str) -> Vec<std::path::PathBuf> {
        use super::package_fill::Stating;
        self.fill.stating(how, package, name, |path, read| {
            if let Some(rec) = self.name_records.get(path) {
                let own = rec.by_package.get(package).map_or(&[][..], |own| &own.callables);
                own.iter().chain(rec.fills.get(package).into_iter().flatten()).for_each(|name| read(Stating::Defined, name));
                rec.bodiless.get(package).into_iter().flatten().for_each(|name| read(Stating::Bodiless, name));
            }
        })
    }

    /// Whether any file says `name`.
    pub fn declared(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }

    /// Whether some module's callable named `name` never comes back.
    pub fn callable_never_completes(&self, name: &str) -> bool {
        self.ends.get(name).is_some_and(|modules| {
            modules.values().flat_map(|m| m.0.values().flatten()).any(|(_, e)| !e.completes())
        })
    }

    /// How a call to a callable named `name` that another file defines
    /// ends, joined over every indexed module declaring the name: `None`
    /// when none has a row (each comes back and writes none of its
    /// arguments: the top, and the pre-filter, so such a gate passes
    /// unresolved).
    // TODO(effect-visibility): every declaring module is a candidate, not
    // only those the caller sees, so a name a returning callable shares
    // anywhere answers the top. Rule: the declaring modules the
    // caller sees, once the definition lookup grows a free-function tier
    // (`ScopedLookup`).
    pub fn callable_ends(&self, name: &str) -> Option<crate::model::witnesses::Ends> {
        use crate::model::witnesses::Ends;
        let rows = self.ends.get(name)?;
        let definers = self.names.get(name);
        let mut out = rows
            .iter()
            .fold(Ends::empty(), |acc, (m, r)| acc | r.joined(definers.as_ref().map_or(0, |d| d.files(m))));
        let unknown = definers.as_ref().is_some_and(|d| d.iter().any(|m| !rows.contains_key(m)));
        // A definer without a row comes back without writing what it is
        // handed, but may end any other way.
        if unknown {
            out |= Ends::all() - Ends::WRITES_ARGS;
        }
        Some(out)
    }

    /// How a call to `class`'s own `name` ends, from the files providing
    /// `class`: absent where none of them declares the name, the top where
    /// one does and is not known not to come back.
    pub fn member_ends(&self, class: &str, name: &str) -> crate::model::file_analysis::MemberEnds {
        use crate::model::file_analysis::MemberEnds;
        use crate::model::witnesses::Ends;
        let Some(providers) = self.providers.get(class) else { return MemberEnds::Unknown };
        let declarers = self.names.get(name);
        let rows = self.ends.get(name);
        let mut out: Option<Ends> = None;
        for m in providers.iter() {
            let files = declarers.as_ref().map_or(0, |d| d.files(m));
            if files == 0 {
                continue;
            }
            // A module with no row declares only callables of the name that
            // may come back and write none of their arguments; one with a
            // row says which package's is which.
            let e = match rows.as_ref().and_then(|r| r.get(m)) {
                Some(row) => match row.of_package(class, files) {
                    Some(e) => e,
                    None => continue,
                },
                None => Ends::all() - Ends::WRITES_ARGS,
            };
            out = Some(out.map_or(e, |o| o | e));
        }
        out.map_or(MemberEnds::Absent, MemberEnds::Declared)
    }

    /// Drop `path`'s recorded name list (the file itself is gone).
    pub fn remove_path_record(&self, path: &std::path::Path) {
        if let Some((_, gone)) = self.name_records.remove(path) {
            self.fill.note(path, &gone.shared(), &Default::default());
        }
    }

    /// Everything `feed` files of `analysis`, by package.
    ///
    /// `names` covers what `find_exporters` might need to locate a module by:
    /// declared module-visible symbols plus the export/export_ok lists.
    /// Variables and fields are skipped: file-local, not queryable across
    /// files.
    fn file_edges<'s>(analysis: &FileAnalysis, ends: impl Iterator<Item = crate::model::surface::CallableEnds<'s>>) -> FileEdges {
        use crate::model::witnesses::Ends;
        let declared = super::package_names(analysis);
        // A file with no `package` line fills `main`, under no module name.
        let first = declared.first().map_or(crate::model::conventions::PERL_ROOT_PACKAGE, |(p, _)| p.as_str());
        let mut by_package: std::collections::HashMap<&str, Filed> =
            declared.iter().map(|(p, _)| (p.as_str(), Filed::default())).collect();
        by_package.entry(first).or_default();
        let known: std::collections::HashSet<&str> = by_package.keys().copied().collect();
        let home = |package: Option<&'_ str>| package.and_then(|p| known.get(p).copied()).unwrap_or(first);
        macro_rules! own {
            ($package:expr) => {
                by_package.get_mut(home($package)).expect("every home has an entry")
            };
        }

        let mut fills: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        let mut bodiless: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        let gated = analysis.gated_candidates();
        for sym in analysis.symbols().every().chain(&gated.symbols) {
            if sym.flags.contains(crate::model::file_analysis::SymbolFlags::BODILESS) {
                if analysis.definition_of_declaration(sym).is_none() {
                    let package = sym.package.as_deref().unwrap_or(crate::model::conventions::PERL_ROOT_PACKAGE);
                    bodiless.entry(package.to_string()).or_default().push(sym.name.clone());
                }
                continue;
            }
            let package = match sym.kind {
                SymKind::Package | SymKind::Class => Some(sym.name.as_str()),
                SymKind::Variable => {
                    if let (SymbolDetail::Variable { decl_kind: DeclKind::PackageWide, .. }, Some(p)) = (&sym.detail, &sym.package) {
                        fills.entry(p.clone()).or_default().push(sym.name.clone());
                    }
                    continue;
                }
                SymKind::Sub | SymKind::Method | SymKind::Module | SymKind::HashKeyDef | SymKind::Handler => {
                    sym.package.as_deref()
                }
                _ => continue,
            };
            if let (SymKind::Sub | SymKind::Method, Some(p)) = (sym.kind, package) {
                if known.contains(p) {
                    own!(package).callables.push(sym.name.clone());
                    continue;
                }
                fills.entry(p.to_string()).or_default().push(sym.name.clone());
            }
            own!(package).names.push(sym.name.clone());
        }
        own!(None).names.extend(analysis.export.iter().chain(&analysis.export_ok).cloned());
        for package in analysis.provided_packages() {
            own!(Some(package.as_str())).providers.push(package.clone());
        }
        own!(None).bridges.extend(analysis.bridge_classes());
        // `use parent`/`use base`/`@ISA`/`class :isa`/`:does`/`with` all land
        // in the parents, so `children` covers inheritance and role
        // composition alike.
        for (package, parents) in analysis.package_parent_edges() {
            own!(Some(package.as_str())).children.extend_from_slice(parents);
        }
        for (class, primary) in analysis.pack.specializes.every() {
            own!(Some(class.as_str())).specs.push(primary.clone());
        }

        // Every package's callable of a name, kept for each name one of them
        // never comes back or writes its arguments under, so a returning one
        // anywhere in the file keeps an unqualified ask from closing a gate
        // it may answer, and a qualified ask reads its own package.
        type ByPackage<'s> = std::collections::BTreeMap<Option<&'s str>, Ends>;
        let mut by_name: std::collections::BTreeMap<&str, ByPackage> = std::collections::BTreeMap::new();
        for c in ends {
            *by_name.entry(c.name).or_default().entry(c.package).or_insert(Ends::empty()) |= c.ends;
        }
        by_name.retain(|_, packages| packages.values().any(|e| !e.contains(Ends::COMPLETES) || e.contains(Ends::WRITES_ARGS)));
        for (name, packages) in &by_name {
            for (package, e) in packages {
                own!(*package).ends.entry(name.to_string()).or_default().push((package.map(str::to_string), *e));
            }
        }
        for own in by_package.values_mut() {
            own.seal();
            for name in own.names.iter().chain(&own.callables).filter(|n| by_name.contains_key(n.as_str())) {
                own.ends.entry(name.clone()).or_default();
            }
        }
        for names in fills.values_mut().chain(bodiless.values_mut()) {
            names.sort_unstable();
            names.dedup();
        }
        FileEdges {
            fills,
            bodiless,
            by_package: by_package.into_iter().map(|(p, own)| (p.to_string(), Arc::new(own))).collect(),
            content: analysis.content_generation(),
        }
    }
}

/// Async LSP handlers read from `cache` (zero I/O). The background resolver
/// thread populates the cache by parsing `.pm` files in-process.
/// The pack registration TOKEN: the (possibly stripped) arc to register
/// plus the whole-analysis halves — feed, specialization edges, projected
/// surface — all extracted BEFORE the strip. Fields are PRIVATE and the
/// struct is minted ONLY by the choke points in this module
/// (`prepare_pack_parts` = the reads-whole-before-evict strip, `whole` =
/// a deliberate whole-copy door, `from_warm_stub` = a persisted token
/// rehydrated). Holding one is the compile-time proof that a resident
/// `FileAnalysis` reached registration through one of those seams — a new
/// caller cannot hand `register_symbols_inner` a loose whole arc.
pub(crate) struct PackRegistrationParts {
    pub(super) arc: Arc<FileAnalysis>,
    pub(super) feed: Vec<crate::model::file_analysis::FiledName>,
    pub(super) specs: Vec<(String, String)>,
    pub(super) surface: Option<crate::model::surface::Surface>,
}

impl PackRegistrationParts {
    /// The arc registration stores (read for persistence — `include_closure`
    /// — and for stub encoding).
    pub(crate) fn arc(&self) -> &Arc<FileAnalysis> {
        &self.arc
    }
    pub(crate) fn feed(&self) -> &[crate::model::file_analysis::FiledName] {
        &self.feed
    }
    pub(crate) fn specs(&self) -> &[(String, String)] {
        &self.specs
    }
    /// The projected surface — valid only BEFORE `record_surface` takes it.
    /// Panics after, rather than handing back an empty one: the caller that
    /// reads this encodes a warm stub, and an empty surface baked into a
    /// persisted stub is served as valid on every later warm start. A loud
    /// ordering failure beats a stub that is quietly wrong across sessions.
    pub(crate) fn surface(&self) -> &crate::model::surface::Surface {
        self.surface
            .as_ref()
            .expect("read the surface before record_surface takes it")
    }

    /// A whole-copy token minted from an already-`Arc`'d analysis: the feed
    /// reads the whole `symbols`, the surface projects from the whole bag.
    /// The deliberate whole-copy front door (`register_symbols`) — bounded,
    /// tripwire-counted at its call sites.
    pub(crate) fn whole(arc: Arc<FileAnalysis>) -> Self {
        let (feed, specs) = ModuleIndex::prepare_pack_feed(&arc);
        let surface = crate::model::surface::Surface::project(&arc);
        PackRegistrationParts { arc, feed, specs, surface: Some(surface) }
    }

    /// Rehydrate a token from a warm stub — the persisted form of a prior
    /// `prepare_pack_parts` output (`encode_stub` was fed exactly these
    /// halves). The proof-of-strip is the persistence itself: a stub only
    /// exists because a fully-stripped copy was written.
    pub(crate) fn from_warm_stub(stub: crate::index::module_cache::WarmStub) -> Self {
        PackRegistrationParts {
            arc: Arc::new(stub.skeleton),
            feed: stub.feed,
            specs: stub.specs,
            surface: Some(stub.surface),
        }
    }

    /// Record this file's span-free surface (the freshness write half).
    /// Separate from registration so the deferred-writer path can record
    /// pre-COMMIT (session-local) while the residency half waits for the
    /// commit; the sync front doors record then register in sequence.
    ///
    /// TAKES the surface rather than cloning it. Registration discards it
    /// (`surface: _`), so a token that rides the bounded persist queue would
    /// otherwise carry a payload whose only remaining use is to be dropped.
    /// Calling this twice records an empty surface the second time — the one
    /// caller shape is record-then-hand-off, and every call site does that.
    pub(crate) fn record_surface(
        &mut self,
        idx: &ModuleIndex,
        path: &std::path::Path,
    ) -> crate::model::surface::SurfaceVerdict {
        idx.record_surface_value(path, self.surface.take().unwrap_or_default())
    }
}

/// The workspace registration TOKEN — the Perl twin of
/// `PackRegistrationParts`. Same private-field / choke-point-mint discipline:
/// minted only by `workspace_parts` (strip) in this module.
pub(crate) struct WorkspaceRegistrationParts {
    pub(super) arc: Arc<FileAnalysis>,
    /// EVERY package name the file declares (name, is-class), extracted
    /// pre-strip — Perl allows any number of packages per file, and each
    /// one must be reachable by name (`docs/adr/file-store-and-resolve.md`).
    pub(super) names: Vec<crate::model::file_analysis::FiledName>,
    pub(super) surface: Option<crate::model::surface::Surface>,
}

impl WorkspaceRegistrationParts {
    pub(crate) fn arc(&self) -> &Arc<FileAnalysis> {
        &self.arc
    }

    /// See `PackRegistrationParts::record_surface` — takes, does not clone.
    pub(crate) fn record_surface(
        &mut self,
        idx: &ModuleIndex,
        path: &std::path::Path,
    ) -> crate::model::surface::SurfaceVerdict {
        idx.record_surface_value(path, self.surface.take().unwrap_or_default())
    }
}

/// Who is recording a surface. While a doc is OPEN, the freshness baseline
/// tracks its BUFFER: a `Background` write (bulk indexer, watcher tick, save
/// re-register) leaves the record alone — otherwise an edit reverting the
/// buffer to the disk state reads Unchanged against the wrong baseline and
/// skips the consumer refresh. It answers for the registered copy instead,
/// which is what other files read their types off (`OpenDocRecord`).
/// `did_close` reconciles: consumers flip back to the disk copy, so the
/// close path re-records it (and refreshes whoever the flip dirtied).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SurfaceWrite {
    /// The open-doc editor path — owns the record while the doc is open.
    OpenDoc,
    /// Everything else (indexers, warm lanes) — yields to an open doc's
    /// record, wins otherwise.
    Background,
}

/// The freshness gate's answer: the surface verdict plus, on `Changed`, the
/// transitive dirty consumer set. Returned by `ModuleIndex::record_and_dirty`
/// (and by `register_workspace_resident`, which routes through it) so a
/// caller that records a surface always holds the consumer answer from the
/// same path.
pub struct SurfaceDirty {
    /// What was recorded; `register_workspace_resident` reads FirstSeen off it.
    pub verdict: crate::model::surface::SurfaceVerdict,
    pub dirty: Stale,
}

/// Who may answer differently because files changed what others read in them.
#[derive(Default)]
pub struct Stale {
    /// The changed files, which are refreshed on their own.
    pub(super) changed: std::collections::HashSet<crate::util::canonical_path::CanonicalPath>,
    /// The files that name a package of theirs, and whoever names those.
    pub(super) dependents: std::collections::HashSet<crate::util::canonical_path::CanonicalPath>,
    /// The packages all of these fill: another file of one sees their names
    /// without naming anything.
    pub(super) packages: std::collections::HashSet<String>,
    /// A copy other files read was replaced, whether or not what it shows
    /// moved: what its subs need of their arguments may have
    /// (`ModuleIndex::needs_moved`).
    pub(super) saved: bool,
}

impl Stale {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
    }

    /// Whether what subs need of their arguments may have moved.
    pub fn may_move_needs(&self) -> bool {
        self.saved
    }

    pub fn extend(&mut self, more: Stale) {
        self.changed.extend(more.changed);
        self.dependents.extend(more.dependents);
        self.packages.extend(more.packages);
        self.saved |= more.saved;
    }
}
