//! Bridged-entity enumeration, descendant walks, blocking resolution, and the
//! `CrossFileLookup` trait impl.

use super::*;

impl ModuleIndex {
    /// Every cached module that declares at least one `PluginNamespace`
    /// whose `bridges` list includes `Bridge::Class(class_name)`.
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
        if self.loaded_modules.contains_key(module) || self.loaded_modules.iter().any(|e| names(e.key())) {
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
        self.workspace_modules.contains_key(module)
    }

    /// Modules with a sub/method ATTRIBUTED to `package` — the class-keyed
    /// provider bucket (`ModuleEdgeIndexes::providers`). Sorted, so the
    /// caller's first match is stable across runs.
    pub fn modules_providing_package(&self, package: &str) -> Vec<String> {
        match self.core.edges.providers.get(package) {
            Some(bucket) => {
                let mut result = bucket.as_slice().to_vec();
                result.sort();
                result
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
            .flat_map(|bucket| bucket.as_slice().to_vec())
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
                // The bucket is unique by construction; sort only, so the
                // order is stable across runs.
                let mut result = bucket.as_slice().to_vec();
                result.sort();
                result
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
                for cached in crate::model::file_analysis::CrossFileLookup::def_candidates(self, &module_name) {
                // A module can hold several packages; only the ones
                // actually listing `current` as a parent are children.
                for (pkg, parents) in cached.analysis.package_parent_edges() {
                    if !parents.iter().any(|p| p == &current) {
                        continue;
                    }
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
    /// through a plugin bridge. The namespace-wide `Bridge::Class(X)`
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
            for cached in CrossFileLookup::def_candidates(self, &mod_name) {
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
        static DISABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *DISABLED
            .get_or_init(|| std::env::var_os("PERL_LSP_NO_MEMBER_PREFILTER").is_some())
        {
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
                self.bag_copy_for(cached, |fa| fa.gates_read_the_bag()).gate_verdicts(Some(self))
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
            gates: self.bag_copy_for(cached, |fa| fa.gates_read_the_bag()).gate_verdicts(Some(self)),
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

impl CrossFileLookup for ModuleIndex {
    crate::model::file_analysis::lookup_defaults!(
        identity,
        visible_def_candidates,
        visible_def_candidates_widening,
        candidate_defining_sub,
        candidate_defining_sub_in_package,
        prefetch_refs,
        parents_cached,
        is_scoped,
        visibility_scope,
        flat_scope,
        defs_with_prefix,
    );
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

    fn member_ends(&self, class: &str, name: &str) -> crate::model::file_analysis::MemberEnds {
        self.core.edges.member_ends(class, name)
    }

    fn get_cached(&self, module_name: &str) -> Option<Arc<CachedModule>> {
        self.get_cached(module_name)
    }

    fn get_cached_scoped(
        &self,
        module_name: &str,
        visible: &std::collections::HashSet<String>,
    ) -> Option<Arc<CachedModule>> {
        self.get_cached_scoped(module_name, visible)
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
        static DISABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *DISABLED
            .get_or_init(|| std::env::var_os("PERL_LSP_NO_MEMBER_PREFILTER").is_some())
        {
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
        static DISABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *DISABLED
            .get_or_init(|| std::env::var_os("PERL_LSP_NO_CONSULT_PREFILTER").is_some())
        {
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

    fn file_role(&self, path: &crate::util::canonical_path::CanonicalPath) -> Option<crate::model::file_analysis::FileRole> {
        self.core.records.role_of(path)
    }

    fn cached_by_path(&self, path: &crate::util::canonical_path::CanonicalPath) -> Option<Arc<CachedModule>> {
        self.core.all_files.get(path).map(|cm| cm.value().clone())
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
    fn class_is_bridged_to(&self, class: &str) -> bool {
        // Bucket NON-EMPTY, not key-present: `purge_module` can leave an empty
        // bucket behind, and a key-exists test would then report a bridge that
        // no longer exists — permanently pessimising a class that used to be
        // bridged.
        self.core
            .edges
            .bridges
            .get(class)
            .is_some_and(|b| !b.is_empty())
    }

    fn surface_fingerprint_of(&self, path: &std::path::Path) -> Option<u64> {
        self.core.freshness.fingerprint_of(path)
    }

    fn closedness_certificate(
        &self,
        class: &str,
    ) -> Option<std::sync::Arc<crate::model::witnesses::ClosednessCertificate>> {
        self.closedness.get(class)
    }

    fn store_closedness_certificate(
        &self,
        class: &str,
        cert: std::sync::Arc<crate::model::witnesses::ClosednessCertificate>,
    ) {
        self.closedness.put(class, cert);
    }

    fn stored_row(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::solver::stored::StoredKey,
    ) -> Option<std::sync::Arc<crate::model::witnesses::solver::stored::StoredRow>> {
        let (rows, fp) = self.stored_rows_for(path)?;
        rows.get(path, key, fp)
    }

    fn reserve_stored_row(&self, path: &std::path::Path, key: &crate::model::witnesses::solver::stored::StoredKey) -> bool {
        self.stored_rows_for(path).is_some_and(|(rows, fp)| rows.reserve(path, key, fp))
    }

    fn record_stored_row(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::solver::stored::StoredKey,
        row: crate::model::witnesses::solver::stored::StoredRow,
    ) {
        if let Some((rows, fp)) = self.stored_rows_for(path) {
            rows.record(path, key, fp, row);
        }
    }

    fn conclusions_for(
        &self,
        path: &std::path::Path,
    ) -> Option<std::sync::Arc<crate::model::witnesses::ConclusionMap>> {
        use crate::index::conclusion_cache::Cached;
        // The Arc, not a clone of what it holds. Handing back an owned map
        // deep-copies a ~72-entry HashMap per consult, and the consult path
        // runs this tens of thousands of times per check — measured at a
        // 6.7% REGRESSION against no conclusions at all, which is the whole
        // saving spent on copying the thing that produced it.
        let Cached::Map(m, stamp) = self.conclusion_cache_ref()?.get(path) else {
            return None;
        };
        // THE validity decision, and the only one. A row asserts the surface
        // fingerprint of the analysis it was baked from; the index knows what
        // that path's surface fingerprints to NOW. Equal means the map still
        // describes what a consumer can see of this file.
        //
        // Never re-hash here. The fingerprint is looked UP, not computed —
        // consults run tens of thousands of times per check, and hashing a
        // projected surface on that path would cost more than the chase this
        // layer exists to avoid.
        //
        // One compare, three failure modes: an ORPHANED row whose `modules`
        // row was erased, a STALE row for an edited file, and a row from an
        // INTERRUPTED write all fail it identically and read as absent, which
        // falls back to the live chase. Correctness therefore stops depending
        // on any caller remembering an eraser — `invalidate_derived_copies`
        // survives for space and hygiene, not for truth.
        //
        // No freshness record means absent, not valid: a path the index has
        // never recorded is one we cannot vouch for, and the fail-open
        // direction here is "decode", never "trust".
        match self.core.freshness.fingerprint_of(path) {
            Some(fp) if fp == stamp.source_fingerprint => {
                // The fingerprint is the WHOLE decision, generation included.
                // A flush can publish a round while this walk is in flight,
                // but a row passes the compare only against the world the
                // index currently believes, and the bake is deterministic —
                // so two rows that both pass carry the same content whichever
                // generation published them. Reading one from N and one from
                // N+1 is not a torn read; it is the same answer twice.
                //
                // Refusing the second generation was the earlier design and
                // it was worse than the problem: the walk went blind for the
                // rest of the corpus, and WHICH rows it lost depended on the
                // order consults happened to arrive in.
                crate::model::witnesses::ResolutionSession::note_conclusion_generation(
                    self,
                    stamp.flush_generation.0,
                );
                crate::util::ghost_stats::count("conclrow.valid");
                Some(m)
            }
            Some(_) => {
                crate::util::ghost_stats::count("conclrow.stale");
                // Push half of the repair lane. This site is the only one
                // that KNOWS the row is wrong rather than missing — the
                // frontier query sees absence, and a fingerprint join would
                // turn a check we just performed into an O(corpus) scan. One
                // entry per path: a stale row rejected ten thousand times in
                // a sweep is still one repair.
                self.core.repair_pushed.insert(path.to_path_buf(), ());
                None
            }
            None => {
                crate::util::ghost_stats::count("conclrow.unrecorded");
                None
            }
        }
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

    // `parents_cached`: the trait default unions over `def_candidates`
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

    fn defining_module_cached(&self, entry: &str, name: &str) -> Option<Arc<CachedModule>> {
        self.defining_module_cached(entry, name)
    }

    fn module_declaring_method_in_package(&self, name: &str, class: &str) -> Option<String> {
        self.module_declaring_method_in_package(name, class)
    }

    fn for_each_cached(&self, f: &mut dyn FnMut(&str, &Arc<CachedModule>)) {
        self.for_each_cached(f)
    }

    fn def_candidates(&self, name: &str) -> Vec<Arc<CachedModule>> {
        match self.core.all_defs.get(name) {
            Some(cands) if !cands.is_empty() => {
                let mut cands = cands.to_vec();
                cands.retain(|c| self.core.placed_now(&c.path, name));
                cands
            }
            // No workspace candidates: fall back to the name-slot winner.
            // The @INC tier lands here — single-provider by CURRENT
            // construction (one resolve per name), not by Perl semantics:
            // @INC is per-entrypoint, so the honest shape there is the same
            // candidate relation scoped by the asker's @INC.
            _ => self.get_cached(name).into_iter().collect(),
        }
    }

    fn leaf_def_candidates(&self, leaf: &str) -> Vec<Arc<CachedModule>> {
        self.core.leaf_defs.get(leaf).map(|c| c.to_vec()).unwrap_or_default()
    }

    fn module_member_target(&self, member: &str) -> Option<String> {
        let mut paths: Vec<String> =
            self.core.edges.members.get(member).map(|b| b.as_slice().to_vec()).unwrap_or_default();
        // Smallest path first, so two files binding one member answer the
        // same on every run.
        paths.sort();
        paths.iter().find_map(|p| {
            let p = crate::util::canonical_path::CanonicalPath::from_stored(p.into());
            let c = CrossFileLookup::cached_by_path(self, &p)?;
            let target = c.analysis.module_members().find(|(m, _)| m == member).map(|(_, target)| target);
            target
        })
    }

    fn for_each_workspace_file(&self, f: &mut dyn FnMut(&Arc<CachedModule>)) {
        self.for_each_registered_file(f)
    }

    fn for_each_cached_file(&self, f: &mut dyn FnMut(&Arc<CachedModule>)) {
        // The path home holds every file once, whatever its role — a file
        // that lost every name tie or declares nothing registrable included,
        // which the name-keyed views cannot reach.
        for entry in self.core.all_files.iter() {
            f(entry.value());
        }
    }

    fn for_each_reexport_module(
        &self,
        start: Vec<String>,
        visit: &mut dyn FnMut(&Arc<CachedModule>) -> std::ops::ControlFlow<()>,
    ) {
        self.for_each_reexport_module(start, visit)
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

    fn direct_children_of(&self, class: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for module in self.modules_with_parent(class) {
            // The child edge may live in a losing candidate (packages lane).
            for cached in CrossFileLookup::def_candidates(self, &module) {
                for (pkg, parents) in cached.analysis.package_parent_edges() {
                    if parents.iter().any(|p| p == class) {
                        out.push((pkg.clone(), module.clone()));
                    }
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
            .map(|b| b.as_slice().to_vec())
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
            .map(|b| b.as_slice().to_vec())
            .unwrap_or_default();
        for module in modules {
            // The specialization edge may live in a losing candidate
            // (pack lane, never evicted).
            for cached in CrossFileLookup::def_candidates(self, &module) {
                for (spec, prim) in &cached.analysis.pack.specializes {
                    if prim == primary {
                        out.push((spec.clone(), module.clone()));
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn for_each_loader_shape(&self, f: &mut dyn FnMut(&str, &crate::model::file_analysis::InferredType)) {
        let mut loaders: Vec<_> = self.core.load_contributors.iter().map(|e| e.key().clone()).collect();
        loaders.sort();
        for path in &loaders {
            for l in self.settled_loads_of(path) {
                if let Some(t) = &l.config {
                    f(&l.name, t);
                }
            }
        }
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

impl ModuleIndex {
    /// The lane and the stamp a row of `path` must carry: only for a file
    /// whose surface carries its equations' fingerprint (a dependency at
    /// `SurfaceDepth::Equations`). A solved surface can stay put while an
    /// edit moves what a key solves to with the receiver passed, so its file
    /// keeps no rows and is read as before.
    fn stored_rows_for(&self, path: &std::path::Path) -> Option<(std::sync::Arc<crate::index::stored_rows::StoredRows>, u64)> {
        if crate::index::stored_rows::stored_equations_off() {
            return None;
        }
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path);
        if self.core.surface_depth_of(&canon) != crate::model::surface::SurfaceDepth::Equations {
            return None;
        }
        let fp = self.core.freshness.fingerprint_of(path)?;
        Some((self.stored_rows_ref()?, fp))
    }
}
