//! Bridged-entity enumeration, descendant walks, blocking resolution, and the
//! `CrossFileLookup` trait impl.

use crate::model::file_analysis::Acquire;
use super::*;

impl ModuleIndex {
    /// Every cached module that declares at least one `PluginNamespace`
    /// whose `bridges` list includes `Home::Class(class_name)`.
    /// Callers then pull the namespace's entities from the module's
    /// `FileAnalysis` and iterate. Explicit bridges rather than
    /// symbol-package inference.
    /// Is `module` imported by any workspace file (entrypoint scripts
    /// included)? `false` is honest only after the workspace scan has
    /// run — callers on the diagnostics path are post-startup.
    ///
    /// Matching is exact OR last-segment tail: a `plugin 'DataLog'`
    /// load records the default-namespace guess
    /// (`Mojolicious::Plugin::DataLog`) while the resolved provider
    /// may live in an app-custom tree (`GenericCo::App::Plugin::DataLog`).
    /// The looseness only SUPPRESSES the lint — the honest-quiet
    /// direction.
    pub fn is_module_loaded(&self, module: &str) -> bool {
        use crate::model::{conventions::PERL_SPELLINGS, file_analysis::split_qualified};
        let tail = split_qualified(module, &PERL_SPELLINGS).1;
        let names = |n: &str| n == module || split_qualified(n, &PERL_SPELLINGS).1 == tail;
        if self.core.loaded_modules.contains_key(module) || self.core.loaded_modules.iter().any(|e| names(e.key())) {
            return true;
        }
        let loaders: Vec<_> = self.core.load_contributors.iter().map(|e| e.key().clone()).collect();
        loaders.iter().any(|path| self.settled_loads_of(path).iter().any(|l| names(&l.name)))
    }

    /// `path`'s plugin loads as this index settles them
    /// (`FileAnalysis::settled_loads`), memoized per registration generation
    /// and index epoch like its receiver owners.
    pub(crate) fn settled_loads_of(
        &self,
        path: &crate::util::canonical_path::CanonicalPath,
    ) -> Vec<crate::model::file_analysis::SettledLoad> {
        let Some(cached) = self.core.all_files.get(path).map(|c| c.clone()) else { return Vec::new() };
        let generation = self.registration_gen_of(path);
        self.gated_views.loads.get_or_settle(&cached.path, generation, || self.enrichment_epoch(), || {
            self.bag_copy_for(&cached, |_| true).settled_loads(Some(self))
        })
    }

    /// Was `module` registered from the workspace tree (vs @INC)?
    pub fn is_workspace_module(&self, module: &str) -> bool {
        self.core.workspace_modules.contains_key(module)
    }

    /// Modules with a sub/method ATTRIBUTED to `package` — the class-keyed
    /// provider bucket (`ModuleEdgeIndexes::providers`). Sorted, so the
    /// caller's first match is stable across runs.
    pub fn modules_providing_package(&self, package: &str) -> Vec<String> {
        match self.core.edges.providers.get(package) {
            Some(bucket) => {
                bucket.to_vec()
            }
            None => Vec::new(),
        }
    }

    /// Every module bridging `class_name`.
    pub fn modules_bridging_to(&self, class_name: &str) -> Vec<String> {
        self.bridging_modules(&[class_name])
    }

    fn bridging_modules(&self, keys: &[&str]) -> Vec<String> {
        let mut result: Vec<String> = keys
            .iter()
            .filter_map(|key| self.core.edges.bridges.get(*key))
            .flat_map(|bucket| bucket.to_vec())
            .collect();
        result.sort();
        result.dedup();
        result
    }

    /// Every cached module containing a package that directly lists
    /// `class_name` as a parent (`isa` or role composition — the
    /// `children` edge map). Direct children only; transitive walks go
    /// through the graph walk (`walk(INHERITS_INV)`) — this is the
    /// depth-1 edge it composes.
    pub fn modules_with_parent(&self, class_name: &str) -> Vec<String> {
        match self.core.edges.children.get(class_name) {
            Some(bucket) => {
                bucket.to_vec()
            }
            None => Vec::new(),
        }
    }

    /// Breadth-first walk over the inverse inheritance/composition
    /// graph from `class`: every (package, module) pair whose package
    /// transitively `isa`/composes `class`. Bounded by a package
    /// seen-set (cycles, diamonds) and a fan-out cap; never does I/O.
    ///
    /// The independent BFS oracle the graph-walk descendant test
    /// cross-checks `walk(INHERITS_INV)` against. Production reachability
    /// goes through the graph walk; this stays test-only so the two
    /// implementations can disagree loudly.
    #[cfg(test)]
    pub fn for_each_descendant_package<F>(&self, class: &str, mut visit: F)
    where
        F: FnMut(&str, &Arc<CachedModule>) -> std::ops::ControlFlow<()>,
    {
        const MAX: usize = 512;
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut queue: std::collections::VecDeque<String> =
            std::collections::VecDeque::from([class.to_string()]);
        let mut visited = 0usize;
        while let Some(current) = queue.pop_front() {
            if !seen.insert(current.clone()) {
                continue;
            }
            visited += 1;
            if visited > MAX {
                break;
            }
            for module_name in self.modules_with_parent(&current) {
                // Every candidate file of the name — the parent edge may
                // live in a losing candidate (packages lane, never evicted).
                for cached in crate::model::file_analysis::CrossFileLookup::def_candidates(self, &module_name, Acquire::Land) {
                // A module can hold several packages; only the ones
                // actually listing `current` as a parent are children.
                for pkg in cached.analysis.packages.children_of(&current) {
                    if seen.contains(pkg) {
                        continue;
                    }
                    if visit(pkg, &cached).is_break() {
                        return;
                    }
                    queue.push_back(pkg.clone());
                }
                }
            }
        }
    }

    /// Run a closure on every `Symbol` reachable from `class_name`
    /// through a plugin bridge. The namespace-wide `Home::Class(X)`
    /// identifies which namespaces to walk; per-entity `package`
    /// narrows to "this entity is bound on class X specifically".
    /// Lets one namespace span multiple classes (Mojo helpers on
    /// both Controller and Mojolicious, plus each proxy class in a
    /// dotted chain) without every entity being visible on every
    /// bridged class.
    ///
    /// Single source of truth for plugin-synthesized entity lookup
    /// across files — explicit bridges rather than a per-caller
    /// `symbol.package` scan.
    pub fn for_each_entity_bridged_to(
        &self,
        class_name: &str,
        // `mod_name` is the cache key the bridging module is registered under
        // — the authoritative handle for a follow-up `get_cached(mod_name)`.
        // Don't re-derive it from the analysis: the registration name and the
        // file's first `package` can differ.
        //
        // `Break` stops the walk BEFORE the next candidate's `symbols_present`
        // — the rehydrate is the cost, so a first-match caller that could not
        // stop the iteration paid a decode per bridging module for nothing.
        visit: impl FnMut(
            &str,
            &Arc<CachedModule>,
            &crate::model::file_analysis::Symbol,
        ) -> std::ops::ControlFlow<()>,
    ) {
        self.bridged_walk(class_name, None, false, visit)
    }

    /// The one speller of the bridged-entity loop. `name_hint` is the
    /// first-match-by-name callers' pre-filter license: a candidate whose
    /// syms rows PROVE nothing named `name_hint` is skipped before its
    /// `symbols_present` rehydrate — the per-miss decode of every bridging
    /// module was the cost the early exit alone could not remove. Fail-open
    /// everywhere the store cannot speak, container-BLIND (an entity's
    /// container is the plugin's home package, not the bridged class), and
    /// the visitor's semantics are unchanged for every candidate reached.
    ///
    /// `handlers` also walks the modules holding a handler whose owner
    /// waits on its receiver (`RECEIVER_OWNED`): only their settled view
    /// says whether the receiver is `class_name`, so only a handler reader
    /// pays for asking — every class lookup paying it cost 3.7x wall on a
    /// Mojo app (2026-12-02).
    fn bridged_walk(
        &self,
        class_name: &str,
        name_hint: Option<&str>,
        handlers: bool,
        mut visit: impl FnMut(
            &str,
            &Arc<CachedModule>,
            &crate::model::file_analysis::Symbol,
        ) -> std::ops::ControlFlow<()>,
    ) {
        use crate::model::file_analysis::CrossFileLookup;
        let keys: &[&str] = if handlers {
            &[class_name, crate::model::file_analysis::RECEIVER_OWNED]
        } else {
            &[class_name]
        };
        for mod_name in self.bridging_modules(keys) {
            // Every candidate file of the name — the bridging namespace may
            // live in a losing candidate.
            for cached in CrossFileLookup::def_candidates(self, &mod_name, Acquire::Land) {
            if let Some(name) = name_hint {
                if !self.candidate_may_name(&cached, name) {
                    crate::util::ghost_stats::count("bridged.candidate_prefiltered");
                    continue;
                }
            }
            // Entities index into `symbols`, which may be evicted on the
            // resident copy — resolve them against the symbols-axis view
            // (same generation: the LRU is invalidated on every rewrite).
            // Namespaces ride the never-evicted plugin lane, so symbols are
            // the only evictable axis this read touches.
            let whole = self.symbols_present(&cached);
            // Bridging IS the filter: no `sym.package` gate, since the plugin
            // picks ONE canonical home package and the bridges control
            // visibility, so no per-bridge Method fan-out is needed.
            if whole
                .for_each_entity_bridged_to(class_name, |sym| visit(&mod_name, &cached, sym))
                .is_break()
            {
                return;
            }
            }
        }
    }

    /// The name-only sibling of `candidate_may_declare`, for walks whose
    /// member test is container-blind (bridged entities live under the
    /// plugin's home package, a sub's defining file is asked by name).
    /// Same guards, same skip license: only a covered store's proven
    /// absence skips.
    pub(super) fn candidate_may_name(&self, cached: &Arc<CachedModule>, name: &str) -> bool {
        if !cached.analysis.symbols_are_evicted() {
            return true;
        }
        let rows = self.memo_row_probe(
            &cached.path,
            super::registration::RowProbe::SymName(name.to_string()),
            || {
                self.with_rows_conn(|conn| {
                    crate::index::module_cache::sym_name_row_exists(
                        conn,
                        &cached.path.to_string_lossy(),
                        cached.analysis.names(),
                        name,
                    )
                })
            },
        );
        member_prefilter_may_declare(rows)
    }

    /// Block until `module_name` was answered at the current map generation
    /// (landed or missed), or timeout; `true` when it landed. A test's
    /// per-name wait — production one-shot callers `wait_idle`.
    #[cfg(test)]
    pub fn wait_resolved(&self, module_name: &str, timeout: std::time::Duration) -> bool {
        let ask = crate::build::dependency_map::Ask::Name(module_name.to_string());
        let deadline = std::time::Instant::now() + timeout;
        let mut guard = self.core.resolved.mu.lock().unwrap();
        loop {
            if self.core.asked_now(&ask) {
                return self.core.asked.get(&ask).is_some_and(|e| e.1 == super::Outcome::Landed);
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            guard = self.core.resolved.cv.wait_timeout(guard, remaining).unwrap().0;
        }
    }

    /// Get cached module synchronously. WARNING: Does blocking I/O. Only for tests.
    #[cfg(test)]
    pub fn get_cached_blocking(&self, module_name: &str) -> Option<Arc<CachedModule>> {
        if let Some(entry) = self.core.cache.get(module_name) {
            return entry.clone();
        }
        let map = crate::build::inc::read_map(None);
        let mut parser = module_resolver::create_parser();
        let result = module_resolver::resolve_and_parse(&map, module_name, &mut parser);
        self.core.set_slot(module_name, result.clone());
        result
    }

    #[cfg(test)]
    pub(super) fn inc_paths(&self) -> Vec<PathBuf> {
        crate::build::inc::discover_inc_paths()
    }

    #[cfg(test)]
    pub fn resolve_module(&self, module_name: &str) -> Option<PathBuf> {
        use crate::build::dependency_map::Ask;
        crate::build::inc::read_map(None)
            .locate(&Ask::Name(module_name.to_string()))
            .into_iter()
            .next()
            .map(|l| l.path.into_path_buf())
    }
}

/// The capability `file_analysis`/`witnesses` query against. Delegates to
/// the inherent methods (inherent wins name resolution on `self`, so no
/// recursion); the generic inherent iterators accept the `&mut dyn FnMut`
/// trampolines directly.

impl ModuleIndex {
    /// The one place a closed file's deferred plugin emissions
    /// (`GatedEmission`) meet a reader: every view the index hands out
    /// passes through here, and a file whose gates fire under the current
    /// ancestry is handed the copy with them applied. A whole copy, whatever
    /// axes the view promised: an applied copy is a superset of all of them.
    ///
    /// `settle` says whether the reader reads handler owners (symbols,
    /// refs): only then are the file's receiver owners typed. A type query
    /// never reads one, and typing receivers inside every bag read recursed
    /// across a framework's files.
    fn gated_view(&self, cached: &Arc<CachedModule>, view: Arc<FileAnalysis>, settle: bool) -> Arc<FileAnalysis> {
        if !cached.analysis.has_view_verdicts() {
            return view;
        }
        let generation = self.registration_gen_of(&cached.path);
        let verdicts = crate::model::file_analysis::ViewVerdicts {
            gates: if cached.analysis.plugin.gated_emissions.is_empty() {
                Vec::new()
            } else {
                self.settled_gates(cached, generation)
            },
            receivers: match (settle, cached.analysis.plugin.receiver_owners.is_empty()) {
                (false, _) => None,
                (true, true) => Some(Vec::new()),
                (true, false) => Some(self.gated_views.receivers.get_or_settle(&cached.path, generation, || self.enrichment_epoch(), || {
                    self.bag_copy_for(cached, |_| true).receiver_owner_classes(Some(self))
                })),
            },
        };
        if !verdicts.changes_anything() {
            return view;
        }
        self.gated_views.applied(&cached.path, generation, &cached.analysis, verdicts, || {
            if view.is_fully_resident() {
                view
            } else {
                self.rehydrate_or_resident(cached)
            }
        })
    }

    /// `cached` whole, as a reader is handed it; `settle` as for
    /// `gated_view`. The enriched overlay reads it unsettled: it serves
    /// type queries.
    pub(crate) fn whole_view(&self, cached: &Arc<CachedModule>, settle: bool) -> Arc<FileAnalysis> {
        let view = if cached.analysis.is_fully_resident() {
            cached.analysis.clone()
        } else {
            self.rehydrate_or_resident(cached)
        };
        self.gated_view(cached, view, settle)
    }

    /// `cached`'s gate verdicts at `generation`, settled once per index
    /// epoch like its receivers: deciding a gate types its receiver, a
    /// cross-file query, and every view of the file reads the verdicts.
    fn settled_gates(&self, cached: &Arc<CachedModule>, generation: u64) -> Vec<crate::model::file_analysis::GateVerdict> {
        self.gated_views.gates.get_or_settle(&cached.path, generation, || self.enrichment_epoch(), || {
            self.bag_copy_for(cached, |fa| fa.gates_read_the_bag()).gate_verdicts(Some(self))
        })
    }

    /// `cached` as a decide that reads the bag needs it (`reads_bag`): a
    /// stripped copy would answer "untyped", so such a decide reads the
    /// whole one.
    fn bag_copy_for(&self, cached: &Arc<CachedModule>, reads_bag: impl Fn(&FileAnalysis) -> bool) -> Arc<FileAnalysis> {
        if reads_bag(&cached.analysis) && !cached.analysis.is_fully_resident() {
            crate::util::ghost_stats::count("gated_view.verdict_rehydrate");
            return self.rehydrate_or_resident(cached);
        }
        cached.analysis.clone()
    }

    /// `cached`'s view verdicts as a listing reads them: gates and settled
    /// receivers.
    fn view_verdicts_of(&self, cached: &Arc<CachedModule>) -> crate::model::file_analysis::ViewVerdicts {
        let generation = self.registration_gen_of(&cached.path);
        crate::model::file_analysis::ViewVerdicts {
            gates: self.settled_gates(cached, generation),
            receivers: Some(self.gated_views.receivers.get_or_settle(&cached.path, generation, || self.enrichment_epoch(), || {
                self.bag_copy_for(cached, |_| true).receiver_owner_classes(Some(self))
            })),
        }
    }

    /// The gated symbols a listing adds to `cached` now: those whose gate
    /// fires, with no view built. `query` (lowercased) bounds the decide to
    /// files where a gated name could match; the base symbols come from the
    /// resident copy or the rows, which hold no gated content.
    pub fn shown_gated_symbols(&self, cached: &Arc<CachedModule>, query: &str) -> Vec<crate::model::file_analysis::Symbol> {
        let fa = &cached.analysis;
        let could_match = fa
            .plugin
            .gated_emissions
            .iter()
            .any(|em| em.symbols.iter().any(|s| s.name.to_lowercase().contains(query)));
        if !could_match {
            return Vec::new();
        }
        fa.shown_gated_symbols(&self.view_verdicts_of(cached))
    }
}

impl ModuleIndex {
    /// The files whose loads the load graph is over.
    pub(super) fn is_project_file(&self, path: &crate::util::canonical_path::CanonicalPath) -> bool {
        self.core.records.role_of(path) == Some(crate::model::file_analysis::FileRole::Workspace)
    }

    fn load_graph(&self) -> Arc<load_graph::LoadGraph> {
        self.core.all_files.graph(|p| self.is_project_file(p), &self.load_roots())
    }

    pub(super) fn load_roots(&self) -> load_graph::LoadRoots {
        load_graph::LoadRoots { workspace: self.workspace_root_path(), search: self.search_roots() }
    }
}

impl ModuleIndex {
    /// The held files at `paths`, in that order.
    fn files_at(&self, paths: Vec<std::path::PathBuf>) -> Vec<Arc<CachedModule>> {
        let held = |path| self.core.all_files.get(&crate::util::canonical_path::CanonicalPath::from_stored(path)).map(|f| f.clone());
        paths.into_iter().filter_map(held).collect()
    }
}

impl CrossFileLookup for ModuleIndex {
    crate::model::file_analysis::lookup_defaults!(
        identity,
        ancestry_identity,
        visible_def_candidates,
        visible_declarers,
        by_program,
        visible_def_candidates_widening,
        above_cached,
        is_scoped,
        include_scope,
        flat_scope,
    );
    fn from_any_thread(&self) -> Option<&(dyn CrossFileLookup + Sync)> {
        Some(self)
    }

    fn resolution_epoch(&self) -> u64 {
        // The same additive counter the enrichment-key memo validates
        // against — one home for "has anything a cross-file read depends
        // on moved", so a new mutation path bumps one leg and every memo
        // riding it invalidates together.
        self.enrichment_epoch()
    }

    fn callable_ends(&self, name: &str) -> Option<crate::model::witnesses::Ends> {
        self.core.edges.callable_ends(name)
    }

    fn callable_never_completes(&self, name: &str) -> bool {
        self.core.edges.callable_never_completes(name)
    }

    fn callable_declared(&self, name: &str) -> bool {
        self.core.edges.declared(name)
    }

    fn always_runs_one_of(&self, asker: &std::path::Path, files: &[Arc<CachedModule>], unseen: crate::model::file_analysis::Unseen) -> bool {
        self.load_graph().always_runs_one_of(asker, files, unseen)
    }

    fn programs_of(&self, asker: &std::path::Path) -> Option<u64> {
        self.load_graph().programs_of(asker)
    }

    fn member_ends(&self, class: &str, name: &str) -> crate::model::file_analysis::MemberEnds {
        self.core.edges.member_ends(class, name)
    }

    fn get_cached(&self, module_name: &str, acquire: Acquire) -> Option<Arc<CachedModule>> {
        self.get_cached(module_name, acquire)
    }

    fn get_cached_scoped(
        &self,
        module_name: &str,
        visible: &std::collections::HashSet<String>,
        acquire: Acquire,
    ) -> Option<Arc<CachedModule>> {
        self.get_cached_scoped(module_name, visible, acquire)
    }


    fn whole_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        self.whole_view(cached, true)
    }

    fn symbols_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        // The @INC strip is bag-only, so import-tier copies (the MRO
        // walk's ancestor set) answer resident; workspace copies are
        // symbol-evicted and rehydrate through the rows-axes lane —
        // bag-stripped LRU entries, so the ancestry storm's working set
        // fits the cap instead of cycling whole copies through it.
        let view = if !cached.analysis.symbols_are_evicted() {
            cached.analysis.clone()
        } else {
            self.rehydrate_rows_or_resident(cached)
        };
        self.gated_view(cached, view, true)
    }

    fn refs_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        // Backward-walk view: refs AND symbols usable (the matcher reads
        // usage rows + declaration rows). The @INC strip is bag-only, so
        // import-tier copies answer resident; the workspace strip evicts
        // both row axes and rehydrates — never resident-or-empty, or an
        // evicted-empty ref table would read as "this file has no matching
        // refs" and `references` silently under-reports.
        let view = if !cached.analysis.refs_are_evicted() && !cached.analysis.symbols_are_evicted() {
            cached.analysis.clone()
        } else {
            self.rehydrate_rows_or_resident(cached)
        };
        self.gated_view(cached, view, true)
    }

    fn sweep_consult_answer(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::ConsultVerdictKey,
    ) -> Option<(Arc<crate::model::witnesses::ReducedValue>, crate::model::witnesses::Binders, crate::util::query_budget::Charge)> {
        let guard = super::registration::sweep_answers_read()?;
        let sa = guard.as_ref()?;
        let stamp = self.core.shape_bumps.load(std::sync::atomic::Ordering::Relaxed);
        if sa.stamp_load() != stamp {
            // Lazy reset, same rule as SweepMemo: a shape change mid-sweep
            // voids every remembered verdict.
            sa.reset_to(stamp);
            crate::util::ghost_stats::count("sweepans.invalidated");
            return None;
        }
        let hit = sa.get(path, key);
        crate::util::ghost_stats::count(if hit.is_some() {
            "sweepans.hit"
        } else {
            "sweepans.miss"
        });
        hit
    }

    fn remember_sweep_consult(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::ConsultVerdictKey,
        value: &crate::model::witnesses::ReducedValue,
        read: crate::model::witnesses::Binders,
        cost: crate::util::query_budget::Charge,
    ) {
        if let Some(guard) = super::registration::sweep_answers_read() {
            if let Some(sa) = guard.as_ref() {
                let stamp =
                    self.core.shape_bumps.load(std::sync::atomic::Ordering::Relaxed);
                if sa.stamp_load() == stamp {
                    crate::util::ghost_stats::count(if sa.insert(path, key, value, read, cost) {
                        "sweepans.store"
                    } else {
                        "sweepans.full"
                    });
                }
            }
        }
    }

    fn candidate_may_declare(
        &self,
        cached: &Arc<CachedModule>,
        name: &str,
        class: &str,
    ) -> bool {
        // Gate on eviction FIRST: a symbols-resident copy answers the member
        // probe from RAM for free, and it may be fresher than its rows (the
        // whole-copy registration paths precede persist). Stripped copies
        // register only AFTER their chunk commits, so for them the rows are
        // at least as fresh as the copy — the freshness argument the skip
        // leans on.
        if !cached.analysis.symbols_are_evicted() {
            return true;
        }
        let rows = self.memo_row_probe(
            &cached.path,
            super::registration::RowProbe::Member {
                name: name.to_string(),
                class: class.to_string(),
            },
            || {
                self.with_rows_conn(|conn| {
                    crate::index::module_cache::sym_member_row_exists(
                        conn,
                        &cached.path.to_string_lossy(),
                        cached.analysis.names(),
                        name,
                        class,
                    )
                })
            },
        );
        member_prefilter_may_declare(rows)
    }

    fn candidate_bag_may_answer(
        &self,
        cached: &Arc<CachedModule>,
        name: &str,
        class: &str,
        attributed: bool,
    ) -> bool {
        // Same freshness gate as `candidate_may_declare`: only a stripped
        // copy registered AFTER its chunk commit is provably no fresher
        // than its rows. Whole and RowsOnly (@INC-tier) copies fail open.
        if !cached.analysis.symbols_are_evicted() {
            return true;
        }
        let path = cached.path.to_string_lossy();
        let names = cached.analysis.names();
        // Raw name only: the probes own the spelling policy (raw + match
        // key — `rows::probe_spelling`). `None` (file never shredded)
        // dominates `Some(false)` — fail open.
        let probe = if attributed {
            super::registration::RowProbe::Member {
                name: name.to_string(),
                class: class.to_string(),
            }
        } else {
            super::registration::RowProbe::Name(name.to_string())
        };
        let rows = self.memo_row_probe(&cached.path, probe, || {
            self.with_rows_conn(|conn| {
                if attributed {
                    crate::index::module_cache::sym_member_row_exists(conn, &path, names, name, class)
                } else {
                    crate::index::module_cache::name_row_exists(conn, &path, names, name)
                }
            })
        });
        member_prefilter_may_declare(rows)
    }

    // Rows carry the spelling registration persisted them under.
    fn ref_candidate_paths(&self, keys: &[String]) -> Vec<crate::util::canonical_path::CanonicalPath> {
        self.with_rows_conn(|conn| {
            crate::index::module_cache::ref_candidate_files(conn, keys)
                .into_iter()
                .map(|p| crate::util::canonical_path::CanonicalPath::from_stored(p.into()))
                .collect()
        })
        .unwrap_or_default()
    }

    fn ref_indexed_paths(&self) -> std::collections::HashSet<crate::util::canonical_path::CanonicalPath> {
        self.with_rows_conn(|conn| {
            crate::index::module_cache::paths_with_ref_rows(conn)
                .into_iter()
                .map(|p| crate::util::canonical_path::CanonicalPath::from_stored(p.into()))
                .collect()
        })
        .unwrap_or_default()
    }

    fn with_callers(&self, name: &str, read: &mut crate::model::file_analysis::ReadCallers) {
        let rows = self.with_rows_conn(|conn| crate::index::module_cache::calls_named(conn, name)).unwrap_or_default();
        let mut out: Vec<_> = rows
            .into_iter()
            .filter_map(|(path, sites)| Some((self.cached_by_path(&crate::util::canonical_path::CanonicalPath::from_stored(path.into()))?, sites)))
            .collect();
        // A copy held whole says it itself: the store may hold an older one,
        // or nothing.
        self.for_each_workspace_file(&mut |cached| {
            if cached.analysis.is_fully_resident() {
                out.retain(|(held, _)| held.path != cached.path);
                out.extend(cached.analysis.call_sites().remove(name).map(|sites| (Arc::clone(cached), sites)));
            }
        });
        out.sort_by(|(a, _), (b, _)| a.path.cmp(&b.path));
        read(self, out, &self.kept_calls(name));
    }

    fn file_role(&self, path: &crate::util::canonical_path::CanonicalPath) -> Option<crate::model::file_analysis::FileRole> {
        self.core.records.role_of(path)
    }

    fn cached_by_path(&self, path: &crate::util::canonical_path::CanonicalPath) -> Option<Arc<CachedModule>> {
        self.core.all_files.get(path).map(|cm| cm.value().clone())
    }

    fn file_of_source(&self, source: crate::model::witnesses::SourceMark) -> Option<crate::model::file_analysis::Wrote<'_>> {
        self.core.all_files.of_source(source).map(crate::model::file_analysis::Wrote::Held)
    }

    fn enriched_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        if !self.core.long_lived.load(std::sync::atomic::Ordering::Relaxed) {
            return self.bag_present(cached);
        }
        self.enriched_snapshot(cached)
            .unwrap_or_else(|| self.bag_present(cached))
    }

    fn serves_enriched(&self) -> bool {
        // The overlay is long-lived-only (the deep copies never pay for
        // themselves in a one-shot process), so a not-long-lived index's
        // `enriched_present` is `bag_present` — never distinct.
        self.core.long_lived.load(std::sync::atomic::Ordering::Relaxed)
    }




    fn stored_row(
        &self,
        path: &std::path::Path,
        stamp: u64,
        key: &crate::model::witnesses::solver::stored::StoredKey,
    ) -> Option<std::sync::Arc<crate::model::witnesses::solver::stored::StoredRow>> {
        self.stored_rows().get(path, key, stamp)
    }

    fn reserve_stored_row(&self, path: &std::path::Path, stamp: u64, key: &crate::model::witnesses::solver::stored::StoredKey) -> bool {
        self.stored_rows().reserve(path, key, stamp)
    }

    fn record_stored_row(
        &self,
        path: &std::path::Path,
        stamp: u64,
        key: &crate::model::witnesses::solver::stored::StoredKey,
        row: crate::model::witnesses::solver::stored::StoredRow,
    ) {
        self.stored_rows().record(path, key, stamp, row);
    }


    fn bag_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        // Never-evicted copy (open docs, degraded files kept whole): a cheap
        // Arc bump, no I/O.
        let view = if !cached.analysis.bag_is_evicted() {
            crate::util::ghost_stats::count("bagpresent.resident_whole");
            cached.analysis.clone()
        } else {
            crate::util::ghost_stats::count("bagpresent.rehydrate");
            self.rehydrate_or_resident(cached)
        };
        self.gated_view(cached, view, false)
    }

    // `above_cached`: the trait default unions over `def_candidates`
    // (every file declaring the package), which is the honest Perl relation.

    fn module_path_cached(&self, module_name: &str) -> Option<crate::util::canonical_path::CanonicalPath> {
        self.module_path_cached(module_name)
    }

    fn search_roots(&self) -> Arc<Vec<std::path::PathBuf>> {
        self.core.dependency_map().map(|m| m.search_roots()).unwrap_or_default()
    }

    fn workspace_root_path(&self) -> Option<std::path::PathBuf> {
        self.workspace_root().map(|r| r.dir().to_path_buf())
    }

    fn modules_with_symbol(&self, name: &str) -> Vec<String> {
        self.modules_with_symbol(name)
    }

    fn module_has_symbol(&self, name: &str, module: &str) -> bool {
        self.core.edges.names.get(name).is_some_and(|bucket| bucket.contains(module))
    }

    fn find_exporters(&self, func_name: &str) -> Vec<String> {
        self.find_exporters(func_name)
    }

    fn for_each_cached(&self, f: &mut dyn FnMut(&str, &Arc<CachedModule>)) {
        self.for_each_cached(f)
    }

    fn def_candidates(&self, name: &str, acquire: Acquire) -> Vec<Arc<CachedModule>> {
        let (mut alternatives, additions) = self.def_candidates_split(name, acquire);
        alternatives.extend(additions);
        alternatives
    }

    fn exports_of(&self, module: &str) -> Option<Arc<crate::model::file_analysis::ModuleExports>> {
        self.exports_memoized(module)
    }

    fn declaring_files(&self, package: &str, name: &str) -> Vec<Arc<CachedModule>> {
        self.files_at(self.core.edges.declaring(package, name))
    }

    fn bodiless_files(&self, package: &str, name: &str) -> Vec<Arc<CachedModule>> {
        self.files_at(self.core.edges.declaring_bodiless(package, name))
    }

    fn looked_for_in_vain(&self, module: &str) -> bool {
        self.core.looked_for_in_vain(module)
    }

    fn files_computing_subs(&self, package: &str) -> Vec<Arc<CachedModule>> {
        let graph = self.core.all_files.graph(|p| self.is_project_file(p), &self.load_roots());
        let project = graph.computing_subs(package).filter_map(|path| self.core.all_files.get(path).map(|f| Arc::clone(&f)));
        let installed = self.def_candidates(package, Acquire::Held).into_iter().filter(|f| {
            !self.is_project_file(&f.path) && f.analysis.computed_subs.iter().any(|s| s.fills() == package)
        });
        project.chain(installed).collect()
    }

    fn unplaced_installs(&self, name: &str) -> Vec<crate::model::file_analysis::NamedClasses> {
        self.core.all_files.graph(|p| self.is_project_file(p), &self.load_roots()).unplaced_installs(name)
    }

    fn project_file_at(&self, module: &str) -> bool {
        self.core.all_files.graph(|p| self.is_project_file(p), &self.load_roots()).holds_module(module)
    }

    fn imported_elsewhere(&self, package: &str, name: &str) -> Option<crate::model::file_analysis::SharedImport> {
        // Which files share a `main` is a program's to say.
        if package == crate::model::conventions::PERL_ROOT_PACKAGE {
            return None;
        }
        let graph = self.core.all_files.graph(|p| self.is_project_file(p), &self.load_roots());
        graph
            .brought_to(package, name, self, |_| true)
            .or_else(|| crate::model::file_analysis::imported_by_installed(self, package, name))
    }
    fn program_of(
        &self,
        origin: &FileAnalysis,
        path: &crate::util::canonical_path::CanonicalPath,
    ) -> Option<Arc<dyn crate::model::file_analysis::Program>> {
        if self.core.records.role_of(path) == Some(crate::model::file_analysis::FileRole::Dependency) {
            return None;
        }
        let graph = self.core.all_files.graph_with(path, origin, |p| self.is_project_file(p), &self.load_roots());
        Some(Arc::new(load_graph::ProgramOf { graph, file: path.clone() }))
    }

    fn def_candidates_split(&self, name: &str, acquire: Acquire) -> crate::model::file_analysis::SplitCandidates {
        if acquire == Acquire::Land && self.owes_landing(name) {
            self.get_cached(name, acquire);
        }
        // Copied out before the fallback: a guard held into `get_cached`
        // would block the landing it may wait for.
        let held = self.core.all_defs.get(name).map(|cands| (cands.to_vec(), cands.may_have_copies()));
        match held {
            Some((mut cands, may_have_copies)) if !cands.is_empty() => {
                cands.retain(|c| self.core.placed_now(&c.path, name));
                if !may_have_copies {
                    return (Vec::new(), cands);
                }
                let (found, rest): (Vec<_>, Vec<_>) = cands.into_iter().partition(|c| self.core.loadable(c, name));
                if !found.is_empty() {
                    return (found, rest);
                }
                // A copy under a root nobody names is still likelier what a
                // load meant than a file that only opens the package.
                rest.into_iter().partition(|c| c.loads_as(name))
            }
            // No candidate held: what the name slot answers, the ask above
            // included, is all there is.
            _ => (self.get_cached(name, acquire).into_iter().collect(), Vec::new()),
        }
    }

    fn leaf_def_candidates(&self, leaf: &str) -> Vec<Arc<CachedModule>> {
        self.core.leaf_defs.get(leaf).map(|c| c.to_vec()).unwrap_or_default()
    }

    fn module_member_targets(&self, module: &str, leaf: &str, names: &crate::model::file_analysis::NameSpellings) -> crate::model::file_analysis::MemberNames {
        let Some(sep) = names.use_map_sep() else { return Default::default() };
        let member = crate::model::conventions::join_qualified(module, leaf, sep);
        // What one import binds the name to answers before what a whole
        // module brings. Smallest path first, so two files binding one member
        // answer the same on every run.
        let keys = [member.as_str(), module];
        let named = keys.into_iter().find_map(|key| {
            let mut paths: Vec<String> = self.core.edges.members.get(key).map(|b| b.to_vec()).unwrap_or_default();
            paths.sort();
            paths.iter().find_map(|p| {
                let p = crate::util::canonical_path::CanonicalPath::from_stored(p.into());
                let named = CrossFileLookup::cached_by_path(self, &p)?.analysis.member_named(module, leaf);
                (!named.names.is_empty()).then_some(named)
            })
        });
        named.unwrap_or_default()
    }

    fn for_each_workspace_file(&self, f: &mut dyn FnMut(&Arc<CachedModule>)) {
        self.for_each_registered_file(f)
    }

    fn for_each_cached_file(&self, f: &mut dyn FnMut(&Arc<CachedModule>)) {
        // The path home holds every file once, whatever its role — a file
        // that lost every name tie or declares nothing registrable included,
        // which the name-keyed views cannot reach.
        // A snapshot, as `for_each_registered_file`'s.
        let files: Vec<Arc<CachedModule>> = self.core.all_files.iter().map(|e| Arc::clone(e.value())).collect();
        for file in &files {
            f(file);
        }
    }

    fn for_each_entity_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(
            &str,
            &Arc<CachedModule>,
            &crate::model::file_analysis::Symbol,
        ) -> std::ops::ControlFlow<()>,
    ) {
        self.for_each_entity_bridged_to(class_name, f)
    }

    fn for_each_entity_bridged_to_named(
        &self,
        class_name: &str,
        name: &str,
        f: &mut dyn FnMut(
            &str,
            &Arc<CachedModule>,
            &crate::model::file_analysis::Symbol,
        ) -> std::ops::ControlFlow<()>,
    ) {
        self.bridged_walk(class_name, Some(name), false, f)
    }

    fn for_each_handler_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(
            &str,
            &Arc<CachedModule>,
            &crate::model::file_analysis::Symbol,
        ) -> std::ops::ControlFlow<()>,
    ) {
        self.bridged_walk(class_name, None, true, f)
    }

    fn direct_children_of(&self, class: &str) -> Vec<String> {
        let mut out = Vec::new();
        // Many children may be written in one file, and a child's edge may
        // live in a losing candidate (packages lane): each file is read once.
        let mut read = std::collections::HashSet::new();
        for module in self.modules_with_parent(class) {
            for cached in CrossFileLookup::def_candidates(self, &module, Acquire::Land) {
                if read.insert(cached.path.clone()) {
                    out.extend_from_slice(cached.analysis.packages.children_of(class));
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn includers_of(&self, header: &str) -> Vec<Arc<CachedModule>> {
        let members: Vec<String> = self
            .core
            .edges
            .includers
            .get(header)
            .map(|b| b.to_vec())
            .unwrap_or_default();
        members
            .iter()
            .filter_map(|p| {
                let p = crate::util::canonical_path::CanonicalPath::from_stored(p.into());
                CrossFileLookup::cached_by_path(self, &p)
            })
            .filter(|c| {
                c.analysis.pack.include_directives.iter().any(|d| d.target.as_deref() == Some(header))
            })
            .collect()
    }

    fn direct_specializations_of(&self, primary: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let modules: Vec<String> = self
            .core
            .edges
            .specs
            .get(primary)
            .map(|b| b.to_vec())
            .unwrap_or_default();
        for module in modules {
            // The specialization edge may live in a losing candidate
            // (pack lane, never evicted).
            for cached in CrossFileLookup::def_candidates(self, &module, Acquire::Land) {
                out.extend(cached.analysis.pack.specializes.of(primary).iter().map(|spec| (spec.clone(), module.clone())));
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn for_each_loader_shape(&self, f: &mut dyn FnMut(&str, &crate::model::file_analysis::ConfigSlot, &crate::model::file_analysis::InferredType)) {
        let mut loaders: Vec<_> = self.core.load_contributors.iter().map(|e| e.key().clone()).collect();
        loaders.sort();
        for path in &loaders {
            for l in self.settled_loads_of(path) {
                if let Some((slot, t)) = &l.config {
                    f(&l.name, slot, t);
                }
            }
        }
    }

    fn for_each_class_name(&self, f: &mut dyn FnMut(&str)) {
        // Copied out: `f` runs with no shard of the table held.
        let held: Vec<String> = self.core.all_defs.iter().map(|e| e.key().clone()).collect();
        held.iter().chain(self.core.available_names().keys()).for_each(|n| f(n));
    }

    fn for_each_filed_name(
        &self,
        f: &mut dyn FnMut(&str, crate::model::file_analysis::NameTable, Option<crate::model::file_analysis::FileRole>),
    ) {
        self.core.for_each_filed_name(f)
    }

    fn names_seen(&self) -> crate::model::file_analysis::NamesSeen {
        self.core.current_map().0.names_seen()
    }

    fn complete_module_names(&self, prefix: &str) -> Vec<(String, Option<crate::model::file_analysis::FileRole>)> {
        self.complete_module_names(prefix)
    }

    fn visible_defs_with_prefix(
        &self,
        prefix: &str,
        visible: &std::collections::HashSet<String>,
    ) -> Vec<(String, Arc<CachedModule>)> {
        self.visible_defs_with_prefix(prefix, visible)
    }
}

impl ModuleIndex {
    /// `run` (one rows probe on `path`), answered from the sweep-wide probe
    /// store when a batch sweep opened one (`SweepProbeGuard`). Same
    /// three-valued result as the probe itself.
    pub(super) fn memo_row_probe(
        &self,
        path: &std::path::Path,
        probe: super::registration::RowProbe,
        run: impl FnOnce() -> Option<Option<bool>>,
    ) -> Option<Option<bool>> {
        // Stamp read BEFORE the probe: rows read under it are keyed under
        // it, so a bump that lands mid-probe orphans the entry.
        let stamp = self.core.shape_bumps.load(std::sync::atomic::Ordering::Relaxed);
        let Some((memo, cap)) =
            super::registration::sweep_probes_for(self.core.core_id, stamp)
        else {
            return run();
        };
        let key = (stamp, path.to_path_buf(), probe);
        if let Some(hit) = memo.get(&key) {
            crate::util::ghost_stats::count("sweepprobe.hit");
            return Some(Some(hit));
        }
        crate::util::ghost_stats::count("sweepprobe.miss");
        let rows = run();
        if let Some(Some(verdict)) = rows {
            memo.insert(key, verdict, cap);
        }
        rows
    }
}

/// The member pre-filter's verdict, separated from the store so the truth
/// table is testable without it. `rows` is `sym_member_row_exists` behind
/// `with_rows_conn`: outer `None` = no store, inner `None` = file never
/// shredded. The ONLY skip is (store present, file covered, provably no
/// matching row); a gated emission's symbols shred as candidates, so a
/// gated file's rows speak for it like any other's.
pub(crate) fn member_prefilter_may_declare(rows: Option<Option<bool>>) -> bool {
    !matches!(rows, Some(Some(false)))
}

#[cfg(test)]
mod member_prefilter_tests {
    use super::member_prefilter_may_declare;

    /// Every unknown fails OPEN — to a decode, never away from one: the
    /// skip needs positive evidence, and a wrong skip is a silently missing
    /// method, not an error.
    #[test]
    fn only_proven_absence_skips() {
        assert!(
            member_prefilter_may_declare(None),
            "no row store: the filter cannot speak, decode"
        );
        assert!(
            member_prefilter_may_declare(Some(None)),
            "file never shredded: the store does not cover it, decode"
        );
        assert!(
            member_prefilter_may_declare(Some(Some(true))),
            "a matching row: the decode is warranted"
        );
        assert!(
            !member_prefilter_may_declare(Some(Some(false))),
            "covered and provably absent: the one skip"
        );
    }
}
