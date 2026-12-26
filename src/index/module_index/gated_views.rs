//! The applied copies of gated files — the index half of the one gate seam
//! (`GatedEmission`). A reader of a closed file whose deferred plugin
//! emissions fire gets the copy with them applied; this store keeps those
//! copies so a repeat read is an `Arc` bump.
//!
//! An entry is valid for exactly the copy it was applied to and for the
//! readers its verdicts cover (`ViewVerdicts::covers`): re-registration
//! replaces the cached copy (its generation and address move) and an
//! ancestry change flips a verdict, so either one misses and re-applies.
//! Nothing invalidates an entry. A copy with its receiver owners settled
//! also serves the readers that settle none, so a file read both ways is
//! applied once each way at most, not once per alternation: with typed
//! receivers the two kinds of reader interleave across workers, and an
//! exact-match key re-cloned the whole analysis on every switch.
//!
//! Byte-capped, oldest-touched out first: an applied copy is a whole
//! analysis, and a DBIC schema is hundreds of gated classes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use dashmap::DashMap;

use crate::model::file_analysis::FileAnalysis;

const CAP_BYTES: usize = 64 * 1024 * 1024;

struct Entry {
    generation: u64,
    source: usize,
    verdicts: crate::model::file_analysis::ViewVerdicts,
    analysis: Arc<FileAnalysis>,
    bytes: usize,
    touched: AtomicU64,
}

#[derive(Default)]
pub(crate) struct GatedViews {
    entries: DashMap<PathBuf, Entry>,
    /// Each file's settled gate verdicts.
    pub(crate) gates: Settled<Vec<crate::model::file_analysis::GateVerdict>, GateTags>,
    /// Each file's settled receiver owner classes.
    pub(crate) receivers: Settled<Vec<Option<String>>, ReceiverTags>,
    /// Each file's settled plugin loads.
    pub(crate) loads: Settled<Vec<crate::model::file_analysis::SettledLoad>, LoadTags>,
    bytes: AtomicUsize,
    clock: AtomicU64,
}

impl GatedViews {
    /// The applied copy of the file `registered` (its resident copy, at
    /// `generation`) under `verdicts`. A miss applies them to `whole()`.
    pub(crate) fn applied(
        &self,
        path: &Path,
        generation: u64,
        registered: &Arc<FileAnalysis>,
        verdicts: crate::model::file_analysis::ViewVerdicts,
        whole: impl FnOnce() -> Arc<FileAnalysis>,
    ) -> Arc<FileAnalysis> {
        let source_id = Arc::as_ptr(registered) as usize;
        if let Some(e) = self.entries.get(path) {
            if e.generation == generation && e.source == source_id && e.verdicts.covers(&verdicts) {
                e.touched.store(self.tick(), Ordering::Relaxed);
                crate::util::ghost_stats::count("gated_view.hit");
                return e.analysis.clone();
            }
        }
        crate::util::ghost_stats::count("gated_view.apply");
        let analysis = Arc::new(whole().with_view_verdicts(&verdicts));
        let bytes = analysis.heap_estimate().total();
        let entry = Entry {
            generation,
            source: source_id,
            verdicts,
            analysis: analysis.clone(),
            bytes,
            touched: AtomicU64::new(self.tick()),
        };
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        if let Some(old) = self.entries.insert(path.to_path_buf(), entry) {
            self.bytes.fetch_sub(old.bytes, Ordering::Relaxed);
        }
        self.evict_to_cap(path);
        analysis
    }

    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Drop oldest-touched entries until under the cap, never `keep` (the
    /// copy just handed out stays retained even when it alone is over).
    fn evict_to_cap(&self, keep: &Path) {
        while self.bytes.load(Ordering::Relaxed) > CAP_BYTES {
            let oldest = self
                .entries
                .iter()
                .filter(|e| e.key() != keep)
                .min_by_key(|e| e.touched.load(Ordering::Relaxed))
                .map(|e| e.key().clone());
            let Some(path) = oldest else { break };
            if let Some((_, e)) = self.entries.remove(&path) {
                self.bytes.fetch_sub(e.bytes, Ordering::Relaxed);
                crate::util::ghost_stats::count("gated_view.evict");
            }
        }
    }
}

/// A per-file answer settled with the index, valid at the registration
/// generation and index epoch it was settled at: settling reads the file's
/// values with the index, a cross-file query, and the answer is read far
/// more often than the index moves.
pub(crate) struct Settled<T, K> {
    entries: DashMap<PathBuf, (u64, u64, T)>,
    /// How many answers were worked out rather than read back.
    #[cfg(test)]
    pub(crate) settles: std::sync::atomic::AtomicUsize,
    tags: std::marker::PhantomData<K>,
}

/// The counters a [`Settled`] memo reports under.
pub(crate) trait SettledTags {
    const HIT: &'static str;
    const REENTERED: &'static str;
    const SETTLED: &'static str;
}

pub(crate) struct GateTags;
impl SettledTags for GateTags {
    const HIT: &'static str = "gated_view.gates_hit";
    const REENTERED: &'static str = "gated_view.gates_reentered";
    const SETTLED: &'static str = "gated_view.gates_settled";
}

pub(crate) struct ReceiverTags;
impl SettledTags for ReceiverTags {
    const HIT: &'static str = "gated_view.receivers_hit";
    const REENTERED: &'static str = "gated_view.receivers_reentered";
    const SETTLED: &'static str = "gated_view.receivers_typed";
}

pub(crate) struct LoadTags;
impl SettledTags for LoadTags {
    const HIT: &'static str = "gated_view.loads_hit";
    const REENTERED: &'static str = "gated_view.loads_reentered";
    const SETTLED: &'static str = "gated_view.loads_settled";
}

impl<T, K> Default for Settled<T, K> {
    fn default() -> Self {
        Self {
            entries: DashMap::new(),
            #[cfg(test)]
            settles: Default::default(),
            tags: std::marker::PhantomData,
        }
    }
}

impl<T: Clone + Default, K: SettledTags> Settled<T, K> {
    /// `path`'s answer at (`generation`, `epoch`), settled by `settle` on a
    /// miss. A file whose answer is being settled on this thread answers
    /// empty instead of settling it again: settling can read the view of
    /// the file it sits in.
    pub(crate) fn get_or_settle(
        &self,
        path: &Path,
        generation: u64,
        epoch: impl Fn() -> u64,
        settle: impl FnOnce() -> T,
    ) -> T {
        thread_local! {
            static SETTLING: std::cell::RefCell<Vec<(&'static str, PathBuf)>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let before = epoch();
        if let Some(e) = self.entries.get(path) {
            if e.0 == generation && e.1 == before {
                crate::util::ghost_stats::count(K::HIT);
                return e.2.clone();
            }
        }
        let key = (K::SETTLED, path.to_path_buf());
        if SETTLING.with(|s| s.borrow().contains(&key)) {
            crate::util::ghost_stats::count(K::REENTERED);
            return T::default();
        }
        // Taken back however `settle` ends: a panic in it is caught per file,
        // and the thread would answer this file empty from then on.
        struct Settling;
        impl Drop for Settling {
            fn drop(&mut self) {
                SETTLING.with(|s| s.borrow_mut().pop());
            }
        }
        SETTLING.with(|s| s.borrow_mut().push(key));
        let settled = {
            let _settling = Settling;
            settle()
        };
        crate::util::ghost_stats::count(K::SETTLED);
        #[cfg(test)]
        self.settles.fetch_add(1, Ordering::Relaxed);
        // Kept only when nothing moved while settling: a torn answer serves
        // this read alone.
        if epoch() == before {
            self.entries.insert(path.to_path_buf(), (generation, before, settled.clone()));
        }
        settled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A panic while a file's answer settles is caught per file: the thread
    /// that caught it settles the file when it is asked again.
    #[test]
    fn a_file_whose_settling_panicked_settles_again() {
        let gates: Settled<Vec<u32>, GateTags> = Settled::default();
        let path = Path::new("/a/Foo.pm");
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gates.get_or_settle(path, 1, || 1, || panic!("settling"))));
        assert!(ended.is_err());
        assert_eq!(gates.get_or_settle(path, 1, || 1, || vec![7]), vec![7]);
    }
}
