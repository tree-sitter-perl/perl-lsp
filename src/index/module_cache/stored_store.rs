//! Persistence for stored systems (`solver::stored`): one row per (file,
//! asked key), stamped with the sealed bag of the file it was solved from
//! (`FileAnalysis::equations_stamp`). Validity is the reader's compare
//! against the stamp of the copy it holds now: a row of any other state of
//! the file reads absent, so nothing has to remember to delete one.

use super::*;
use crate::model::witnesses::solver::stored::{StoredKey, StoredRow};

/// The key's bytes, the row's other column. Deterministic: bincode of a
/// value with no map in it.
pub fn stored_key_bytes(key: &StoredKey) -> Option<Vec<u8>> {
    bincode::serialize(key).ok()
}

/// The row for `key` in `path`, with the fingerprint it was stamped with.
pub fn load_stored_row(conn: &Connection, path: &str, key: &[u8]) -> Option<(u64, StoredRow)> {
    let (fp, blob): (i64, Vec<u8>) = conn
        .prepare_cached(sql::STORED_ROWS_LOAD.registered())
        .ok()?
        .query_row(params![path, key], |row| Ok((row.get(0)?, row.get(1)?)))
        .ok()?;
    let bin = super::unzstd(&blob)?;
    Some((fp as u64, bincode::deserialize(&bin).ok()?))
}

/// Drop every row of `path`: a file the store no longer holds keeps none.
pub fn forget_stored_rows(conn: &Connection, path: &str) {
    if let Err(e) = conn.execute(sql::STORED_ROWS_DELETE_PATH.registered(), params![path]) {
        log::warn!("stored rows: could not forget '{path}': {e}");
    }
}

/// Write one row, replacing what the key held. `false` when it would not
/// encode or the store refused it: the key is solved again next time.
pub fn save_stored_row(conn: &Connection, path: &str, key: &[u8], fingerprint: u64, row: &StoredRow) -> bool {
    let Ok(bin) = bincode::serialize(row) else { return false };
    let Ok(blob) = zstd::encode_all(bin.as_slice(), ZSTD_LEVEL) else { return false };
    conn.prepare_cached(sql::STORED_ROWS_SAVE.registered())
        .and_then(|mut s| s.execute(params![path, key, fingerprint as i64, blob]))
        .is_ok()
}
