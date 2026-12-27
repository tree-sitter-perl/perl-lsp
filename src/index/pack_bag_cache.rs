//! Byte-capped LRU of rehydrated pack `FileAnalysis`es — the Slice-2
//! rehydration store (`docs/adr/memory-slice-2-lru.md`).
//!
//! After a pack workspace is indexed, every resident pack-index copy of a
//! `FileAnalysis` has its witness bag evicted. The FULL bag stays on disk in the per-lang
//! SQLite blob. When a TYPE query reaches into an evicted file's bag, the pack
//! `ModuleIndex` asks this cache for a bag-present copy: hit → the retained
//! Arc; miss → a keyed single-file decode from SQLite into the LRU.
//!
//! The cap is BYTE-based (`maxCacheMb`), not count-based: cpp bags average
//! ~700 KB/file (10–100× a Perl module), so a count cap would either thrash or
//! blow the footprint.
//!
//! Concurrency: a `DashMap` + atomic recency clock. `bag_for` never holds a
//! shard guard across the SQLite decode (it reads/inserts under short per-shard
//! locks) and never across an `.await` (it is fully synchronous), so it adds no
//! guard-across-await hazard (`filestore-guard-discipline`). Two threads racing
//! to rehydrate the same path produce equal Arcs from the same blob; last
//! insert wins, no correctness impact.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use dashmap::DashMap;

use crate::model::file_analysis::FileAnalysis;
use crate::index::module_cache::{PackedBag, RehydrateMiss, StoredAnalysis};

type Loader = Box<dyn Fn(&Path, bool) -> Result<StoredAnalysis, RehydrateMiss> + Send + Sync>;

struct Entry {
    analysis: Arc<FileAnalysis>,
    /// The type facts of a copy retained without them, as stored.
    packed_bag: Option<PackedBag>,
    /// The byte size CHARGED for this entry. It travels with the entry so a
    /// removal always credits back exactly what its insert debited — a
    /// re-measured `heap_estimate` (or a lost race) would otherwise leave the
    /// counter drifting upward, and this counter gates eviction.
    charge: usize,
}

pub struct PackBagCache {
    /// Rehydrated analyses keyed by canonical path.
    entries: DashMap<PathBuf, Entry>,
    /// The last copy made for a path, whether or not the LRU kept it, and
    /// its size. Evicting a copy somebody still holds frees nothing, so a
    /// miss asks here before it decodes: a file has one live copy, and what
    /// is keyed by a copy (`FileAnalysis::instance`) is worked out once. Holds
    /// no analysis alive.
    live: DashMap<PathBuf, (Weak<FileAnalysis>, usize)>,
    /// Last-touch stamp per retained path — the LRU recency source.
    recency: DashMap<PathBuf, u64>,
    /// The entries of the last scan of `recency`, least recent first, not yet
    /// evicted. One whose stamp has moved was touched since, so it is more
    /// recent than everything left here: eviction stays exact while a scan
    /// pays for as many evictions as it found entries.
    victims: Mutex<VecDeque<(u64, PathBuf)>>,
    /// Monotone recency clock; every touch bumps it.
    clock: AtomicU64,
    /// Sum of retained analyses' charged payload. Kept exactly equal to the
    /// sum of `entries`' charges; `resync_bytes` repairs it if a concurrent
    /// interleaving ever breaks that, because an over-count is a one-way
    /// ratchet that collapses the cache to a single entry.
    bytes: AtomicUsize,
    /// How many times `resync_bytes` found the charge total actually wrong
    /// and repaired it. The ghost-stats counter reports the same event but
    /// only under `PERL_LSP_GHOST_STATS`; this one is always live so the
    /// alarm is assertable.
    resyncs: AtomicUsize,
    /// `maxCacheMb * 1 MiB`.
    /// Monotone after construction (`raise_cap`): a batch sweep sizes the
    /// cache up to its working set, never down — a cap that shrinks below
    /// one entry is the `evict_to_cap` collapse (`docs/adr/memory-slice-2-lru.md`).
    cap_bytes: AtomicUsize,
    /// Per-path invalidation generation: `invalidate` bumps, a loading
    /// `bag_for` records the value BEFORE its decode and only retains when
    /// it is unchanged after — otherwise a decode racing a writer's
    /// commit+invalidate would insert the PREVIOUS generation just after
    /// the invalidate fired, pinning stale spans until the next edit.
    generation: DashMap<PathBuf, u64>,
    /// Keyed single-file decode (opens the pack SQLite conn on demand).
    loader: Loader,
    /// Report-only ghost-list accounting (`PERL_LSP_GHOST_STATS`). `None`
    /// when the gate is off — no cache decision ever reads this.
    ghost: Option<Arc<crate::util::ghost_stats::GhostStats>>,
}

impl PackBagCache {
    /// A cache over a loader that holds whole analyses, not stored rows.
    #[cfg(test)]
    pub fn new(
        cap_bytes: usize,
        loader: impl Fn(&Path, bool) -> Result<FileAnalysis, RehydrateMiss> + Send + Sync + 'static,
    ) -> Self {
        Self::new_labeled(cap_bytes, "pack-bag", move |path, want_bag| loader(path, want_bag).map(Into::into))
    }

    /// `new` with a report label naming the owning language's store so the ghost-stats output attributes traffic correctly.
    pub fn new_labeled(
        cap_bytes: usize,
        label: &str,
        loader: impl Fn(&Path, bool) -> Result<StoredAnalysis, RehydrateMiss> + Send + Sync + 'static,
    ) -> Self {
        PackBagCache {
            entries: DashMap::new(),
            live: DashMap::new(),
            recency: DashMap::new(),
            victims: Mutex::default(),
            clock: AtomicU64::new(0),
            bytes: AtomicUsize::new(0),
            resyncs: AtomicUsize::new(0),
            cap_bytes: AtomicUsize::new(cap_bytes),
            generation: DashMap::new(),
            loader: Box::new(loader),
            ghost: crate::util::ghost_stats::GhostStats::new_if_enabled(format!(
                "{label} cap={}MiB",
                cap_bytes / (1024 * 1024)
            )),
        }
    }

    /// Current cap in bytes.
    pub fn cap_bytes(&self) -> usize {
        self.cap_bytes.load(Ordering::Relaxed)
    }

    /// Raise the cap to `to` — a no-op when the cap is already at least
    /// that (monotone by design, see `cap_bytes`). Returns the cap in
    /// effect afterwards.
    pub fn raise_cap(&self, to: usize) -> usize {
        self.cap_bytes.fetch_max(to, Ordering::Relaxed).max(to)
    }

    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// A bag-present analysis for `path`: retained Arc if resident, else decode
    /// the exact persisted blob from SQLite into the LRU and return it. Returns
    /// `None` only when the loader can't produce the file (no row / decode
    /// failure) — the caller then degrades to the bag-less resident copy.
    #[cfg(test)]
    pub fn bag_for(&self, path: &Path) -> Option<Arc<FileAnalysis>> {
        self.bag_for_diag(path).ok()
    }

    /// `bag_for` that surfaces the loader's discriminated failure so the
    /// strict-residency tripwire can name WHY rehydration missed instead of
    /// collapsing every cause into "loader returned None".
    pub fn bag_for_diag(&self, path: &Path) -> Result<Arc<FileAnalysis>, RehydrateMiss> {
        self.get_or_load(path, true, true)
    }

    /// `bag_for_diag` / `rows_for_diag` for a reader that holds the answer
    /// itself: an entry already resident answers, but a decode is handed
    /// over without entering the LRU. A whole-corpus sweep reads each file
    /// once as its own subject, and retaining those fills the cap with
    /// entries nothing asks for again.
    pub fn load_unretained(&self, path: &Path, want_bag: bool) -> Result<Arc<FileAnalysis>, RehydrateMiss> {
        self.get_or_load(path, want_bag, false)
    }

    /// The rows-axes flavor of `bag_for`: refs + symbols GUARANTEED present,
    /// the bag not promised. A miss decodes the same whole blob but strips the
    /// bag BEFORE retaining, so backward-walk traffic (whose matcher reads
    /// refs + symbols only) caches at roughly half the bytes per entry — the
    /// witness bag is ~half a Perl analysis's heap — under the SAME byte cap,
    /// one budget, one recency clock, one invalidation. A whole entry already
    /// resident answers as-is (superset); a stripped entry never satisfies a
    /// later `bag_for` (it re-decodes whole and replaces the entry).
    #[cfg(test)]
    pub fn rows_for(&self, path: &Path) -> Option<Arc<FileAnalysis>> {
        self.get_or_load(path, false, true).ok()
    }

    /// `rows_for` with the discriminated miss, for the strict-residency
    /// tripwire — same pairing as `bag_for` / `bag_for_diag`.
    pub fn rows_for_diag(&self, path: &Path) -> Result<Arc<FileAnalysis>, RehydrateMiss> {
        self.get_or_load(path, false, true)
    }

    fn get_or_load(&self, path: &Path, want_bag: bool, retain: bool) -> Result<Arc<FileAnalysis>, RehydrateMiss> {
        if let Some(hit) = self.entries.get(path) {
            let arc = hit.value().analysis.clone();
            drop(hit);
            // A stripped entry (retained for a rows-axes reader) cannot serve
            // a bag request — fall through to a whole copy that REPLACES it.
            // Serving it would be absence-by-eviction: the type query reads
            // an empty bag as "no type facts", silently.
            if !want_bag || !arc.bag_is_evicted() {
                self.recency.insert(path.to_path_buf(), self.tick());
                if let Some(g) = &self.ghost {
                    g.on_hit();
                }
                crate::util::ghost_stats::count("bagcache.hit");
                crate::util::ghost_stats::count("bagcache_hit");
                return Ok(arc);
            }
            // Resident, but stripped — a rows-axes reader retained it and a
            // bag request cannot be served from it.
            crate::util::ghost_stats::count("bagcache.miss_stripped_resident");
            crate::util::ghost_stats::count("bagcache_miss");
        } else {
            crate::util::ghost_stats::count("bagcache.miss_absent");
            crate::util::ghost_stats::count("bagcache_miss");
        }
        // A type question reads files too, and decoding one takes as much
        // stack as asking did to get here: each has the headroom to itself.
        crate::util::stack::with_stack_headroom(|| self.load(path, want_bag, retain))
    }

    fn load(&self, path: &Path, want_bag: bool, retain: bool) -> Result<Arc<FileAnalysis>, RehydrateMiss> {
        let gen_before = self.generation.get(path).map(|g| *g).unwrap_or(0);
        if let Some(arc) = self.live_copy(path, want_bag) {
            crate::util::ghost_stats::count("bagcache.still_held");
            self.keep(path, &arc, None, retain, gen_before);
            return Ok(arc);
        }
        if let Some(g) = &self.ghost {
            g.on_miss(&path.to_string_lossy());
        }
        // The axis of an actual DECODE. Deliberately here and NOT at
        // `rehydrate_axes_or_resident`, which is where the `want_bag`
        // parameter lives and where it is tempting to count: at a 99.2% hit
        // rate that denominator is 1.66M lookups against 14.8k decodes, and
        // it answers 84% rows-axis where the decodes say 69%. Only a decode
        // can waste anything, so only decodes are counted.
        crate::util::ghost_stats::count(if want_bag {
            "decode.want_bag"
        } else {
            "decode.rows_only"
        });
        if want_bag {
            if let Some(whole) = self.unpack_resident(path) {
                self.keep(path, &whole, None, true, gen_before);
                return Ok(whole);
            }
        }
        // The axis goes DOWN to the loader rather than being applied to what
        // it returns. Decoding the bag and then dropping it was 52.9% of the
        // bincode bytes on a path where 94.9% of decodes never wanted it.
        let StoredAnalysis { analysis: mut loaded, packed_bag } = crate::util::ghost_stats::timed(
            "bagcache.decode", || (self.loader)(path, want_bag))?;
        // The strip STAYS, even though the loader was asked for the narrow
        // axis. It is not where the saving lives — that is in the bytes
        // bincode never walked — and dropping it would make
        // "a rows-lane entry retains without the bag" depend on every loader
        // remembering to honour the flag. A loader that returns a superset is
        // within its contract; the cache still owes callers the marker, since
        // `get_or_load`'s stripped-resident check reads it to decide whether a
        // later bag request may be served from this entry.
        if !want_bag {
            loaded.evict_to(crate::model::file_analysis::Residency::RowsOnly);
        }
        let fa = Arc::new(loaded);
        self.keep(path, &fa, packed_bag, retain, gen_before);
        Ok(fa)
    }

    /// The last copy made of `path`, while someone holds it and it carries
    /// what is asked.
    fn live_copy(&self, path: &Path, want_bag: bool) -> Option<Arc<FileAnalysis>> {
        let (copy, _) = self.live.get(path).map(|e| e.value().clone())?;
        copy.upgrade().filter(|fa| !want_bag || !fa.bag_is_evicted())
    }

    /// The whole copy of a file retained without its type facts, made from
    /// the packed bag beside it. Takes the entry out, so a copy nobody else
    /// holds is completed in place.
    fn unpack_resident(&self, path: &Path) -> Option<Arc<FileAnalysis>> {
        let (_, entry) = self.entries.remove_if(path, |_, e| e.packed_bag.is_some())?;
        self.recency.remove(path);
        self.credit(entry.charge);
        crate::util::ghost_stats::count("bagcache.unpacked");
        let mut whole = Arc::unwrap_or_clone(entry.analysis);
        entry.packed_bag?.unpack_into(&mut whole)?;
        Some(Arc::new(whole))
    }

    /// Make `fa` the file's live copy, and with `retain` an entry of the LRU.
    fn keep(&self, path: &Path, fa: &Arc<FileAnalysis>, packed_bag: Option<PackedBag>, retain: bool, gen_before: u64) {
        // Keep it only if no invalidation landed during the decode — the
        // decoded copy may be the generation the invalidate was erasing.
        // The caller still gets it (best answer available right now); it
        // just must not be pinned.
        let gen_after = self.generation.get(path).map(|g| *g).unwrap_or(0);
        if gen_after != gen_before {
            return;
        }
        // A copy that is live already was measured when it was made.
        let known = self.live.get(path).filter(|l| std::ptr::eq(l.value().0.as_ptr(), Arc::as_ptr(fa))).map(|l| l.value().1);
        let heap = known.unwrap_or_else(|| {
            let heap = fa.heap_estimate().total();
            self.live.insert(path.to_path_buf(), (Arc::downgrade(fa), heap));
            heap
        });
        if !retain {
            return;
        }
        let sz = heap + packed_bag.as_ref().map_or(0, PackedBag::bytes);
        // Debit BEFORE the map write, credit the displaced entry after. Two
        // threads racing to rehydrate one path both insert but only one entry
        // survives, so the loser's charge must be refunded — and refunding it
        // before its own debit landed would refund nothing (the counter reads
        // zero) and strand the charge forever.
        self.bytes.fetch_add(sz, Ordering::Relaxed);
        let entry = Entry { analysis: fa.clone(), packed_bag, charge: sz };
        if let Some(old) = self.entries.insert(path.to_path_buf(), entry) {
            self.credit(old.charge);
        }
        self.recency.insert(path.to_path_buf(), self.tick());
        crate::util::ghost_stats::timed("bagcache.evict_to_cap", || self.evict_to_cap(path));
        if let Some(g) = &self.ghost {
            g.set_usage(
                self.bytes.load(Ordering::Relaxed) as u64,
                self.entries.len() as u64,
            );
        }
    }

    /// Refund a charge for an entry that has left the map. Saturating only as
    /// a wrap guard — every credited size was debited before its entry became
    /// visible, so the total can't legitimately go negative.
    fn credit(&self, sz: usize) {
        self.bytes.update(Ordering::Relaxed, Ordering::Relaxed, |b| b.saturating_sub(sz));
    }

    /// Drop LRU-tail entries until the retained byte total is within cap. Never
    /// evicts `keep` (the just-inserted path) so a single oversized bag over
    /// the whole cap still resolves the query it was loaded for.
    fn evict_to_cap(&self, keep: &Path) {
        if self.bytes.load(Ordering::Relaxed) <= self.cap_bytes() {
            return;
        }
        let mut victims = self.victims.lock().unwrap_or_else(|e| e.into_inner());
        while self.bytes.load(Ordering::Relaxed) > self.cap_bytes() {
            if victims.is_empty() {
                crate::util::ghost_stats::count("bagcache.recency_scan");
                victims.extend(self.recency.iter().map(|e| (*e.value(), e.key().clone())));
                victims.retain(|(_, path)| path != keep);
                victims.make_contiguous().sort_unstable();
            }
            let Some((stamp, victim)) = victims.pop_front() else {
                // Nothing left to evict but the counter still reads over cap:
                // the charge total has drifted above what the map actually
                // holds. Left alone this is a one-way ratchet — every later
                // insert re-enters this loop and drains the cache to `keep`,
                // so the LRU degenerates to one entry and every query pays a
                // full blob decode. Repair from the map and stop.
                self.resync_bytes();
                return;
            };
            if victim == keep || self.recency.remove_if(&victim, |_, s| *s == stamp).is_none() {
                continue;
            }
            if let Some((_, entry)) = self.entries.remove(&victim) {
                self.credit(entry.charge);
                if let Some(g) = &self.ghost {
                    g.on_evict(&victim.to_string_lossy());
                }
            }
        }
    }

    /// Recompute the charge total from the map. O(entries), and only reached
    /// when eviction has run out of victims while still reading over cap.
    ///
    /// This is a self-heal for an invariant that should never break, so a
    /// REPAIR is the signal — a drifting counter is what collapsed this LRU to
    /// a single entry and grew the process to 13.9 GB. But running out of
    /// victims does not imply drift: `evict_to_cap` never evicts `keep`, so an
    /// entry bigger than the whole cap lands here every insert with the total
    /// perfectly correct. Counting that would train the reader to ignore the
    /// one number that names the ratchet, so only an actual correction reports.
    fn resync_bytes(&self) {
        let truth: usize = self.entries.iter().map(|e| e.value().charge).sum();
        if self.bytes.swap(truth, Ordering::Relaxed) != truth {
            crate::util::ghost_stats::count("pack_bag_cache.resync_bytes_fired");
            self.resyncs.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Drop `path`'s retained bag (a changed/saved file's bag is stale) so the
    /// next type query rehydrates the fresh blob.
    pub fn invalidate(&self, path: &Path) {
        if let Some(g) = &self.ghost {
            g.on_invalidate(&path.to_string_lossy());
        }
        *self.generation.entry(path.to_path_buf()).or_insert(0) += 1;
        self.live.remove(path);
        self.recency.remove(path);
        if let Some((_, entry)) = self.entries.remove(path) {
            self.credit(entry.charge);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn empty_fa() -> FileAnalysis {
        // A minimal real analysis — its struct shell alone gives a nonzero
        // heap estimate, enough to exercise the byte cap.
        let src = "package M; sub f { 1 }";
        let mut parser = crate::build::builder::create_parser();
        let tree = parser.parse(src, None).unwrap();
        crate::build::builder::build(&tree, src.as_bytes())
    }

    #[test]
    fn hit_avoids_reload() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let cache = PackBagCache::new(128 * 1024 * 1024, move |_p, _want_bag: bool| {
            c.fetch_add(1, Ordering::Relaxed);
            Ok(empty_fa())
        });
        let p = PathBuf::from("/x/a.h");
        assert!(cache.bag_for(&p).is_some());
        assert!(cache.bag_for(&p).is_some());
        assert_eq!(calls.load(Ordering::Relaxed), 1); // second was a hit
    }

    #[test]
    fn evicts_lru_tail_over_cap() {
        // Each empty FA has a nonzero shell estimate; set a cap that holds
        // only one so inserting a second evicts the first.
        let one = empty_fa().heap_estimate().total();
        assert!(one > 0);
        let cache = PackBagCache::new(one, move |_p, _want_bag: bool| Ok(empty_fa()));
        let a = PathBuf::from("/x/a.h");
        let b = PathBuf::from("/x/b.h");
        cache.bag_for(&a);
        cache.bag_for(&b); // pushes a out (a is LRU, b is the keep)
        assert!(cache.entries.contains_key(&b));
        assert!(!cache.entries.contains_key(&a));
        assert!(cache.bytes.load(Ordering::Relaxed) <= one);
    }

    /// Two files under a cap that keeps one. The first is evicted while a
    /// reader holds it: asking again gives that copy back, and decodes only
    /// once nobody holds it, or once the file changed.
    #[test]
    fn a_copy_still_held_is_not_decoded_again() {
        let one = empty_fa().heap_estimate().total();
        let decodes = Arc::new(AtomicUsize::new(0));
        let d = decodes.clone();
        let cache = PackBagCache::new(one, move |_p, _want_bag: bool| {
            d.fetch_add(1, Ordering::Relaxed);
            Ok(empty_fa())
        });
        let (a, b) = (PathBuf::from("/x/a.h"), PathBuf::from("/x/b.h"));
        let held = cache.bag_for(&a).unwrap();
        cache.bag_for(&b);
        assert!(!cache.entries.contains_key(&a), "the cap evicted it");
        assert!(Arc::ptr_eq(&held, &cache.bag_for(&a).unwrap()));
        assert_eq!(decodes.load(Ordering::Relaxed), 2, "a and b, once each");

        cache.invalidate(&a);
        assert!(!Arc::ptr_eq(&held, &cache.bag_for(&a).unwrap()), "the file changed under the held copy");
        assert_eq!(decodes.load(Ordering::Relaxed), 3);

        cache.bag_for(&b);
        cache.bag_for(&a);
        assert_eq!(decodes.load(Ordering::Relaxed), 5, "evicted with nobody holding it: decoded again, each time");
    }

    /// A copy held without its witness bag cannot answer a reader that wants
    /// one.
    #[test]
    fn a_held_copy_without_its_bag_answers_only_rows() {
        let cache = PackBagCache::new(1, move |_p, _want_bag: bool| Ok(empty_fa()));
        let (a, b) = (PathBuf::from("/x/a.h"), PathBuf::from("/x/b.h"));
        let rows = cache.rows_for(&a).unwrap();
        cache.bag_for(&b);
        assert!(Arc::ptr_eq(&rows, &cache.rows_for(&a).unwrap()));
        cache.bag_for(&b);
        let whole = cache.bag_for(&a).unwrap();
        assert!(!whole.bag_is_evicted());
        cache.bag_for(&b);
        assert!(Arc::ptr_eq(&whole, &cache.rows_for(&a).unwrap()), "the whole copy answers rows too");
    }

    #[test]
    fn invalidate_during_load_is_not_pinned() {
        // An invalidate landing between the loader's decode and the insert
        // must prevent retention (the decode may be the erased generation).
        // Simulate by invalidating from INSIDE the loader.
        let cache = Arc::new(std::sync::OnceLock::<PackBagCache>::new());
        let c2 = cache.clone();
        let p = PathBuf::from("/x/racy.h");
        let p2 = p.clone();
        let built = PackBagCache::new(128 * 1024 * 1024, move |_p, _want_bag: bool| {
            if let Some(c) = c2.get() {
                c.invalidate(&p2);
            }
            Ok(empty_fa())
        });
        let _ = cache.set(built);
        let c = cache.get().unwrap();
        assert!(c.bag_for(&p).is_some(), "caller still gets the decode");
        assert!(
            !c.entries.contains_key(&p),
            "a decode overlapped by an invalidate must not be retained"
        );
    }

    /// The charge total must equal the sum of what the map actually holds.
    /// When it drifts ABOVE that, `evict_to_cap` can never get back under cap
    /// and drains the LRU to a single entry on every insert — the cache stops
    /// caching, every cross-file bag query pays a full blob decode, and a
    /// long-lived session walks into multi-GB of decode churn.
    #[test]
    fn charge_total_tracks_the_map_and_cannot_ratchet() {
        let one = empty_fa().heap_estimate().total();
        let cache = PackBagCache::new(one * 8, move |_p, _want_bag: bool| Ok(empty_fa()));
        let paths: Vec<PathBuf> =
            (0..24).map(|i| PathBuf::from(format!("/x/{i}.h"))).collect();
        for p in &paths {
            cache.bag_for(p);
        }
        // Poison the counter the way a lost concurrent credit would, then keep
        // using the cache: it must self-repair, not collapse.
        cache.bytes.fetch_add(one * 1000, Ordering::Relaxed);
        for p in &paths {
            cache.bag_for(p);
        }
        let truth: usize = cache.entries.iter().map(|e| e.value().charge).sum();
        assert_eq!(
            cache.bytes.load(Ordering::Relaxed),
            truth,
            "charge total drifted from the map"
        );
        assert!(
            cache.entries.len() > 1,
            "cache collapsed to {} entries — the eviction ratchet is back",
            cache.entries.len()
        );
        assert!(cache.bytes.load(Ordering::Relaxed) <= cache.cap_bytes());
    }

    /// Threads racing the same decode both insert; only one entry survives, so
    /// only one charge may. Left unrefunded, the losers' charges are what push
    /// the total past cap for good.
    #[test]
    fn concurrent_decodes_of_one_path_charge_once() {
        let cache = Arc::new(PackBagCache::new(128 * 1024 * 1024, move |_p, _want_bag: bool| {
            // Wide enough for the misses to overlap on the insert.
            std::thread::sleep(std::time::Duration::from_millis(20));
            Ok(empty_fa())
        }));
        let p = PathBuf::from("/x/hot.h");
        let hands: Vec<_> = (0..8)
            .map(|_| {
                let c = Arc::clone(&cache);
                let p = p.clone();
                std::thread::spawn(move || {
                    c.bag_for(&p);
                })
            })
            .collect();
        for h in hands {
            h.join().unwrap();
        }
        let truth: usize = cache.entries.iter().map(|e| e.value().charge).sum();
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(
            cache.bytes.load(Ordering::Relaxed),
            truth,
            "racing decodes stacked charges for one entry"
        );
    }

    /// The rows lane retains bag-STRIPPED copies (that's its byte-density
    /// point), and a later bag request must never be served the stripped
    /// entry — it re-decodes whole and replaces it. Serving stripped to a
    /// bag reader is absence-by-eviction on the type axis.
    #[test]
    fn rows_lane_strips_and_bag_request_upgrades() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let cache = PackBagCache::new(128 * 1024 * 1024, move |_p, _want_bag: bool| {
            c.fetch_add(1, Ordering::Relaxed);
            Ok(empty_fa())
        });
        let p = PathBuf::from("/x/a.pm");
        let rows = cache.rows_for(&p).unwrap();
        assert!(rows.bag_is_evicted(), "rows-lane entry retains without the bag");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        // rows hit — no reload.
        let rows2 = cache.rows_for(&p).unwrap();
        assert!(Arc::ptr_eq(&rows, &rows2));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        // bag request over a stripped entry re-decodes whole.
        let whole = cache.bag_for(&p).unwrap();
        assert!(!whole.bag_is_evicted(), "bag reader never sees the stripped entry");
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        // ...and the whole entry now serves BOTH flavors.
        let rows3 = cache.rows_for(&p).unwrap();
        assert!(Arc::ptr_eq(&whole, &rows3), "whole entry is a superset for rows readers");
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    /// A copy retained without its type facts is completed from the bytes it
    /// was stored with: the row is read once, and a row rewritten since does
    /// not lend its bag to the older rows.
    #[test]
    fn a_stripped_copy_is_completed_without_a_second_read() {
        use crate::index::module_cache::{init_schema, load_stored, save_to_db};
        let whole = Arc::new(empty_fa());
        let p = PathBuf::from("/x/a.pm");
        let conn = Mutex::new(rusqlite::Connection::open_in_memory().unwrap());
        {
            let c = conn.lock().unwrap();
            init_schema(&c).unwrap();
            let cached = Arc::new(crate::model::file_analysis::CachedModule::new(crate::util::canonical_path::CanonicalPath::resolve(&p), whole.clone()));
            save_to_db(&c, "/x/a.pm", &Some(cached), "workspace").unwrap();
        }
        let reads: Arc<Mutex<Vec<bool>>> = Arc::default();
        let log = reads.clone();
        let cache = PackBagCache::new_labeled(128 * 1024 * 1024, "t", move |path, want_bag| {
            log.lock().unwrap().push(want_bag);
            load_stored(&conn.lock().unwrap(), &path.to_string_lossy(), want_bag)
        });
        let held = cache.rows_for(&p).unwrap();
        assert!(held.bag_is_evicted());
        let got = cache.bag_for(&p).unwrap();
        assert_eq!(*reads.lock().unwrap(), [false], "one read, which left the bag packed");
        assert_eq!(got.witnesses.id(), whole.witnesses.id());
        assert!(!got.bag_is_evicted());
        assert!(held.bag_is_evicted(), "a reader's copy is not completed under it");
        assert!(Arc::ptr_eq(&got, &cache.rows_for(&p).unwrap()));
        let charged: usize = cache.entries.iter().map(|e| e.value().charge).sum();
        assert_eq!(cache.bytes.load(Ordering::Relaxed), charged);
    }

    /// Eviction works down one scan of the entries, and an entry touched
    /// since that scan is passed over.
    #[test]
    fn an_entry_touched_after_the_scan_outlives_the_ones_before_it() {
        let one = empty_fa().heap_estimate().total();
        let cache = PackBagCache::new(one * 4, move |_p, _want_bag: bool| Ok(empty_fa()));
        let load = |name: &str| {
            cache.bag_for(Path::new(name)).unwrap();
        };
        let held = || {
            let mut names: Vec<_> = cache.entries.iter().map(|e| e.key().to_string_lossy().into_owned()).collect();
            names.sort();
            names.join(" ")
        };
        for name in ["a", "b", "c", "d", "e"] {
            load(name);
        }
        assert_eq!(held(), "b c d e");
        load("b");
        load("f");
        assert_eq!(held(), "b d e f");
        load("g");
        load("h");
        assert_eq!(held(), "b f g h");
        load("i");
        assert_eq!(held(), "f g h i");
    }

    /// `evict_to_cap` deliberately never evicts `keep`, so an entry larger
    /// than the whole cap leaves the loop unable to get back under it — a
    /// DESIGNED state ("a single oversized bag over the whole cap still
    /// resolves the query it was loaded for"), not drift. It must not trip
    /// the drift alarm: an alarm that fires on a benign, reachable case is
    /// one the next real 13.9 GB ratchet gets to hide behind.
    #[test]
    fn an_oversized_entry_is_not_reported_as_drift() {
        let one = empty_fa().heap_estimate().total();
        assert!(one > 1);
        // Cap below a single entry: the first insert is permanently over.
        let cache = PackBagCache::new(one - 1, move |_p, _want_bag: bool| Ok(empty_fa()));
        let a = PathBuf::from("/x/a.h");
        cache.bag_for(&a);
        assert!(
            cache.bytes.load(Ordering::Relaxed) > cache.cap_bytes(),
            "precondition: the entry alone exceeds the cap"
        );
        let truth: usize = cache.entries.iter().map(|e| e.value().charge).sum();
        assert_eq!(
            cache.bytes.load(Ordering::Relaxed),
            truth,
            "precondition: nothing actually drifted"
        );
        assert_eq!(
            cache.resyncs.load(Ordering::Relaxed),
            0,
            "the oversized-keep case is by design, not a byte-accounting drift"
        );
    }

    /// The other half: a genuinely wrong counter MUST still raise the alarm.
    #[test]
    fn a_drifted_counter_is_reported() {
        let one = empty_fa().heap_estimate().total();
        let cache = PackBagCache::new(one * 8, move |_p, _want_bag: bool| Ok(empty_fa()));
        let paths: Vec<PathBuf> =
            (0..4).map(|i| PathBuf::from(format!("/x/{i}.h"))).collect();
        for p in &paths {
            cache.bag_for(p);
        }
        assert_eq!(cache.resyncs.load(Ordering::Relaxed), 0);
        // Poison the counter the way a lost concurrent credit would, then
        // force an INSERT (a hit never reaches `evict_to_cap`).
        cache.bytes.fetch_add(one * 1000, Ordering::Relaxed);
        cache.bag_for(&PathBuf::from("/x/fresh.h"));
        assert!(
            cache.resyncs.load(Ordering::Relaxed) > 0,
            "a real drift must still fire the alarm"
        );
    }

    /// Calls `f` once at least `bytes` of stack stand between it and `top`,
    /// whatever a frame of this build takes.
    #[inline(never)]
    fn below<R>(top: usize, bytes: usize, f: &dyn Fn() -> R) -> R {
        let frame = std::hint::black_box([1u8; 1024]);
        let here = &frame as *const _ as usize;
        let r = if top.saturating_sub(here) >= bytes { f() } else { below(top, bytes, f) };
        std::hint::black_box(&frame);
        r
    }

    fn deep_in<R>(bytes: usize, f: &dyn Fn() -> R) -> R {
        let top = 0u8;
        below(std::hint::black_box(&top) as *const u8 as usize, bytes, f)
    }

    /// 150 KiB of question, then 150 KiB of decode that goes on in a stretch
    /// of its own (a plugin's code inside the file): neither counts against
    /// the other's headroom.
    #[test]
    fn a_file_is_read_with_headroom_of_its_own() {
        use crate::util::stack::with_stack_headroom;
        let cache = PackBagCache::new(128 * 1024 * 1024, move |_p, _want_bag: bool| {
            deep_in(150 << 10, &|| with_stack_headroom(|| Ok(empty_fa())))
        });
        let read = with_stack_headroom(|| deep_in(150 << 10, &|| cache.bag_for(Path::new("/x/a.pm")).is_some()));
        assert!(read);
    }

    #[test]
    fn invalidate_drops_entry() {
        let cache = PackBagCache::new(128 * 1024 * 1024, move |_p, _want_bag: bool| Ok(empty_fa()));
        let p = PathBuf::from("/x/a.h");
        cache.bag_for(&p);
        assert!(cache.entries.contains_key(&p));
        cache.invalidate(&p);
        assert!(!cache.entries.contains_key(&p));
        assert_eq!(cache.bytes.load(Ordering::Relaxed), 0);
    }
}
