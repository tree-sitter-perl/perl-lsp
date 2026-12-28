//! Construction plus the zero-I/O cached-lookup accessors async handlers call.

use crate::model::file_analysis::Acquire;
use super::*;

impl ModuleIndex {
    /// Wrap a shared core. Everything OUTSIDE the core is memos of one
    /// `ModuleIndex`: the resolver thread's own holds the same facts.
    pub(crate) fn from_core(core: Arc<IndexCore>) -> Self {
        ModuleIndex {
            core,
            enriched: Arc::new(DashMap::new()),
            enriched_order: Arc::new(std::sync::Mutex::new(Default::default())),
            gated_views: Arc::new(Default::default()),
            enriched_ghost: crate::util::ghost_stats::GhostStats::new_if_enabled(
                "enriched-overlay".into(),
            ),
            enrichment_key_memo: Arc::new(DashMap::new()),
            exports_memo: Arc::new(DashMap::new()),
            key_shares: Arc::new(DashMap::new()),
            ref_rows_opener: std::sync::RwLock::new(None),
            ref_rows_conn: crate::index::module_cache::RetainedReader::new(),
        }
    }

    pub fn new(client: Client, on_diagnostics_refresh: impl Fn() + Send + Sync + 'static) -> Self {
        let core = Arc::new(IndexCore::new());
        if has_dependency_tier() {
            module_resolver::spawn_resolver(
                Arc::clone(&core),
                client,
                Box::new(on_diagnostics_refresh),
            );
        }
        Self::from_core(core)
    }

    /// Hover markdown for a Perl builtin (e.g. `push`, `scalar`).
    /// Returns `None` for unknown names or before the resolver has
    /// hydrated the index from SQLite.
    pub fn builtin_doc(&self, name: &str) -> Option<String> {
        self.core.builtins.get(name).map(|e| e.clone())
    }

    /// Notify the resolver thread of the workspace root (from LSP initialize).
    pub fn set_workspace_root(&self, root: Option<&crate::util::canonical_path::WorkspaceRoot>) {
        let mut guard = self.core.workspace_root.root.lock().unwrap();
        if root.is_none() {
            log::warn!("No workspace root from client; using global module cache");
        }
        *guard = Some(root.cloned());
        self.core.workspace_root.condvar.notify_one();
        drop(guard);
        // Everything below reads `modules.db`. A pack process's store is
        // installed by its indexer (`index_pack_language`) instead.
        if !serves_perl() {
            return;
        }
        // The hub's relational-ref-index reader: the SAME cache key the
        // resolver thread writes under, so retrieval and shred always
        // address one DB.
        let key = root.map(|r| r.cache_key().to_owned());
        {
            let key = key.clone();
            self.set_ref_rows_opener(Arc::new(move || {
                crate::index::module_cache::open_cache_db_readonly(key.as_deref(), "perl")
            }));
        }
        // The hub's rehydration LRU: Perl workspace copies are refs/bag-
        // evicted once persisted; queries that need the whole analysis
        // rehydrate through this, same as a pack language's. Fixed
        // 128 MiB cap (Perl analyses are 10-100x smaller than cpp ones).
        let ckey = key.clone();
        // Retained across rehydrates (`RetainedReader`): the LRU's whole job
        // is to make misses rare, and each miss was paying a fresh open on
        // top of its decode.
        let bag_retained = Arc::new(crate::index::module_cache::RetainedReader::new());
        let loader = move |path: &std::path::Path, want_bag: bool| {
            // Raw walk path first (preserves the pre-diag behavior), canonical
            // as a fallback spelling; the discriminated helper survives the
            // readonly-open CANTOPEN/WAL race behind both.
            let raw = path.to_string_lossy().into_owned();
            let canon = crate::util::canonical_path::CanonicalPath::resolve(path).to_string_lossy().into_owned();
            let mut spellings = vec![raw.clone()];
            {
                let c = canon;
                if c != raw {
                    spellings.push(c);
                }
            }
            crate::index::module_cache::open_and_load_diag_retained(
                &bag_retained,
                key.as_deref(),
                "perl",
                &spellings,
                want_bag,
            )
        };
        // Measurement-only override for ghost-stats cap experiments
        // (`PERL_LSP_BAG_CACHE_MB`); unset ⇒ the stock 128 MiB.
        let cap_bytes = crate::util::settings::Cap::BagCache.bytes_or_stock(128);
        self.set_bag_cache(Arc::new(crate::index::pack_bag_cache::PackBagCache::new_labeled(
            cap_bytes,
            "perl-hub",
            loader,
        )));

        // One retained connection for the whole cache's lifetime, not an
        // open per miss: the consult path misses once per unique path, and
        // a fresh open (WAL handshake + the CANTOPEN retry ladder) measured
        // 5.1 ms against the ~µs SELECT it serves — 360 s of a cold
        // `--check` at 70k paths. `RetainedReader` reopens on inode change,
        // so `--clear-cache` mid-session is still picked up.
        {
            let ckey = ckey.clone();
            let wkey = ckey.clone();
            let retained = Arc::new(crate::index::module_cache::RetainedReader::new());
            // One writer for the lane, opened on the first row: a row is a
            // point insert, and the mutex is held only for it.
            let writer: Arc<std::sync::Mutex<Option<rusqlite::Connection>>> = Arc::new(std::sync::Mutex::new(None));
            self.set_stored_rows(Arc::new(crate::index::stored_rows::StoredRows::new(
                move |path, key| {
                    let dir = crate::index::module_cache::cache_dir_for_workspace(ckey.as_deref())?;
                    let db = crate::index::module_cache::db_path_for(&dir, "perl");
                    let k = crate::index::module_cache::stored_key_bytes(key)?;
                    retained
                        .with(
                            || crate::index::module_cache::open_reader_retrying(&db).ok(),
                            |conn| crate::index::module_cache::load_stored_row(conn, &path.to_string_lossy(), &k),
                        )
                        .flatten()
                },
                move |path, key, fp, row| {
                    let Some(k) = crate::index::module_cache::stored_key_bytes(key) else { return false };
                    let Ok(mut w) = writer.lock() else { return false };
                    if w.is_none() {
                        *w = crate::index::module_cache::open_cache_db(wkey.as_deref(), "perl");
                    }
                    w.as_ref().is_some_and(|c| crate::index::module_cache::save_stored_row(c, &path.to_string_lossy(), &k, fp, row))
                },
            )));
        }
    }

    /// The workspace root, if set.
    pub fn workspace_root(&self) -> Option<crate::util::canonical_path::WorkspaceRoot> {
        self.core.workspace_root.root.lock().ok()
            .and_then(|guard| guard.as_ref().and_then(|opt| opt.clone()))
    }

    /// Ask the dependency tier for `ask`: the test seam for one ask, where
    /// production askers come through `request_demand_of`.
    #[cfg(test)]
    pub fn request(&self, ask: crate::build::dependency_map::Ask) {
        self.core.ask([ask]);
    }

    /// Ask the dependency tier for everything one file names across files
    /// (`FileAnalysis::used_identities`) — an opened, edited or saved
    /// document, a one-shot run's project file, or a query's file.
    pub fn request_demand_of(&self, fa: &FileAnalysis) {
        self.core.ask(fa.used_identities().into_iter().map(crate::build::dependency_map::Ask::Name));
    }

    /// Whether a resolver thread serves this index: the served language has
    /// a dependency tier.
    pub fn serves_dependency_tier(&self) -> bool {
        self.core.queue.served.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Hold off reading files again for prototypes until the walk is over.
    pub(crate) fn walking(&self) -> super::Walking {
        self.core.queue.walking()
    }

    /// Block until the resolver thread has read its map and has nothing
    /// queued, in flight, or owed to a map move — for one-shot callers that
    /// answer from a settled index. Every landing happens on that thread,
    /// so this is how such a caller sees one. Returns at once when no
    /// resolver serves this index.
    pub fn wait_idle(&self) {
        use std::sync::atomic::Ordering::Acquire;
        if self.core.queue.served.load(Acquire) {
            self.wait_on_resolver(None, || self.resolver_idle());
        }
    }

    fn resolver_idle(&self) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        let q = &self.core.queue;
        // Read under `pending`: the drain takes a batch and marks the queue
        // busy under that lock, so no batch is between the two.
        let pending = q.pending.lock().unwrap();
        q.started.load(Acquire)
            && pending.is_empty()
            && !q.map_moved.load(Acquire)
            && !q.map_inputs_moved.load(Acquire)
            && !q.busy.load(Acquire)
            && !q.rereads.owed()
    }

    /// A watched file moved: when it is a manifest the dependency map was
    /// read from, the resolver thread re-reads the map and `true` comes
    /// back — the file is the map's input, not a source file to index.
    pub fn note_map_input_changed(&self, path: &std::path::Path) -> bool {
        let Some(map) = self.core.dependency_map() else {
            return false;
        };
        if !map.is_input(path) {
            return false;
        }
        self.core.queue.map_inputs_moved.store(true, std::sync::atomic::Ordering::Release);
        self.core.queue.wake();
        true
    }

    /// The manifests the served language's dependency map is read from,
    /// reading the map if nothing has yet.
    pub fn dependency_map_inputs(&self) -> Vec<std::path::PathBuf> {
        let root = self.workspace_root().map(|r| r.dir().to_path_buf());
        let served = crate::build::language_driver::LanguageRegistry::served();
        self.core
            .dependency_map_for(served, root.as_deref())
            .map(|m| m.inputs().to_vec())
            .unwrap_or_default()
    }

    /// The asks answered at the current generation: `(landed, missed)`.
    pub fn asked_counts(&self) -> (usize, usize) {
        let now = self.core.map_generation();
        let mut out = (0, 0);
        for e in self.core.asked.iter() {
            match e.value() {
                (g, Outcome::Landed) if *g == now => out.0 += 1,
                (g, Outcome::Miss) if *g == now => out.1 += 1,
                _ => {}
            }
        }
        out
    }

    /// Return the cached CachedModule for a module name. Never does I/O.
    /// Under `Acquire::Land`, a miss on a name the resolver has not answered
    /// yet is asked for: a one-shot run waits for the answer here
    /// (`reads_wait_for_landings`), a server notes it for the gather
    /// collecting them (`collect_pending`) and republishes once it lands.
    /// Under `Acquire::Held` a miss is only a miss.
    pub fn get_cached(&self, module_name: &str, acquire: Acquire) -> Option<Arc<CachedModule>> {
        let read = || {
            let held = self.core.cache.get(module_name).and_then(|entry| entry.clone());
            held.filter(|h| self.core.placed_now(&h.path, module_name))
        };
        let found = read();
        if acquire == Acquire::Held || (found.is_some() && !self.owes_landing(module_name)) {
            return found;
        }
        // A name answered since the first read may have landed since: read it
        // again, or the gather goes without it and names nothing pending.
        if self.await_answer(module_name) || self.answered_since(module_name) {
            return read();
        }
        found
    }

    /// Whether `name` is held only by project files that reopen its package
    /// while the map places it at a file the tier has not answered for: what
    /// is held is part of the answer, so a read still asks. Cheap for a name
    /// the map places nowhere (`main`), which it remembers.
    pub(super) fn owes_landing(&self, name: &str) -> bool {
        self.core.queue.served.load(std::sync::atomic::Ordering::Acquire)
            && self.core.project_reopens(name).is_some()
            && self.core.places(name)
            && !self.core.asked_now(&crate::build::dependency_map::Ask::Name(name.to_string()))
    }

    /// Whether `name` was looked for everywhere a load would and is nowhere:
    /// not while the ask is still open, and not where nobody could say where
    /// installed modules are (`DependencyMap::without_installed`).
    pub fn is_not_installed(&self, name: &str) -> bool {
        use crate::build::dependency_map::Ask;
        let (map, map_gen) = self.core.current_map();
        let answer = self.core.asked.get(&Ask::Name(name.to_string())).map(|e| *e);
        map.sees_installed() && matches!(answer, Some((at, Outcome::Miss)) if at == map_gen)
    }

    /// Readers of this index wait in place for what they miss: a one-shot
    /// run, once its startup demand has landed, has no refresh to correct a
    /// partial answer later.
    pub fn reads_wait_for_landings(&self) {
        self.core.reads_wait.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Run `read` waiting in place for what it misses, on this thread only:
    /// a server's diagnostics, which publish once and would otherwise show
    /// hints a landing then takes back. Hover and completion answer now.
    pub fn waiting<R>(&self, read: impl FnOnce() -> R) -> R {
        let _waiting = crate::util::hold::hold(&WAIT_HERE, Waits::ForAsLongAsItTakes);
        read()
    }

    /// `waiting`, for `limit` in all: a miss after that is a miss, and the
    /// names the answer went without come back with it (`collect_pending`).
    pub fn waiting_for<R>(&self, limit: std::time::Duration, read: impl FnOnce() -> R) -> (R, Vec<String>) {
        let _waiting = crate::util::hold::hold(&WAIT_HERE, Waits::Until(std::time::Instant::now() + limit));
        self.collect_pending(read)
    }

    /// When reads wait, ask for `name` and block until the resolver has
    /// answered it at the current map generation; `true` once it has. The
    /// resolver lands it ahead of what no reader is blocked on. A
    /// name the map places nowhere, or one already answered, is not waited
    /// for, and no name is once the reader's time is up.
    ///
    /// The waiter must hold no guard on the index's maps: the resolver
    /// writes them as it lands, so a held shard guard is a deadlock. The
    /// index's own iterators hand out snapshots for that reason.
    fn await_answer(&self, name: &str) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        let q = &self.core.queue;
        let one_shot = self.core.reads_wait.load(Acquire);
        let until = match WAIT_HERE.get() {
            Waits::Until(at) => Some(at),
            Waits::ForAsLongAsItTakes => None,
            Waits::No if one_shot => None,
            Waits::No => return false,
        };
        if !q.served.load(Acquire) {
            return false;
        }
        let ask = crate::build::dependency_map::Ask::Name(name.to_string());
        if self.core.asked_now(&ask) {
            return false;
        }
        // The resolver thread lands what readers wait for, so its own reads
        // ask and go on: the landing brings it back to what it was reading.
        if ON_RESOLVER.with(|r| r.get()) {
            if self.core.places(name) {
                self.core.ask([ask]);
            }
            return false;
        }
        // Placeability is judged against the map the thread read.
        if !self.wait_on_resolver(until, || q.started.load(Acquire)) || !self.core.places(name) {
            return false;
        }
        crate::util::ghost_stats::count("demand.wait");
        crate::util::ghost_stats::timed("demand.waited", || {
            self.core.queue.ask_and_wait(ask.clone());
            crate::model::witnesses::ResolutionSession::off_the_clock(|| {
                self.wait_on_resolver(until, || self.read_may_resume(&ask, one_shot))
            })
        })
    }

    /// Whether a read that asked for `ask` has what it waits for: its answer
    /// and, in a one-shot run, what the landed file asked for in turn. Each
    /// landing moves the epoch the memos are kept under, so one that lands
    /// behind the reader empties them wherever it happens to be, and two
    /// runs do different work.
    pub(super) fn read_may_resume(&self, ask: &crate::build::dependency_map::Ask, one_shot: bool) -> bool {
        self.core.asked_now(ask) && (!one_shot || self.resolver_idle())
    }

    /// Block until `done` holds, `true`, or `until` has passed, `false`; the
    /// resolver notifies after every answer and state change.
    fn wait_on_resolver(&self, until: Option<std::time::Instant>, done: impl Fn() -> bool) -> bool {
        let mut guard = self.core.resolved.mu.lock().unwrap();
        while !done() {
            if until.is_some_and(|at| std::time::Instant::now() >= at) {
                return false;
            }
            // The timeout only bounds a wake the thread's notify could race.
            guard = self
                .core
                .resolved
                .cv
                .wait_timeout(guard, std::time::Duration::from_millis(50))
                .unwrap()
                .0;
        }
        true
    }

    /// Run `gather`, returning with its answer every name it looked up and
    /// missed while the resolver had not answered it yet — an answer built
    /// before those land is partial. Each such name is asked for, so a
    /// later gather finds it. A name the resolver answered as missing is
    /// not pending: an uninstalled module never leaves an answer partial.
    /// Nor is one the dependency map places nowhere (a sub's name, a
    /// sentinel class, `CORE`): the resolver could only answer it missing.
    pub fn collect_pending<R>(&self, gather: impl FnOnce() -> R) -> (R, Vec<String>) {
        let outer = PENDING.with(|p| p.borrow_mut().replace(std::collections::BTreeSet::new()));
        let answer = gather();
        let mine = PENDING.with(|p| std::mem::replace(&mut *p.borrow_mut(), outer)).unwrap_or_default();
        let names: Vec<String> = mine.into_iter().filter(|n| self.core.places(n)).collect();
        self.core.ask(names.iter().cloned().map(crate::build::dependency_map::Ask::Name));
        // A gather nested in another leaves its names to the outer one too.
        PENDING.with(|p| {
            if let Some(outer) = p.borrow_mut().as_mut() {
                outer.extend(names.iter().cloned());
            }
        });
        (answer, names)
    }

    /// Note for the gather under way that it goes without `name`; `true`
    /// where the resolver has answered it after all.
    fn answered_since(&self, name: &str) -> bool {
        PENDING.with(|p| {
            let mut p = p.borrow_mut();
            let Some(pending) = p.as_mut() else { return false };
            // With no resolver serving the queue, nothing will ever answer.
            if !self.core.queue.served.load(std::sync::atomic::Ordering::Acquire) {
                return false;
            }
            if self.core.asked_now(&crate::build::dependency_map::Ask::Name(name.to_string())) {
                return true;
            }
            pending.insert(name.to_string());
            false
        })
    }

    /// Like `get_cached`, but scoped to a querying file's VISIBILITY set
    /// (`visible` = canonical paths of the file + its `#include` closure). When
    /// two files define the same name (C's flat linkage), prefer the candidate
    /// the querying file can actually SEE; fall back to the global winner when
    /// NONE is reachable (so a legit indirect resolution never regresses).
    /// `visible` empty (Perl, or an unwarmed on-open file) ⇒ identical to
    /// `get_cached`. `docs/adr/macro-handling.md`, "the include-closure lie".
    pub fn get_cached_scoped(
        &self,
        module_name: &str,
        visible: &std::collections::HashSet<String>,
        acquire: Acquire,
    ) -> Option<Arc<CachedModule>> {
        if !visible.is_empty() {
            if let Some(cands) = self.core.all_defs.get(module_name) {
                let reachable: Vec<&Arc<CachedModule>> = cands
                    .iter()
                    .filter(|c| visible.contains(&c.path.to_string_lossy().into_owned()))
                    .filter(|c| self.core.placed_now(&c.path, module_name))
                    .collect();
                if let Some(best) = best_candidate(&reachable, module_name, &|m, n| self.module_defines_class(m, n)) {
                    return Some(best);
                }
            }
        }
        self.get_cached(module_name, acquire)
    }

    /// Completion-GATHERING mirror of `get_cached_scoped`: enumerate every
    /// registered name starting with `prefix` that has a definition candidate
    /// inside `visible` (canonical paths — the querying file's `#include`
    /// closure). Unlike resolution there is NO global fallback — an empty or
    /// non-matching closure yields nothing, so a file never gets offered
    /// symbols from headers it doesn't include. Deterministic: sorted by
    /// name; among reachable candidates the tie breaks exactly like
    /// `get_cached_scoped` (class-over-value, then smallest path).
    pub fn visible_defs_with_prefix(
        &self,
        prefix: &str,
        visible: &std::collections::HashSet<String>,
    ) -> Vec<(String, Arc<CachedModule>)> {
        if visible.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<(String, Arc<CachedModule>)> = Vec::new();
        for entry in self.core.all_defs.iter() {
            if !entry.key().starts_with(prefix) {
                continue;
            }
            let reachable: Vec<&Arc<CachedModule>> = entry
                .value()
                .iter()
                .filter(|c| c.path.to_str().is_some_and(|p| visible.contains(p)))
                .filter(|c| self.core.placed_now(&c.path, entry.key()))
                .collect();
            if let Some(best) = best_candidate(&reachable, entry.key(), &|m, n| self.module_defines_class(m, n)) {
                out.push((entry.key().clone(), best));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Breadth-first walk over re-export edges (`reexport_modules`), starting
    /// from `start` and visiting each reachable cached module — the start
    /// modules first, then whatever they re-export. `visit` returns
    /// `ControlFlow::Break` to stop early. Bounded by a seen-set (cycles) and a
    /// fan-out cap; never does I/O. The single place the re-export edge
    /// traversal lives — `defining_module_cached` (def location) and
    /// `FileAnalysis::export_surface_with_index` (transitive surface) both ride
    /// it instead of hand-copying the BFS.
    pub fn for_each_reexport_module<F>(&self, start: impl IntoIterator<Item = String>, mut visit: F)
    where
        F: FnMut(&Arc<CachedModule>) -> std::ops::ControlFlow<()>,
    {
        const MAX: usize = 256;
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut queue: std::collections::VecDeque<String> = start.into_iter().collect();
        let mut visited = 0usize;
        while let Some(module) = queue.pop_front() {
            if !seen.insert(module.clone()) {
                continue;
            }
            visited += 1;
            if visited > MAX {
                break;
            }
            // Every candidate file registered under the name — a split
            // module's re-export edges (and defs) span the set.
            for cached in crate::model::file_analysis::CrossFileLookup::def_candidates(self, &module, Acquire::Land) {
                if visit(&cached).is_break() {
                    return;
                }
                for next in &cached.analysis.reexport_modules {
                    if !seen.contains(next) {
                        queue.push_back(next.clone());
                    }
                }
            }
        }
    }

    /// Find the cached module that actually defines sub `name`, starting at
    /// `entry` and following re-export edges when `entry` re-exports another
    /// module's surface. The directly-`use`d module is tried first;
    /// re-exporters delegate the def location to whoever they re-export.
    pub fn defining_module_cached(
        &self,
        entry: &str,
        name: &str,
    ) -> Option<Arc<CachedModule>> {
        use std::ops::ControlFlow;
        // `main` is no module: nothing imports from it or re-exports it, and
        // which files' `main` the asker shares is the asker's scope to say
        // (`CrossFileLookup::declaring_files`).
        if entry == crate::model::conventions::PERL_ROOT_PACKAGE {
            return None;
        }
        let mut found = None;
        self.for_each_reexport_module(std::iter::once(entry.to_string()), |cached| {
            use crate::model::file_analysis::CrossFileLookup;
            // A name many files register under has many candidates, and
            // rehydrating each to ask evicts the LRU's working set: the
            // rows rule a file out without a decode.
            if !self.candidate_may_name(cached, name) {
                crate::util::ghost_stats::count("defining.candidate_prefiltered");
                return ControlFlow::Continue(());
            }
            // Existence probe over symbols only — the caller takes the
            // CachedModule and chooses its own view for detail reads.
            if self.symbols_present(cached).sub_info_view(name).is_some() {
                found = Some(Arc::clone(cached));
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        found
    }

    /// Return cached module path only — never does I/O.
    pub fn module_path_cached(&self, module_name: &str) -> Option<crate::util::canonical_path::CanonicalPath> {
        self.core.cache
            .get(module_name)
            .and_then(|entry| entry.as_ref().map(|m| m.path.clone()))
    }

    /// Iterate all cached modules. Callback receives (module_name, CachedModule).
    /// The callback runs on a snapshot, never under a shard guard: a read
    /// inside it may wait for a landing that writes the map.
    pub fn for_each_cached<F: FnMut(&str, &Arc<CachedModule>)>(&self, mut f: F) {
        let held: Vec<(String, Arc<CachedModule>)> = self
            .core
            .cache
            .iter()
            .filter_map(|entry| {
                let cached = entry.value().as_ref()?;
                self.core.placed_now(&cached.path, entry.key()).then(|| (entry.key().clone(), Arc::clone(cached)))
            })
            .collect();
        for (name, cached) in &held {
            f(name, cached);
        }
    }

    /// Collect module names matching a prefix for completion.
    /// Returns (name, is_resolved) — resolved modules have full analysis.
    pub fn complete_module_names(&self, prefix: &str) -> Vec<(String, Option<crate::model::file_analysis::FileRole>)> {
        let prefix_lower = prefix.to_lowercase();
        let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut results: Vec<(String, Option<crate::model::file_analysis::FileRole>)> = Vec::new();

        // Tier 1: what a held file loads as — never a member it declares,
        // which an import path does not name. A name both tiers hold is
        // the project's: project code shadows an installed copy.
        self.core.records.for_each_identity(|name, role| {
            if !name.to_lowercase().starts_with(&prefix_lower) {
                return;
            }
            match at.get(name) {
                Some(&i) if role == crate::model::file_analysis::FileRole::Workspace => results[i].1 = Some(role),
                Some(_) => {}
                None => {
                    at.insert(name.to_string(), results.len());
                    results.push((name.to_string(), Some(role)));
                }
            }
        });

        // Tier 2: what the map lists (name only, no analysis yet)
        for name in self.core.available_names().iter() {
            if name.to_lowercase().starts_with(&prefix_lower) && !at.contains_key(name) {
                at.insert(name.clone(), results.len());
                results.push((name.clone(), None));
            }
        }

        results
    }

    /// Look up the return type of an imported function. Zero I/O.
    #[cfg(test)]
    pub fn get_return_type_cached(&self, func_name: &str) -> Option<InferredType> {
        use crate::model::file_analysis::CrossFileLookup;
        let modules = self.core.edges.names.get(func_name)?;
        for module_name in modules.iter() {
            if let Some(cached) = self.get_cached(module_name, Acquire::Land) {
                // `sub_return_type_local` walks symbols AND resolves through
                // the bag — two evictable axes, take the whole view.
                let whole = self.whole_present(&cached);
                if let Some(ty) = whole.sub_return_type_local(func_name) {
                    return Some(ty.clone());
                }
            }
        }
        None
    }

    /// Find all cached modules that *export* the given function name: the
    /// modules the symbol index names (it covers every named symbol, not
    /// just exports) whose own lists or re-exports carry the name, plus
    /// every descendant of one that declares its own `import` — a class
    /// exporting nothing of its own exports what its inherited `import`
    /// does (`export_surface_with_index`).
    pub fn find_exporters(&self, func_name: &str) -> Vec<String> {
        use crate::model::file_analysis::CrossFileLookup;
        use crate::model::graph::{EdgeKindMask, GraphView, Node, WalkControl};
        // ANY candidate file of the module may carry the export list.
        let exports = |m: &str| {
            self.def_candidates(m, Acquire::Land)
                .iter()
                .any(|c| c.analysis.export_surface_with_index(m, self).exports(func_name))
        };
        // A file lists its exports for every package it declares and is filed
        // once, so each file of the bucket answers for all its names. One
        // exporting the name through an inherited `import` is reached from
        // the lender below, so its own lists answer here.
        let mut read: std::collections::HashSet<*const CachedModule> = Default::default();
        let mut listing: std::collections::BTreeSet<String> = Default::default();
        for m in self.modules_with_symbol(func_name) {
            for c in self.def_candidates(&m, Acquire::Land) {
                if read.insert(Arc::as_ptr(&c)) && c.analysis.listed_export_surface_with_index(self).exports(func_name) {
                    listing.insert(m.clone());
                    listing.extend(self.core.candidate_names(&c.path));
                }
            }
        }
        let mut result: Vec<String> = Vec::new();
        for m in listing {
            // A descendant lends `m`'s lists only through an `import` `m`
            // declares itself; one lending an ancestor's lists is found from
            // that ancestor, which lists the name and so is in this bucket.
            if !self.module_has_symbol(crate::model::conventions::IMPORT_SUB, &m) {
                result.push(m);
                continue;
            }
            if let Some(seed) = self.def_candidates(&m, Acquire::Land).first().cloned() {
                GraphView::new(&seed.analysis, Some(self)).walk(
                    Node::Class(m.clone()),
                    EdgeKindMask::INHERITS_INV,
                    &mut |node| {
                        if let Node::Class(d) = node {
                            if exports(d) {
                                result.push(d.clone());
                            }
                        }
                        WalkControl::Continue
                    },
                );
            }
            result.push(m);
        }
        result.sort();
        result.dedup();
        result
    }

    /// Generic "find modules with a symbol named N" primitive —
    /// O(1) hash + O(matches) scan for name-keyed predicates (never
    /// `for_each_cached` over the whole store). Callers apply their
    /// own kind/detail filter + override/stacking semantics after
    /// picking which specific symbols matter to them.
    pub fn modules_with_symbol(&self, name: &str) -> Vec<String> {
        match self.core.edges.names.get(name) {
            Some(bucket) => bucket.to_vec(),
            None => Vec::new(),
        }
    }

    /// Find the module that declares method `name` *attributed to class*
    /// `class` in a file whose own module name differs (cross-package
    /// typeglob install). Returns the registration key for a follow-up
    /// `get_cached`. `None` when no such cross-package symbol exists —
    /// callers fall back to the class's own module / bridges.
    ///
    /// The candidate set is the CLASS-keyed provider bucket, not the
    /// name-keyed one: this runs as the ancestor walk's last resort, i.e.
    /// on exactly the misses, and a name-keyed narrowing leaves the class
    /// test answerable only after a rehydrate — for `new`, once per module
    /// in the corpus, to conclude nothing. Both buckets are supersets of
    /// the answer set (a module matching the `has_sub_in_package` filter
    /// necessarily attributes a sub to `class`), so the filtered result is
    /// the same module; the provider bucket just makes the miss a bucket
    /// read.
    pub fn module_declaring_method_in_package(
        &self,
        name: &str,
        class: &str,
    ) -> Option<String> {
        use crate::model::file_analysis::CrossFileLookup;
        crate::util::ghost_stats::count("mdmp.call");
        let mods = self.modules_providing_package(class);
        crate::util::ghost_stats::count_by("mdmp.modules_scanned", mods.len() as u64);
        let found = mods
            .into_iter()
            .find(|mod_name| {
                // EVERY file registered under this module name — the definer
                // may be a losing candidate of its own name slot. Symbols-axis
                // existence scan — no bag/refs read.
                self.def_candidates(mod_name, Acquire::Land).iter().any(|c| {
                    // Rows-backed pre-filter, the same probe as the MRO
                    // walk's (`docs/prompt-relational-iteration.md` ladder 2):
                    // `has_sub_in_package` tests exactly the (name, package)
                    // attribution the syms rows carry, and this runs on the
                    // walk's MISSES, where every candidate scan is wasted.
                    // Fail-open everywhere the store cannot speak.
                    if !self.candidate_may_declare(c, name, class) {
                        crate::util::ghost_stats::count("mdmp.candidate_prefiltered");
                        return false;
                    }
                    crate::util::ghost_stats::count("mdmp.candidate_fetched");
                    crate::util::ghost_stats::count(if crate::util::ghost_stats::mroc_saw(&c.path) {
                        "mdmp.candidate_seen_by_mroc"
                    } else {
                        "mdmp.candidate_new"
                    });
                    self.symbols_present(c).has_sub_in_package(name, class)
                })
            });
        crate::util::ghost_stats::count(if found.is_some() {
            "mdmp.found"
        } else {
            "mdmp.not_found"
        });
        found
    }


    pub fn new_for_cli() -> Self {
        let core = Arc::new(IndexCore::new());
        if has_dependency_tier() {
            module_resolver::spawn_test_resolver(Arc::clone(&core));
        }
        Self::from_core(core)
    }

    /// Mark this process LONG-LIVED (the server): the witness seams'
    /// enriched retries turn on (the overlay amortizes them; one-shot CLI
    /// modes never recoup the deep-copies — bisected at 2x warm-harness
    /// wall). It is Perl's: a pack
    /// language's index never served the overlay (its wiring is
    /// `prompt-unify-semantic-tiers.md` Step 3c), so a pack process stays
    /// short-lived here rather than start deep-copying its analyses.
    pub fn mark_long_lived(&self) {
        if !serves_perl() {
            return;
        }
        self.core.long_lived
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    // ---- Test-only methods ----

    /// Test-only: publish an `@INC` without a resolver thread (discovery
    /// shells out to `perl`, and a unit net needs its own roots).
    #[cfg(test)]
    pub fn set_search_roots_for_test(&self, roots: &[std::path::PathBuf]) {
        self.core.publish_dependency_map(Arc::new(crate::build::inc::map_over(roots.to_vec())));
    }

    #[cfg(test)]
    pub fn new_for_test() -> Self {
        let idx = Self::new_for_cli();
        // Unit nets exercise the seams' retries; production defaults OFF
        // (the server enables at initialize).
        idx.mark_long_lived();
        idx
    }

    /// Test-only: seed the builtins map directly (bypasses SQLite +
    /// the resolver thread). Used by hover tests so they don't have
    /// to spin up the perlfunc.pod parse pipeline.
    #[cfg(test)]
    pub fn seed_builtin_for_test(&self, name: &str, doc: &str) {
        self.core.builtins.insert(name.to_string(), doc.to_string());
    }

}

/// Whether a read waits in place for a name the resolver has not answered.
#[derive(Clone, Copy)]
enum Waits {
    No,
    Until(std::time::Instant),
    ForAsLongAsItTakes,
}

thread_local! {
    /// How reads on this thread wait (`ModuleIndex::waiting`).
    static WAIT_HERE: std::cell::Cell<Waits> = const { std::cell::Cell::new(Waits::No) };
    /// The names the open `collect_pending` gather on this thread missed.
    static PENDING: std::cell::RefCell<Option<std::collections::BTreeSet<String>>> = const { std::cell::RefCell::new(None) };
}

/// The resolver thread is the served language's dependency tier: a
/// language with no reader of the dependency map has none, and the thread
/// never spawns.
fn has_dependency_tier() -> bool {
    crate::build::language_driver::LanguageRegistry::served().has_dependency_map()
}

/// The Perl hub's store and its long-lived behaviours.
fn serves_perl() -> bool {
    crate::build::language_driver::LanguageRegistry::served().caps().hub_enrichment
}
