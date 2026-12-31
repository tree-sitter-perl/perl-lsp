//! Warm stubs: the register-from-Surface payload persisted beside each
//! pack blob — codec, version gate, and the guarded write/delete seams.

use super::*;

/// The register-from-Surface warm payload: everything bulk registration
/// derives from a WHOLE analysis, precomputed at persist time so warm
/// start never decodes the full blob. `skeleton` is the bag/refs/symbols-
/// stripped analysis — the exact struct the resident copy would be, so
/// all present-view routing and rehydration behave identically to a
/// full-decode-then-strip warm by construction.
pub struct WarmStub {
    pub feed: Vec<crate::model::file_analysis::FiledName>,
    pub specs: Vec<(String, String)>,
    pub surface: crate::model::surface::Surface,
    pub skeleton: FileAnalysis,
}

/// Moves (`cache-epochs/stub/`) when the stub's MEANING changes without breaking its bincode
/// decode (a decode break self-heals to the full-blob path). Mismatch
/// wipes the `stubs` table; the next warm backfills from full decodes.
const STUB_VERSION: &str = crate::util::cache_epochs::STUB;

/// The stamp the `stubs` table is gated on: `STUB_VERSION`, and what steers
/// the answers its Surfaces project (`schema::answer_steering`), so a run
/// under other budgets or switches wipes the table rather than reading
/// another run's returns.
fn stub_stamp() -> &'static str {
    static S: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    S.get_or_init(|| format!("{STUB_VERSION}{}", super::answer_steering()))
}

/// Gate the `stubs` table on the current stub generation — call once
/// before a stub-consuming warm scan. Check-and-clear is one IMMEDIATE
/// transaction, like every generation gate: two gates both reading a stale
/// stamp would both clear, the second deleting stubs written in between.
pub fn validate_stub_version(conn: &Connection) {
    if let Err(e) = in_immediate_txn(conn, || validate_stub_version_in_txn(conn)) {
        log::warn!("stub generation gate failed: {e}");
    }
}

/// The gate's body, for a caller already holding the write transaction
/// (`init_schema`).
pub(super) fn validate_stub_version_in_txn(conn: &Connection) -> rusqlite::Result<()> {
    let cur: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["stub_version"], |r| r.get(0))
        .ok();
    if cur.as_deref() == Some(stub_stamp()) {
        return Ok(());
    }
    conn.execute(sql::STUBS_CLEAR.registered(), [])?;
    conn.execute(sql::META_SET.registered(), params!["stub_version", stub_stamp()])?;
    Ok(())
}

/// Encode by reference (`&[T]` and `Vec<T>` share a bincode encoding) so
/// the persist path never clones the feed/surface/skeleton it already holds.
pub fn encode_stub(
    feed: &[crate::model::file_analysis::FiledName],
    specs: &[(String, String)],
    surface: &crate::model::surface::Surface,
    skeleton: &FileAnalysis,
) -> Option<Vec<u8>> {
    let bin = bincode::serialize(&(feed, specs, surface, skeleton)).ok()?;
    zstd::encode_all(bin.as_slice(), ZSTD_LEVEL).ok()
}

pub fn decode_stub(blob: &[u8]) -> Option<WarmStub> {
    let bin = super::unzstd(blob)?;
    let (feed, specs, surface, mut skeleton): (
        Vec<crate::model::file_analysis::FiledName>,
        Vec<(String, String)>,
        crate::model::surface::Surface,
        FileAnalysis,
    ) = bincode::deserialize(&bin).ok()?;
    skeleton.after_deserialize();
    // The eviction flags are `#[serde(skip)]` because a decoded BLOB is
    // whole; the stub's skeleton is the opposite — stripped on all three
    // axes by construction. Re-mark it, or its empty bag/refs/symbols
    // would read as "no facts" instead of "on disk".
    skeleton.evict_to(crate::model::file_analysis::Residency::Skeleton);
    Some(WarmStub { feed, specs, surface, skeleton })
}

/// The single speller of stub-row removal — every modules-row rewrite or
/// invalidation routes here so a schema change edits one string.
pub fn delete_stub(conn: &Connection, path: &str) {
    let _ = conn.execute(sql::STUB_DELETE.registered(), params![path]);
}

pub fn save_stub(conn: &Connection, path: &str, blob: &[u8]) {
    let r = conn.execute(sql::STUB_SAVE.registered(), params![path, blob]);
    if let Err(e) = r {
        log::warn!("Failed to save warm stub for '{}': {}", path, e);
    }
}

/// Deferred-backfill guard: insert only while the modules row still carries
/// `stamp`. A concurrent pack invalidation may rewrite the row (deleting
/// its stub) between the warm scan that encoded this stub and this deferred
/// write — re-inserting would revive the pre-edit generation under a
/// fresh-looking row.
pub fn save_stub_if_current(conn: &Connection, path: &str, blob: &[u8], stamp: (i64, i64)) {
    let _ = conn.execute(
        sql::STUB_SAVE_IF_CURRENT.registered(),
        params![path, blob, stamp.0, stamp.1],
    );
}

/// Cheap per-chunk re-check for writers: a concurrent process running a
/// DIFFERENT stub generation may wipe + restamp the table mid-session;
/// writing this generation's stubs under the other generation's stamp
/// would serve mixed meanings to the next warm.
pub fn stub_version_current(conn: &Connection) -> bool {
    conn.query_row(sql::META_GET.registered(), params!["stub_version"], |r| {
        r.get::<_, String>(0)
    })
    .map(|v| v == stub_stamp())
    .unwrap_or(false)
}
