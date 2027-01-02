//! Module index: public API for cross-file Perl module intelligence.
//!
//! Wraps a concurrent cache (`DashMap`) backed by a background resolver thread.
//! Async LSP handlers only read from the cache (zero I/O). The resolver thread
//! handles @INC discovery, in-process parsing, SQLite persistence, and cpanfile
//! pre-scanning.
//!
//! The cache stores the full `FileAnalysis` (not a lossy summary), so
//! cross-file refs, type constraints, and framework context
//! all survive the module boundary.
//!
//! See also:
//! - `module_resolver/` — resolver thread, in-process parsing
//! - `module_cache/` — SQLite persistence (schema v9, bincode+zstd blobs)
//! - `cpanfile.rs` — cpanfile parsing

#[cfg(test)]
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use dashmap::DashMap;
use tower_lsp::Client;

use crate::model::file_analysis::{CrossFileLookup, FileAnalysis, NameTable, SymKind};
#[cfg(test)]
use crate::model::file_analysis::InferredType;
use crate::index::module_resolver;

// ---- Public types ----

// `CachedModule` / `SubInfo` are pure views over `FileAnalysis` and live
// there (the index depends on the model, not vice versa); re-exported so
// index consumers keep one import site.
pub use crate::model::file_analysis::{CachedModule, SubInfo};

/// Rehydration misses on evicted copies this process served degraded
/// (`rehydrate_or_resident`'s invariant-break arm). Process-global: the
/// residency story spans every tier, and the flake
/// this polices ("inputs vanished" cold runs) is a per-process verdict.
static REHYDRATION_MISSES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// How many evicted copies failed to rehydrate this process (each was
/// served as a stripped resident — quietly incomplete answers). Zero in a
/// healthy session; the strict gate (`PERL_LSP_STRICT_RESIDENCY`) panics
/// at the first miss instead of counting. Observability hook read by the
/// residency tests; production reacts via the strict gate, not this reader.
#[cfg(test)]
pub fn rehydration_miss_count() -> usize {
    REHYDRATION_MISSES.load(std::sync::atomic::Ordering::Relaxed)
}

/// The linkage-visible feed a registration extracts from a WHOLE analysis:
/// (name, declares-a-Class) per visible symbol. Collected before any strip
/// so the feeds and tie-breaks never read an emptied `symbols`.
pub(crate) fn collect_linkage_feed(analysis: &FileAnalysis) -> Vec<crate::model::file_analysis::FiledName> {
    let mut index: std::collections::HashMap<std::borrow::Cow<'_, str>, usize> = std::collections::HashMap::new();
    let mut feed: Vec<crate::model::file_analysis::FiledName> = Vec::new();
    for sym in analysis.symbols().every() {
        // The C-linkage surface (`FileAnalysis::is_linkage_visible`) —
        // the same predicate completion gathering uses, so every name
        // registered here is also offerable and vice versa, but for a
        // method only the engine names.
        if !analysis.is_filed_by_name(sym) {
            continue;
        }
        let table = NameTable::of(sym);
        // The key another file names it by: a namespaced function's
        // identity, never its bare leaf (`linkage_identity`).
        let key = analysis.linkage_identity(sym);
        match index.get(key.as_ref()) {
            // A file declaring both a value AND a Class under one name
            // ranks as a Class.
            Some(&i) if table == Some(NameTable::Class) => feed[i].1 = table,
            Some(&i) => feed[i].1 = feed[i].1.or(table),
            None => {
                feed.push((key.to_string(), table));
                index.insert(key, feed.len() - 1);
            }
        }
    }
    // Class rank is visibility-INDEPENDENT (the old occupant scan matched
    // any Class symbol): a non-linkage-visible Class sharing a visible
    // value's name still ranks the file as declaring that Class.
    for sym in analysis.symbols().every() {
        if matches!(sym.kind, SymKind::Class) {
            if let Some(&i) = index.get(sym.name.as_str()) {
                feed[i].1 = Some(NameTable::Class);
            }
        }
    }
    feed
}

/// The leaves a registration files a feed's identities under for widening
/// (`IndexCore::leaf_defs`): each class or namespaced function identity's
/// leaf, keyed the way the row store keys it (`name_match_key`), where it
/// differs from the identity. Empty for a language whose spellings are
/// identities as written, which never widens.
fn widening_leaves(names: &crate::model::file_analysis::NameSpellings, feed: &[crate::model::file_analysis::FiledName]) -> Vec<String> {
    if names.use_map_sep().is_none() {
        return Vec::new();
    }
    let mut leaves: Vec<String> = feed
        .iter()
        .filter_map(|(name, _)| {
            let leaf = crate::model::file_analysis::name_match_key(name, names);
            (leaf != *name).then_some(leaf)
        })
        .collect();
    leaves.sort();
    leaves.dedup();
    leaves
}

/// Pick the winner among same-name candidates by the SAME total order
/// `register_symbols` uses for the global cache slot: a TYPE (Class) beats a
/// Sub/value, then the smallest canonical path breaks the tie (order-independent
/// — no reliance on registration order). Factored so the scoped lookup and the
/// registration winner agree by construction.
fn best_candidate<'c>(
    cands: &[&'c Arc<CachedModule>],
    name: &str,
    defines_class: &dyn Fn(&CachedModule, &str) -> bool,
) -> Option<Arc<CachedModule>> {
    cands
        .iter()
        .copied()
        .max_by(|a, b| {
            let (ac, bc) = (defines_class(a, name), defines_class(b, name));
            // Class beats non-class; then SMALLER path wins (reverse for max_by).
            ac.cmp(&bc).then_with(|| b.path.cmp(&a.path))
        })
        .cloned()
}

// ---- Internal sync primitives (pub(crate) for resolver thread) ----

/// What the resolver thread has been asked and not yet taken, plus the
/// state "is it idle" reads. Every asker queues here, and the memo
/// (`IndexCore::asked`) — not a queue position — says what is settled.
pub(crate) struct ResolveQueue {
    pub pending: Mutex<Asks>,
    pub condvar: Condvar,
    /// A new map was published: the thread re-asks its memo against it and
    /// sweeps what the new map no longer places. A flag, so the drain hands
    /// back an empty batch when nothing else is queued.
    pub map_moved: std::sync::atomic::AtomicBool,
    /// A manifest the map was read from moved: the thread re-reads the map.
    pub map_inputs_moved: std::sync::atomic::AtomicBool,
    /// A batch is out of the queue and not yet landed. Set under `pending`
    /// as the batch is taken, so "queue empty and not busy" is never true
    /// while an ask is in flight.
    pub busy: std::sync::atomic::AtomicBool,
    /// The thread has read its map and run the store's gates; before that
    /// an empty queue is not idle.
    pub started: std::sync::atomic::AtomicBool,
    /// The files prototypes make the thread read again, once nothing is asked.
    pub rereads: rereads::Rereads,
    /// A resolver thread serves this queue. Without one nothing would ever
    /// drain it, so `wait_idle` has nothing to wait for.
    pub served: std::sync::atomic::AtomicBool,
}

/// The asks the thread has not taken. A reader is blocked on each `waited`
/// one, and one queued behind the read-ahead would hold that reader for the
/// whole backlog, so the two are taken apart (`Prepared::next` orders them).
#[derive(Default)]
pub(crate) struct Asks {
    /// What a reader is blocked on, in the order the readers came.
    waited: std::collections::VecDeque<crate::build::dependency_map::Ask>,
    /// Everything else: read before a reader needs it.
    ahead: Vec<crate::build::dependency_map::Ask>,
}

impl Asks {
    pub(crate) fn is_empty(&self) -> bool {
        self.waited.is_empty() && self.ahead.is_empty()
    }

    /// The read-ahead, to be landed as one batch. What is waited for stays:
    /// whichever batch is under way takes it as it comes.
    pub(crate) fn take_batch(&mut self) -> Vec<crate::build::dependency_map::Ask> {
        std::mem::take(&mut self.ahead)
    }
}

impl ResolveQueue {
    /// `has_prototypes`: whether the served language's calls read by them.
    pub(crate) fn new(has_prototypes: bool) -> Self {
        ResolveQueue {
            rereads: rereads::Rereads::new(has_prototypes),
            pending: Default::default(),
            condvar: Condvar::new(),
            map_moved: Default::default(),
            map_inputs_moved: Default::default(),
            busy: Default::default(),
            started: Default::default(),
            served: Default::default(),
        }
    }

    /// Queue `asks` and wake the drain. The notify is taken under `pending`
    /// — the mutex the drain parks on — so it cannot fall between the
    /// drain's checks and its park.
    pub(crate) fn ask(&self, asks: impl IntoIterator<Item = crate::build::dependency_map::Ask>) {
        let mut pending = self.pending.lock().unwrap();
        for a in asks {
            if !pending.ahead.contains(&a) && !pending.waited.contains(&a) {
                pending.ahead.push(a);
            }
        }
        self.condvar.notify_one();
    }

    /// Queue what the calling reader is about to block on.
    pub(crate) fn ask_and_wait(&self, ask: crate::build::dependency_map::Ask) {
        let mut pending = self.pending.lock().unwrap();
        pending.ahead.retain(|a| a != &ask);
        if !pending.waited.contains(&ask) {
            pending.waited.push_back(ask);
        }
        self.condvar.notify_one();
    }

    /// What readers have come to be blocked on since the last call.
    pub(crate) fn waited(&self) -> std::collections::VecDeque<crate::build::dependency_map::Ask> {
        std::mem::take(&mut self.pending.lock().unwrap().waited)
    }

    /// The copy of a held file at `path` was replaced, or removed (`gone`).
    pub(crate) fn file_moved(&self, path: &crate::util::canonical_path::CanonicalPath, gone: bool) {
        if self.rereads.note(path, gone) {
            self.wake();
        }
    }

    /// Hold off reading files again until the walk that takes this is over.
    pub(crate) fn walking(self: &Arc<Self>) -> Walking {
        self.rereads.walk_started();
        Walking(Arc::clone(self))
    }

    /// Wake the drain for a flag set outside `pending`.
    pub(crate) fn wake(&self) {
        let _pending = self.pending.lock().unwrap();
        self.condvar.notify_one();
    }
}

/// A bulk walk under way (`ResolveQueue::walking`).
pub(crate) struct Walking(Arc<ResolveQueue>);

impl Drop for Walking {
    fn drop(&mut self) {
        self.0.rereads.walk_ended();
        self.0.wake();
    }
}

/// Signaled after each module is resolved.
pub(crate) struct ResolveNotify {
    pub mu: Mutex<()>,
    pub cv: Condvar,
}

/// Channel for workspace root from initialize() → resolver thread.
pub(crate) struct WorkspaceRootChannel {
    pub root: Mutex<Option<Option<crate::util::canonical_path::WorkspaceRoot>>>,
    pub condvar: Condvar,
}

mod parts;
pub use parts::*;

mod index_core;
pub(crate) use index_core::{FrontDoor, IndexCore, Outcome, Surfaces, ON_RESOLVER};
#[cfg(test)]
pub(crate) use index_core::{load_kept_map, read_and_keep};
#[cfg(test)]
pub(crate) use index_core::strip_import_copy_one;

mod file_records;
mod known_roots;
mod package_fill;
pub(crate) mod rereads;
mod shared_imports;
pub(crate) mod joined_packages;
mod sure_loads;
mod load_graph;
#[cfg(test)]
mod stale_tests;
#[cfg(test)]
mod openers_tests;
pub(crate) use file_records::{FileRecords, PlacedAs};
mod gated_views;
mod lookup;
mod queries;
mod registration;
use registration::EnrichedEntry;
pub(crate) use queries::ReadTerms;
pub use registration::{SweepAnswerGuard, SweepMemoGuard, SweepProbeGuard, SweepProviderGuard};

/// Every file that provides one module name, in provider order. `[0]` is
/// the winner — what `require` would load for an `@INC` set, the derived
/// name-slot pick for a warm or workspace set — and the rest are the
/// shadowed providers the candidate relation keeps, so a name maps to its
/// SET of files rather than to whichever copy was parsed first.
/// Never empty when present.
pub type Providers = Vec<Arc<CachedModule>>;

/// What one name puts on the enrichment key of every file that reaches it.
struct KeyShare {
    epoch: u64,
    hash: u64,
    /// The names a walk goes on to from here.
    reads: Box<[String]>,
    /// The name's files, whose own reads a walk goes on to, once per file:
    /// written out here, each name of a file of N packages would hold the
    /// reads of all N.
    files: Box<[crate::util::canonical_path::CanonicalPath]>,
}

pub struct ModuleIndex {
    /// The shared organs (`IndexCore`): cache, edge indexes, resolve
    /// queue/notify, generation counters, loader shapes, bag-cache cell.
    /// The resolver thread holds the SAME `Arc<IndexCore>`, so both sides
    /// operate through the one method set — an operation's side-effect set
    /// cannot diverge per entry path.
    core: Arc<IndexCore>,
    /// The enrichment overlay (R4): derived enriched copies keyed by the
    /// surface fingerprints of the file + its providers. Bounded FIFO —
    /// `enriched_order` is the eviction queue.
    /// `None` payload = a DECLINED build (byte-cap giant / cycle-tainted)
    /// at this key: repeat queries skip the deep-copy entirely until a
    /// provider change moves the key.
    enriched: Arc<DashMap<crate::util::canonical_path::CanonicalPath, EnrichedEntry>>,
    enriched_order: Arc<std::sync::Mutex<std::collections::VecDeque<crate::util::canonical_path::CanonicalPath>>>,
    /// Applied copies of gated files (`gated_views`): what every view of
    /// a closed file whose deferred plugin emissions fire hands out.
    gated_views: Arc<gated_views::GatedViews>,
    /// Report-only ghost-list accounting for the overlay
    /// (`PERL_LSP_GHOST_STATS`). `None` when the gate is off.
    enriched_ghost: Option<Arc<crate::util::ghost_stats::GhostStats>>,
    /// Memo for `enrichment_key` (path → (epoch, key)): the key is a
    /// transitive dep-closure walk and the overlay recomputes it on EVERY
    /// consult, hit or miss — measured 170k walks from one didOpen on a
    /// large tree. Validity is the additive epoch from
    /// `enrichment_epoch()`; any index mutation moves the epoch and every
    /// entry lazily recomputes (over-invalidation by design). Bounded by
    /// construction: ONE entry per distinct consulted path — superseded
    /// (epoch, key) pairs overwrite in place, never accumulate — so the
    /// ceiling is the registered-file count × ~100 bytes.
    enrichment_key_memo: Arc<DashMap<crate::util::canonical_path::CanonicalPath, (u64, u64)>>,
    /// module → what it exports, each with the `enrichment_epoch` it was
    /// read under: every call of an imported name asks. One entry per module
    /// asked about, overwritten when the epoch moves.
    exports_memo: Arc<DashMap<String, (u64, Option<Arc<crate::model::file_analysis::ModuleExports>>)>>,
    /// What the calls of the names last asked about pass (`kept_calls`): at
    /// most a question's calls for each, gone when the epoch moves.
    kept_calls: std::sync::Mutex<(u64, std::collections::VecDeque<(String, Arc<crate::model::file_analysis::KeptCalls>)>)>,
    /// What subs need, solved: whole under one `enrichment_epoch`, a new one
    /// taking its place when the epoch moves.
    needs_memo: Arc<std::sync::RwLock<(u64, Arc<crate::index::sub_needs::NeedsMemo>)>>,
    /// Each name's share of those keys (`ModuleIndex::key_share`), under the
    /// same epoch. One entry per name some walk reached, overwritten in
    /// place.
    key_shares: Arc<DashMap<String, Arc<KeyShare>>>,
    /// Read-connection opener for the relational ref index
    /// (`docs/adr/relational-ref-index.md`) — set once per index onto the
    /// served language's DB (`modules.db` for Perl, `modules-{lang}.db`
    /// for a pack language). Opened per retrieval (WAL readers are cheap
    /// and `rusqlite::Connection` isn't `Sync`); `None` (tests, no cache
    /// dir) contributes no candidates and the resident sweep still covers.
    ref_rows_opener:
        std::sync::RwLock<Option<Arc<dyn Fn() -> Option<rusqlite::Connection> + Send + Sync>>>,
    /// The retained read connection the opener fills lazily — one per index,
    /// so the statement cache amortizes across queries (a heatmap projects
    /// references once per symbol; per-call opens would re-prepare every
    /// statement). WAL readers see each write txn that committed before
    /// their own read txn begins, so retaining it never serves stale rows.
    /// Paired with the DB file's inode at open: `--clear-cache` UNLINKS the
    /// file, and an fd pinning the dead inode would serve frozen rows
    /// forever — an inode change (or missing file) drops the conn so the
    /// next query reopens the recreated DB.
    ref_rows_conn: crate::index::module_cache::RetainedReader,
}

// ---- Module-level helpers ----

/// Return the parents of the primary package of a module, preferring the
/// package with the same name as `module_name` and falling back to the
/// single-package case if only one package exists in the file.
/// Every `package X;` / `class X` a FileAnalysis declares, in declaration
/// order, deduped, in the `FileRecord` names
/// shape. Workspace registration keys the candidate tables on ALL of them:
/// a multi-package `.pm` is ordinary Perl, and keying on the first name
/// alone leaves every later package unreachable by name. Empty for scripts
/// with no explicit package declaration.
pub fn package_names(analysis: &FileAnalysis) -> Vec<crate::model::file_analysis::FiledName> {
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for sym in analysis.symbols().every() {
        if matches!(sym.kind, SymKind::Package | SymKind::Class)
            && seen.insert(sym.name.as_str())
        {
            out.push((sym.name.clone(), NameTable::of(sym)));
        }
    }
    out
}


#[cfg(test)]
#[path = "module_index_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "stub_index_test.rs"]
pub(crate) mod stub_index;
