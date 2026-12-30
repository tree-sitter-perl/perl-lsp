//! The stored-systems lane (`solver::stored`): the rows a dependency keeps
//! per asked key, read and written through the derived store.
//!
//! Rows live on disk only. A read is one point lookup; a recorded row is
//! written at once, so no run has to remember to flush, and a reader in the
//! same run finds it the next time the key is asked. What stays in memory is
//! which thread is solving which key, so an ask beneath a key's own solve
//! follows it live. Another thread's ask solves the key too: what it would
//! follow live is many times what the row costs.

use crate::model::witnesses::solver::stored::{StoredKey, StoredRow};
use dashmap::DashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::ThreadId;

type Load = Box<dyn Fn(&Path, &StoredKey) -> Option<(u64, StoredRow)> + Send + Sync>;
type Save = Box<dyn Fn(&Path, &StoredKey, u64, &StoredRow) -> bool + Send + Sync>;

/// One thread's solve of one key.
type Solve = (ThreadId, PathBuf, StoredKey);

fn solve_here(path: &Path, key: &StoredKey) -> Solve {
    (std::thread::current().id(), path.to_path_buf(), key.clone())
}

#[cfg(test)]
pub(crate) type InMemory = std::collections::HashMap<(PathBuf, Vec<u8>), (u64, StoredRow)>;

pub struct StoredRows {
    recording: DashMap<Solve, ()>,
    load: Load,
    save: Save,
}

impl StoredRows {
    fn new(
        load: impl Fn(&Path, &StoredKey) -> Option<(u64, StoredRow)> + Send + Sync + 'static,
        save: impl Fn(&Path, &StoredKey, u64, &StoredRow) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self { recording: DashMap::new(), load: Box::new(load), save: Box::new(save) }
    }

    /// Rows in the derived store of `lang` under `cache_key`.
    pub fn on_disk(cache_key: Option<String>, lang: &'static str) -> Self {
        use crate::index::module_cache as cache;
        let write_key = cache_key.clone();
        // One retained connection for the store's lifetime, not an open per
        // read: a fresh open (WAL handshake + the CANTOPEN retry ladder)
        // measured 5.1 ms against the ~µs SELECT it serves. `RetainedReader`
        // reopens on inode change, so `--clear-cache` mid-session is still
        // picked up.
        let retained = cache::RetainedReader::new();
        // One writer for the lane, opened on the first row: a row is a
        // point insert, and the mutex is held only for it.
        let writer: std::sync::Mutex<Option<rusqlite::Connection>> = std::sync::Mutex::new(None);
        Self::new(
            move |path, key| {
                let dir = cache::cache_dir_for_workspace(cache_key.as_deref())?;
                let db = cache::db_path_for(&dir, lang);
                let k = cache::stored_key_bytes(key)?;
                retained
                    .with(|| cache::open_reader_retrying(&db).ok(), |conn| cache::load_stored_row(conn, &path.to_string_lossy(), &k))
                    .flatten()
            },
            move |path, key, fp, row| {
                let Some(k) = cache::stored_key_bytes(key) else { return false };
                let Ok(mut w) = writer.lock() else { return false };
                if w.is_none() {
                    *w = cache::open_cache_db(write_key.as_deref(), lang);
                }
                w.as_ref().is_some_and(|c| cache::save_stored_row(c, &path.to_string_lossy(), &k, fp, row))
            },
        )
    }

    /// Rows solved for each ask and kept by none: an index whose store is not
    /// known yet answers through them like any other.
    pub fn kept_nowhere() -> Self {
        Self::new(|_, _| None, |_, _, _, _| false)
    }

    /// Rows in `rows`, by file and key.
    #[cfg(test)]
    pub(crate) fn in_memory(rows: Arc<std::sync::Mutex<InMemory>>) -> Self {
        use crate::index::module_cache::stored_key_bytes;
        let saved = Arc::clone(&rows);
        Self::new(
            move |path, key| rows.lock().unwrap().get(&(path.to_path_buf(), stored_key_bytes(key)?)).cloned(),
            move |path, key, stamp, row| {
                let Some(k) = stored_key_bytes(key) else { return false };
                saved.lock().unwrap().insert((path.to_path_buf(), k), (stamp, row.clone()));
                true
            },
        )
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

    /// Whether this ask solves `key`: no valid row, and it is not asked
    /// beneath its own solve. A solve elsewhere is not waited for, as each
    /// of two threads could hold the row the other waits for.
    pub fn reserve(&self, path: &Path, key: &StoredKey, fingerprint: u64) -> bool {
        let solve = solve_here(path, key);
        if self.recording.contains_key(&solve) || self.get(path, key, fingerprint).is_some() {
            return false;
        }
        self.recording.insert(solve, ()).is_none()
    }

    /// Keep what a reserved ask solved, and release the key.
    pub fn record(&self, path: &Path, key: &StoredKey, fingerprint: u64, row: StoredRow) {
        if row.about_the_file() && !(self.save)(path, key, fingerprint, &row) {
            crate::util::ghost_stats::count("storedrow.save_refused");
        }
        self.recording.remove(&solve_here(path, key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::witnesses::{ArgCount, ConclusionKey};

    /// Beneath its own solve a key is followed live, or it never ends.
    /// Another thread's ask, made while the first still solves, solves it too.
    #[test]
    fn only_the_thread_solving_a_key_is_refused_it() {
        let rows = StoredRows::new(|_, _| None, |_, _, _, _| true);
        let path = Path::new("/t/Big.pm");
        let key = StoredKey { key: ConclusionKey::returns_of("Big", "new"), receiver: true, nargs: 0, passed_as: Vec::new(), arity: ArgCount::NoCall, demand: None };
        assert!(rows.reserve(path, &key, 1));
        assert!(!rows.reserve(path, &key, 1), "asked beneath its own solve");
        assert!(std::thread::scope(|s| s.spawn(|| rows.reserve(path, &key, 1)).join().unwrap()), "asked by another thread");
        rows.record(path, &key, 1, StoredRow::Nothing);
        assert!(rows.reserve(path, &key, 1), "solved and refused by the store: solved again");
    }
}
