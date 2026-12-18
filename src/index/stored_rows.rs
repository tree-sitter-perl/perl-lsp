//! The stored-systems lane (`solver::stored`): the rows a dependency keeps
//! per asked key, read and written through the derived store.
//!
//! Rows live on disk only. A read is one point lookup; a recorded row is
//! written at once, so no run has to remember to flush, and a reader in the
//! same run finds it the next time the key is asked. What stays in memory is
//! the set of keys being solved now, so two asks never solve one key at once.

use crate::model::witnesses::solver::stored::{StoredKey, StoredRow};
use dashmap::DashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Load = Box<dyn Fn(&Path, &StoredKey) -> Option<(u64, StoredRow)> + Send + Sync>;
type Save = Box<dyn Fn(&Path, &StoredKey, u64, &StoredRow) -> bool + Send + Sync>;

pub struct StoredRows {
    recording: DashMap<(PathBuf, StoredKey), ()>,
    load: Load,
    save: Save,
}

impl StoredRows {
    pub fn new(
        load: impl Fn(&Path, &StoredKey) -> Option<(u64, StoredRow)> + Send + Sync + 'static,
        save: impl Fn(&Path, &StoredKey, u64, &StoredRow) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self { recording: DashMap::new(), load: Box::new(load), save: Box::new(save) }
    }

    /// The row for `key`, when it was solved from the file whose surface
    /// fingerprints to `fingerprint`.
    pub fn get(&self, path: &Path, key: &StoredKey, fingerprint: u64) -> Option<Arc<StoredRow>> {
        let Some((fp, row)) = crate::util::ghost_stats::timed("storedrow.load", || (self.load)(path, key)) else {
            crate::util::ghost_stats::count("storedrow.absent");
            return None;
        };
        if fp != fingerprint {
            crate::util::ghost_stats::count("storedrow.stale");
            return None;
        }
        crate::util::ghost_stats::count("storedrow.valid");
        Some(Arc::new(row))
    }

    /// Whether this ask solves `key`: no valid row, and no other ask is
    /// solving it.
    pub fn reserve(&self, path: &Path, key: &StoredKey, fingerprint: u64) -> bool {
        if self.recording.contains_key(&(path.to_path_buf(), key.clone())) || self.get(path, key, fingerprint).is_some() {
            return false;
        }
        self.recording.insert((path.to_path_buf(), key.clone()), ()).is_none()
    }

    /// Keep what a reserved ask solved, and release the key.
    pub fn record(&self, path: &Path, key: &StoredKey, fingerprint: u64, row: StoredRow) {
        if row.about_the_file() && !(self.save)(path, key, fingerprint, &row) {
            crate::util::ghost_stats::count("storedrow.save_refused");
        }
        self.recording.remove(&(path.to_path_buf(), key.clone()));
    }
}

/// `PERL_LSP_NO_STORED_EQUATIONS=1`: every key reads its file, as before
/// stored systems.
pub fn stored_equations_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::var_os("PERL_LSP_NO_STORED_EQUATIONS").is_some_and(|v| v != "0" && !v.is_empty()))
}
