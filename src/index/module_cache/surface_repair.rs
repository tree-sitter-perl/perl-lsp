//! Re-deriving persisted surfaces a projection change left behind.
//!
//! A warm lane records the surface the cold lane persisted beside the blob
//! (`docs/adr/storage-engine.md`); after `Surface::project` changes, every
//! stored surface carries the old version and no warm lane can produce a new
//! one, because the warm copy is bag-evicted. The repair decodes each such row
//! WITH its bag and writes the current projection, in the gaps where the
//! resolver thread would otherwise wait.

use super::*;

/// Paths holding a valid blob but no persisted surface at the current
/// projection version.
///
/// Enumerated by QUERY rather than by remembering what a clear touched: "which
/// rows are missing" is a question the store can always answer. A row below
/// `EXTRACT_VERSION` is going to be re-parsed anyway, so it is left out.
pub fn paths_needing_surface_repair(conn: &Connection) -> Vec<String> {
    let mut stmt = match conn.prepare(sql::SURFACE_REPAIR_FRONTIER.registered()) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("surface repair: could not enumerate frontier: {e}");
            return Vec::new();
        }
    };
    let rows = stmt.query_map(params![super::EXTRACT_VERSION, super::surface_version()], |r| {
        r.get::<_, String>(0)
    });
    match rows {
        Ok(it) => it.filter_map(|r| r.ok()).collect(),
        Err(e) => {
            log::warn!("surface repair: frontier query failed: {e}");
            Vec::new()
        }
    }
}

/// The surface of the workspace file stored at `path`: the one the cold lane
/// persisted, else projected afresh from the row with its bag. `None` when
/// the row can say neither, so the file has to be read again.
pub fn workspace_surface(conn: &Connection, path: &str) -> Option<crate::model::surface::Surface> {
    super::load_surface(conn, path).or_else(|| {
        crate::util::ghost_stats::count("surface.projected_from_row");
        let fa = super::load_one_diag(conn, path, true).ok()?;
        let _answer_memo = crate::model::witnesses::FoldMemoScope::enter();
        Some(crate::model::surface::Surface::project(&fa))
    })
}

/// The depth a stored row is solved at: its tier's, a workspace row winning
/// as it does in `load_one_diag`.
fn row_depth(conn: &Connection, path: &str) -> crate::model::surface::SurfaceDepth {
    let only_dependency = conn
        .query_row(
            sql::MODULE_ONLY_DEPENDENCY.registered(),
            params![path, super::EXTRACT_VERSION],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    match only_dependency {
        true => super::surface_depth_of_source(super::DEPENDENCY_SOURCE),
        false => crate::model::surface::SurfaceDepth::Solved,
    }
}

/// How many paths one repair slice takes.
///
/// Small on purpose. The slice runs where the resolver thread would otherwise
/// be blocked on its condvar, so its length is the worst-case delay a real
/// resolve request waits behind — a latency bound, not a throughput knob.
pub const REPAIR_SLICE: usize = 32;

/// Re-project one slice of the frontier and store it. Returns how many landed.
///
/// The decode and the projection happen OUTSIDE the transaction, and only the
/// writes go inside it, so SQLite's write lock is not held across CPU work.
pub fn repair_surfaces_slice(conn: &Connection, paths: &[String]) -> usize {
    let projected: Vec<(&String, Vec<u8>)> = paths
        .iter()
        .filter_map(|path| {
            // WITH the bag: the projection reads witnesses, and a bagless
            // decode would project a smaller file than the one on disk.
            let fa = super::load_one_diag(conn, path, true).ok()?;
            let depth = row_depth(conn, path);
            let _answer_memo = crate::model::witnesses::FoldMemoScope::enter();
            let surface = crate::model::surface::Surface::project_at(&fa, depth);
            match super::encode_surface(&surface) {
                Some(bytes) if !bytes.is_empty() => Some((path, bytes)),
                _ => {
                    crate::util::ghost_stats::count("repair.nothing_to_store");
                    None
                }
            }
        })
        .collect();
    if projected.is_empty() {
        return 0;
    }
    if conn.execute_batch(sql::TXN_BEGIN_IMMEDIATE.registered()).is_err() {
        log::warn!("surface repair: txn open failed; the slice defers to the next pass");
        return 0;
    }
    let mut landed = 0usize;
    for (path, surface) in &projected {
        match conn.execute(sql::SURFACE_SAVE.registered(), params![path, super::surface_version(), surface]) {
            Ok(_) => landed += 1,
            Err(e) => log::warn!("surface repair: store failed for '{path}': {e}"),
        }
    }
    if let Err(e) = conn.execute_batch(sql::TXN_COMMIT.registered()) {
        log::warn!("surface repair: commit failed: {e}");
        let _ = conn.execute_batch(sql::TXN_ROLLBACK.registered());
        return 0;
    }
    crate::util::ghost_stats::count_by("repair.surfaces", landed as u64);
    landed
}
