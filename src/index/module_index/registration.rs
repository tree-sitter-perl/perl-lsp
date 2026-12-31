//! Registration front doors: cache/workspace/pack registration, surface
//! freshness, the enrichment overlay, residency/rehydration, and eviction.

use crate::model::file_analysis::Acquire;
use super::*;

thread_local! {
    /// Per-sweep rehydration memo. One file's diagnostics re-ask the same
    /// rehydration 10.5x on average (1.66M lookups against 158k distinct over
    /// 3,520 files), and every repeat pays the cache lookup again.
    ///
    /// Validity is asked of the index, not reasoned about here: the memo
    /// carries the `shape_bumps` value it was built at, and ANY index-shape
    /// mutation clears it. That is the same epoch `enrichment_key` already
    /// hashes, and it is what closes the hazard that makes this unsafe
    /// naively — `--check` resolves `@INC` lazily, so a provider can land
    /// mid-sweep, and a memo that reasoned "a rehydrate cannot change"
    /// would serve a pre-resolution answer to the next file. Silently, and
    /// order-dependently, into the diagnostics noise floor.
    ///
    /// Over-invalidation is the safe direction and it is nearly free: a bump
    /// costs one cleared map, and bumps do not happen 1.66M times.
    static SWEEP_MEMO: std::cell::RefCell<Option<SweepMemo>> =
        const { std::cell::RefCell::new(None) };
}

#[derive(Default)]
struct SweepMemo {
    stamp: u64,
    /// Keyed by (path, want_bag) — same axis-mixing hazard as the shared
    /// provider cache's key comment.
    map: std::collections::HashMap<(std::path::PathBuf, bool), Arc<FileAnalysis>>,
    /// The file this sweep checks. Its own rehydration is held here, for
    /// as long as its check runs, and by no cache that outlives it: every
    /// file is a subject exactly once, so a sweep-wide cache that admitted
    /// subjects would end the sweep holding the corpus.
    subject: std::path::PathBuf,
    /// Bytes this file's memo holds (estimates) — the crest attribution:
    /// per-worker in-flight working sets are bounded by the largest single
    /// file's memo, and `sweep.memo_peak_file_bytes` reports the max seen.
    bytes: u64,
}

/// High-water of any single file's sweep-memo footprint, across the run.
static SWEEP_MEMO_PEAK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The SWEEP-WIDE consult-verdict store: (candidate path, point-free query)
/// → that candidate's whole contribution, shared across files AND rayon
/// workers for the lifetime of one batch sweep. The per-file `SweepMemo`
/// below makes a FETCH cheap; this makes the CHASE run once per (query,
/// candidate) per sweep instead of once per consuming file — first-encounter
/// pairs per build are the n² a package-main corpus produces (FHEM: 12.3M
/// attempts ≈ keys × providers × files). Stamp-guarded like `SweepMemo`:
/// any shape bump clears it, so a mid-sweep registration cannot serve a
/// verdict from a previous world.
///
/// Byte-capped (`cache_policy::sweep_answers_cap`): each verdict carries the
/// cost graph of its cold walk (`query_budget::CostNode`), which keeps alive
/// nodes of frames no memo stored, and a corpus sweep asks millions. Past the
/// cap a verdict is not kept and its next asker walks it, which is what a
/// sweep without this tier does.
pub(super) struct SweepAnswers {
    stamp: std::sync::atomic::AtomicU64,
    map: DashMap<
        (std::path::PathBuf, crate::model::witnesses::ConsultVerdictKey),
        (Arc<crate::model::witnesses::ReducedValue>, crate::model::witnesses::Binders, crate::util::query_budget::Charge),
    >,
    /// Every cost node the kept verdicts reach, by address, so a node many
    /// verdicts share is counted once. The verdicts keep each one alive, so
    /// an address names one node until `reset_to` drops them together.
    nodes: dashmap::DashSet<usize>,
    /// Estimated bytes held: the entries, the cost graphs and `nodes`.
    bytes: std::sync::atomic::AtomicUsize,
    cap: usize,
}

static SWEEP_ANSWERS: std::sync::RwLock<Option<SweepAnswers>> = std::sync::RwLock::new(None);

impl SweepAnswers {
    pub(super) fn stamp_load(&self) -> u64 {
        self.stamp.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Void every verdict and adopt the new shape stamp. Runs under the
    /// READ lock deliberately — `DashMap::clear` is concurrent-safe, and a
    /// racing reader that sees a half-cleared map only misses, never serves
    /// a stale verdict (the stamp is re-checked per access).
    pub(super) fn reset_to(&self, stamp: u64) {
        self.map.clear();
        self.nodes.clear();
        self.bytes.store(0, std::sync::atomic::Ordering::Relaxed);
        self.stamp.store(stamp, std::sync::atomic::Ordering::Relaxed);
    }
    pub(super) fn get(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::ConsultVerdictKey,
    ) -> Option<(Arc<crate::model::witnesses::ReducedValue>, crate::model::witnesses::Binders, crate::util::query_budget::Charge)> {
        self.map
            .get(&(path.to_path_buf(), key.clone()))
            .map(|e| e.value().clone())
    }
    pub(super) fn insert(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::ConsultVerdictKey,
        value: &crate::model::witnesses::ReducedValue,
        read: crate::model::witnesses::Binders,
        cost: crate::util::query_budget::Charge,
    ) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        if self.bytes.load(Relaxed) >= self.cap {
            return false;
        }
        // A rough charge like the fold memo's: the slot, the path, the value.
        const ENTRY: usize = std::mem::size_of::<(std::path::PathBuf, crate::model::witnesses::ConsultVerdictKey)>()
            + std::mem::size_of::<(Arc<crate::model::witnesses::ReducedValue>, crate::model::witnesses::Binders, crate::util::query_budget::Charge)>()
            + 128;
        const NODE_SLOT: usize = 2 * std::mem::size_of::<usize>();
        let mut new_nodes = 0usize;
        let graph = cost.as_ref().map_or(0, |n| {
            crate::util::query_budget::CostNode::graph_bytes(n, |p| {
                let first = self.nodes.insert(p);
                new_nodes += usize::from(first);
                first
            })
        });
        let bytes = ENTRY + path.as_os_str().len() + graph + new_nodes * NODE_SLOT;
        self.bytes.fetch_add(bytes, Relaxed);
        self.map
            .insert((path.to_path_buf(), key.clone()), (Arc::new(value.clone()), read, cost));
        true
    }
}

/// The open sweep store, if any — `lookup.rs`'s access seam.
pub(super) fn sweep_answers_read(
) -> Option<std::sync::RwLockReadGuard<'static, Option<SweepAnswers>>> {
    SWEEP_ANSWERS.read().ok()
}

/// One rows-backed prefilter probe, keyed by exactly the arguments the
/// `rows` probe takes besides the file — `candidate_may_declare` and the
/// attributed consult prefilter ask the same `Member` question and share
/// its entries.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum RowProbe {
    /// `sym_member_row_exists`
    Member { name: String, class: String },
    /// `sym_name_row_exists`
    SymName(String),
    /// `name_row_exists`
    Name(String),
}

/// The SWEEP-WIDE row-probe verdict store: (shape stamp, file, probe) → the
/// store's proven answer, shared across files and rayon workers for one
/// batch sweep. An ancestry walk re-asks the same few thousand probes from
/// every file (networkx heatmap: 500k+ probes over ~5.8k distinct keys),
/// and each probe steps statements under SQLite's process-global
/// page-cache and malloc mutexes — the futex storm that flattens parallel
/// scaling (#195). One map per index core, because each core is its own
/// store and its own `shape_bumps` epoch.
///
/// The stamp sits IN the key: an entry minted from rows read before a
/// shape bump is unreachable afterwards, even when its insert races the
/// lazy clear. Only `Some(_)` verdicts are kept — "file never shredded" can
/// change under a registration that hasn't bumped yet, and failing open on
/// it again is the safe direction.
pub(super) struct SweepProbes {
    /// Admitted entries per core, a soft cap (counts race the clear).
    cap: usize,
    cores: DashMap<u64, Arc<CoreProbes>>,
}

pub(super) struct CoreProbes {
    stamp: std::sync::atomic::AtomicU64,
    len: std::sync::atomic::AtomicUsize,
    map: DashMap<(u64, std::path::PathBuf, RowProbe), bool>,
}

static SWEEP_PROBES: std::sync::RwLock<Option<SweepProbes>> = std::sync::RwLock::new(None);

impl CoreProbes {
    pub(super) fn get(&self, key: &(u64, std::path::PathBuf, RowProbe)) -> Option<bool> {
        self.map.get(key).map(|e| *e.value())
    }

    pub(super) fn insert(&self, key: (u64, std::path::PathBuf, RowProbe), verdict: bool, cap: usize) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.len.load(Relaxed) >= cap {
            crate::util::ghost_stats::count("sweepprobe.full");
            return;
        }
        if self.map.insert(key, verdict).is_none() {
            self.len.fetch_add(1, Relaxed);
        }
    }
}

/// This core's probe store at `stamp`, if a sweep opened one — cleared
/// first when the core's shape moved since the last access.
pub(super) fn sweep_probes_for(core: u64, stamp: u64) -> Option<(Arc<CoreProbes>, usize)> {
    use std::sync::atomic::Ordering::Relaxed;
    let guard = SWEEP_PROBES.read().ok()?;
    let sp = guard.as_ref()?;
    let cp = Arc::clone(
        sp.cores
            .entry(core)
            .or_insert_with(|| {
                Arc::new(CoreProbes {
                    stamp: std::sync::atomic::AtomicU64::new(stamp),
                    len: std::sync::atomic::AtomicUsize::new(0),
                    map: DashMap::new(),
                })
            })
            .value(),
    );
    if cp.stamp.load(Relaxed) != stamp {
        // Dead entries only: the stamp in the key already hides them, the
        // clear just frees them.
        cp.map.clear();
        cp.len.store(0, Relaxed);
        cp.stamp.store(stamp, Relaxed);
        crate::util::ghost_stats::count("sweepprobe.invalidated");
    }
    Some((cp, sp.cap))
}

/// Opens the sweep-wide row-probe store; drops it on drop.
/// `PERL_LSP_SWEEP_PROBE_MEMO_ENTRIES` caps admitted entries per index
/// (default 1M, ~200 B each).
pub struct SweepProbeGuard(());

impl SweepProbeGuard {
    pub fn open() -> Self {
        let cap = crate::util::settings::Cap::SweepProbes.or_stock(1_000_000);
        if let Ok(mut slot) = SWEEP_PROBES.write() {
            *slot = Some(SweepProbes { cap, cores: DashMap::new() });
        }
        SweepProbeGuard(())
    }
}

impl Drop for SweepProbeGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = SWEEP_PROBES.write() {
            *slot = None;
        }
    }
}

/// The sweep-wide shared PROVIDER cache: decoded provider analyses, shared
/// across files and rayon workers for one batch sweep. The per-file
/// `SweepMemo` shields one file's sweep from LRU thrash but holds providers
/// PER WORKER — measured: 13,456 rehydrates for ~500 distinct providers in
/// one n=250 sweep (~27x redundant decoding), held in up to 20 OVERLAPPING
/// per-file maps that are the majority component of the sweep's per-worker
/// in-flight set. One shared, byte-budgeted, stamp-guarded map decodes each
/// provider once per sweep and keeps it resident once. When open it
/// REPLACES the per-file memo's role entirely (same shield, deduplicated);
/// eviction over budget is unspecified-order: near-uniform entries under a
/// near-uniform access pattern.
pub(super) struct SweepProviders {
    stamp: std::sync::atomic::AtomicU64,
    /// Keyed by (path, want_bag): the two rehydrate lanes return DIFFERENT
    /// axis sets (rows lane = refs+symbols sans bag; bag lane = bag view),
    /// and a path-only key serves a bag-less copy to a bag-wanting consumer
    /// — the invocant type silently vanishes and diagnostics' false
    /// positives disappear for the WRONG reason (gold's diag-09 note
    /// describes exactly this; its XPASS is how the path-only first draft
    /// of this cache was caught).
    map: DashMap<(std::path::PathBuf, bool), (Arc<FileAnalysis>, u64)>,
    bytes: std::sync::atomic::AtomicU64,
    budget: u64,
}

static SWEEP_PROVIDERS: std::sync::RwLock<Option<SweepProviders>> =
    std::sync::RwLock::new(None);

/// Opens the shared provider cache for one batch sweep; drops it on drop.
/// `PERL_LSP_SWEEP_PROVIDER_CACHE_MB` sizes it (default 1024).
pub struct SweepProviderGuard(());

impl SweepProviderGuard {
    pub fn open() -> Self {
        let budget = crate::util::settings::Cap::SweepProviders.bytes_or_stock(1024) as u64;
        if let Ok(mut slot) = SWEEP_PROVIDERS.write() {
            *slot = Some(SweepProviders {
                stamp: std::sync::atomic::AtomicU64::new(u64::MAX),
                map: DashMap::new(),
                bytes: std::sync::atomic::AtomicU64::new(0),
                budget,
            });
        }
        SweepProviderGuard(())
    }
}

impl Drop for SweepProviderGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = SWEEP_PROVIDERS.write() {
            *slot = None;
        }
    }
}

impl SweepProviders {
    fn validate(&self, stamp: u64) -> bool {
        if self.stamp.load(std::sync::atomic::Ordering::Relaxed) != stamp {
            // Lazy reset under the read lock — DashMap::clear is concurrent-
            // safe, and a racing reader only misses, never serves stale.
            self.map.clear();
            self.bytes.store(0, std::sync::atomic::Ordering::Relaxed);
            self.stamp.store(stamp, std::sync::atomic::Ordering::Relaxed);
            crate::util::ghost_stats::count("sweepprov.invalidated");
            return false;
        }
        true
    }

    fn get(&self, path: &std::path::Path, want_bag: bool) -> Option<Arc<FileAnalysis>> {
        self.map
            .get(&(path.to_path_buf(), want_bag))
            .map(|e| Arc::clone(&e.value().0))
    }

    fn insert(&self, path: &std::path::Path, want_bag: bool, fa: &Arc<FileAnalysis>) {
        let est = fa.heap_estimate().total() as u64;
        if self
            .map
            .insert((path.to_path_buf(), want_bag), (Arc::clone(fa), est))
            .is_none()
        {
            self.bytes.fetch_add(est, std::sync::atomic::Ordering::Relaxed);
        }
        while self.bytes.load(std::sync::atomic::Ordering::Relaxed) > self.budget {
            let victim = self
                .map
                .iter()
                .map(|e| e.key().clone())
                .find(|(p, wb)| !(p == path && *wb == want_bag));
            let Some(victim) = victim else { break };
            if let Some((_, (_, vbytes))) = self.map.remove(&victim) {
                self.bytes.fetch_sub(
                    vbytes.min(self.bytes.load(std::sync::atomic::Ordering::Relaxed)),
                    std::sync::atomic::Ordering::Relaxed,
                );
                crate::util::ghost_stats::count("sweepprov.evicted");
            } else {
                break;
            }
        }
    }
}

/// Opens the sweep-wide verdict store; closes (and drops it) on drop.
pub struct SweepAnswerGuard(());

impl SweepAnswerGuard {
    pub fn open() -> Self {
        if let Ok(mut slot) = SWEEP_ANSWERS.write() {
            *slot = Some(SweepAnswers {
                // Sentinel: the first access stamps the real shape and
                // clears, so an open never inherits a stale world.
                stamp: std::sync::atomic::AtomicU64::new(u64::MAX),
                map: DashMap::new(),
                nodes: dashmap::DashSet::new(),
                bytes: std::sync::atomic::AtomicUsize::new(0),
                cap: crate::index::cache_policy::sweep_answers_cap(),
            });
        }
        SweepAnswerGuard(())
    }
}

impl Drop for SweepAnswerGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = SWEEP_ANSWERS.write() {
            *slot = None;
        }
    }
}

/// Opens a rehydration memo for the sweep of `subject`; closes it on drop.
pub struct SweepMemoGuard(());

impl SweepMemoGuard {
    pub fn open(subject: &std::path::Path) -> Self {
        SWEEP_MEMO.with(|c| {
            *c.borrow_mut() = Some(SweepMemo {
                subject: subject.to_path_buf(),
                ..SweepMemo::default()
            })
        });
        SweepMemoGuard(())
    }
}

impl Drop for SweepMemoGuard {
    fn drop(&mut self) {
        SWEEP_MEMO.with(|c| *c.borrow_mut() = None);
    }
}

/// A file whose open document closed, and what is left to do about it.
#[must_use = "until it is reconciled, readers of the file keep what the buffer said"]
pub struct ClosedDoc(crate::util::canonical_path::CanonicalPath);

impl ClosedDoc {
    /// Consumers flip back to reading the indexed DISK copy, so re-record it
    /// (whole view: the resident copy may be stripped) and hand back whoever
    /// that flip dirtied. `None` when no indexed copy exists (never indexed,
    /// or deleted — the watcher's delete arm owns record removal): the
    /// open-doc record stays as the last truth until a background write
    /// corrects it. A document open again by now keeps its own record.
    pub fn reconcile(self, index: &ModuleIndex) -> Option<SurfaceDirty> {
        let ClosedDoc(canon) = self;
        // Either tier's copy: a landed dependency is recorded like a project
        // file, so an installed module opened and closed hands its record
        // back to the disk state its row describes.
        index.core.records.role_of(&canon)?;
        let cm = index.core.all_files.get(&canon).map(|e| e.value().clone())?;
        let whole = crate::model::file_analysis::CrossFileLookup::whole_present(index, &cm);
        Some(index.record_and_dirty(&canon, &whole, SurfaceWrite::Background))
    }
}

impl ModuleIndex {
    /// Land a resolved module as a dependency — a thin front over
    /// `IndexCore::land_providers`, the one spelling shared
    /// with the resolver thread. CLI/test copies stay whole (`persisted:
    /// false` — nothing was written here, so the strip has no license).
    #[cfg(test)]
    pub fn insert_cache(&self, module_name: &str, cached: Option<Arc<CachedModule>>) {
        self.insert_cache_providers(module_name, cached.map(|c| vec![c]));
    }

    /// `insert_cache` for a name's WHOLE provider set (`@INC` order). The
    /// single-copy front door above is this one with a one-element set —
    /// there is no separate one-provider path.
    #[cfg(test)]
    pub fn insert_cache_providers(&self, module_name: &str, providers: Option<Providers>) {
        let door = FrontDoor::of(crate::build::language_driver::LanguageRegistry::served());
        self.core.land_providers(
            module_name,
            providers,
            false,
            Default::default(),
            false,
            self.core.map_generation(),
            super::file_records::PlacedAs::Identity,
            door,
        );
    }

    /// The resolver thread's landing of `module_name`
    /// (`module_resolver::land_module`), run on the caller's thread with
    /// copies kept whole, for a test that needs one landing and no queue.
    #[cfg(test)]
    pub fn land_module(
        &self,
        rows: Option<&rusqlite::Connection>,
        map: &crate::build::dependency_map::DependencyMap,
        module_name: &str,
        parser: &mut tree_sitter::Parser,
    ) -> (Option<Providers>, Option<Providers>) {
        let mut parse = module_resolver::Parse::Hub(std::mem::replace(parser, tree_sitter::Parser::new()));
        let out = module_resolver::land_module(&self.core, rows, map, self.core.map_generation(), module_name, &mut parse, &mut Default::default(), false);
        if let module_resolver::Parse::Hub(p) = parse {
            *parser = p;
        }
        (out.whole, out.stored)
    }

    /// `land_module` through a pack language's door.
    #[cfg(all(test, any(feature = "php", feature = "python")))]
    pub fn land_pack_module(
        &self,
        map: &crate::build::dependency_map::DependencyMap,
        module_name: &str,
        driver: &'static dyn crate::build::language_driver::LanguageDriver,
    ) -> (Option<Providers>, Option<Providers>) {
        let mut parse = module_resolver::Parse::Pack(driver);
        let out = module_resolver::land_module(&self.core, None, map, self.core.map_generation(), module_name, &mut parse, &mut Default::default(), false);
        (out.whole, out.stored)
    }

    /// `land_file` through a pack language's door.
    #[cfg(all(test, feature = "php"))]
    pub fn land_pack_file(
        &self,
        map: &crate::build::dependency_map::DependencyMap,
        path: &crate::util::canonical_path::CanonicalPath,
        driver: &'static dyn crate::build::language_driver::LanguageDriver,
    ) -> (Option<Providers>, Option<Providers>) {
        let mut parse = module_resolver::Parse::Pack(driver);
        let out = module_resolver::land_file(&self.core, None, map, self.core.map_generation(), path, &mut parse, &mut Default::default(), false);
        (out.whole, out.stored)
    }

    /// The dependency map read so far, if any.
    pub fn dependency_map(&self) -> Option<Arc<crate::build::dependency_map::DependencyMap>> {
        self.core.dependency_map()
    }

    /// The dependency map, read on first ask by `driver`'s reader for
    /// `root` (`IndexCore::dependency_map_for`).
    pub fn dependency_map_for(
        &self,
        driver: &dyn crate::build::language_driver::LanguageDriver,
        root: Option<&std::path::Path>,
    ) -> Option<Arc<crate::build::dependency_map::DependencyMap>> {
        self.core.dependency_map_for(driver, root)
    }

    /// The workspace-registration projections: loaded-module tracking for
    /// imports, and whether the file loads plugins — fed even for
    /// PACKAGELESS entrypoint scripts, which is where `plugin 'X'` loads
    /// live. Neither reads the witness bag, so a stripped copy feeds them as
    /// well as a whole one.
    pub fn record_workspace_projections(&self, path: &std::path::Path, analysis: &FileAnalysis) {
        for imp in &analysis.imports {
            self.core.loaded_modules.insert(imp.module_name.clone(), ());
        }
        self.core.record_load_contributor(&crate::util::canonical_path::CanonicalPath::resolve(path), analysis);
    }

    /// The residency half of workspace registration: the path-keyed
    /// registry, name/edge feeds, and the cache insert. The name/edge feeds
    /// read `symbols`, so a symbol-stripped copy must NOT register through
    /// here — indexers strip via `register_workspace_stripping`, which feeds
    /// from the whole analysis first. Files without a `package` declaration
    /// get only the path entry.
    /// Returns the `SurfaceDirty` outcome (verdict + on-`Changed` dirty
    /// consumer set) so re-registration seams (the watcher) act on the same
    /// record→verdict→dirty answer — dropping it leaves open consumers
    /// stale after an external edit (git pull) to a dep.
    pub fn register_workspace_resident(
        &self,
        path: std::path::PathBuf,
        analysis: Arc<FileAnalysis>,
    ) -> SurfaceDirty {
        let _one = self.core.registering.lock().unwrap_or_else(|e| e.into_inner());
        let path = crate::util::canonical_path::CanonicalPath::resolve(path);
        self.bump_registration_gen(&path);
        let mut sd = self.record_and_dirty(&path, &analysis, SurfaceWrite::Background);
        // One file arrived in a session that ran without it: whoever called
        // what it declares, or names the class it is, answered without it.
        if sd.verdict == crate::model::surface::SurfaceVerdict::FirstSeen {
            sd.dirty = self.stale_after(path.as_path());
        }
        let cached = Arc::new(CachedModule::new(path, analysis.clone()));
        let names = package_names(&analysis);
        // The record (and its role) before the path home publishes the
        // copy, so a concurrent sweep never sees it roleless.
        let prev = self.core.claim_for_workspace(&cached.path, &cached.analysis, names.clone());
        // Path-keyed registry next: the relational retrieval resolves
        // candidate paths through `cached_by_path`, and packageless files
        // (Mojolicious::Lite entrypoints) exist ONLY here.
        self.core.all_files.insert(cached.clone(), crate::model::file_analysis::FileRole::Workspace);
        // Read here, not by the feed inside the adoption: a file with no
        // `package` line is fed under no name and still fills `main`.
        self.core.edges.record_whole(&cached.path, &analysis);
        self.adopt_workspace_candidate(cached, names, prev);
        sd
    }

    /// Adopt `cached` as a definition candidate for every package name it
    /// declares (`names`, extracted from the WHOLE analysis pre-strip), and
    /// take it back from every name a previous registration of the same path
    /// declared and this one dropped (`prev`, what recording `names`
    /// replaced). Perl's package relation is
    /// name → MANY files (a package reopens anywhere), so the candidate
    /// table (`all_defs`) is the truth and the name-keyed cache slot is a
    /// derived winner — recomputed from the SET, never from arrival order.
    fn adopt_workspace_candidate(
        &self,
        cached: Arc<CachedModule>,
        names: Vec<crate::model::file_analysis::FiledName>,
        prev: Option<Vec<crate::model::file_analysis::FiledName>>,
    ) {
        let kept: std::collections::HashSet<&str> = names.iter().map(|(n, _)| n.as_str()).collect();
        for (dropped, _) in prev.iter().flatten().filter(|(n, _)| !kept.contains(n.as_str())) {
            self.drop_workspace_candidate(dropped, &cached.path);
        }
        for (name, _) in &names {
            self.core.all_defs.entry(name.clone()).or_default().upsert(name, cached.clone());
        }
        for (name, _) in &names {
            self.core.edges.feed(name, &cached.path, &cached.analysis, super::FiledUnder::EachPackage);
            // `get_cached` answers can move here without a registration-gen
            // mint — the enrichment epoch must move too.
            self.core.note_shape_change();
            self.core.workspace_modules.insert(name.to_string(), ());
            self.core.settle_slot(name, &cached);
        }
    }

    /// A workspace file no longer declares `name`: take back its candidacy
    /// and its edges there, and give the slot to a survivor if it held it.
    /// With no candidates left a workspace-owned slot empties; an occupant the
    /// workspace never owned (the @INC tier) is left alone.
    fn drop_workspace_candidate(&self, name: &str, path: &crate::util::canonical_path::CanonicalPath) {
        self.core.note_shape_change();
        if let Some(mut v) = self.core.all_defs.get_mut(name) {
            v.remove_path(name, path);
        }
        self.core.all_defs.remove_if(name, |_, v| v.is_empty());
        self.core.edges.retract(name, path.as_path());
        if self.core.all_defs.contains_key(name) {
            self.core.workspace_modules.insert(name.to_string(), ());
            if self.core.slot_is_at(name, path) {
                self.core.derive_slot(name);
            }
        } else if self.core.workspace_modules.remove(name).is_some() {
            // The slot held the last workspace winner; an @INC re-resolve
            // refills on demand.
            self.core.clear_slot(name);
        }
    }

    /// The freshness gate, single-sourced: record `fa`'s span-free surface
    /// for `path` and, on a `Changed` verdict, walk its transitive dirty
    /// consumers (empty otherwise). Binding record → verdict → dirty in one
    /// seam means a caller cannot record a surface without the consumer
    /// answer from the same path (the "watcher dropped the verdict" bug
    /// class). The caller owns the ACT on the outcome (re-enrich open docs /
    /// accumulate a batch / deps-stamp refresh) — those legitimately differ.
    /// The pack tier discovers consumers by include-closure, not this walk,
    /// so it uses `record_surface` directly (a genuinely different axis).
    pub fn record_and_dirty(
        &self,
        path: &std::path::Path,
        fa: &FileAnalysis,
        write: SurfaceWrite,
    ) -> SurfaceDirty {
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path);
        let depth = self.core.surface_depth_of(&canon);
        let surface = crate::model::surface::Surface::project_at(fa, depth);
        self.record_and_dirty_value(canon.as_path(), surface, || Some(crate::model::surface::edge_digest(fa)), write)
    }

    /// `record_and_dirty` for an ALREADY-projected surface — the open-doc
    /// path records `Document::baseline_surface` (projected at build time,
    /// pre-enrichment) so the record can never fingerprint enriched state.
    pub fn record_and_dirty_value(
        &self,
        path: &std::path::Path,
        surface: crate::model::surface::Surface,
        answers: impl FnOnce() -> Option<u64>,
        write: SurfaceWrite,
    ) -> SurfaceDirty {
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path).into_path_buf();
        use crate::model::surface::SurfaceVerdict;
        let verdict = self.record_surface_write(&canon, surface, answers, write);
        let dirty = match verdict {
            SurfaceVerdict::Changed => self.stale_after(&canon),
            SurfaceVerdict::FirstSeen | SurfaceVerdict::Unchanged => Default::default(),
        };
        SurfaceDirty { verdict, dirty: Stale { saved: write == SurfaceWrite::Background, ..dirty } }
    }

    /// `record_and_dirty` for the open document at `path`: what its build
    /// shows, worked out here if nothing asked before.
    pub fn record_open_doc(&self, path: &std::path::Path, built: &crate::index::document::BuiltSurface) -> SurfaceDirty {
        let (surface, answers) = built.read();
        self.record_and_dirty_value(path, surface, || Some(answers), SurfaceWrite::OpenDoc)
    }

    /// Project + record `fa`'s span-free surface for `path` — the
    /// freshness engine's write half. Call with a WHOLE analysis (the
    /// projection reads symbols + the bag). Returns the early-cutoff
    /// verdict; `Changed` means `dirty_consumers(path)` names stale files.
    /// `Background` provenance — every direct caller is an indexer lane.
    /// Prefer `record_and_dirty` when you will act on the consumer set —
    /// it binds the walk to the record so it can't be forgotten.
    pub fn record_surface(
        &self,
        path: &std::path::Path,
        fa: &FileAnalysis,
    ) -> crate::model::surface::SurfaceVerdict {
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path);
        let depth = self.core.surface_depth_of(&canon);
        let surface = crate::model::surface::Surface::project_at(fa, depth);
        self.record_surface_write(canon.as_path(), surface, || Some(crate::model::surface::edge_digest(fa)), SurfaceWrite::Background)
    }

    /// Record an ALREADY-projected surface (the warm-stub path decodes the
    /// persisted projection; the fresh worker projects once and shares it
    /// with the stub encoder). There is no whole analysis to compare the
    /// answers of, so equations that moved read as a change.
    pub fn record_surface_value(
        &self,
        path: &std::path::Path,
        surface: crate::model::surface::Surface,
    ) -> crate::model::surface::SurfaceVerdict {
        // Canonicalize here so every caller (open-doc, worker, watcher)
        // lands on one key — a fresh/canon split would make every edit
        // look FirstSeen and the gate never fires.
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path).into_path_buf();
        self.record_surface_write(&canon, surface, || None, SurfaceWrite::Background)
    }

    /// The freshness write, with both sides' answers worked out where they
    /// alone can tell whether an edit is one other files see. A first index
    /// has nothing to compare and solves nothing; the build it recorded is
    /// solved here, off the copy still registered, so a caller records
    /// before it replaces that copy or its row.
    fn record_surface_write(
        &self,
        canon: &std::path::Path,
        surface: crate::model::surface::Surface,
        answers: impl FnOnce() -> Option<u64>,
        write: SurfaceWrite,
    ) -> crate::model::surface::SurfaceVerdict {
        use crate::model::surface::SurfaceMark;
        let mark = SurfaceMark::of(&surface, None);
        let held = self.core.compared_with(canon, write);
        let turns = held.is_some_and(|h| h.turns_on_answers(&mark));
        let known = held.filter(|_| turns).and_then(|h| {
            h.answers.or_else(|| {
                let answers = self.registered_answers(canon, h.equations);
                self.core.learn_answers(canon, &SurfaceMark { answers, ..h });
                answers
            })
        });
        // A buffer is registered nowhere, so its answers are kept as it is
        // recorded: the next edit has no copy to work them out from.
        let answers = (known.is_some() || write == SurfaceWrite::OpenDoc).then(answers).flatten();
        self.core.record_surface_write(canon, &surface, answers, write)
    }

    /// What the registered build of `canon` answers, if that is the one
    /// `equations` stamps and its whole copy can still be had. Another
    /// process may have written the row since: then nobody can say.
    fn registered_answers(&self, canon: &std::path::Path, equations: u64) -> Option<u64> {
        let canon = crate::util::canonical_path::CanonicalPath::resolve(canon);
        let cached = self.core.all_files.get(&canon).map(|e| Arc::clone(e.value()))?;
        let whole = match cached.analysis.is_fully_resident() {
            true => Arc::clone(&cached.analysis),
            false => self.bag_cache_ref()?.load_unretained(&cached.path, true).ok()?,
        };
        let is_it = !whole.bag_is_evicted() && crate::model::surface::equations_of(&whole) == equations;
        if !is_it {
            crate::util::ghost_stats::count("surface.held_build_gone");
        }
        is_it.then(|| crate::model::surface::edge_digest(&whole))
    }

    /// didOpen: the open-doc path owns `path`'s surface record until
    /// `mark_doc_closed` (see `SurfaceWrite`).
    pub fn mark_doc_open(&self, path: &std::path::Path) {
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path).into_path_buf();
        // Open, but the open-doc lane has recorded nothing yet, so a
        // Background write still lands. A re-open legitimately resets this —
        // `did_close` re-recorded the disk state on the way out.
        let registered = self.core.freshness.mark_of(&canon);
        self.core.open_doc_paths.insert(canon, super::index_core::OpenDocRecord { recorded: false, registered, needs_read: None });
    }

    /// didClose: release the record to background writers. What is left to do
    /// is `ClosedDoc::reconcile`, which reads the file and may take seconds.
    pub fn mark_doc_closed(&self, path: &std::path::Path) -> ClosedDoc {
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path);
        self.core.open_doc_paths.remove(canon.as_path());
        ClosedDoc(canon)
    }

    /// The check of `fa`'s calls held them to `read`; kept where `fa` is an
    /// open document, whose warnings are on screen.
    pub fn note_needs_read(&self, fa: &FileAnalysis, read: u64) {
        let Some(path) = fa.origin().map(crate::util::canonical_path::CanonicalPath::resolve) else { return };
        if let Some(mut open) = self.core.open_doc_paths.get_mut(path.as_path()) {
            open.needs_read = Some(read);
        }
    }

    /// Whether the open document at `path`, whose build is `fa`, was checked
    /// against needs its calls are no longer held to. One not checked yet
    /// may be reading what is there no more.
    pub fn needs_moved(&self, path: &crate::util::canonical_path::CanonicalPath, fa: &FileAnalysis) -> bool {
        let Some(before) = self.core.open_doc_paths.get(path.as_path()).map(|open| open.needs_read) else { return false };
        crate::util::ghost_stats::count("needs.open_docs_asked");
        let _pass = fa.query_pass(Some(self));
        let scope = crate::index::resolve::origin_scope(self, fa, Some(path));
        before != Some(crate::index::sub_needs::needs_read(fa, self, &scope))
    }

    /// Every registration bumps this — the enrichment key's freshness
    /// token for the file itself and for providers whose facts aren't
    /// surface-covered (a body edit re-registers with a new generation,
    /// where a surface fingerprint deliberately stands still).
    pub(crate) fn bump_registration_gen(&self, path: &crate::util::canonical_path::CanonicalPath) {
        self.core.mint_registration_gen(path);
    }

    pub(super) fn registration_gen_of(&self, path: &crate::util::canonical_path::CanonicalPath) -> u64 {
        self.core.registration_gen.get(path).map(|g| *g).unwrap_or(0)
    }

    /// The freshness index's records and heap estimate, every tier's.
    pub fn freshness_heap_estimate(&self) -> (usize, usize) {
        self.core.freshness.heap_estimate()
    }

    /// Drop `path`'s recorded surface and its dep edges (file deleted).
    pub fn remove_surface(&self, path: &std::path::Path) {
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path).into_path_buf();
        crate::util::ghost_stats::count("epoch.freshness.remove");
        self.core.freshness.remove(&canon);
        // Belt over braces: if the caller's raw spelling was the recorded
        // key (registration itself fell back), remove that too.
        if canon != path {
            crate::util::ghost_stats::count("epoch.freshness.remove");
            self.core.freshness.remove(path);
        }
    }

    /// The enrichment overlay (R4): an enriched copy of a workspace file's
    /// analysis, DERIVED and keyed by the surface fingerprints of the file
    /// plus its declared providers — never an in-place mutation of the
    /// shared Arc. Self-validating at read: any provider's surface change
    /// moves the key and the entry recomputes. Bounded (drop-oldest) so a
    /// whole-tree sweep churns through without pinning the tree resident.
    pub fn enriched_snapshot(
        &self,
        cached: &Arc<CachedModule>,
    ) -> Option<Arc<FileAnalysis>> {
        // Cycle guard: enriching A runs type queries whose cross-file chase
        // may ask for enriched(B), and B's enrichment may ask for
        // enriched(A) (mutual imports). A re-entrant request for a path
        // already enriching ON THIS THREAD answers None — the caller's
        // fallback serves the raw bag, the cycle breaks, and the outer
        // enrichment completes with the unenriched view of its cyclic dep.
        thread_local! {
            static ENRICHING: std::cell::RefCell<std::collections::HashSet<std::path::PathBuf>> =
                Default::default();
        }
        thread_local! {
            static DECLINED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        }
        struct Entered(std::path::PathBuf);
        impl Drop for Entered {
            fn drop(&mut self) {
                ENRICHING.with(|s| {
                    s.borrow_mut().remove(&self.0);
                });
            }
        }
        if !ENRICHING.with(|s| s.borrow_mut().insert(cached.path.to_path_buf())) {
            DECLINED.with(|c| c.set(c.get() + 1));
            crate::util::ghost_stats::count("enriched_snapshot.cycle_decline");
            return None;
        }
        let _entered = Entered(cached.path.to_path_buf());
        let declined_before = DECLINED.with(|c| c.get());
        // BYTE-bounded first (enriched copies are whole analyses — 64 of a
        // tree's biggest generated modules would quietly re-pin the
        // gigabytes the eviction axes stripped), entry-bounded second.
        // `PERL_LSP_ENRICHED_CAP` / `PERL_LSP_ENRICHED_MB` are measurement-
        // only overrides for cap-sweep experiments; unset ⇒ the stock bounds.
        static CAPS: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();
        let &(enriched_cap, enriched_byte_cap) = CAPS.get_or_init(|| {
            use crate::util::settings::Cap;
            (Cap::EnrichedEntries.or_stock(64), Cap::EnrichedBytes.bytes_or_stock(128))
        });
        let path = &cached.path;
        let key = self.enrichment_key_memoized(cached);
        if let Some(e) = self.enriched.get(path) {
            // A copy charges the query that reads it what building it cold
            // would, as any shared answer does; one the asker cannot afford
            // is built again, and stops where a cold build stops.
            if e.key == key && crate::util::query_budget::hit(e.cost.as_ref()) {
                let hit = e.analysis.clone();
                drop(e);
                // LRU touch — a FIFO would let any sweep evict the hot dep
                // entries the witness seams lean on, in insertion order.
                let mut order = self.enriched_order.lock().unwrap();
                order.retain(|p| p != path);
                order.push_back(path.clone());
                // `None` = a remembered DECLINE (giant / cycle-tainted):
                // repeat queries skip the deep-copy until the key moves.
                crate::util::ghost_stats::count("enriched_snapshot.hit");
                if let Some(g) = &self.enriched_ghost {
                    g.on_hit();
                }
                return hit;
            }
        }
        // Enrichment RECURSES: enriching A runs type queries that ask for
        // enriched(B), whose enrichment asks for enriched(C). The cycle
        // guard above only stops a REPEAT of a path already on this
        // thread's stack — a chain of DISTINCT files recurses as deep as
        // the dependency graph is long, and each level deep-copies and
        // enriches a whole analysis. Measured at 138k files: a single
        // `references` consult descended 220+ frames of
        // enrich → query → enrich and never came back.
        //
        // So cap the depth at which a NEW copy is built. A cached hit is
        // served at any depth (it is free and already correct); past the
        // cap a build declines exactly as a cycle declines — the caller
        // falls back to the raw bag, honestly unenriched. `0` = unbounded.
        static DEPTH_CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let depth_cap = *DEPTH_CAP.get_or_init(|| {
            crate::util::settings::Budget::EnrichDepth
                .number()
                .map(|v| if v == 0 { usize::MAX } else { v as usize })
                .unwrap_or(4)
        });
        // Depth distribution of the builds that DO run — the measurement
        // that sizes the cap (and, later, level-indexed enrichment's K).
        // Gated: `count` is inert without `PERL_LSP_GHOST_STATS`.
        if crate::util::ghost_stats::enabled() {
            crate::util::ghost_stats::count(&format!(
                "enrich.depth.{:02}",
                ENRICHING.with(|s| s.borrow().len())
            ));
        }
        if ENRICHING.with(|s| s.borrow().len()) > depth_cap {
            DECLINED.with(|c| c.set(c.get() + 1));
            crate::util::ghost_stats::count("enriched_snapshot.depth_decline");
            crate::model::witnesses::ResolutionSession::mark_degraded("enrichment depth");
            return None;
        }
        crate::util::ghost_stats::count("enriched_snapshot.build");
        if let Some(g) = &self.enriched_ghost {
            g.on_miss(&path.to_string_lossy());
            // A key mismatch on a live entry is an INVALIDATION (a provider
            // changed), not capacity pressure.
            if self.enriched.contains_key(path) {
                g.on_invalidate(&path.to_string_lossy());
            }
        }
        let whole = self.whole_view(cached, false);
        // A private copy, because enrichment must never write through the
        // shared Arc (the R4 rule this overlay exists to enforce). `clone`
        // IS that private copy — the bincode round-trip this replaced
        // encoded and decoded the whole analysis to reach the same place and
        // then rebuilt from scratch every index the clone copies directly.
        // Measured over 150 substrate modules: 834 ms round-trip vs 67 ms
        // clone, 12.4x, and the round-trip is what made a build expensive
        // enough to sink level-indexed enrichment
        // (`docs/adr/level-indexed-enrichment.md`).
        //
        // It is also the more faithful copy. `bag_evicted`, `degraded` and
        // the ref/symbol eviction flags are `serde(skip)`, so the round-trip
        // silently reset them to false and `after_deserialize` never put
        // them back — an enriched copy of a DEGRADED analysis claimed to be
        // whole. Clone carries them.
        // Byte accounting for the RSS attribution (the clone + its source are
        // both live per worker for the build's duration): what one build holds.
        crate::util::ghost_stats::add_n(
            "overlay.clone_bytes",
            whole.heap_estimate().total() as u64,
        );
        let frame = crate::util::query_budget::open_frame();
        let mut copy: FileAnalysis = (*whole).clone();
        copy.enrich_types(Some(self));
        let arc = Arc::new(copy);
        // A spent budget stopped some query of the enrichment: the copy is
        // that query's path, neither kept nor remembered as a decline.
        if crate::util::query_budget::spent().is_some() {
            crate::util::ghost_stats::count("enriched_snapshot.budget_spent");
            return None;
        }
        let cost = frame.close({
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            ("enriched", path, key).hash(&mut h);
            h.finish()
        }, crate::util::query_budget::Walk::Whole);
        // Cycle-tainted: some dep declined mid-enrich (mutual imports), so
        // this copy baked a RAW view of that dep. Caching it would serve
        // the degraded answer until an unrelated surface change; serving
        // it unretained would let the witness seams mint fresh copies per
        // recursion level (unbounded). Answer None — cyclic files honestly
        // degrade to their raw bags, deterministically.
        let tainted = DECLINED.with(|c| c.get()) != declined_before;
        let bytes = arc.heap_estimate().total();
        // Past the byte cap the copy can't be RETAINED, and an unretained
        // copy must never leave this function: the seams' termination and
        // memo validity both key on overlay-held Arc identity. Giants and
        // cycle-tainted builds honestly answer unenriched — and the
        // decline is CACHED so repeat queries don't rebuild the copy just
        // to re-decline it.
        let stored: Option<Arc<FileAnalysis>> =
            if tainted || bytes > enriched_byte_cap { None } else { Some(arc) };
        // The cost graph is held by a decline too: its asker is charged it.
        let mut graph_seen = std::collections::HashSet::new();
        let cost_bytes =
            cost.as_ref().map_or(0, |n| crate::util::query_budget::CostNode::graph_bytes(n, |p| graph_seen.insert(p)));
        let entry_bytes = if stored.is_some() { bytes } else { 0 } + cost_bytes;
        self.enriched.insert(
            path.clone(),
            EnrichedEntry { key, analysis: stored.clone(), bytes: entry_bytes, cost },
        );
        {
            let mut order = self.enriched_order.lock().unwrap();
            order.retain(|p| p != path);
            order.push_back(path.clone());
            let total_bytes = |order: &std::collections::VecDeque<crate::util::canonical_path::CanonicalPath>| {
                order
                    .iter()
                    .filter_map(|p| self.enriched.get(p))
                    .map(|e| e.bytes)
                    .sum::<usize>()
            };
            while order.len() > 1
                && (order.len() > enriched_cap || total_bytes(&order) > enriched_byte_cap)
            {
                if let Some(evictee) = order.pop_front() {
                    self.enriched.remove(&evictee);
                    if let Some(g) = &self.enriched_ghost {
                        g.on_evict(&evictee.to_string_lossy());
                    }
                }
            }
            if let Some(g) = &self.enriched_ghost {
                g.set_usage(total_bytes(&order) as u64, order.len() as u64);
            }
        }
        stored
    }

    /// The overlay's validity key — it must cover EVERYTHING
    /// `enrich_imported_types_with_keys` reads, or a stale snapshot gets
    /// served silently. The read set and its key coverage:
    ///
    /// - the file's own analysis → the source Arc's identity (a body edit
    ///   keeps the span-free fingerprint still, but every re-registration
    ///   mints a new Arc);
    /// - the file's own surface fingerprint (defense in depth alongside
    ///   the Arc identity);
    /// - every TRANSITIVELY reachable provider (imports ∪ parents ∪
    ///   bridges, then THEIR deps — enrichment walks ancestor chains, so a
    ///   grandparent's contract change must move the key): its freshness
    ///   fingerprint when recorded, else the provider analysis's Arc
    ///   identity (the @INC tier has no surface records; re-resolution
    ///   mints a new Arc). Unresolved providers hash as a distinct
    ///   discriminant so their later appearance recomputes;
    /// - the loader-config shapes (a REVERSE edge: caller files feed the
    ///   shapes this file's enrichment bakes) — hashed wholesale, so any
    ///   shape change over-invalidates rather than under.
    ///
    /// Extending enrichment with a new cross-file read means extending
    /// this key.
    /// The additive validity epoch for the enrichment-key memo: three
    /// monotone counters covering `enrichment_key`'s full read set —
    /// `gen_counter` (registration gens; every registration front door and
    /// @INC resolve mints), the freshness write count (fingerprints +
    /// dep-name edges; every mutating record/remove funnels through
    /// `FreshnessIndex` itself), and `shape_bumps` (cache-slot swaps +
    /// loader-shape rewrites). All only increase, so the sum moves whenever
    /// any leg does. A new mutation path must move one of the three legs —
    /// prefer bumping at the owning choke point, never at call sites.
    pub(super) fn enrichment_epoch(&self) -> u64 {
        self.core.gen_counter.load(std::sync::atomic::Ordering::Relaxed)
            + self.core.shape_bumps.load(std::sync::atomic::Ordering::Relaxed)
            + self.core.freshness.write_count()
    }

    /// The needs solved so far under the epoch in force. A solve files its
    /// answers in the memo it was handed, so one the index moved under files
    /// them where nobody looks again.
    pub(crate) fn needs_memo(&self) -> Arc<crate::index::sub_needs::NeedsMemo> {
        let epoch = self.enrichment_epoch();
        {
            let held = self.needs_memo.read().unwrap_or_else(|e| e.into_inner());
            if held.0 == epoch {
                return held.1.clone();
            }
        }
        let mut held = self.needs_memo.write().unwrap_or_else(|e| e.into_inner());
        if held.0 != epoch {
            crate::util::ghost_stats::count("needs.memo_dropped");
            *held = (epoch, Default::default());
        }
        held.1.clone()
    }

    /// What the calls of `name` were found to pass, under the epoch in force.
    /// Kept for the names last asked about: a person reads one body at a time,
    /// asking of one parameter and then the next, and one question goes
    /// through no more subs than that.
    pub(crate) fn kept_calls(&self, name: &str) -> Arc<crate::model::file_analysis::KeptCalls> {
        const NAMES_KEPT: usize = 8;
        let epoch = self.enrichment_epoch();
        let mut held = self.kept_calls.lock().unwrap_or_else(|e| e.into_inner());
        if held.0 != epoch {
            *held = (epoch, Default::default());
        }
        let names = &mut held.1;
        let kept = match names.iter().position(|(n, _)| n == name) {
            Some(at) => names.remove(at),
            None => None,
        };
        let kept = match kept {
            Some(kept) => kept,
            None => (name.to_string(), Default::default()),
        };
        names.push_front(kept.clone());
        names.truncate(NAMES_KEPT);
        kept.1
    }

    /// What `module` exports, behind the same epoch memo and the same
    /// read-before, check-after order as `enrichment_key_memoized`.
    pub(super) fn exports_memoized(&self, module: &str) -> Option<Arc<crate::model::file_analysis::ModuleExports>> {
        use crate::model::file_analysis::ModuleExports;
        let epoch = self.enrichment_epoch();
        if let Some(held) = self.exports_memo.get(module).filter(|m| m.0 == epoch) {
            return held.1.clone();
        }
        let files = self.visible_def_candidates(module, Acquire::Land);
        crate::util::ghost_stats::count("exports_of.read");
        let exports = (!files.is_empty()).then(|| Arc::new(ModuleExports::of(module, &files, self)));
        if self.enrichment_epoch() == epoch {
            self.exports_memo.insert(module.to_string(), (epoch, exports.clone()));
        }
        exports
    }

    /// `enrichment_key` behind the epoch memo, optimistic-read validated.
    ///
    /// ORDERING IS LOAD-BEARING: the epoch is read BEFORE the walk and
    /// re-read AFTER; the memo stores only when the two match. A key walk
    /// that raced a mutation reads a mix of old and new state — storing it
    /// under the post-mutation epoch would serve the torn key to every
    /// later consult until the NEXT unrelated write (a cached wrong value,
    /// amplified), where pre-memo a torn walk died after one use. The
    /// validated store keeps the memo's guarantee exactly the pre-memo one:
    /// a racing consult may answer from mixed state once, and the next
    /// consult recomputes.
    pub(super) fn enrichment_key_memoized(&self, cached: &Arc<CachedModule>) -> u64 {
        let epoch = self.enrichment_epoch();
        if let Some(m) = self.enrichment_key_memo.get(&cached.path) {
            if m.0 == epoch {
                crate::util::ghost_stats::count("enrichment_key.memo_hit");
                return m.1;
            }
        }
        let key = crate::util::ghost_stats::timed("enrichment_key.compute", || {
            self.enrichment_key(cached, epoch)
        });
        if self.enrichment_epoch() == epoch {
            // One overwritten-in-place entry per consulted path: bounded by
            // the number of registered files (~100 bytes each), never a
            // per-consult append.
            self.enrichment_key_memo.insert(cached.path.clone(), (epoch, key));
        }
        key
    }

    /// One walked name's share of the BRIDGE and PROVIDER relations, onto
    /// the key. Enrichment reads both outside the dep-name closure — the
    /// stamp's bridged arm freezes a bridging module's identity into the
    /// overlay's `MethodTarget`s, and the typeglob last resort consults the
    /// provider bucket — but their MEMBERS are not candidates of any walked
    /// name, so membership and (for bridges, whose content is frozen) each
    /// member's candidates' registration generations must ride the key or a
    /// plugin edit leaves every consumer's overlay validating stale.
    fn hash_relations_for(&self, name: &str, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        let mut bridge_members = self.modules_bridging_to(name);
        bridge_members.sort_unstable();
        for m in &bridge_members {
            m.hash(h);
            for cm in crate::model::file_analysis::CrossFileLookup::def_candidates(self, m, Acquire::Held) {
                self.registration_gen_of(&cm.path).hash(h);
            }
        }
        // Providers: membership only. The bucket's members are the files
        // declaring content FOR the name, and the typeglob consult re-reads
        // them per query — the overlay freezes only which module answered,
        // which membership covers.
        let mut providers = self.modules_providing_package(name);
        providers.sort_unstable();
        for m in &providers {
            m.hash(h);
        }
    }

    /// The files that extend `class`: a call on a class's own receiver runs
    /// their overrides, so whoever reads the class reads them.
    fn push_children(&self, class: &str, into: &mut Vec<String>) {
        if let Some(children) = self.core.edges.children.get(class) {
            into.extend(children.iter().cloned());
        }
    }

    /// What the name `dep` puts on the key of every file whose walk reaches
    /// it, and whom the walk reaches through it. Kept for the epoch, as the
    /// key is and under its rule (`enrichment_key_memoized`): the walks of a
    /// project's files reach mostly the same names.
    fn key_share(&self, dep: &str, epoch: u64) -> Arc<super::KeyShare> {
        if let Some(kept) = self.key_shares.get(dep) {
            if kept.epoch == epoch {
                return kept.clone();
            }
        }
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut reads: Vec<String> = Vec::new();
        dep.hash(&mut h);
        self.hash_relations_for(dep, &mut h);
        self.push_children(dep, &mut reads);
        // EVERY candidate file of the dep rides the key — a losing
        // file's re-registration must move consumers' keys too
        // (over-invalidation, never staleness).
        // Held: the key describes the index as it stands. A name
        // that lands later moves the key (absent hashes apart from
        // any candidate), so the overlay re-enriches then; acquiring
        // here would land every dependency's dependencies.
        let cands = crate::model::file_analysis::CrossFileLookup::def_candidates(self, dep, Acquire::Held);
        if cands.is_empty() {
            0u8.hash(&mut h);
        }
        for cm in &cands {
            // Generation ALWAYS on the key, fingerprint too when
            // recorded: enrichment's ctx-ful passes bake
            // BODY-dependent provider facts the span-free
            // fingerprint deliberately ignores, so a provider
            // re-registration must move every consumer's key.
            self.registration_gen_of(&cm.path).hash(&mut h);
            match self.core.freshness.fingerprint_of(&cm.path) {
                Some(fp) => {
                    1u8.hash(&mut h);
                    fp.hash(&mut h);
                }
                // A copy with no record (one that landed already stripped):
                // its registration generation already rode the key above — a
                // re-landing bumps it.
                None => 2u8.hash(&mut h),
            }
        }
        reads.sort_unstable();
        reads.dedup();
        let files = cands.iter().map(|cm| cm.path.clone()).collect();
        let share = Arc::new(super::KeyShare { epoch, hash: h.finish(), reads: reads.into(), files });
        if self.enrichment_epoch() == epoch {
            self.key_shares.insert(dep.to_string(), share.clone());
        }
        share
    }

    /// The names the file at `path` reads across files: what its record says,
    /// or its parents where it has none.
    fn for_each_file_read(&self, path: &crate::util::canonical_path::CanonicalPath, mut f: impl FnMut(&str)) {
        if self.core.freshness.fingerprint_of(path).is_some() {
            self.core.freshness.for_each_dep_name(path, f);
        } else if let Some(cached) = self.core.all_files.get(path).map(|c| Arc::clone(&c)) {
            for (_pkg, parents) in cached.analysis.package_parent_edges() {
                parents.iter().for_each(|p| f(p));
            }
        }
    }

    fn enrichment_key(&self, cached: &Arc<CachedModule>, epoch: u64) -> u64 {
        crate::util::ghost_stats::count("enrichment_key");
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.registration_gen_of(&cached.path).hash(&mut h);
        self.core.freshness.fingerprint_of(&cached.path).unwrap_or(0).hash(&mut h);
        // The file's OWN packages are bridge targets too (helpers bridged to
        // a controller's class) and are not in its dep-name closure. Read
        // the REGISTRATION names (path-keyed, survives symbol eviction; a
        // bare `package Foo;` mints no PackageFacts entry, so the facts
        // table under-enumerates), falling back to the Package/Class
        // symbols for unregistered copies.
        let mut own: Vec<String> = self
            .core
            .records
            .with_names(&cached.path, |names| names.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_else(|| {
                crate::index::module_index::package_names(&cached.analysis)
                    .into_iter()
                    .map(|(n, _)| n)
                    .collect()
            });
        own.sort_unstable();
        own.dedup();
        for pkg in &own {
            self.hash_relations_for(pkg, &mut h);
        }
        let mut seen: std::collections::HashSet<String> = Default::default();
        let mut read: std::collections::HashSet<crate::util::canonical_path::CanonicalPath> = Default::default();
        read.insert(cached.path.clone());
        let mut frontier: Vec<String> = Vec::new();
        self.core.freshness.for_each_dep_name(&cached.path, |n| frontier.push(n.to_string()));
        for pkg in &own {
            self.push_children(pkg, &mut frontier);
        }
        frontier.sort_unstable();
        frontier.dedup();
        let mut names_read = 0u64;
        // Same bound as `resolve_method_in_ancestors` — enrichment's own
        // walks stop there too.
        for _depth in 0..20 {
            if frontier.is_empty() {
                break;
            }
            let mut next: Vec<String> = Vec::new();
            for dep in frontier {
                if !seen.insert(dep.clone()) {
                    continue;
                }
                let share = self.key_share(&dep, epoch);
                share.hash.hash(&mut h);
                names_read += share.reads.len() as u64;
                next.extend(share.reads.iter().filter(|n| !seen.contains(*n)).cloned());
                for file in share.files.iter() {
                    if !read.contains(file) {
                        read.insert(file.clone());
                        self.for_each_file_read(file, |n| {
                            names_read += 1;
                            if !seen.contains(n) {
                                next.push(n.to_string());
                            }
                        });
                    }
                }
            }
            next.sort_unstable();
            next.dedup();
            frontier = next;
        }
        crate::util::ghost_stats::count_by("enrichment_key.names_read", names_read);
        // Every loader's settled loads are read with this index, so each
        // contributor's registration generation moves the key.
        let mut loaders: Vec<_> = self.core.load_contributors.iter().map(|e| e.key().clone()).collect();
        loaders.sort();
        for path in loaders {
            path.hash(&mut h);
            self.registration_gen_of(&path).hash(&mut h);
        }
        h.finish()
    }

    /// Who a `Changed` verdict on `path` makes stale: the transitive
    /// consumers of its last-recorded surface, and the packages it fills.
    pub fn stale_after(&self, path: &std::path::Path) -> Stale {
        use crate::util::canonical_path::CanonicalPath;
        let canon = CanonicalPath::resolve(path);
        let freshness = &self.core.freshness;
        let consumers = freshness.dirty_consumers(canon.as_path());
        let packages = consumers.iter().map(|p| p.as_path()).chain([canon.as_path()]).flat_map(|p| freshness.filled_by(p));
        // Whose `main` a file shares is the load graph's to say.
        let packages = packages.filter(|p| p != crate::model::conventions::PERL_ROOT_PACKAGE).collect();
        Stale { dependents: consumers.into_iter().map(CanonicalPath::from_stored).collect(), changed: [canon].into(), packages, saved: true }
    }

    fn runs_with_any(&self, file: &crate::util::canonical_path::CanonicalPath, others: &std::collections::HashSet<crate::util::canonical_path::CanonicalPath>) -> bool {
        self.core.all_files.runs_with_any(file, others, |p| self.is_project_file(p), &self.load_roots())
    }

    /// Whether `file` may answer differently after `stale`. Asked for the
    /// files whose answers are on screen, so the files that share a package
    /// with a changed one are never listed: `main` is every script.
    pub fn is_stale(&self, file: &crate::util::canonical_path::CanonicalPath, stale: &Stale) -> bool {
        if stale.changed.contains(file) {
            return false;
        }
        let fills = || self.core.freshness.filled_by(file.as_path()).iter().any(|p| stale.packages.contains(p));
        stale.dependents.contains(file) || fills() || self.runs_with_any(file, &stale.changed) || self.runs_with_any(file, &stale.dependents)
    }

    /// The pre-strip half of workspace registration: extract every declared
    /// package name and record the indexable-name list from the WHOLE
    /// analysis (a stripped copy's `symbols` is empty, so the later feeds
    /// replay this record). The candidate tables, edge feeds, and cache
    /// winner are all rebuilt by the residency half — on the deferred lane
    /// that is AFTER the blob commits, so an evicted copy is never
    /// name-reachable before it can rehydrate.
    pub(crate) fn workspace_feed_prestrip(
        &self,
        path: &std::path::Path,
        fa: &FileAnalysis,
        surface: &crate::model::surface::Surface,
    ) -> Vec<crate::model::file_analysis::FiledName> {
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path).into_path_buf();
        self.core.edges.record_names(&canon, fa, surface);
        package_names(fa)
    }

    /// The residency half: the path-keyed registry + the cache slot. For a
    /// STRIPPED copy this must run only after its blob+rows are COMMITTED —
    /// an evicted copy registered before its persistence exists rehydrates
    /// to nothing and answers wrong-empty instead of "not yet indexed".
    /// Consumes a workspace token (minted only via `workspace_parts`
    /// in this module) — the same construct-is-proof discipline as
    /// `register_symbols_inner`. Surface recording is the caller's separate
    /// concern; the token's `surface` is dropped here.
    pub(crate) fn register_workspace_residency(
        &self,
        path: std::path::PathBuf,
        parts: WorkspaceRegistrationParts,
    ) {
        let _one = self.core.registering.lock().unwrap_or_else(|e| e.into_inner());
        self.register_parts(crate::util::canonical_path::CanonicalPath::resolve(path), parts, load_graph::HeldFiles::insert);
    }

    /// Register `whole`, a project file read again with other prototypes, in
    /// place of the copy held (`IndexCore::replacing`).
    pub(crate) fn replace_reading(
        &self,
        path: &crate::util::canonical_path::CanonicalPath,
        whole: FileAnalysis,
        level: crate::model::file_analysis::Residency,
        surface: crate::model::surface::Surface,
    ) {
        self.record_workspace_projections(path, &whole);
        let mut parts = self.workspace_parts(path, whole, level, surface);
        parts.record_surface(self, path);
        self.invalidate_derived_copies(path);
        self.register_parts(path.clone(), parts, load_graph::HeldFiles::replace_reading);
    }

    fn register_parts(
        &self,
        path: crate::util::canonical_path::CanonicalPath,
        parts: WorkspaceRegistrationParts,
        put: fn(&load_graph::HeldFiles, Arc<CachedModule>, crate::model::file_analysis::FileRole),
    ) {
        let WorkspaceRegistrationParts { arc, names, surface: _ } = parts;
        self.bump_registration_gen(&path);
        let cached = Arc::new(CachedModule::new(path, arc));
        let prev = self.core.claim_for_workspace(&cached.path, &cached.analysis, names.clone());
        put(&self.core.all_files, cached.clone(), crate::model::file_analysis::FileRole::Workspace);
        self.adopt_workspace_candidate(cached, names, prev);
    }

    /// Registration-owned strip: feed the name/edge registrations from the
    /// WHOLE analysis, then evict the requested axes, then store the
    /// stripped arc — so a feed can never read an already-emptied `symbols`
    /// (the ordering bug a caller-side strip invites). Returns the stored
    /// arc for the caller's OpenDocs mirror. Synchronous-persistence
    /// callers only (the warm path — the blob already exists on disk);
    /// the bulk fresh path splits the halves around the writer's COMMIT.
    /// `surface` is the one the COLD lane recorded for this file: a warm
    /// caller's own analysis is bag-evicted, and `Surface::project` reads the
    /// bag (`docs/adr/storage-engine.md`).
    pub fn register_workspace_stripping(
        &self,
        path: std::path::PathBuf,
        fa: FileAnalysis,
        level: crate::model::file_analysis::Residency,
        surface: crate::model::surface::Surface,
    ) -> Arc<FileAnalysis> {
        let mut parts = self.workspace_parts(&path, fa, level, surface);
        parts.record_surface(self, &path);
        let arc = Arc::clone(parts.arc());
        self.register_workspace_residency(path, parts);
        arc
    }

    /// Remove a deleted workspace file's registrations — the path-keyed
    /// entry plus its name-keyed cache row and edges (a dead file must not
    /// stay a retrieval candidate or a phantom module).
    pub fn unregister_workspace_path(&self, path: &std::path::Path) {
        let _one = self.core.registering.lock().unwrap_or_else(|e| e.into_inner());
        // The name-keyed cache slot drops below without a gen mint.
        crate::util::ghost_stats::count("epoch.shape.unregister_workspace_path");
        self.core.note_shape_change();
        self.remove_surface(path);
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path);
        // A dependency at this path (a vendored tree under the root) leaves
        // through the tier's inverse, which owns its names.
        self.core.retire_dependency(&canon);
        let held = self.core.all_files.remove(&canon);
        self.core.edges.remove_path_record(canon.as_path());
        // A deleted file stops loading: it would otherwise keep typing
        // `$conf` in a plugin's `register`.
        self.core.forget_load_contributor(&canon);
        // `loaded_modules` deliberately has NO inverse: several files may load
        // one module, so dropping on one file's deletion would wrongly
        // un-suppress the entrypoint lint. Its reader is biased honest-quiet,
        // so never-remove is the safe direction there.
        let Some(names) = held.and_then(|(_, m)| self.core.release_from_workspace(&canon, &m.analysis.language)) else {
            return;
        };
        for (name, _) in &names {
            self.drop_workspace_candidate(name, &canon);
        }
    }

    #[cfg(test)]
    pub fn register_workspace_module(&self, path: std::path::PathBuf, analysis: Arc<FileAnalysis>) {
        // Loaded-module tracking feeds the entrypoint-scan lint and must
        // run BEFORE the packageless early-return: Mojolicious::Lite
        // scripts (no `package` decl) are exactly the entrypoints whose
        // `plugin 'X'` loads (via SyntheticUse imports) the lint needs
        // to see. Workspace scan re-runs every startup, so this set
        // needs no warm-rebuild feed.
        self.record_workspace_projections(&path, &analysis);
        self.register_workspace_resident(path, analysis);
    }

    /// Install the Slice-2 bag-rehydration LRU on an owned index before it
    /// is `Arc`-wrapped (tests).
    #[cfg(test)]
    pub fn with_bag_cache(
        self,
        cache: Arc<crate::index::pack_bag_cache::PackBagCache>,
    ) -> Self {
        self.set_bag_cache(cache);
        self
    }

    /// Post-`Arc` variant, set by whichever indexer owns the process
    /// language's DB (the workspace root for Perl, the pack indexer for a
    /// pack language). LAST root wins — a re-rooted session must not keep rehydrating from
    /// the first root's DB while the writers moved to the new one.
    pub fn set_bag_cache(&self, cache: Arc<crate::index::pack_bag_cache::PackBagCache>) {
        if let Ok(mut g) = self.core.bag_cache.write() {
            *g = Some(cache);
        }
    }

    fn bag_cache_ref(&self) -> Option<Arc<crate::index::pack_bag_cache::PackBagCache>> {
        self.core.bag_cache.read().ok().and_then(|g| g.clone())
    }

    /// Size this index's rehydration LRU for a batch sweep over the whole
    /// index (`cache_policy::sweep_bag_cache_cap` — the corpus IS the working
    /// set, so the cap follows the persisted source bytes). Monotone: never
    /// lowers the cap. Skipped when `PERL_LSP_BAG_CACHE_MB` pins it — that
    /// knob is the A/B lever and must win. Returns the cap in effect, in
    /// bytes, when a cache is installed. Opened only by `CorpusSweep`.
    pub(in crate::index) fn size_bag_cache_for_sweep(&self) -> Option<usize> {
        let cache = self.bag_cache_ref()?;
        if crate::util::settings::Cap::BagCache.is_pinned() {
            return Some(cache.cap_bytes());
        }
        let source_bytes = self
            .with_rows_conn(crate::index::module_cache::persisted_source_bytes)
            .unwrap_or(0);
        let cap = crate::index::cache_policy::sweep_bag_cache_cap(source_bytes, cache.cap_bytes());
        Some(cache.raise_cap(cap))
    }

    /// Where this index keeps its files' stored rows, once its store is known.
    pub fn set_stored_rows(&self, rows: crate::index::stored_rows::StoredRows) {
        *self.core.stored_rows.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(rows);
    }

    /// The row lane. Every tier keeps rows: a row is stamped with its
    /// file's sealed bag (`FileAnalysis::equations_stamp`), which any edit
    /// to the file moves.
    pub(super) fn stored_rows(&self) -> Arc<crate::index::stored_rows::StoredRows> {
        Arc::clone(&self.core.stored_rows.read().unwrap_or_else(|e| e.into_inner()))
    }

    /// Install the relational ref index's read-connection opener (once).
    /// Callable post-`Arc` (interior `OnceLock`) because the index is shared
    /// before the workspace root — and therefore the cache path — is known.
    pub fn set_ref_rows_opener(
        &self,
        opener: Arc<dyn Fn() -> Option<rusqlite::Connection> + Send + Sync>,
    ) {
        if let Ok(mut g) = self.ref_rows_opener.write() {
            *g = Some(opener);
        }
        // The retained conn belongs to the previous opener's DB.
        self.ref_rows_conn.reset();
    }

    /// Drop `path`'s rehydrated analysis from this index's LRU (a
    /// changed/saved file's copy is stale).
    /// Drop every resident copy DERIVED from a path's blob. The store-side
    /// twin is `module_cache::invalidate_generation`; a stored system needs
    /// neither, since it is read against its file's stamp.
    pub fn invalidate_derived_copies(&self, path: &std::path::Path) {
        if let Some(bc) = self.bag_cache_ref() {
            bc.invalidate(path);
        }
    }

    /// Rehydrate `cached`'s whole persisted analysis through this index's
    /// LRU, degrading to the (evicted) resident copy on a miss rather than
    /// fabricating — the caller's query then answers as it would for a
    /// genuinely fact-less file. One body serves `bag_present` and
    /// `whole_present`: the miss policy and LRU selection must never diverge
    /// between the type path and the reference path.
    ///
    /// A miss here is ALWAYS an invariant break in-session: eviction is
    /// licensed only by a committed blob (persist-first), so an evicted
    /// registered copy that can't rehydrate means the blob vanished under
    /// us (a second writer's generation clobber, an external cache clear)
    /// or was never readable. Degrading keeps the server useful; the
    /// counter + strict mode keep it HONEST — under
    /// `PERL_LSP_STRICT_RESIDENCY=1` (the gold harness sets it) the miss
    /// panics so a run serving absence-as-answer fails loudly instead of
    /// scoring wrong results.
    pub(super) fn rehydrate_or_resident(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        self.rehydrate_axes_or_resident(cached, true)
    }

    /// The rows-axes twin: refs + symbols guaranteed, bag not promised —
    /// the LRU retains these entries bag-stripped so backward-walk traffic
    /// caches denser under the same cap. Same miss policy, same tripwire.
    pub(super) fn rehydrate_rows_or_resident(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        self.rehydrate_axes_or_resident(cached, false)
    }

    fn rehydrate_axes_or_resident(
        &self,
        cached: &Arc<CachedModule>,
        want_bag: bool,
    ) -> Arc<FileAnalysis> {
        let mut stage = "no bag cache installed on this index".to_string();
        if let Some(bc) = self.bag_cache_ref() {
            // Attribute this lookup to the file whose sweep asked for it, so
            // the repeat rate a per-sweep memo could actually serve is
            // measurable before one is written.
            crate::util::ghost_stats::SweepScope::note(&cached.path.to_string_lossy());
            // `PERL_LSP_REHYDRATE_TRACE=N`: dump the first N call stacks that
            // reach here. Three candidate callers were eliminated by counter
            // (diagnostics, the enrichment chase, the Member walk) and
            // none of them accounted for a 207k-call term, so stop guessing
            // and let the call name itself.
            {
                static TRACED: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let want = crate::util::settings::Instrument::RehydrateTrace.number().unwrap_or(0);
                // `_EVERY=N` samples every Nth call instead of the first N.
                // The first-N form is biased toward whatever runs early, which
                // is exactly wrong for attributing a remainder: the dominant
                // caller can saturate the sample before a second one starts.
                let every = crate::util::settings::Instrument::RehydrateTraceEvery.number().unwrap_or(0);
                let n = TRACED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if (every > 0 && n % every == 0) || (want > 0 && every == 0 && n < want)
                {
                    eprintln!(
                        "[rehydrate-trace] {:?}\n{}",
                        cached.path,
                        std::backtrace::Backtrace::force_capture()
                    );
                }
            }
            // Memo hit: the same path, at the same index shape, already
            // rehydrated inside this sweep.
            let stamp = self
                .core
                .shape_bumps
                .load(std::sync::atomic::Ordering::Relaxed);
            // The SHARED provider cache first, when a batch sweep opened it —
            // it subsumes the per-file memo (one decode per provider per
            // SWEEP, resident once, instead of once per consuming file's
            // worker-held map).
            let shared_active = {
                let guard = SWEEP_PROVIDERS.read().ok();
                match guard.as_ref().and_then(|g| g.as_ref()) {
                    Some(sp) => {
                        if sp.validate(stamp) {
                            if let Some(hit) = sp.get(&cached.path, want_bag) {
                                crate::util::ghost_stats::count("sweepprov.hit");
                                return hit;
                            }
                            crate::util::ghost_stats::count("sweepprov.miss");
                        }
                        true
                    }
                    None => false,
                }
            };
            let memoed = SWEEP_MEMO.with(|c| {
                let mut slot = c.borrow_mut();
                let memo = slot.as_mut()?;
                if memo.stamp != stamp {
                    memo.map.clear();
                    memo.stamp = stamp;
                    crate::util::ghost_stats::count("sweep.memo_invalidated");
                    return None;
                }
                // A whole copy answers a rows-axes ask too.
                let path = cached.path.to_path_buf();
                let whole = (!want_bag).then(|| memo.map.get(&(path.clone(), true)).cloned()).flatten();
                whole.or_else(|| memo.map.get(&(path, want_bag)).cloned())
            });
            let is_subject = SWEEP_MEMO.with(|c| {
                c.borrow().as_ref().is_some_and(|m| m.subject == cached.path.as_path())
            });
            if let Some(hit) = memoed {
                crate::util::ghost_stats::count("sweep.memo_hit");
                return hit;
            }
            crate::util::ghost_stats::count("sweep.memo_miss");
            if crate::util::ghost_stats::inside_ancestor_walk() {
                crate::util::ghost_stats::count("sweep.memo_miss.from_mroc");
            }
            let got = crate::util::ghost_stats::timed("rehydrate.loader", || {
                if is_subject {
                    bc.load_unretained(&cached.path, want_bag)
                } else if want_bag {
                    bc.bag_for_diag(&cached.path)
                } else {
                    bc.rows_for_diag(&cached.path)
                }
            });
            match got {
                Ok(full) => {
                    if shared_active && !is_subject {
                        // The shared cache subsumes the per-file memo (and
                        // its byte accounting — sweepprov's own counters
                        // carry the attribution when it is open).
                        if let Ok(guard) = SWEEP_PROVIDERS.read() {
                            if let Some(sp) = guard.as_ref() {
                                if sp.validate(stamp) {
                                    sp.insert(&cached.path, want_bag, &full);
                                }
                            }
                        }
                        return full;
                    }
                    SWEEP_MEMO.with(|c| {
                        if let Some(memo) = c.borrow_mut().as_mut() {
                            if memo.stamp == stamp {
                                // Byte accounting for the RSS attribution: the
                                // memo holds WHOLE decoded analyses for one
                                // file's entire sweep, per worker — on a
                                // wide-provider corpus that lifetime is the
                                // suspect holder. `bytes_inserted` bounds what
                                // a sweep cycles through; entries × giant
                                // sizes is what a peak reader compares RSS to.
                                let est = full.heap_estimate().total() as u64;
                                crate::util::ghost_stats::add_n(
                                    "sweep.memo_bytes_inserted",
                                    est,
                                );
                                memo.bytes += est;
                                // Max via summed deltas: the tag's TOTAL in the
                                // shutdown dump equals the largest single
                                // file's memo footprint across the run.
                                let prev = SWEEP_MEMO_PEAK
                                    .fetch_max(memo.bytes, std::sync::atomic::Ordering::Relaxed);
                                if memo.bytes > prev {
                                    crate::util::ghost_stats::add_n(
                                        "sweep.memo_peak_file_bytes",
                                        memo.bytes - prev,
                                    );
                                }
                                memo.map
                                    .insert((cached.path.to_path_buf(), want_bag), Arc::clone(&full));
                            }
                        }
                    });
                    return full;
                }
                // Discriminated cause (see `RehydrateMiss`) so the tripwire
                // below names the mechanism instead of shrugging.
                Err(miss) => stage = format!("loader miss: {miss}"),
            }
        }
        REHYDRATION_MISSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        log::error!(
            "rehydration miss for evicted copy {:?} ({stage}) — serving stripped \
             resident (references/types for this file are quietly incomplete this \
             session)",
            cached.path
        );
        if crate::index::module_resolver::strict_residency() {
            panic!(
                "PERL_LSP_STRICT_RESIDENCY: evicted copy {:?} failed to rehydrate \
                 ({stage}). Refusing to serve absence-as-answer.",
                cached.path
            );
        }
        cached.analysis.clone()
    }

    /// Does `m` declare a `Class`/type named `name`? Rank source for the
    /// cache-slot tie-break and the scoped/survivor re-picks. Reads the
    /// registration record first — the resident copy's `symbols` may be
    /// evicted — and falls back to the symbol scan for copies registered
    /// whole (recovery paths, tests).
    pub(super) fn module_defines_class(&self, m: &CachedModule, name: &str) -> bool {
        self.core.defines_class(m, name)
    }

    /// Run `f` against this index's retained read connection to the
    /// relational row store, opening (or re-opening, if the DB file was
    /// unlinked/recreated) through the installed opener. `None` when no
    /// opener is set (tests, no cache dir) or the open fails. One retained
    /// connection per index so the statement cache amortizes across queries.
    pub(super) fn with_rows_conn<R>(&self, f: impl FnOnce(&rusqlite::Connection) -> R) -> Option<R> {
        let opener = self.ref_rows_opener.read().ok().and_then(|g| g.clone())?;
        self.ref_rows_conn.with(|| opener(), f)
    }

    /// Rows-backed workspace/symbol scan over THIS index's store — the
    /// enumeration surface for symbol-evicted copies.
    pub fn sym_search(&self, query: &str) -> Vec<crate::index::module_cache::SymRowHit> {
        self.with_rows_conn(|conn| crate::index::module_cache::sym_rows_matching(conn, query))
            .unwrap_or_default()
    }

    /// The unused-exports view over THIS index's row store — exported syms
    /// with zero cross-file reference rows (`docs/adr/relational-ref-index.md`).
    /// `None` when the row store is unavailable (opener absent, cold cache);
    /// the caller degrades to the references projection.
    pub fn unused_exported_syms(&self) -> Option<Vec<crate::index::module_cache::DeadExportRow>> {
        self.with_rows_conn(crate::index::module_cache::unused_exported_syms)
    }

    /// The `--heatmap` pre-prune index: the DISTINCT ref-name-key set plus the
    /// shredded-path set (coverage witness). `None` when the row store is
    /// unavailable. The name set answers "could any file reference this name";
    /// the path set lets the caller verify the store actually covers the files
    /// its projection would scan before trusting an "absent ⇒ zero" verdict.
    pub fn ref_prune_index(
        &self,
    ) -> Option<(
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
    )> {
        self.with_rows_conn(|conn| {
            (
                crate::index::module_cache::names_with_ref_rows(conn),
                crate::index::module_cache::paths_with_ref_rows(conn),
            )
        })
    }

    /// Register a pack-language file's named top-level entities — classes
    /// AND free functions — by name, so cross-file member completion (`obj.`
    /// → the class's file) and function goto-def (`compute()` → the file that
    /// declares/defines it) both resolve. Last writer wins on a name
    /// collision; a function_definition registered after its prototype means
    /// goto-def lands on the body. Methods need no entry — they resolve
    /// through their class's file.
    pub fn register_symbols(&self, path: std::path::PathBuf, analysis: Arc<FileAnalysis>) {
        // Feed source and stored copy are the same whole analysis here;
        // indexers that strip go through `register_symbols_stripping`.
        // `whole` mints the deliberate whole-copy token (feed + surface off
        // the unstripped arc) — the only door that pins a resident analysis.
        let mut parts = PackRegistrationParts::whole(analysis);
        parts.record_surface(self, &path);
        self.register_symbols_inner(path, parts);
    }

    /// Registration-owned strip for the pack bulk index: collect the
    /// linkage-visible feed from the WHOLE analysis, evict the requested
    /// axes, then register the stripped arc — the feeds can never read an
    /// already-emptied `symbols`. Returns the stored arc (the worker sends
    /// it to the persist writer).
    /// The pack feed half, computed on the WHOLE analysis pre-strip: the
    /// linkage-visible (name, is-class) pairs plus the specialization
    /// edges, in the exact shape `register_symbols_inner` consumes.
    pub(crate) fn prepare_pack_feed(
        fa: &FileAnalysis,
    ) -> (Vec<crate::model::file_analysis::FiledName>, Vec<(String, String)>) {
        let feed = collect_linkage_feed(fa);
        let specs: Vec<(String, String)> =
            fa.pack.specializes.every().map(|(k, v)| (k.clone(), v.clone())).collect();
        (feed, specs)
    }

    /// The Perl-workspace twin of `pack_parts`: the name feed projects from
    /// the WHOLE analysis, THEN the requested axes evict, then the arc is
    /// minted. `register_workspace_stripping` and the fresh workspace worker
    /// both route here so the reads-whole-before-evict ordering has one
    /// speller per tier. `surface` is `fa`'s own: projecting it solves every
    /// key the file answers, so the encode that projected it hands it on.
    pub(crate) fn workspace_parts(
        &self,
        path: &std::path::Path,
        mut fa: FileAnalysis,
        level: crate::model::file_analysis::Residency,
        surface: crate::model::surface::Surface,
    ) -> WorkspaceRegistrationParts {
        let names = self.workspace_feed_prestrip(path, &fa, &surface);
        fa.evict_to(level);
        WorkspaceRegistrationParts { arc: Arc::new(fa), names, surface: Some(surface) }
    }

    /// The ONE speller of the pack strip ordering: feed + specs + surface
    /// project from the WHOLE analysis, THEN the requested axes evict, then
    /// the arc is minted. Every pack registration that strips (bulk warm,
    /// fresh worker, edit swap) routes here so the "reads-whole-before-
    /// evict" invariant can't drift between separately-spelled copies —
    /// and the stub encoder gets exactly the halves registration used.
    pub(crate) fn prepare_pack_parts(
        fa: FileAnalysis,
        level: crate::model::file_analysis::Residency,
    ) -> PackRegistrationParts {
        let surface = crate::model::surface::Surface::project(&fa);
        Self::pack_parts(fa, level, surface)
    }

    /// `prepare_pack_parts` with the file's surface in hand, as
    /// `workspace_parts` is.
    pub(crate) fn pack_parts(
        mut fa: FileAnalysis,
        level: crate::model::file_analysis::Residency,
        surface: crate::model::surface::Surface,
    ) -> PackRegistrationParts {
        let (feed, specs) = Self::prepare_pack_feed(&fa);
        fa.evict_to(level);
        PackRegistrationParts { arc: Arc::new(fa), feed, specs, surface: Some(surface) }
    }

    pub fn register_symbols_stripping(
        &self,
        path: std::path::PathBuf,
        fa: FileAnalysis,
        level: crate::model::file_analysis::Residency,
    ) -> Arc<FileAnalysis> {
        let mut parts = Self::prepare_pack_parts(fa, level);
        parts.record_surface(self, &path);
        let arc = Arc::clone(parts.arc());
        self.register_symbols_inner(path, parts);
        arc
    }

    /// Register a pack file from its token. Consuming the token IS the proof
    /// the caller went through a mint choke point (`prepare_pack_parts` /
    /// `whole` / `from_warm_stub`) — a loose resident arc can't reach here.
    /// Surface recording is the caller's separate concern (the deferred
    /// writer records pre-COMMIT; the token's `surface` is dropped here).
    pub(crate) fn register_symbols_inner(
        &self,
        path: std::path::PathBuf,
        parts: PackRegistrationParts,
    ) {
        let PackRegistrationParts { arc: analysis, feed, specs: specializes, surface: _ } = parts;
        let feed = &feed;
        let specializes = &specializes;
        let path = crate::util::canonical_path::CanonicalPath::resolve(path);
        self.bump_registration_gen(&path);
        let cached = Arc::new(CachedModule::new(path, analysis.clone()));
        // The registration record FIRST — before all_files/all_defs/cache
        // publish this (possibly symbol-stripped) copy: a concurrent
        // registration's tie-break consults the record via
        // `module_defines_class`, and the fallback symbol scan on a
        // stripped copy misjudges every Class as a value.
        self.core.claim_for_workspace(&cached.path, &analysis, feed.to_vec());
        // Unconditional: even a file declaring nothing registrable (an
        // include-only shim) must be reachable by whole-project sweeps.
        self.core.all_files.insert(cached.clone(), crate::model::file_analysis::FileRole::Workspace);
        for (name, table) in feed {
            let sym_name = name;
            let incoming_is_class = *table == Some(crate::model::file_analysis::NameTable::Class);
            self.core.workspace_modules.insert(sym_name.clone(), ());
            // Keep EVERY candidate for `name` (not just the winner below), so a
            // scoped query can pick the one reachable from its include closure.
            // Keyed by path: a re-registered file (edit, or prototype→definition)
            // REPLACES its own candidate so the scoped lookup never serves a
            // stale analysis, and duplicate paths never stack.
            {
                let mut v = self.core.all_defs.entry(sym_name.clone()).or_default();
                v.upsert(sym_name, cached.clone());
            }
            // A TYPE wins the cache slot over a callable/value of the same
            // name. C reuses names freely — a `#define OP(x)` macro in one
            // header (a Sub) vs the `OP` typedef in another (a Class). Member
            // completion + ancestor resolution key on the TYPE, so a Class
            // beats a Sub/value.
            //
            // When two WORKSPACE files define the SAME name at the SAME rank
            // (two files each declaring `class Box` — common with test
            // fixtures / vendored copies), the winner MUST NOT depend on the
            // parallel registration order, or `get_cached(name)` flips
            // per-process (the Rayon index registers in nondeterministic
            // order). Break the tie by the smallest canonical path — a
            // stable, order-independent choice.
            self.core.offer_slot(sym_name, &cached, |existing| {
                let existing_is_class = self.module_defines_class(existing, sym_name);
                match (incoming_is_class, existing_is_class) {
                    (true, false) => true,  // Class beats Sub/value
                    (false, true) => false, // Sub/value never beats a Class
                    // Same rank: deterministic by path.
                    _ => cached.path < existing.path,
                }
            });
        }
        // A use-map class answers under its leaf too, in the widening
        // relation only — no slot, no `all_defs` entry, so the leaf never
        // competes with a declaration of the identity.
        for leaf in super::widening_leaves(analysis.names(), feed) {
            let mut v = self.core.leaf_defs.entry(leaf.clone()).or_default();
            v.upsert(&leaf, cached.clone());
        }
        // Specialization, inverse-inheritance and include edges. They ride
        // every strip and the warm-stub skeleton, so fresh, warm and whole
        // registrations all publish them.
        self.core.publish_pack_edges(&cached.path, &analysis, specializes);
    }

    /// Remove a pack file's registrations: its `all_files` entry, its
    /// candidates in `all_defs`, and any global cache-slot wins — re-picking
    /// the winner among the remaining candidates with the SAME total order
    /// registration uses, so the slot never dangles on a deleted/edited file.
    /// The in-session inverse of `register_symbols` (deletes; and a changed
    /// file unregisters first so names its new version no longer defines
    /// don't linger).
    pub fn unregister_file(&self, path: &std::path::Path) {
        // Cache-slot re-picks below change `get_cached` answers without a
        // gen mint — the epoch must move or the enrichment-key memo lies.
        crate::util::ghost_stats::count("epoch.shape.unregister_file");
        self.core.note_shape_change();
        let canon = crate::util::canonical_path::CanonicalPath::resolve(path);
        let Some((_, old)) = self.core.all_files.remove(&canon) else {
            return;
        };
        // Symbols may be evicted on the resident copy, and rehydration
        // would fetch the WRONG generation after an edit persists — so the
        // inverse runs on the name list registration recorded, not on
        // `old.analysis.symbols`.
        let names = self.core.release_from_workspace(&canon, &old.analysis.language).unwrap_or_default();
        for leaf in super::widening_leaves(old.analysis.names(), &names) {
            if let Some(mut v) = self.core.leaf_defs.get_mut(&leaf) {
                v.remove_path(&leaf, &canon);
            }
            self.core.leaf_defs.remove_if(&leaf, |_, v| v.is_empty());
        }
        for (name, _) in &names {
            if let Some(mut v) = self.core.all_defs.get_mut(name) {
                v.remove_path(name, &canon);
            }
            self.core.all_defs.remove_if(name, |_, v| v.is_empty());
            let survivor = self
                .core
                .all_defs
                .get(name)
                .and_then(|v| best_candidate(&v.iter().collect::<Vec<_>>(), name, &|m, n| {
                    self.module_defines_class(m, n)
                }));
            // Only touch the cache slot if the departing file held it.
            let held = self
                .core
                .cache
                .get(name)
                .map(|e| matches!(e.value(), Some(c) if c.path == canon))
                .unwrap_or(false);
            if held {
                match survivor {
                    Some(cand) => {
                        self.core.set_slot(name, Some(cand));
                    }
                    None => {
                        self.core.clear_slot(name);
                    }
                }
            }
            if !self.core.all_defs.contains_key(name) {
                self.core.workspace_modules.remove(name);
            }
        }
    }

    /// Every file registered via `register_symbols` — the reverse-dependency
    /// sweep surface (a changed header's consumers are the registered files
    /// whose `include_closure` contains it).
    /// The residency tripwire's observable: fully-resident registered
    /// copies. After a bulk index with eviction on, every one of these must
    /// be accounted for by a deliberate whole-copy site (a degraded or
    /// unpersisted analysis) — an unexplained count means a
    /// registration path is silently pinning whole analyses (the RAM
    /// regression no functional test can see).
    pub fn count_fully_resident(&self) -> usize {
        let mut n = 0usize;
        self.for_each_registered_file(&mut |cm| {
            if cm.analysis.is_fully_resident() {
                n += 1;
            }
        });
        n
    }

    /// Every WORKSPACE-role registration — the project's own files. The one
    /// iterator the project-wide sweeps (diagnostics, heatmap, symbol rows,
    /// the include-closure consumer scan) share, so a file of another role
    /// in the path home is left out in one place.
    ///
    /// The callback runs on a snapshot, never under a shard guard: a read
    /// inside it may wait for a landing that writes the path home.
    pub fn for_each_registered_file(&self, f: &mut dyn FnMut(&Arc<CachedModule>)) {
        let files: Vec<Arc<CachedModule>> = self.core.all_files.iter()
            .filter(|entry| self.core.records.role_of(entry.key()) == Some(crate::model::file_analysis::FileRole::Workspace))
            .map(|entry| Arc::clone(entry.value()))
            .collect();
        for file in &files {
            f(file);
        }
    }

    pub fn registered_file_count(&self) -> usize {
        let mut n = 0usize;
        self.for_each_registered_file(&mut |_| n += 1);
        n
    }
}

/// One entry in the enrichment overlay.
pub(crate) struct EnrichedEntry {
    /// Fingerprint of the file plus its providers — the freshness half.
    pub key: u64,
    /// `None` = a remembered DECLINE (byte-cap giant / cycle-tainted) at this
    /// key: repeat queries skip the deep-copy until the key moves.
    pub analysis: Option<Arc<FileAnalysis>>,
    /// The copy's and the cost graph's: the graph keeps alive nodes of frames
    /// no memo stored, so it is this entry's to count.
    pub bytes: usize,
    /// What building it cost the query that built it (`util::query_budget`).
    pub cost: crate::util::query_budget::Charge,
}

#[cfg(test)]
mod sweep_answers_tests {
    use super::*;
    use crate::model::witnesses::{Binders, ConsultVerdictKey, ReducedValue, ReducerQuery, WitnessAttachment};

    fn store(cap: usize) -> SweepAnswers {
        SweepAnswers {
            stamp: std::sync::atomic::AtomicU64::new(0),
            map: DashMap::new(),
            nodes: dashmap::DashSet::new(),
            bytes: std::sync::atomic::AtomicUsize::new(0),
            cap,
        }
    }

    /// A verdict's cost graph is the store's to count, each node once, and
    /// past its cap the store keeps no more verdicts.
    #[test]
    fn the_sweep_store_counts_cost_graphs_and_stops_at_its_cap() {
        use crate::util::query_budget as qb;
        let (child, parent) = {
            let _q = qb::enter();
            let p = qb::open_frame();
            let c = qb::open_frame();
            qb::charge_work(1);
            let child = c.close(1, crate::util::query_budget::Walk::Whole).expect("metered");
            (child, p.close(2, crate::util::query_budget::Walk::Whole).expect("metered"))
        };
        let key = |m: &str| ConsultVerdictKey::of(&ReducerQuery::new(&WitnessAttachment::returns_of("C".to_string(), m.to_string()), None));
        let path = std::path::Path::new("/x.pm");
        let sa = store(usize::MAX);
        assert!(sa.insert(path, &key("a"), &ReducedValue::None, Binders::NONE, None));
        let bare = sa.bytes.load(std::sync::atomic::Ordering::Relaxed);
        assert!(sa.insert(path, &key("b"), &ReducedValue::None, Binders::NONE, Some(Arc::clone(&parent))));
        let with_graph = sa.bytes.load(std::sync::atomic::Ordering::Relaxed) - bare;
        assert!(with_graph >= bare + parent.heap_bytes() + child.heap_bytes(), "the graph beneath the verdict is counted");
        assert!(sa.insert(path, &key("c"), &ReducedValue::None, Binders::NONE, Some(Arc::clone(&child))));
        let shared = sa.bytes.load(std::sync::atomic::Ordering::Relaxed) - bare - with_graph;
        assert_eq!(shared, bare, "a node another verdict reached is not counted again");

        let full = store(1);
        assert!(full.insert(path, &key("a"), &ReducedValue::None, Binders::NONE, None));
        assert!(!full.insert(path, &key("b"), &ReducedValue::None, Binders::NONE, None), "past the cap nothing more is kept");
        assert!(full.get(path, &key("b")).is_none());
    }
}
