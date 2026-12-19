//! Reverse-edge index bundle plus the registration tokens: `ModuleEdgeIndexes`,
//! the pre-strip Pack/Workspace registration parts, and the surface-write types.

use super::*;

/// The files declaring one name, held in path order.
///
/// Path order is the candidate order every consumer scan, union and
/// tie-break leans on. It is kept at the write so a read is a plain copy:
/// sorting per lookup made a bucket shared by hundreds of files (a script
/// tree whose files all declare into `main`) the hottest thing in a run.
/// One entry per path — a re-registered file replaces its own candidate.
#[derive(Default, Clone)]
pub struct DefCandidates(Vec<Arc<CachedModule>>);

impl DefCandidates {
    pub fn upsert(&mut self, cand: Arc<CachedModule>) {
        match self.0.binary_search_by(|c| c.path.cmp(&cand.path)) {
            Ok(i) => self.0[i] = cand,
            Err(i) => self.0.insert(i, cand),
        }
    }

    pub fn remove_path(&mut self, path: &std::path::Path) {
        if let Ok(i) = self.0.binary_search_by(|c| c.path.as_path().cmp(path)) {
            self.0.remove(i);
        }
    }

    pub fn to_vec(&self) -> Vec<Arc<CachedModule>> {
        self.0.clone()
    }
}

impl std::ops::Deref for DefCandidates {
    type Target = [Arc<CachedModule>];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Concurrent module cache with background resolution.
///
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
///   `bridges` list contains `Bridge::Class(class)`. The one reverse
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
/// One reverse-index bucket: the module list readers iterate, plus the
/// membership test that keeps insertion O(1).
///
/// `seen` is not a cache of `modules` — it IS the uniqueness test. A linear
/// scan per insert makes a bulk feed quadratic in bucket size, and the
/// worst case is also the common one: `new` is declared by every module in
/// the workspace, so its bucket IS the workspace. Measured at 8k synthetic
/// modules, the scan cost a whole-index re-feed 4,108 ms of a 15 s CLI
/// startup and grew as ~n^2.5; without it, 137 ms and linear.
///
/// The set materializes only once a bucket is big enough for the scan to
/// cost more than the hash — a size threshold on the data, not a branch on
/// what the data means, so behavior is identical either way. Buckets are
/// overwhelmingly tiny (most sub names are declared once), so the extra
/// strings land only on the few buckets that were the whole problem.
#[derive(Default, Clone)]
pub struct ModuleBucket {
    modules: Vec<String>,
    seen: Option<std::collections::HashSet<String>>,
}

/// Below this a scan is cheaper than a hash and the set is pure overhead.
const BUCKET_SET_THRESHOLD: usize = 32;

impl ModuleBucket {
    /// Add `module` if absent. Idempotent per (bucket, module) — every
    /// feed path relies on re-feeding never growing a bucket.
    pub fn insert(&mut self, module: &str) {
        if let Some(seen) = &mut self.seen {
            if seen.insert(module.to_string()) {
                self.modules.push(module.to_string());
            }
            return;
        }
        if self.modules.iter().any(|m| m == module) {
            return;
        }
        self.modules.push(module.to_string());
        if self.modules.len() >= BUCKET_SET_THRESHOLD {
            self.seen = Some(self.modules.iter().cloned().collect());
        }
    }

    /// Drop `module` from this bucket. Left O(bucket): removal happens per
    /// re-registration, not per bulk feed, so it is not on the hot path.
    pub fn remove(&mut self, module: &str) {
        self.modules.retain(|m| m != module);
        if let Some(seen) = &mut self.seen {
            seen.remove(module);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }

    pub fn contains(&self, module: &str) -> bool {
        match &self.seen {
            Some(seen) => seen.contains(module),
            None => self.modules.iter().any(|m| m == module),
        }
    }

    /// The module names, in first-fed order.
    pub fn as_slice(&self) -> &[String] {
        &self.modules
    }
}

impl<'a> IntoIterator for &'a ModuleBucket {
    type Item = &'a String;
    type IntoIter = std::slice::Iter<'a, String>;
    fn into_iter(self) -> Self::IntoIter {
        self.modules.iter()
    }
}

pub struct ModuleEdgeIndexes {
    pub(super) names: DashMap<String, ModuleBucket>,
    pub(super) bridges: DashMap<String, ModuleBucket>,
    pub(super) children: DashMap<String, ModuleBucket>,
    /// primary template → modules declaring a specialization of it (inverse
    /// `FileAnalysis.pack.specializes`). The `Specializes` family edge's
    /// cross-file half; member resolution never reads it.
    pub(super) specs: DashMap<String, ModuleBucket>,
    /// package → modules with a sub/method ATTRIBUTED to it
    /// (`FileAnalysis::provided_packages`). Distinct from `names`, which is
    /// keyed by the member's own name: the class-keyed question ("who
    /// declares a method for class C") has no answer in a name-keyed index,
    /// which is why `module_declaring_method_in_package` used to fetch every
    /// module declaring a sub of that name — for `new`, most of a corpus.
    /// Cross-package typeglob installs are the reason the key can differ
    /// from the module's registration name.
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
    /// like `includers`, for the same reason, and rechecked the same way.
    pub(super) members: DashMap<String, ModuleBucket>,
    /// The indexable-name list each FILE last fed — the symbols-derived
    /// half of `feed`, recorded from the WHOLE analysis so a re-feed over
    /// symbol-EVICTED cache copies (a deferred registration after the
    /// workspace indexer strips, sibling replay after a same-name purge)
    /// replays the names instead of reading empty vecs and silently
    /// blinding `modules_with_symbol`/`find_exporters`. Keyed by PATH, not
    /// module name: several files can feed under one package name (Perl
    /// reopens packages anywhere), and a name-keyed record would replay one
    /// file's names for its siblings. `purge_module` keeps it
    /// (re-feeds are exactly when it's needed); `remove_path_record` drops
    /// it when the file itself goes.
    name_records: DashMap<std::path::PathBuf, Arc<FedNames>>,
    /// Every module name `feed` has published edges under, and — the point
    /// — WHICH bucket keys it was published under in each map, so
    /// `purge_module` touches only its own edges.
    ///
    /// The guard alone is not enough. Its old comment claimed a cold bulk
    /// index never re-feeds a name; that is false on any corpus with
    /// duplicate package names, and being false silently is what hid this.
    /// An installed `@INC` tree is full of them — bundled `inc/Module/Install`
    /// alone appears in hundreds of distributions — and each duplicate pays a
    /// sweep over EVERY bucket of all four maps. Applications with unique
    /// module names skip every sweep, which is why the term is invisible on
    /// Koha and only bites on a CPAN-shaped tree.
    fed_modules: DashMap<String, FedKeys>,
    /// callable name → the modules declaring one of that name that never
    /// comes back as far as its own file can tell, with how each package's
    /// callable of the name ends (`docs/adr/cfg-tier.md` §Effects): the
    /// one-hop answer for a gate on a callable defined elsewhere, and the
    /// pre-filter that lets every other gate pass unresolved. Derived from
    /// the same feed as `names`.
    pub(super) ends: DashMap<String, Vec<EndsRow>>,
}

/// One module's callables of one name, where at least one of them never
/// comes back: how each package's ends, so a call that names its package
/// (`Carp::croak`, or `croak` imported from Carp) reads that package's
/// alone, and a sibling of the name in another package (Carp's
/// `*{"warnings::$_"} = \&$_` installs) cannot widen it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct EndsRow {
    module: String,
    /// `None`: a callable no package holds (a pack's free function).
    by_package: Vec<(Option<String>, crate::model::witnesses::Ends)>,
    /// Another file of the module declares the name and comes back, in a
    /// package the name list does not say: every package may.
    widened: bool,
}

impl EndsRow {
    /// Every package's callable of the name, joined.
    fn joined(&self) -> crate::model::witnesses::Ends {
        use crate::model::witnesses::Ends;
        let e = self.by_package.iter().fold(Ends::empty(), |acc, (_, e)| acc | *e);
        if self.widened { e | Ends::COMPLETES } else { e }
    }

    /// `package`'s callable of the name; `None` when the module declares
    /// none there.
    fn of_package(&self, package: &str) -> Option<crate::model::witnesses::Ends> {
        use crate::model::witnesses::Ends;
        match self.by_package.iter().find(|(p, _)| p.as_deref() == Some(package)) {
            Some((_, e)) if self.widened => Some(*e | Ends::COMPLETES),
            Some((_, e)) => Some(*e),
            None if self.widened => Some(Ends::all()),
            None => None,
        }
    }
}

/// The bucket keys one module was fed under, per map — the reverse record
/// that makes retraction O(own edges) instead of O(all buckets).
///
/// `ModuleBucket` reused rather than a fresh set type: it is exactly a
/// deduplicated string collection that scans while small and promotes to a
/// hash when it is not, and one name's key list has the same shape as one
/// bucket's member list. A second implementation of that threshold would be
/// a thing to keep in sync for no gain.
#[derive(Default, Clone)]
struct FedKeys {
    names: ModuleBucket,
    bridges: ModuleBucket,
    children: ModuleBucket,
    specs: ModuleBucket,
    providers: ModuleBucket,
    ends: ModuleBucket,
}

/// Which of the modules a file is fed under its callables' names go under.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FeedScope {
    /// The file is fed under each package it declares (a project file), so
    /// a callable's name goes under its own package alone.
    EachPackage,
    /// The file is fed under one module name (a landed dependency), so
    /// every name it declares goes under that one.
    Whole,
}

/// The symbols-derived parts of one FILE's feed, recorded together so a
/// replay over a symbol-evicted copy can never carry one and miss another.
/// All are read from `analysis.symbols()`, the only evictable axis `feed`
/// touches (bridges through the handlers a file owns).
#[derive(Default)]
struct FedNames {
    /// The names fed under every module the file is fed under.
    names: Vec<String>,
    /// The names that belong to a package the file declares (its callables,
    /// the package's own name), by that package: under
    /// `FeedScope::EachPackage` each goes under its own package alone, so
    /// a file of many packages (an XS-declarations file lists a thousand)
    /// does not file every name under every package.
    homed: std::collections::HashMap<String, Vec<String>>,
    /// The analysis content these were read from
    /// (`FileAnalysis::content_generation`): a file fed under each of its
    /// packages reads them once.
    content: Option<(u64, u64, u64)>,
    /// The packages the file's callables are attributed to, scoped like
    /// `homed`: one the file declares is provided under its own module.
    providers: Vec<String>,
    homed_providers: std::collections::HashSet<String>,
    bridges: Vec<String>,
    /// The file's callables by name and package, for each name one of
    /// them never comes back under: local answers that need the bag, so
    /// recorded from the whole copy too.
    ends: Vec<(String, Vec<(Option<String>, crate::model::witnesses::Ends)>)>,
}

impl FedKeys {
    /// Union `other`'s keys into this record.
    fn merge(&mut self, other: &FedKeys) {
        for (dst, src) in [
            (&mut self.names, &other.names),
            (&mut self.bridges, &other.bridges),
            (&mut self.children, &other.children),
            (&mut self.specs, &other.specs),
            (&mut self.providers, &other.providers),
            (&mut self.ends, &other.ends),
        ] {
            for k in src.as_slice() {
                dst.insert(k);
            }
        }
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
            fed_modules: DashMap::new(),
            ends: DashMap::new(),
        }
    }

    /// Register every edge `analysis` contributes under `module_name`.
    /// The ONLY write path besides `purge_module` — new edge
    /// maps get their extraction added here and nowhere else. Eviction-
    /// aware: a symbol-stripped copy replays `path`'s recorded name list;
    /// a whole copy recomputes and re-records it. Idempotent per
    /// (bucket, module_name): re-feeding never grows a bucket, so the
    /// candidate-set rebuilds (purge + one feed per candidate) can overlap
    /// without accumulation.
    pub fn feed(&self, module_name: &str, path: &std::path::Path, analysis: &FileAnalysis, scope: FeedScope) {
        let rec: Arc<FedNames> = if analysis.symbols_are_evicted() {
            match self.name_records.get(path) {
                Some(rec) => Arc::clone(&rec),
                // No record (a stripped copy fed without ever being fed
                // whole — shouldn't happen, but degrade to the pinned
                // export names rather than nothing).
                None => Arc::new(Self::symbol_derived_names(analysis)),
            }
        } else {
            let content = analysis.content_generation();
            match self.name_records.get(path).filter(|rec| content.is_some() && rec.content == content) {
                Some(rec) => Arc::clone(&rec),
                None => {
                    let rec = Arc::new(Self::symbol_derived_names(analysis));
                    self.name_records.insert(path.to_path_buf(), Arc::clone(&rec));
                    rec
                }
            }
        };
        let FedNames { names, homed, providers, homed_providers, bridges, ends, content: _ } = &*rec;
        // Every declared package's own name is homed under it, so a module
        // name missing from `homed` is not one of the file's packages (an
        // alias, a path-derived name): it speaks for the whole file.
        let scope = if homed.contains_key(module_name) { scope } else { FeedScope::Whole };
        let (homed_here, providers_here): (Box<dyn Iterator<Item = &String>>, Box<dyn Iterator<Item = &String>>) =
            match scope {
                FeedScope::Whole => (Box::new(homed.values().flatten()), Box::new(homed_providers.iter())),
                FeedScope::EachPackage => (
                    Box::new(homed.get(module_name).into_iter().flatten()),
                    Box::new(homed_providers.get(module_name).into_iter()),
                ),
            };
        let names: Vec<&String> = names.iter().chain(homed_here).collect();
        // Built locally and merged once: holding a `fed_modules` entry across
        // the edge-map writes would nest two DashMap locks on the bulk path
        // for no reason.
        let mut fed = FedKeys::default();
        let push_unique =
            |map: &DashMap<String, ModuleBucket>, key: &str, seen: &mut ModuleBucket| {
                seen.insert(key);
                match map.get_mut(key) {
                    Some(mut bucket) => bucket.insert(module_name),
                    None => map.entry(key.to_string()).or_default().insert(module_name),
                }
            };
        // A module name can hold several files, and its row speaks for all
        // of them: a second never-returning declaration joins the row, and
        // a declaration that comes back (no row of its own) widens it — in
        // either feed order, so ends go in before this file's names do.
        let fed_before = |name: &str| {
            self.names
                .get(name)
                .is_some_and(|b| b.as_slice().iter().any(|m| m == module_name))
        };
        for (name, packages) in ends {
            let came_back = fed_before(name);
            let mut rows = self.ends.entry(name.clone()).or_default();
            match rows.iter_mut().find(|r| r.module == module_name) {
                Some(row) => {
                    for (p, e) in packages {
                        match row.by_package.iter_mut().find(|(q, _)| q == p) {
                            Some((_, have)) => *have |= *e,
                            None => row.by_package.push((p.clone(), *e)),
                        }
                    }
                }
                None => rows.push(EndsRow {
                    module: module_name.to_string(),
                    by_package: packages.clone(),
                    widened: came_back,
                }),
            }
            fed.ends.insert(name);
        }
        let ending: std::collections::HashSet<&str> = ends.iter().map(|(e, _)| e.as_str()).collect();
        for name in names.iter().filter(|n| !ending.contains(n.as_str())) {
            if let Some(mut rows) = self.ends.get_mut(name.as_str()) {
                if let Some(row) = rows.iter_mut().find(|r| r.module == module_name) {
                    row.widened = true;
                }
            }
        }
        for name in names {
            push_unique(&self.names, name, &mut fed.names);
        }
        for class in bridges {
            push_unique(&self.bridges, class, &mut fed.bridges);
        }
        for parent in Self::parent_classes(analysis) {
            push_unique(&self.children, &parent, &mut fed.children);
        }
        for primary in Self::spec_primaries(analysis) {
            push_unique(&self.specs, &primary, &mut fed.specs);
        }
        for pkg in providers.iter().chain(providers_here) {
            push_unique(&self.providers, pkg, &mut fed.providers);
        }
        // UNION, not replace: several files can feed under one package name
        // (Perl reopens packages anywhere), and `rebuild_name_registration`
        // feeds every candidate after one purge. Replacing would leave the
        // earlier siblings' keys unrecorded and their edges unpurgeable.
        let mut rec = self.fed_modules.entry(module_name.to_string()).or_default();
        rec.merge(&fed);
    }

    /// Publish ONE specialization edge (primary → spec). The pack path
    /// records these outside `feed`, and every publication must mark its
    /// member fed or `purge_module`'s guard will skip a module that does
    /// have edges.
    pub fn publish_spec(&self, primary: &str, spec: &str) {
        self.fed_modules
            .entry(spec.to_string())
            .or_default()
            .specs
            .insert(primary);
        self.specs.entry(primary.to_string()).or_default().insert(spec);
    }

    /// Publish ONE inverse-inheritance edge (parent → child). Same
    /// marking contract as `publish_spec`.
    pub fn publish_child(&self, parent: &str, child: &str) {
        self.fed_modules
            .entry(child.to_string())
            .or_default()
            .children
            .insert(parent);
        self.children.entry(parent.to_string()).or_default().insert(child);
    }

    /// Publish ONE include edge (header → including file).
    pub fn publish_includer(&self, header: &str, includer: &str) {
        self.includers.entry(header.to_string()).or_default().insert(includer);
    }

    /// Publish ONE module-member edge (member → the file binding it).
    pub fn publish_member(&self, member: &str, path: &str) {
        self.members.entry(member.to_string()).or_default().insert(path);
    }

    /// Test-only REFERENCE implementation: the whole-map sweep the reverse
    /// record replaced. Kept so the record-driven purge can be checked
    /// against it directly rather than against hand-written expectations —
    /// the failure mode is a stale edge that survives, which no
    /// spot-assertion reliably catches.
    #[cfg(test)]
    pub fn purge_module_by_sweep(&self, module_name: &str) {
        if self.fed_modules.remove(module_name).is_none() {
            return;
        }
        for map in [&self.names, &self.bridges, &self.children, &self.specs, &self.providers] {
            map.retain(|_key, bucket| {
                bucket.remove(module_name);
                !bucket.is_empty()
            });
        }
        self.ends.retain(|_, rows| {
            rows.retain(|r| r.module != module_name);
            !rows.is_empty()
        });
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
                let mut members = e.value().as_slice().to_vec();
                members.sort();
                out.push((label, e.key().clone(), members));
            }
        }
        out.sort();
        out
    }

    /// Test-only bucket readers: the maps are `pub(super)`, and these
    /// contracts are what the perf rewrite rests on.
    #[cfg(test)]
    pub fn specs_for(&self, primary: &str) -> Vec<String> {
        self.specs.get(primary).map(|b| b.as_slice().to_vec()).unwrap_or_default()
    }
    #[cfg(test)]
    pub fn children_of(&self, parent: &str) -> Vec<String> {
        self.children.get(parent).map(|b| b.as_slice().to_vec()).unwrap_or_default()
    }
    #[cfg(test)]
    pub fn providers_of(&self, pkg: &str) -> Vec<String> {
        self.providers.get(pkg).map(|b| b.as_slice().to_vec()).unwrap_or_default()
    }

    /// Record `path`'s indexable-name list from a WHOLE analysis so a later
    /// `feed` of its stripped copy replays it — the pre-strip half of the
    /// split workspace registration, where the feed itself waits for the
    /// blob COMMIT but only the whole analysis can spell the names.
    pub fn record_names(&self, path: &std::path::Path, analysis: &FileAnalysis) {
        debug_assert!(!analysis.symbols_are_evicted());
        self.name_records
            .insert(path.to_path_buf(), Arc::new(Self::symbol_derived_names(analysis)));
    }

    /// Remove `module_name` from every bucket of every map. Runs
    /// before re-registration so stale edges from a prior version of
    /// the same module don't accumulate (phantom-module lookups).
    /// KEEPS `name_records` — they are per-PATH, and a same-name sibling
    /// file's replay source must survive this file's re-registration.
    pub fn purge_module(&self, module_name: &str) {
        // Never fed ⇒ no bucket can hold it.
        let Some((_, fed)) = self.fed_modules.remove(module_name) else {
            crate::util::ghost_stats::count("edges.purge_skipped_never_fed");
            return;
        };
        crate::util::ghost_stats::count("edges.purge_by_record");
        for (map, keys) in [
            (&self.names, &fed.names),
            (&self.bridges, &fed.bridges),
            (&self.children, &fed.children),
            (&self.specs, &fed.specs),
            (&self.providers, &fed.providers),
        ] {
            for key in keys.as_slice() {
                let now_empty = match map.get_mut(key) {
                    Some(mut bucket) => {
                        bucket.remove(module_name);
                        bucket.is_empty()
                    }
                    None => false,
                };
                if now_empty {
                    // Keep "emptied" indistinguishable from "never fed", so no
                    // reader needs an empty-bucket arm — the shape the whole-map
                    // `retain` produced by dropping the entry.
                    map.remove_if(key, |_, b| b.is_empty());
                }
            }
        }
        for key in fed.ends.as_slice() {
            if let Some(mut rows) = self.ends.get_mut(key) {
                rows.retain(|r| r.module != module_name);
            }
            self.ends.remove_if(key, |_, rows| rows.is_empty());
        }
    }

    /// How a call to a callable named `name` that another file defines
    /// ends, joined over every indexed module declaring the name: `None`
    /// when none of them is known not to come back (the top, and the
    /// pre-filter: such a gate passes unresolved).
    // TODO(effect-visibility): every declaring module is a candidate, not
    // only those the caller sees, so a name a returning callable shares
    // anywhere answers the top. The owner is the free-function visibility
    // tier the definition lookup grows (`ScopedLookup`).
    pub fn callable_ends(&self, name: &str) -> Option<crate::model::witnesses::Ends> {
        use crate::model::witnesses::Ends;
        let rows = self.ends.get(name)?;
        let mut out = rows.iter().fold(Ends::empty(), |acc, r| acc | r.joined());
        let unknown = self
            .names
            .get(name)
            .is_some_and(|definers| definers.as_slice().iter().any(|m| !rows.iter().any(|r| r.module == *m)));
        if unknown {
            out |= Ends::all();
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
        for m in providers.as_slice() {
            if !declarers.as_ref().is_some_and(|d| d.contains(m)) {
                continue;
            }
            // A module with no row declares only callables of the name that
            // may come back; one with a row says which package's is which.
            let e = match rows.as_ref().and_then(|r| r.iter().find(|r| r.module == *m).cloned()) {
                Some(row) => match row.of_package(class) {
                    Some(e) => e,
                    None => continue,
                },
                None => Ends::all(),
            };
            out = Some(out.map_or(e, |o| o | e));
        }
        out.map_or(MemberEnds::Absent, MemberEnds::Declared)
    }

    /// Drop `path`'s recorded name list (the file itself is gone).
    pub fn remove_path_record(&self, path: &std::path::Path) {
        self.name_records.remove(path);
    }

    /// The symbol-derived feed parts — the
    /// record they land in is what a stripped copy replays.
    fn symbol_derived_names(analysis: &FileAnalysis) -> FedNames {
        use crate::model::witnesses::Ends;
        let declared: std::collections::HashSet<String> =
            super::package_names(analysis).into_iter().map(|(p, _)| p).collect();
        let (names, homed) = Self::indexable_names(analysis, &declared);
        let (homed_providers, providers): (Vec<String>, Vec<String>) =
            analysis.provided_packages().into_iter().partition(|p| declared.contains(p));
        FedNames {
            names,
            homed,
            content: analysis.content_generation(),
            providers,
            homed_providers: homed_providers.into_iter().collect(),
            bridges: analysis.bridge_classes(),
            // One row per name: every callable of it the file defines, in
            // any package, joined, so a returning one anywhere in the file
            // keeps the row from closing a gate it may answer.
            // Every package's callable of a name, kept for each name one of
            // them never comes back under, so a returning one anywhere in
            // the file keeps an unqualified ask from closing a gate it may
            // answer, and a qualified ask reads its own package.
            ends: {
                type ByPackage<'s> = std::collections::BTreeMap<Option<&'s str>, Ends>;
                let mut by_name: std::collections::BTreeMap<&str, ByPackage> = std::collections::BTreeMap::new();
                for s in analysis.symbols().iter().filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method)) {
                    let e = analysis.local_ends(s.id).unwrap_or(Ends::all());
                    *by_name.entry(s.name.as_str()).or_default().entry(s.package.as_deref()).or_insert(Ends::empty()) |= e;
                }
                by_name
                    .into_iter()
                    .filter(|(_, packages)| packages.values().any(|e| !e.contains(Ends::COMPLETES)))
                    .map(|(n, packages)| (n.to_string(), packages.into_iter().map(|(p, e)| (p.map(str::to_string), e)).collect()))
                    .collect()
            },
        }
    }

    /// Every name `find_exporters` might need to locate a module by:
    /// declared module-visible symbols plus the export/export_ok lists.
    /// Variables and fields are skipped — file-local, not queryable
    /// across files.
    fn indexable_names(
        analysis: &FileAnalysis,
        packages: &std::collections::HashSet<String>,
    ) -> (Vec<String>, std::collections::HashMap<String, Vec<String>>) {
        let mut names: std::collections::HashSet<(String, Option<String>)> = std::collections::HashSet::new();
        let gated = analysis.gated_candidates();
        for sym in analysis.symbols().iter().chain(&gated.symbols) {
            let home = match sym.kind {
                SymKind::Sub | SymKind::Method => sym.package.clone().filter(|p| packages.contains(p)),
                SymKind::Package | SymKind::Class => Some(sym.name.clone()).filter(|p| packages.contains(p)),
                SymKind::Module | SymKind::HashKeyDef | SymKind::Handler => None,
                _ => continue,
            };
            names.insert((sym.name.clone(), home));
        }
        names.extend(analysis.export.iter().map(|n| (n.clone(), None)));
        names.extend(analysis.export_ok.iter().map(|n| (n.clone(), None)));
        let mut everywhere = Vec::new();
        let mut homed: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
        for (name, home) in names {
            match home {
                Some(package) => homed.entry(package).or_default().push(name),
                None => everywhere.push(name),
            }
        }
        (everywhere, homed)
    }

    /// Every primary a specialization in the analysis names — the values of
    /// `specializes`, deduped.
    fn spec_primaries(analysis: &FileAnalysis) -> Vec<String> {
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        for primary in analysis.pack.specializes.values() {
            seen.insert(primary.clone());
        }
        seen.into_iter().collect()
    }

    /// Every parent class/role any package in the analysis records —
    /// the values of `PackageFacts::parents`, deduped. `use parent`/`use
    /// base`/`@ISA`/`class :isa`/`:does`/`with` all land here, so the
    /// `children` map covers inheritance and role composition alike.
    fn parent_classes(analysis: &FileAnalysis) -> Vec<String> {
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        for (_pkg, parents) in analysis.package_parent_edges() {
            for p in parents {
                seen.insert(p.clone());
            }
        }
        seen.into_iter().collect()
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
    pub(super) feed: Vec<(String, bool)>,
    pub(super) specs: Vec<(String, String)>,
    pub(super) surface: Option<crate::model::surface::Surface>,
}

impl PackRegistrationParts {
    /// The arc registration stores (read for persistence — `include_closure`
    /// — and for stub encoding).
    pub(crate) fn arc(&self) -> &Arc<FileAnalysis> {
        &self.arc
    }
    pub(crate) fn feed(&self) -> &[(String, bool)] {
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
/// minted only by `prepare_workspace_parts` (strip) in this module.
pub(crate) struct WorkspaceRegistrationParts {
    pub(super) arc: Arc<FileAnalysis>,
    /// EVERY package name the file declares (name, is-class), extracted
    /// pre-strip — Perl allows any number of packages per file, and each
    /// one must be reachable by name (`docs/adr/file-store-and-resolve.md`).
    pub(super) names: Vec<(String, bool)>,
    pub(super) surface: Option<crate::model::surface::Surface>,
}

impl WorkspaceRegistrationParts {
    pub(crate) fn arc(&self) -> &Arc<FileAnalysis> {
        &self.arc
    }

    /// Replace the projection this token carries with a PERSISTED one.
    ///
    /// The warm lane's analysis is bag-evicted and `Surface::project` reads
    /// the bag, so the projection minted here describes a smaller file than
    /// the one on disk — and nothing about the result says it is partial. The
    /// cold lane's projection was stored beside the blob precisely so the warm
    /// lane can record what the cold lane recorded instead of re-deriving a
    /// degraded twin (`docs/adr/storage-engine.md`).
    pub(crate) fn adopt_surface(&mut self, surface: crate::model::surface::Surface) {
        self.surface = Some(surface);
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

/// Who is recording a surface. While a doc is OPEN, cross-file consumers
/// read its BUFFER analysis (query priority: open docs shadow the indexed
/// disk copy), so the freshness baseline must track the buffer: a
/// `Background` write (bulk indexer, watcher tick, save re-register) for an
/// open path describes a disk state consumers cannot see and is SUPPRESSED
/// — otherwise an edit reverting the buffer to the disk state reads
/// Unchanged against the wrong baseline and skips the consumer refresh.
/// `did_close` reconciles: consumers flip back to the disk copy, so the
/// close path re-records it (and refreshes whoever the flip dirtied).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SurfaceWrite {
    /// The open-doc editor path — owns the record while the doc is open.
    OpenDoc,
    /// Everything else (indexers, watcher, warm lanes) — yields to an open
    /// doc's record, wins otherwise.
    Background,
}

/// The freshness gate's answer: the surface verdict plus, on `Changed`, the
/// transitive dirty consumer set. Returned by `ModuleIndex::record_and_dirty`
/// (and by `register_workspace_resident`, which routes through it) so a
/// caller that records a surface always holds the consumer answer from the
/// same path.
pub struct SurfaceDirty {
    /// Rides the answer for callers that gate on FirstSeen vs Unchanged vs
    /// Changed; today's consumers act only on `dirty` (empty ⇒ nothing to do).
    #[allow(dead_code)]
    pub verdict: crate::model::surface::SurfaceVerdict,
    pub dirty: std::collections::HashSet<std::path::PathBuf>,
}
