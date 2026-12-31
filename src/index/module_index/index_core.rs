//! `IndexCore` — the shared index organs as ONE struct.
//!
//! `ModuleIndex` (async side) and the resolver thread (blocking side) hold
//! the same `Arc<IndexCore>`, so every operation on the shared state has
//! exactly one spelling — a method here — and the side-effect set of an
//! operation cannot diverge per entry path (the drift class where an
//! @INC-resolved module fed `edges` but never the loader-config shapes
//! because the thread held loose Arcs without the shapes map).

use super::*;

/// The surface each file of a landing was persisted with, by path: the
/// projection its row was made from, so the record
/// and the row agree by construction.
pub(crate) type Surfaces = std::collections::HashMap<crate::util::canonical_path::CanonicalPath, crate::model::surface::Surface>;

/// What an ask came to at its generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// A file the map placed answers it.
    Landed,
    /// Nothing the map places answers it.
    Miss,
}

struct PublishedMap {
    map: Arc<crate::build::dependency_map::DependencyMap>,
    /// Its generation as read: `DependencyMap::generation` re-stats the
    /// manifests, so a later call would already see the move.
    stamp: String,
}

pub(crate) struct IndexCore {
    pub(crate) cache: DashMap<String, Option<Arc<CachedModule>>>,
    /// See `ModuleEdgeIndexes` — names + bridges + children reverse maps.
    pub(crate) edges: ModuleEdgeIndexes,
    /// The files that record a plugin load (`PluginLoadFact`), any tier.
    /// Only the set is kept: a load's receiver and config value are read
    /// where a reader asks (`ModuleIndex::settled_loads_of`), with its index.
    pub(crate) load_contributors: DashMap<crate::util::canonical_path::CanonicalPath, ()>,
    /// Perl builtins hover docs, name → rendered markdown. Hydrated
    /// from SQLite by the resolver thread at startup (parsed from
    /// `perlfunc.pod` on first cold-cache miss). Empty until the
    /// resolver has run its warmup path.
    pub(crate) builtins: DashMap<String, String>,
    /// Every name the map of the stamped generation places, listed without
    /// parsing (`DependencyMap::for_each_name`): what completion offers as
    /// "available" before anything lands it. Listed on first ask, not at
    /// start, because only module-name completion reads it and a one-shot
    /// run never does; the lock is held across the walk so concurrent
    /// askers share one listing.
    pub(crate) available: std::sync::Mutex<Option<(u64, Arc<AvailableNames>)>>,
    /// ALL cross-file candidates per name, not just the winner in `cache` —
    /// the honest relation for every tier, because a name maps to a SET of
    /// files. Pack: C's flat linkage lets unrelated files each define
    /// `class Box`. Perl: a package reopens in any file, and @INC is
    /// per-entrypoint, so one module name legitimately has several
    /// providers. The winner in `cache` is DERIVED from this set; the
    /// per-origin visibility rule (`ScopedLookup`) picks among them.
    /// Shared: the resolver thread adopts @INC providers here, the async
    /// side adopts workspace candidates.
    pub(crate) all_defs: DashMap<String, DefCandidates>,
    /// The files declaring a use-map class, keyed by the class's LEAF —
    /// the widening relation (`CrossFileLookup::leaf_def_candidates`). Its
    /// own table, never `all_defs`: a leaf key there would join every
    /// bare-name lookup and compete for the name-slot winner, so the leaf
    /// answers only where nothing indexed declares the identity.
    pub(crate) leaf_defs: DashMap<String, DefCandidates>,
    /// Every held file's record: its names and its role. Shared because
    /// both sides land files — the front doors the project's, the resolver
    /// thread the `@INC` tier's.
    pub(crate) records: FileRecords,
    /// The roots that decide which project files hide an installed module.
    pub(crate) known_roots: super::known_roots::KnownRoots,
    /// The path home: every held file, keyed by canonical path, whatever its
    /// role — including files that declare NOTHING registrable (a header-only
    /// `#include` shim, a packageless entrypoint), which the name-keyed views
    /// cannot reach. Written beside `records`, record first, so a sweep never
    /// meets a file without its role.
    pub(crate) all_files: load_graph::HeldFiles,
    /// The dependency map this process locates from: the one owner of the
    /// search roots (the visibility rank reads them, the landing locates
    /// through it, the walk skips its tier roots). Read by the served
    /// language's reader (`dependency_map_for`), and replaced only when a
    /// manifest it was read from moves (`reread_dependency_map`); `None`
    /// until the first read, which every reader takes as an empty map.
    dependency_map: std::sync::RwLock<Option<PublishedMap>>,
    /// Held across a read so concurrent first askers (the walk and the
    /// resolver thread) read the map once.
    map_read: Mutex<()>,
    /// The process's map generation: 0 before the first map, then one more
    /// for every map that moved. A dependency placement carries the
    /// generation that last made it (`FileRecords`), and the memo below is
    /// current only at this one.
    pub(crate) map_gen: std::sync::atomic::AtomicU64,
    /// Between a map move and its sweep: placements of an older generation
    /// may still be held, and the candidate reads leave them out.
    pub(crate) map_moving: std::sync::atomic::AtomicBool,
    /// The resolver's memo: every ask, with the generation it was answered
    /// at and its outcome. An ask current here is not asked again; a miss
    /// lives only here, never in the name slot or the store.
    pub(crate) asked: DashMap<crate::build::dependency_map::Ask, (u64, Outcome)>,
    /// Modules imported (literally or via SyntheticUse) by ANY
    /// workspace file, entrypoint scripts included. Powers the
    /// entrypoint-scan helper lint's "does anything load M" question.
    /// Fed by `register_workspace_module` only — the workspace scan
    /// re-runs every startup, so no warm-rebuild feed is needed.
    pub(crate) loaded_modules: DashMap<String, ()>,
    /// Primary package names of workspace-registered files. The lint
    /// fires only for WORKSPACE plugin modules (in-project plugins you
    /// forgot to load); installed CPAN plugins keep the generous
    /// "downloaded = intended" resolution.
    pub(crate) workspace_modules: DashMap<String, ()>,
    pub(crate) queue: Arc<ResolveQueue>,
    /// Held by each registration of a project file: `replacing` can't undo a
    /// newer one, and `take_moved` sees none half done.
    pub(crate) registering: Mutex<()>,
    pub(crate) resolved: ResolveNotify,
    pub(crate) workspace_root: WorkspaceRootChannel,
    /// Monotonic per-path registration generation — the ABA-proof identity
    /// token `enrichment_key` hashes (an Arc pointer can be freed and its
    /// address reused; a counter can't run backwards). Bumped by every
    /// registration front door.
    pub(crate) registration_gen: DashMap<crate::util::canonical_path::CanonicalPath, u64>,
    pub(crate) gen_counter: std::sync::atomic::AtomicU64,
    /// Monotone count of index-shape mutations NOT already visible through
    /// `gen_counter` or the freshness write count (cache-slot swaps on
    /// unregister, loader-shape rewrites). Third leg of the enrichment-key
    /// memo's validity epoch — over-invalidation is always safe here, a
    /// missed bump is silent staleness, so mutators bump even when a gen
    /// mint usually accompanies them.
    pub(crate) shape_bumps: std::sync::atomic::AtomicU64,
    /// Process-unique identity, for sweep stores that key per index: an
    /// `Arc` address can be reused by a later core and inherit its entries.
    pub(crate) core_id: u64,
    /// The witness seams' fallback-on-miss enriched retries only pay off
    /// when the process lives long enough to amortize the overlay (each
    /// miss is a whole-analysis deep copy + enrich). Off by default; the
    /// SERVER enables it at initialize. One-shot CLI query modes leave it
    /// off — the bisected cost was 2x warm-gold wall for answers no
    /// one-shot invocation reuses. (`--check`/`--dump-package` consume
    /// `enriched_snapshot` directly and are unaffected by this gate.)
    pub(crate) long_lived: std::sync::atomic::AtomicBool,
    /// A read that misses a name the resolver has not answered asks for it
    /// and waits for the answer (`ModuleIndex::get_cached`). Set by a
    /// one-shot run once its startup demand has landed: it has no later
    /// refresh to republish a partial answer. A server leaves it off and
    /// collects what its reads missed instead (`collect_pending`).
    pub(crate) reads_wait: std::sync::atomic::AtomicBool,
    /// Whether the map places a name at all, per map generation: a read
    /// misses names no map holds (a sub's name, `CORE`) on every query,
    /// and locating one stats every search root.
    pub(crate) placeable: DashMap<String, (u64, bool)>,
    /// Slice-2 rehydration store, keyed to the served language's DB
    /// (`modules.db` installed by `set_workspace_root`, `modules-{lang}.db`
    /// by the pack indexer). A type query reaching into an evicted file
    /// rehydrates the exact persisted bag through this LRU (`bag_present`).
    /// See `docs/adr/memory-slice-2-lru.md`.
    pub(crate) bag_cache:
        std::sync::RwLock<Option<Arc<crate::index::pack_bag_cache::PackBagCache>>>,
    /// The stored-systems lane, once the store's path is known.
    pub(crate) stored_rows: std::sync::RwLock<Arc<crate::index::stored_rows::StoredRows>>,
    /// The freshness engine (`docs/adr/storage-engine.md`): per-file
    /// span-free surface records + the reverse-dependency index. Every tier
    /// records here, on the whole analysis before its strip: the front doors
    /// at registration, the resolver thread at each dependency landing, the
    /// open-doc lane on rebuilds. `dirty_consumers` names who must re-enrich
    /// after a surface CHANGE, and an Unchanged verdict is the early-cutoff.
    /// It is the core's because the resolver thread lands dependencies.
    pub(crate) freshness: crate::model::surface::FreshnessIndex,
    /// Open documents (`SurfaceWrite`). Marked by the backend on didOpen,
    /// cleared + reconciled on didClose.
    pub(crate) open_doc_paths: DashMap<std::path::PathBuf, OpenDocRecord>,
}

/// What the freshness gate knows of an open document beside its record.
#[derive(Default)]
pub(crate) struct OpenDocRecord {
    /// Whether the OPEN-DOC lane has recorded a surface yet: a `Background`
    /// write yields to that record, never to a doc that is merely open,
    /// whose writer may not exist.
    pub(crate) recorded: bool,
    /// The build REGISTERED last. Other files' types are read off that copy,
    /// which only a save moves.
    pub(crate) registered: Option<crate::model::surface::SurfaceMark>,
    /// What its calls were last held to (`sub_needs::needs_read`); none where
    /// nothing checked them.
    pub(crate) needs_read: Option<u64>,
}

/// The kinds of answer to a name, best first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SlotRank {
    /// A project file a load of the name finds: it hides an installed one.
    Loaded,
    Installed,
    /// A project file at the module's path under a root nobody names: likelier
    /// what a load meant than one that only reopens the package.
    Placed,
    Reopening,
}

/// The names the dependency map places, each with the table it binds in.
pub(crate) type AvailableNames = std::collections::HashMap<String, crate::model::file_analysis::NameTable>;

impl IndexCore {
    /// Every name the current map places, listed on the first ask of each
    /// map generation and kept until the map moves.
    pub(crate) fn available_names(&self) -> Arc<AvailableNames> {
        let mut memo = self.available.lock().unwrap_or_else(|e| e.into_inner());
        let (map, gen) = self.current_map();
        if let Some((at, names)) = memo.as_ref() {
            if *at == gen {
                return Arc::clone(names);
            }
        }
        let workspace = self.workspace_dir();
        let extensions = crate::build::language_driver::LanguageRegistry::served().extensions();
        let mut names = AvailableNames::new();
        crate::util::ghost_stats::timed("resolver.list_names", || {
            map.for_each_name(workspace.as_deref(), extensions, &mut |n, table| {
                names.entry(n).or_insert(table);
            })
        });
        log::info!("Dependency map lists {} names", names.len());
        let names = Arc::new(names);
        *memo = Some((gen, Arc::clone(&names)));
        names
    }

    pub(crate) fn new() -> Self {
        let served = crate::build::language_driver::LanguageRegistry::served();
        let queue = Arc::new(ResolveQueue::new(FrontDoor::of(served) == FrontDoor::Hub));
        IndexCore {
            cache: DashMap::new(),
            edges: ModuleEdgeIndexes::new(),
            load_contributors: DashMap::new(),
            builtins: DashMap::new(),
            available: Default::default(),
            all_defs: DashMap::new(),
            leaf_defs: DashMap::new(),
            records: FileRecords::default(),
            known_roots: Default::default(),
            all_files: load_graph::HeldFiles::new(Arc::clone(&queue)),
            dependency_map: std::sync::RwLock::new(None),
            map_read: Mutex::new(()),
            map_gen: std::sync::atomic::AtomicU64::new(0),
            map_moving: std::sync::atomic::AtomicBool::new(false),
            asked: DashMap::new(),
            loaded_modules: DashMap::new(),
            workspace_modules: DashMap::new(),
            queue,
            registering: Mutex::new(()),
            resolved: ResolveNotify { mu: Mutex::new(()), cv: Condvar::new() },
            workspace_root: WorkspaceRootChannel {
                root: Mutex::new(None),
                condvar: Condvar::new(),
            },
            registration_gen: DashMap::new(),
            gen_counter: std::sync::atomic::AtomicU64::new(1),
            shape_bumps: std::sync::atomic::AtomicU64::new(0),
            core_id: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            long_lived: std::sync::atomic::AtomicBool::new(false),
            reads_wait: std::sync::atomic::AtomicBool::new(false),
            placeable: DashMap::new(),
            bag_cache: std::sync::RwLock::new(None),
            stored_rows: std::sync::RwLock::new(Arc::new(crate::index::stored_rows::StoredRows::kept_nowhere())),
            freshness: Default::default(),
            open_doc_paths: DashMap::new(),
        }
    }

    /// The map this process locates from, taken on first ask from the
    /// store when a kept copy still holds, else read by `driver`'s reader
    /// for `root` (it may shell out, so it is never re-read on a query
    /// path). `None` when the language has no dependency tier.
    pub(crate) fn dependency_map_for(
        &self,
        driver: &dyn crate::build::language_driver::LanguageDriver,
        root: Option<&std::path::Path>,
    ) -> Option<Arc<crate::build::dependency_map::DependencyMap>> {
        if let Some(m) = self.dependency_map() {
            return Some(m);
        }
        let _g = self.map_read.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = self.dependency_map() {
            return Some(m);
        }
        let conn = self.map_store(driver);
        let map = Arc::new(
            load_kept_map(driver, root, conn.as_ref()).or_else(|| read_and_keep(driver, root, conn.as_ref()))?,
        );
        name_from_search_roots(driver, &map);
        self.publish_dependency_map(Arc::clone(&map));
        Some(map)
    }

    /// The served language's store, where a map is kept between runs; `None`
    /// for a language with no map, and before a workspace root is known, so
    /// nothing is kept under the global cache by mistake.
    fn map_store(
        &self,
        driver: &dyn crate::build::language_driver::LanguageDriver,
    ) -> Option<rusqlite::Connection> {
        if !driver.has_dependency_map() {
            return None;
        }
        let root = self.workspace_root.root.lock().unwrap_or_else(|e| e.into_inner()).clone()??;
        crate::index::module_cache::open_cache_db(Some(root.cache_key()), driver.id())
    }

    /// Re-read the map after one of its manifests moved. `true` when the
    /// read is a new map (a move, published); an unchanged read changes
    /// nothing.
    pub(crate) fn reread_dependency_map(
        &self,
        driver: &dyn crate::build::language_driver::LanguageDriver,
        root: Option<&std::path::Path>,
    ) -> bool {
        let _g = self.map_read.lock().unwrap_or_else(|e| e.into_inner());
        match read_and_keep(driver, root, self.map_store(driver).as_ref()) {
            Some(map) => {
                name_from_search_roots(driver, &map);
                self.publish_dependency_map(Arc::new(map))
            }
            None => false,
        }
    }

    /// The map read so far, if any.
    ///
    /// The visibility rank reads it on request paths, from every worker, so
    /// the read is a generation load and a per-thread copy; the lock is
    /// taken only when the generation moved since this thread last looked.
    /// A lock read per call writes the lock word from every worker.
    pub(crate) fn dependency_map(&self) -> Option<Arc<crate::build::dependency_map::DependencyMap>> {
        type Seen = Option<(u64, u64, Arc<crate::build::dependency_map::DependencyMap>)>;
        thread_local! {
            static SEEN: std::cell::RefCell<Seen> = const { std::cell::RefCell::new(None) };
        }
        let gen = self.map_generation();
        if gen == 0 {
            return None;
        }
        SEEN.with(|seen| {
            if let Some((core, at, map)) = seen.borrow().as_ref() {
                if *core == self.core_id && *at == gen {
                    return Some(Arc::clone(map));
                }
            }
            let slot = self.dependency_map.read().unwrap_or_else(|e| e.into_inner());
            let published = slot.as_ref()?;
            let map = Arc::clone(&published.map);
            // Keyed by the generation read under the lock: the publish
            // advances both together.
            *seen.borrow_mut() = Some((self.core_id, self.map_generation(), Arc::clone(&map)));
            Some(map)
        })
    }

    /// Publish `map`. The first is generation 1; a later one whose
    /// generation differs is a move: the generation advances, older
    /// placements stop being current, and the resolver thread is told to
    /// re-ask its memo and sweep. `true` when it moved.
    pub(crate) fn publish_dependency_map(&self, map: Arc<crate::build::dependency_map::DependencyMap>) -> bool {
        use std::sync::atomic::Ordering;
        let stamp = map.generation();
        let mut slot = self.dependency_map.write().unwrap_or_else(|e| e.into_inner());
        let moved = match slot.as_ref() {
            None => {
                self.map_gen.store(1, Ordering::Release);
                false
            }
            Some(old) if old.stamp == stamp => return false,
            Some(_) => {
                self.map_moving.store(true, Ordering::Release);
                self.map_gen.fetch_add(1, Ordering::AcqRel);
                true
            }
        };
        let before = slot.replace(PublishedMap { map: Arc::clone(&map), stamp });
        drop(slot);
        let held = before.as_ref().map(|b| b.map.search_roots()).unwrap_or_default();
        let now = map.search_roots();
        self.rederive_under(now.iter().filter(|r| !held.contains(r)).chain(held.iter().filter(|r| !now.contains(r))));
        if moved {
            crate::util::ghost_stats::count("dependency.map_moved");
            self.note_shape_change();
            self.queue.map_moved.store(true, Ordering::Release);
            self.queue.wake();
        }
        moved
    }

    /// The map and its generation, read together: a landing stamps what it
    /// located with the generation of the map it located through.
    pub(crate) fn current_map(&self) -> (Arc<crate::build::dependency_map::DependencyMap>, u64) {
        let slot = self.dependency_map.read().unwrap_or_else(|e| e.into_inner());
        match slot.as_ref() {
            Some(p) => (Arc::clone(&p.map), self.map_generation()),
            None => (Arc::new(crate::build::dependency_map::DependencyMap::empty()), self.map_generation()),
        }
    }

    /// The current map generation (0: no map yet).
    pub(crate) fn map_generation(&self) -> u64 {
        self.map_gen.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether the current map places `name` anywhere. Before a map is
    /// published nothing can be judged unplaceable.
    pub(crate) fn places(&self, name: &str) -> bool {
        let (map, map_gen) = self.current_map();
        if map_gen == 0 {
            return true;
        }
        if let Some(e) = self.placeable.get(name).filter(|e| e.0 == map_gen) {
            return e.1;
        }
        let places = !map.locate(&crate::build::dependency_map::Ask::Name(name.to_string())).is_empty();
        self.placeable.insert(name.to_string(), (map_gen, places));
        places
    }

    /// Whether `ask` was answered at the current generation.
    pub(crate) fn asked_now(&self, ask: &crate::build::dependency_map::Ask) -> bool {
        let now = self.map_generation();
        self.asked.get(ask).is_some_and(|e| e.0 == now)
    }

    /// Whether the ask for `name` was answered at the current generation:
    /// the map places it nowhere.
    pub(crate) fn looked_for_in_vain(&self, name: &str) -> bool {
        let answer = self.asked.get(&crate::build::dependency_map::Ask::Name(name.to_string())).map(|e| *e);
        answer == Some((self.map_generation(), Outcome::Miss))
    }

    /// THE ask: queue each of `asks` not answered at the current generation
    /// for the resolver thread. Non-blocking; one-shot callers `wait_idle`.
    pub(crate) fn ask(&self, asks: impl IntoIterator<Item = crate::build::dependency_map::Ask>) {
        let fresh: Vec<_> = asks
            .into_iter()
            .filter(|a| {
                let settled = self.asked_now(a);
                if settled {
                    if let crate::build::dependency_map::Ask::Name(n) = a {
                        crate::util::timings::record_cached(n.as_str());
                    }
                }
                !settled
            })
            .collect();
        if !fresh.is_empty() {
            self.queue.ask(fresh);
        }
    }

    /// Whether `path` is a current candidate under `name`: always, unless a
    /// map move left it a placement of an older generation the sweep has not
    /// reached yet. Free outside a move.
    pub(crate) fn placed_now(&self, path: &crate::util::canonical_path::CanonicalPath, name: &str) -> bool {
        !self.map_moving.load(std::sync::atomic::Ordering::Acquire)
            || self.records.placed_at(path, name, self.map_generation())
    }

    /// `CrossFileLookup::for_each_filed_name`. A dependency an older map
    /// placed is left out (`placed_now`).
    pub(crate) fn for_each_filed_name(
        &self,
        f: &mut dyn FnMut(&str, crate::model::file_analysis::NameTable, Option<crate::model::file_analysis::FileRole>),
    ) {
        let moving = self.map_moving.load(std::sync::atomic::Ordering::Acquire).then(|| self.map_generation());
        self.records.for_each_filed_name(moving, &mut |name, table, role| f(name, table, Some(role)));
        for (name, table) in self.available_names().iter() {
            f(name, *table, None);
        }
    }

    /// Mint a fresh monotonic registration generation for `path`. The
    /// enrichment key's ABA-proof identity token: a re-registration (or an
    /// @INC re-resolve) bumps the gen, moving every consumer's key — where a
    /// bare Arc pointer could be freed and its address reused.
    pub(crate) fn mint_registration_gen(&self, path: &crate::util::canonical_path::CanonicalPath) {
        crate::util::ghost_stats::count("epoch.gen_mint");
        let g = self
            .gen_counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.registration_gen.insert(path.clone(), g);
    }

    /// A shape mutation landed — invalidate every memo keyed on the
    /// enrichment epoch. Over-invalidation is the safe direction.
    pub(crate) fn note_shape_change(&self) {
        self.shape_bumps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Write the name-keyed winner slot. Every slot writer goes through
    /// here or [`Self::clear_slot`]: a slot write moves `get_cached`
    /// answers without a per-path generation mint, so the enrichment epoch
    /// must move with it, and a writer that forgot left memos keyed on the
    /// old answer (`layering_tests::name_slot_writes_move_the_epoch`). The
    /// epoch moves AFTER the write, so a reader that saw the new epoch
    /// cannot have read the old slot.
    pub(crate) fn set_slot(&self, name: &str, value: Option<Arc<CachedModule>>) {
        self.cache.insert(name.to_string(), value);
        self.note_shape_change();
    }

    /// Empty the name-keyed slot ([`Self::set_slot`]'s removal half).
    pub(crate) fn clear_slot(&self, name: &str) {
        self.cache.remove(name);
        self.note_shape_change();
    }

    /// Offer `cand` for `name`'s slot: it is written when the slot is empty
    /// or holds `None`, or when `replaces(existing)` says it wins.
    pub(crate) fn offer_slot(
        &self,
        name: &str,
        cand: &Arc<CachedModule>,
        replaces: impl FnOnce(&Arc<CachedModule>) -> bool,
    ) {
        use dashmap::mapref::entry::Entry;
        let wrote = match self.cache.entry(name.to_string()) {
            Entry::Vacant(v) => {
                v.insert(Some(cand.clone()));
                true
            }
            Entry::Occupied(mut o) => {
                let replace = match o.get() {
                    None => true,
                    Some(existing) => replaces(existing),
                };
                if replace {
                    o.insert(Some(cand.clone()));
                }
                replace
            }
        };
        if wrote {
            self.note_shape_change();
        }
    }

    /// THE one spelling of "the `@INC` tier landed `module_name`" — the
    /// resolver thread and the CLI both route here. `result` is the WHOLE
    /// copy of every file the map located for the name, in the map's order
    /// (a landing adds to the name's candidates, as every front door does);
    /// `persisted` says their rows landed (the strip licence) and `strip` is
    /// the eviction switch. Each file is landed by path: a fresh registration
    /// generation (moves every consumer's enrichment key), the projections —
    /// edge feeds and loader-config shapes — on the WHOLE analysis (the shape
    /// projection reads the witness bag the strip drops), the strip, then the
    /// record and the path home. The candidate relation and the name slot are
    /// derived from the records. Returns the stored copies (the caller's
    /// memo value).
    ///
    /// Each placement is stamped with `map_gen`, the generation that located
    /// it, and `placed_as`, what `module_name` is to the files. A miss touches nothing: it is the memo's (`IndexCore::asked`),
    /// never the slot's. `door` is the served language's front door, whose
    /// projections a landed file gets, as a project file of that language
    /// does.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn land_providers(
        &self,
        module_name: &str,
        result: Option<Providers>,
        persisted: bool,
        mut surfaces: Surfaces,
        strip: bool,
        map_gen: u64,
        placed_as: file_records::PlacedAs,
        door: FrontDoor,
    ) -> Option<Providers> {
        let providers = self.tier_providers(result)?;
        crate::util::ghost_stats::count("epoch.shape.insert_resolved");
        self.note_shape_change();
        for m in &providers {
            self.project_landed(m, [module_name], surfaces.remove(&m.path), door);
        }
        let stored: Providers = providers
            .iter()
            .map(|m| strip_import_copy_one(m, persisted, strip))
            .collect();
        for (precedence, (whole, m)) in providers.iter().zip(&stored).enumerate() {
            self.records.land_dependency(
                &m.path,
                match door {
                    FrontDoor::Hub => package_names(&whole.analysis),
                    FrontDoor::Pack => collect_linkage_feed(&whole.analysis),
                },
                file_records::Placement { name: module_name.to_string(), placed_as, precedence, map_gen },
                crate::index::module_cache::file_stamp(&m.path),
            );
            self.all_files.insert(m.clone(), crate::model::file_analysis::FileRole::Dependency);
            self.all_defs.entry(module_name.to_string()).or_default().upsert(module_name, m.clone());
        }
        // The map's first file takes the slot — what `require` would load —
        // unless a workspace file loads as the name and so shadows an
        // installed copy (`derive_slot`'s rank).
        if !self.project_answers(module_name) {
            self.set_slot(module_name, stored.first().cloned());
        }
        Some(stored)
    }

    /// What a landed file's whole copy tells the index under `names`, before
    /// it is stripped.
    fn project_landed<'n>(
        &self,
        m: &Arc<CachedModule>,
        names: impl IntoIterator<Item = &'n str>,
        surface: Option<crate::model::surface::Surface>,
        door: FrontDoor,
    ) {
        if let Some(bc) = self.bag_cache.read().ok().and_then(|g| g.clone()) {
            bc.invalidate(&m.path);
        }
        self.mint_registration_gen(&m.path);
        self.record_landed_surface(m, surface);
        match door {
            FrontDoor::Hub => {
                for name in names {
                    self.edges.feed(name, &m.path, &m.analysis, FiledUnder::OneName);
                }
                self.record_load_contributor(&m.path, &m.analysis);
            }
            FrontDoor::Pack => {
                let (_, specs) = ModuleIndex::prepare_pack_feed(&m.analysis);
                self.publish_pack_edges(&m.path, &m.analysis, &specs);
            }
        }
    }

    /// The files that moved, once the registration that moved the last of
    /// them is whole: its names and exports answer for it.
    pub(crate) fn take_moved(&self) -> super::rereads::Moved {
        let _one = self.registering.lock().unwrap_or_else(|e| e.into_inner());
        self.queue.rereads.take_moved()
    }

    /// Run `replace` if `held` is still the copy at its path, with no
    /// registration of a project file able to land in between.
    pub(crate) fn replacing(&self, held: &Arc<CachedModule>, replace: impl FnOnce()) -> bool {
        let _one = self.registering.lock().unwrap_or_else(|e| e.into_inner());
        let holds = self.all_files.get(&held.path).is_some_and(|now| Arc::ptr_eq(&now, held));
        if holds {
            replace();
        }
        holds
    }

    /// Put `whole`, a dependency read again with other prototypes, in place of
    /// the copy held, under every name it is placed under. Run inside
    /// `replacing`, by the resolver thread as every landing is.
    pub(crate) fn replace_dependency_reading(
        &self,
        whole: &Arc<CachedModule>,
        persisted: bool,
        surface: Option<crate::model::surface::Surface>,
    ) {
        let names = self.candidate_names(&whole.path);
        self.project_landed(whole, names.iter().map(String::as_str), surface, FrontDoor::Hub);
        let stored = strip_import_copy_one(whole, persisted, true);
        self.all_files.replace_reading(stored.clone(), crate::model::file_analysis::FileRole::Dependency);
        for name in &names {
            self.all_defs.entry(name.clone()).or_default().upsert(name, stored.clone());
            self.derive_slot(name);
        }
        self.note_shape_change();
    }

    /// Record a landed file's surface, as every tier records its files: the
    /// one its row describes when the persist handed one over, else
    /// projected from the whole copy (a landing with no store). A copy
    /// already stripped has nothing whole to project, so it is not recorded
    /// rather than recorded wrong.
    /// How much a projection of `path` solves: a dependency keeps its
    /// equations, read off its record, so every lane that records it
    /// projects it alike.
    pub(crate) fn surface_depth_of(&self, path: &crate::util::canonical_path::CanonicalPath) -> crate::model::surface::SurfaceDepth {
        match self.records.role_of(path) {
            Some(crate::model::file_analysis::FileRole::Dependency) => crate::model::surface::SurfaceDepth::Equations,
            _ => crate::model::surface::SurfaceDepth::Solved,
        }
    }

    fn record_landed_surface(&self, m: &Arc<CachedModule>, persisted: Option<crate::model::surface::Surface>) {
        let surface = match persisted {
            Some(s) => s,
            None if !m.analysis.bag_is_evicted() => {
                crate::util::ghost_stats::count("dependency.surface_projected");
                crate::model::surface::Surface::project_at(&m.analysis, crate::model::surface::SurfaceDepth::Equations)
            }
            None => {
                crate::util::ghost_stats::count("dependency.surface_unrecorded");
                return;
            }
        };
        self.record_surface_write(m.path.as_path(), &surface, None, SurfaceWrite::Background);
    }

    /// A pack file's edges: its specializations (`specs`, `(spec, primary)`
    /// read off the whole analysis before any strip), its parents (parent →
    /// child, the cross-file leg `direct_children_of` walks) and its
    /// includes (header → includer), both of which survive every strip.
    /// A class the file no longer declares keeps its edges: each is a by-name
    /// key its reader checks again.
    pub(crate) fn publish_pack_edges(
        &self,
        path: &crate::util::canonical_path::CanonicalPath,
        analysis: &FileAnalysis,
        specs: &[(String, String)],
    ) {
        let mut classes: std::collections::BTreeMap<&str, (&[String], Vec<&str>)> = std::collections::BTreeMap::new();
        for (class, parents) in analysis.package_parent_edges() {
            classes.entry(class).or_default().0 = parents;
        }
        for (spec, primary) in specs {
            classes.entry(spec).or_default().1.push(primary);
        }
        for (class, (parents, primaries)) in classes {
            if !parents.is_empty() || !primaries.is_empty() {
                self.edges.file_pack_class(class, path.as_path(), parents, &primaries);
            }
        }
        let includer = path.to_string_lossy();
        for target in analysis.pack.include_directives.iter().filter_map(|d| d.target.as_deref()) {
            self.edges.publish_includer(target, &includer);
        }
        for (member, _) in analysis.module_members() {
            self.edges.publish_member(&member, &includer);
        }
        let module = analysis.pack.file_module.as_ref().filter(|_| !analysis.reexport_modules.is_empty());
        if let (Some(module), Some(sep)) = (module, analysis.names().use_map_sep()) {
            self.edges.publish_member(&module.identity(sep), &includer);
        }
    }

    /// Whether a project file loads as `name`. Such a file shadows an
    /// installed copy, so an ask for the name is answered without the tier:
    /// locating and parsing a twin the slot would never pick costs a parse
    /// per vendored module and answers nothing.
    pub(crate) fn project_answers(&self, name: &str) -> bool {
        self.project_answer(name).is_some()
    }

    /// The project file that loads as `name`, when one does.
    pub(crate) fn project_answer(&self, name: &str) -> Option<Arc<CachedModule>> {
        self.project_slot(name).filter(|c| self.loadable(c, name))
    }

    /// The project file holding `name`'s slot only because it reopens the
    /// package: it hides no installed copy, so the tier is still asked.
    pub(crate) fn project_reopens(&self, name: &str) -> Option<Arc<CachedModule>> {
        self.project_slot(name).filter(|c| !self.loadable(c, name))
    }

    /// Whether a load of `name` finds `c`: it sits at the module's path,
    /// under a root the map searches or a project file names (`KnownRoots`).
    /// An installed file was found through the map, so its root is known.
    pub(crate) fn loadable(&self, c: &CachedModule, name: &str) -> bool {
        c.loads_as(name)
            && c.load_root(name).is_none_or(|root| {
                self.known_roots.is_named(root)
                    || self.current_map().0.search_roots().iter().any(|r| r == root)
                    || self.records.role_of(&c.path) == Some(crate::model::file_analysis::FileRole::Dependency)
            })
    }

    /// These roots became known or unknown: what each decides is derived
    /// again, and an ask a project file answered or lost is open again.
    fn rederive_under<'a>(&self, roots: impl IntoIterator<Item = &'a std::path::PathBuf>) {
        for root in roots {
            let names = self.known_roots.names_under(root);
            if names.is_empty() {
                continue;
            }
            self.note_shape_change();
            crate::util::ghost_stats::count_by("roots.names_rederived", names.len() as u64);
            for name in &names {
                self.asked.remove(&crate::build::dependency_map::Ask::Name(name.clone()));
                self.derive_slot(name);
            }
        }
    }

    /// The project file holding `name`'s slot, when one does.
    fn project_slot(&self, name: &str) -> Option<Arc<CachedModule>> {
        match self.cache.get(name).as_deref() {
            Some(Some(c)) if self.records.role_of(&c.path) == Some(crate::model::file_analysis::FileRole::Workspace) => {
                Some(Arc::clone(c))
            }
            _ => None,
        }
    }

    /// A project file that answered asks went away: those asks are open
    /// again, so the tier is asked for an installed copy next time.
    fn forget_project_answers(&self, names: &[crate::model::file_analysis::FiledName]) {
        for (name, _) in names {
            self.asked.remove(&crate::build::dependency_map::Ask::Name(name.clone()));
        }
    }

    /// The files of a landing the tier may hold: a path a front door
    /// registered is the walk's (project `lib/` is on `@INC` too), and the
    /// tier never lands a second copy of it. `None` when nothing is left.
    pub(crate) fn tier_providers(&self, result: Option<Providers>) -> Option<Providers> {
        let mut providers = result?;
        providers.retain(|m| {
            let owned = self.records.role_of(&m.path) == Some(crate::model::file_analysis::FileRole::Workspace);
            if owned {
                crate::util::ghost_stats::count("dependency.workspace_path_skipped");
            }
            !owned
        });
        (!providers.is_empty()).then_some(providers)
    }

    /// Which kind of answer to `name` the candidate `c` is; the least takes
    /// the slot.
    fn slot_rank(&self, c: &CachedModule, name: &str) -> SlotRank {
        if self.records.role_of(&c.path) != Some(crate::model::file_analysis::FileRole::Workspace) {
            SlotRank::Installed
        } else if self.loadable(c, name) {
            SlotRank::Loaded
        } else if c.loads_as(name) {
            SlotRank::Placed
        } else {
            SlotRank::Reopening
        }
    }

    /// Re-derive `name`'s slot from its candidates, by [`SlotRank`]. Among
    /// workspace files the class-rank/path tie-break decides; among
    /// dependencies the map's precedence does (what `require` would load).
    /// No candidate leaves the slot alone — a remembered miss, or a name
    /// nothing landed.
    pub(crate) fn derive_slot(&self, name: &str) {
        let Some(cands) = self.all_defs.get(name).map(|v| v.to_vec()) else {
            return;
        };
        let mut ranked: std::collections::BTreeMap<SlotRank, Vec<&Arc<CachedModule>>> = Default::default();
        for c in cands.iter().filter(|c| self.placed_now(&c.path, name)) {
            ranked.entry(self.slot_rank(c, name)).or_default().push(c);
        }
        let winner = ranked.pop_first().and_then(|(rank, files)| match rank {
            SlotRank::Installed => files
                .into_iter()
                .min_by_key(|c| (self.records.precedence(&c.path, name).unwrap_or(usize::MAX), c.path.clone()))
                .cloned(),
            _ => best_candidate(&files, name, &|m, n| self.defines_class(m, n)),
        });
        if let Some(w) = winner {
            let held = matches!(self.cache.get(name).as_deref(), Some(Some(c)) if Arc::ptr_eq(c, &w));
            if !held {
                self.set_slot(name, Some(w));
            }
        }
    }

    /// Every name the file at `path` is a candidate under now.
    pub(crate) fn candidate_names(&self, path: &crate::util::canonical_path::CanonicalPath) -> Vec<String> {
        let mut names = self.records.candidate_names(path);
        names.retain(|n| self.placed_now(path, n));
        names
    }

    /// Whether `name`'s slot holds the copy at `path`.
    pub(crate) fn slot_is_at(&self, name: &str, path: &crate::util::canonical_path::CanonicalPath) -> bool {
        matches!(self.cache.get(name).as_deref(), Some(Some(c)) if c.path == *path)
    }

    /// `cand`, a workspace file, is now a candidate under `name`. The held
    /// winner beats every other candidate already, so only the two are
    /// compared, by `derive_slot`'s rank: ranking the whole set for each file
    /// that joins a package of N files is N squared. The whole set is ranked
    /// when the slot is empty or holds `cand`'s own earlier copy.
    pub(crate) fn settle_slot(&self, name: &str, cand: &Arc<CachedModule>) {
        let held = self.cache.get(name).and_then(|slot| (*slot).clone());
        let Some(held) = held.filter(|h| h.path != cand.path && self.placed_now(&h.path, name)) else {
            return self.derive_slot(name);
        };
        let takes = match self.slot_rank(cand, name).cmp(&self.slot_rank(&held, name)) {
            std::cmp::Ordering::Less => true,
            std::cmp::Ordering::Greater => false,
            std::cmp::Ordering::Equal => {
                best_candidate(&[&held, cand], name, &|m, n| self.defines_class(m, n)).is_some_and(|w| Arc::ptr_eq(&w, cand))
            }
        };
        if takes {
            self.set_slot(name, Some(cand.clone()));
        }
    }

    /// The ONE freshness write (`canon` pre-canonicalized): applies the
    /// `SurfaceWrite` provenance rule — a `Background` write never takes the
    /// record of a path the OPEN-DOC lane has already recorded: the buffer is
    /// what the next edit is compared with. It still answers whether the
    /// registered copy moved. Consumers read their types off that copy, so
    /// a save is what they see, though the buffer said the same before it.
    ///
    /// Keyed on "an open-doc write has landed", NOT on "a doc is open here".
    /// The protection only means something once there is an open-doc baseline
    /// to protect; before one exists the disk state is the only truth anyone
    /// holds, and the old predicate yielded to a writer that did not exist.
    /// An open file then had NO record at all between `didOpen` and the first
    /// debounced refresh — so it declared no dependencies, no consumer edge
    /// existed, and a watcher-driven wave over its provider marked nobody.
    /// Suppression resumes the instant the first open-doc record lands, so
    /// the case the rule exists for is untouched.
    pub(crate) fn record_surface_write(
        &self,
        canon: &std::path::Path,
        surface: &crate::model::surface::Surface,
        answers: Option<u64>,
        write: SurfaceWrite,
    ) -> crate::model::surface::SurfaceVerdict {
        let mark = crate::model::surface::SurfaceMark::of(surface, answers);
        // The held copy is what other files read; a buffer is not held.
        if write == SurfaceWrite::Background && !self.compared_with(canon, write).is_some_and(|b| b.names_the_same(&mark)) {
            self.queue.rereads.says_other(canon);
        }
        // Held over the record below, so a close waits for this write and its
        // own record of the disk copy lands last.
        let mut open = self.open_doc_paths.get_mut(canon);
        if let Some(open) = open.as_deref_mut() {
            match write {
                SurfaceWrite::OpenDoc => open.recorded = true,
                SurfaceWrite::Background => {
                    let before = open.registered;
                    open.registered = Some(before.map_or(mark, |b| mark.keeping(&b)));
                    if open.recorded {
                        return match before.is_some_and(|b| b.shows_the_same(&mark)) {
                            true => crate::model::surface::SurfaceVerdict::Unchanged,
                            false => crate::model::surface::SurfaceVerdict::Changed,
                        };
                    }
                }
            }
        } else if write == SurfaceWrite::OpenDoc {
            // The buffer closed while its surface was being worked out: the
            // record is the disk copy's again.
            return crate::model::surface::SurfaceVerdict::Unchanged;
        }
        let verdict = self.freshness.record(canon, surface, mark);
        match verdict {
            crate::model::surface::SurfaceVerdict::FirstSeen => {
                crate::util::ghost_stats::count("epoch.freshness.record_first_seen")
            }
            crate::model::surface::SurfaceVerdict::Changed => {
                crate::util::ghost_stats::count("epoch.freshness.record_changed")
            }
            crate::model::surface::SurfaceVerdict::Unchanged => {}
        }
        verdict
    }

    /// The build a `write` of `canon` is compared with.
    pub(crate) fn compared_with(&self, canon: &std::path::Path, write: SurfaceWrite) -> Option<crate::model::surface::SurfaceMark> {
        match (self.open_doc_paths.get(canon), write) {
            (Some(open), SurfaceWrite::Background) if open.recorded => open.registered,
            _ => self.freshness.mark_of(canon),
        }
    }

    /// `mark.answers`, worked out late, is what `canon`'s held build answers.
    pub(crate) fn learn_answers(&self, canon: &std::path::Path, mark: &crate::model::surface::SurfaceMark) {
        if let Some(mut open) = self.open_doc_paths.get_mut(canon) {
            open.registered = open.registered.map(|r| r.keeping(mark));
        }
        self.freshness.learn_answers(canon, mark);
    }

    /// Undo a dependency landing of `path`: its record and path home, its
    /// candidacy under every name the map placed it, those names' edge feeds
    /// (re-fed from the survivors) and slots (re-derived). A workspace file
    /// at `path` is the front door's and is left alone.
    ///
    /// The path's feed record stays: it describes the file, not the tier,
    /// and a front door claiming the path may already have recorded it from
    /// the whole copy — dropping it left the stripped copy nothing to
    /// replay. A caller whose file is gone drops it itself.
    pub(crate) fn retire_dependency(&self, path: &crate::util::canonical_path::CanonicalPath) {
        let Some(record) = self.records.forget_dependency(path) else {
            return;
        };
        crate::util::ghost_stats::count("dependency.retired");
        self.note_shape_change();
        self.all_files.remove(path);
        self.forget_load_contributor(path);
        for p in &record.loads_as {
            self.drop_candidate(&p.name, path);
        }
        crate::util::ghost_stats::count("epoch.freshness.remove");
        self.freshness.remove(path.as_path());
        if let Some(bc) = self.bag_cache.read().ok().and_then(|g| g.clone()) {
            bc.invalidate(path);
        }
    }

    /// `path` is no longer a candidate under `name`: take its edges there
    /// back and re-derive the name's slot from the survivors.
    pub(crate) fn drop_candidate(&self, name: &str, path: &crate::util::canonical_path::CanonicalPath) {
        if let Some(mut v) = self.all_defs.get_mut(name) {
            v.remove_path(name, path);
        }
        self.all_defs.remove_if(name, |_, v| v.is_empty());
        self.edges.retract(name, path.as_path());
        if self.all_defs.contains_key(name) {
            self.derive_slot(name);
        } else if self.slot_is_at(name, path) {
            self.clear_slot(name);
        }
    }

    /// A map move's restamp: when every file the current map places under
    /// `name` (the project's aside — the walk owns those) is already held
    /// there, unchanged on disk, its placements carry over to this
    /// generation at the new map's precedence — no parse, no row read, no
    /// re-feed. `None` when anything differs; the caller lands the name
    /// afresh. Returns the held copies.
    pub(crate) fn restamp_placed(
        &self,
        located: &[crate::util::canonical_path::CanonicalPath],
        name: &str,
        map_gen: u64,
    ) -> Option<Providers> {
        use file_records::HeldAs;
        let mut held: Vec<(&crate::util::canonical_path::CanonicalPath, Arc<CachedModule>)> = Vec::new();
        for path in located {
            match self.records.placement_of(path, name, || crate::index::module_cache::file_stamp(path)) {
                HeldAs::Project => continue,
                HeldAs::Placed => held.push((path, self.all_files.get(path)?.clone())),
                HeldAs::Other => return None,
            }
        }
        if held.is_empty() {
            return None;
        }
        for (precedence, (path, _)) in held.iter().enumerate() {
            self.records.restamp(path, name, precedence, map_gen);
        }
        crate::util::ghost_stats::count_by("dependency.restamped", held.len() as u64);
        self.derive_slot(name);
        Some(held.into_iter().map(|(_, m)| m).collect())
    }

    /// The members of `module_name` its files declare, placed with them: a
    /// language whose names reach a module's members (python's
    /// `pkg.models.Base` in `pkg/models.py`) asks for the member, and the
    /// map places it at the module's file. Each is a placement of its own,
    /// so a move renews or sweeps it like the module's, and a name the map
    /// places elsewhere (another package in the same Perl file) is left to
    /// the file that spells it. A member the file's language also loads it
    /// as (`FileIdentity`) is placed as an identity.
    pub(crate) fn place_members(
        &self,
        map: &crate::build::dependency_map::DependencyMap,
        module_name: &str,
        located: &[crate::util::canonical_path::CanonicalPath],
        map_gen: u64,
    ) {
        use crate::build::dependency_map::Ask;
        for (precedence, path) in located.iter().enumerate() {
            let Some(names) = self.records.dependency_names(path) else { continue };
            let Some(held) = self.all_files.get(path).map(|e| e.clone()) else { continue };
            let identities = held.analysis.identity_names(&names);
            for (name, _) in names.into_iter().filter(|(_, t)| *t == Some(crate::model::file_analysis::NameTable::Class)) {
                // A member's name extends its module's (`member_of` strips
                // trailing segments), so no other name needs the map asked.
                if name.len() <= module_name.len() || !name.starts_with(module_name) {
                    continue;
                }
                let here = map
                    .locate(&Ask::Name(name.clone()))
                    .iter()
                    .any(|l| l.path == *path && l.loads_as.as_deref() == Some(module_name));
                if !here {
                    continue;
                }
                let placed_as = match identities.contains(&name) {
                    true => file_records::PlacedAs::Identity,
                    false => file_records::PlacedAs::Member,
                };
                self.place_held(path, &held, &name, placed_as, precedence, map_gen);
            }
        }
    }

    /// Place a held dependency under one more name (`place_members` for a
    /// module's members, a by-path landing for every name its file offers).
    pub(crate) fn place_name(
        &self,
        path: &crate::util::canonical_path::CanonicalPath,
        name: &str,
        placed_as: file_records::PlacedAs,
        precedence: usize,
        map_gen: u64,
    ) {
        if let Some(held) = self.all_files.get(path).map(|e| e.clone()) {
            self.place_held(path, &held, name, placed_as, precedence, map_gen);
        }
    }

    fn place_held(
        &self,
        path: &crate::util::canonical_path::CanonicalPath,
        held: &Arc<CachedModule>,
        name: &str,
        placed_as: file_records::PlacedAs,
        precedence: usize,
        map_gen: u64,
    ) {
        if self.records.place(path, file_records::Placement { name: name.to_string(), placed_as, precedence, map_gen }) {
            self.all_defs.entry(name.to_string()).or_default().upsert(name, held.clone());
            self.derive_slot(name);
        }
    }

    /// The idle sweep after a map move: every placement an older generation
    /// made and the current one did not renew is taken back, a file with no
    /// placement left is retired, and the memo forgets the older asks.
    pub(crate) fn sweep_stale_placements(&self) {
        let now = self.map_generation();
        let stale = self.records.stale_placements(now);
        crate::util::ghost_stats::count_by("dependency.swept", stale.len() as u64);
        for (path, name) in stale {
            match self.records.unplace(&path, &name) {
                Some(true) => {
                    self.note_shape_change();
                    self.all_files.remove(&path);
                    self.drop_candidate(&name, &path);
                    self.edges.remove_path_record(&path);
                    if let Some(bc) = self.bag_cache.read().ok().and_then(|g| g.clone()) {
                        bc.invalidate(&path);
                    }
                }
                Some(false) => {
                    self.note_shape_change();
                    self.drop_candidate(&name, &path);
                }
                None => {}
            }
        }
        self.asked.retain(|_, (g, _)| *g == now);
        self.map_moving.store(false, std::sync::atomic::Ordering::Release);
    }

    /// A front door is about to register `path` as the project's: a
    /// dependency landing at the same path (the resolver got there first)
    /// retires, so its names re-derive and the project copy replaces it.
    /// The record mints the file's identities from `names` here, the one
    /// place every front door passes through.
    pub(crate) fn claim_for_workspace(
        &self,
        path: &crate::util::canonical_path::CanonicalPath,
        analysis: &FileAnalysis,
        names: Vec<crate::model::file_analysis::FiledName>,
    ) -> Option<Vec<crate::model::file_analysis::FiledName>> {
        self.retire_dependency(path);
        let identities = analysis.identity_names(&names);
        let workspace = self.workspace_dir();
        let before = self.records.register_workspace(path, names.clone(), identities);
        let moved =
            self.known_roots.register(path, analysis, &names, before.as_deref().unwrap_or_default(), workspace.as_deref());
        self.rederive_under(&moved);
        before
    }

    /// A project file leaves: `claim_for_workspace`'s inverse. The names it
    /// held, whose asks are open again.
    pub(crate) fn release_from_workspace(
        &self,
        path: &crate::util::canonical_path::CanonicalPath,
        language: &str,
    ) -> Option<Vec<crate::model::file_analysis::FiledName>> {
        let names = self.records.forget_workspace(path)?;
        let moved = self.known_roots.forget(path, language, &names);
        self.rederive_under(&moved);
        self.forget_project_answers(&names);
        Some(names)
    }

    fn workspace_dir(&self) -> Option<std::path::PathBuf> {
        let root = self.workspace_root.root.lock().unwrap_or_else(|e| e.into_inner()).clone();
        root.flatten().map(|r| r.dir().to_path_buf())
    }

    /// Does `m` declare a `Class`/type named `name`? Rank source for the
    /// slot tie-break. Reads the record first — the resident copy's
    /// `symbols` may be evicted — and falls back to the symbol scan for
    /// copies registered whole (recovery paths, tests).
    pub(crate) fn defines_class(&self, m: &CachedModule, name: &str) -> bool {
        if let Some(declares) = self
            .records
            .with_names(&m.path, |names| names.contains(&(name.to_string(), Some(crate::model::file_analysis::NameTable::Class))))
        {
            return declares;
        }
        m.analysis
            .symbols()
            .named(name)
            .any(|s| matches!(s.kind, crate::model::file_analysis::SymKind::Class))
    }

    /// Record whether `path` loads plugins. Every write moves the shape
    /// epoch: a reader's settled loads read the set.
    pub(crate) fn record_load_contributor(&self, path: &crate::util::canonical_path::CanonicalPath, analysis: &FileAnalysis) {
        crate::util::ghost_stats::count("epoch.shape.record_loader_shapes");
        self.note_shape_change();
        if analysis.plugin.loads.is_empty() {
            self.load_contributors.remove(path);
        } else {
            self.load_contributors.insert(path.clone(), ());
        }
    }

    /// `path` no longer loads anything: its file left.
    pub(crate) fn forget_load_contributor(&self, path: &crate::util::canonical_path::CanonicalPath) {
        if self.load_contributors.remove(path).is_some() {
            self.note_shape_change();
        }
    }
}

/// The @INC tier's registration-owned strip: once the blob is persisted,
/// the resident copy drops its witness bag (the dominant share of a CPAN
/// module's payload; `bag_present` rehydrates through the hub's LRU).
/// Symbols and refs stay resident this slice — their reader routing for
/// the import tier is the follow-up in
/// `docs/prompt-storage-residuals.md`. Degraded
/// analyses keep the bag (their rows never persist).
/// The registration door a language's files go through: the Perl hub's
/// (`register_workspace_*`, edge feed plus loader-config shapes) or the
/// pack front door (`register_symbols`, the pack edges). A dependency lands
/// through its language's door, the same choice the workspace indexer
/// makes (`index_workspace_with_index` vs `index_pack_language`).
///
/// TODO(single-registration-target): one door for every language
/// (`docs/prompt-unify-language-paths.md`) retires this choice.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FrontDoor {
    Hub,
    Pack,
}

impl FrontDoor {
    pub(crate) fn of(driver: &dyn crate::build::language_driver::LanguageDriver) -> Self {
        if driver.caps().hub_enrichment {
            FrontDoor::Hub
        } else {
            FrontDoor::Pack
        }
    }
}

pub(crate) fn strip_import_copy_one(
    m: &Arc<CachedModule>,
    persisted: bool,
    strip: bool,
) -> Arc<CachedModule> {
    if persisted && strip && !m.analysis.degraded {
        let mut fa = (*m.analysis).clone();
        fa.evict_to(crate::model::file_analysis::Residency::RowsOnly);
        Arc::new(CachedModule::new(m.path.clone(), Arc::new(fa)))
    } else {
        m.clone()
    }
}

/// A path-named language names a file the map places from the search root
/// holding it (`six.py` in `site-packages` is `six`), so the map's roots
/// reach the naming before anything can land under them.
fn name_from_search_roots(
    driver: &dyn crate::build::language_driver::LanguageDriver,
    map: &crate::build::dependency_map::DependencyMap,
) {
    if let Some(marker) = driver.module_marker() {
        crate::build::walk_markers::set_search_roots(marker, &map.search_roots());
    }
}

/// The map kept in `conn` for `root`, when every input it was read from
/// still carries the stamp it was kept with. Its `generation()` is a fresh
/// read's, so nothing downstream can tell the two apart.
pub(crate) fn load_kept_map(
    driver: &dyn crate::build::language_driver::LanguageDriver,
    root: Option<&std::path::Path>,
    conn: Option<&rusqlite::Connection>,
) -> Option<crate::build::dependency_map::DependencyMap> {
    let (conn, root) = (conn?, root?);
    crate::util::timings::phase("dependency_map::load", || {
        let bytes = crate::index::module_cache::load_dependency_map(conn, &root.to_string_lossy())?;
        crate::build::dependency_map::DependencyMap::decode(&bytes, driver.dependency_spellings())
    })
}

/// Read the map afresh and keep it in `conn` over whatever was kept for
/// `root`. A map whose reader read something its inputs do not stamp is
/// read, not kept (`DependencyMap::encode`).
pub(crate) fn read_and_keep(
    driver: &dyn crate::build::language_driver::LanguageDriver,
    root: Option<&std::path::Path>,
    conn: Option<&rusqlite::Connection>,
) -> Option<crate::build::dependency_map::DependencyMap> {
    let map = crate::util::timings::phase("dependency_map::read", || driver.dependency_map(root))?;
    if let (Some(conn), Some(root)) = (conn, root) {
        crate::util::timings::phase("dependency_map::keep", || {
            crate::index::module_cache::save_dependency_map(conn, &root.to_string_lossy(), &map)
        });
    }
    Some(map)
}

thread_local! {
    /// This thread is the resolver's: it lands, so it never waits for a
    /// landing.
    pub(crate) static ON_RESOLVER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
