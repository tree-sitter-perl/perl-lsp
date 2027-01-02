//! Schema and generation gates: table DDL, the version stamps
//! (schema / extract / ref-rows), and the meta-keyed hard-clear
//! validators (@INC, plugin set, analysis inputs) plus builtins
//! hydration (same meta-row pattern).

use super::*;

/// Every gate below takes its value from `cache-epochs/<gate>/`: a change
/// that makes the gated store stale adds a file there (`cache-epochs/README.md`).
const SCHEMA_VERSION: &str = crate::util::cache_epochs::SCHEMA;

/// Moves when the builder's analysis output changes shape in a way that
/// invalidates cached blobs. Unlike `SCHEMA_VERSION`, this does not drop
/// the table — stale entries are re-resolved lazily with priority.
pub const EXTRACT_VERSION: i64 = crate::util::cache_epochs::EXTRACT;

/// Moves when the ROW format of the relational ref index changes shape.
/// Unlike `EXTRACT_VERSION` (which governs the blobs), a mismatch only wipes
/// the derived `refs`/`files`/`strings` tables — the blobs stay valid and the
/// next warm re-shreds rows from the already-decoded analyses for free.
pub(super) const REF_ROWS_VERSION: &str = crate::util::cache_epochs::REF_ROWS;

/// Row format of the `stored_systems` lane (`cache-epochs/stored-rows/`).
/// Its own gate: a stored system's shape moves with the solver's terms, which
/// is no reason to wipe the ref rows, and the reverse.
pub(super) const STORED_ROWS_VERSION: &str = crate::util::cache_epochs::STORED_ROWS;

/// Fingerprint over everything that can change what a derivation CONCLUDES,
/// computed by `build.rs` at compile time.
///
/// Deliberately not a hand-maintained integer like its neighbours above. Those
/// guard SHAPE: a stale one is caught the moment a decode fails loudly. This
/// guards MEANING — a reducer edit leaves bytes that decode perfectly and
/// answer wrongly — and there is nothing downstream to notice. A version
/// someone has to remember to bump is the wrong instrument for a failure
/// nothing else can see.
pub(super) const DERIVATION_SOURCE_FINGERPRINT: &str = env!("PERL_LSP_DERIVATION_FINGERPRINT");

/// The source fingerprint, under the query budgets that steer what an
/// answer is: a stored system outlives the process that solved it, so one
/// run under other budgets would otherwise leave every later run reading
/// systems it would never have solved.
pub fn derivation_fingerprint() -> &'static str {
    static FP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FP.get_or_init(|| derivation_fingerprint_under(&Steering::of_process()))
}

/// The projection version a persisted `Surface` is stamped with.
///
/// `Surface::project` reads the witness bag, so a warm lane that re-projects
/// from a bag-EVICTED copy records a different surface for the same unchanged
/// file than the cold lane did — a warm-start freshness
/// verdict computed over a degraded projection
/// (`docs/adr/storage-engine.md`). Persisting the cold projection
/// is what makes the two lanes agree.
///
/// Its own gate, independent of `SCHEMA_VERSION`: a change to the projection
/// must invalidate persisted surfaces without dropping blobs, and a version
/// somebody has to remember to bump is the wrong instrument for a failure
/// nothing downstream can see — a stale surface deserializes cleanly and
/// simply describes a file that no longer exists in that shape.
///
/// A surface's returns are registry answers, so the stamp carries what
/// steers an answer as the derivation fingerprint does: the query budgets. A run under `--query-work 1000` persists
/// returns its budget cut, and a default run must re-project them rather
/// than read them as answers that charge nothing.
pub fn surface_version() -> &'static str {
    static STAMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STAMP.get_or_init(|| surface_stamp_under(&Steering::of_process()))
}

/// What a process's command line steers its stores by: the query budgets.
/// Split from the process read so a test can key a store under other
/// budgets than its own process's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Steering {
    budgets: crate::util::query_budget::Budgets,
}

impl Steering {
    pub(super) fn of_process() -> Steering {
        Steering { budgets: crate::util::query_budget::configured() }
    }

    /// The default budgets.
    #[cfg(test)]
    pub(super) fn default_run() -> Steering {
        Steering { budgets: crate::index::cache_policy::query_budgets(None, None) }
    }

    #[cfg(test)]
    pub(super) fn budgets(&self) -> crate::util::query_budget::Budgets {
        self.budgets
    }

    #[cfg(test)]
    pub(super) fn with_budgets(mut self, budgets: crate::util::query_budget::Budgets) -> Steering {
        self.budgets = budgets;
        self
    }
}

pub(super) fn derivation_fingerprint_under(steering: &Steering) -> String {
    under_budgets(DERIVATION_SOURCE_FINGERPRINT.to_string(), steering.budgets)
}

pub(super) fn surface_stamp_under(steering: &Steering) -> String {
    let source: &str = env!("PERL_LSP_SURFACE_FINGERPRINT");
    format!("{source}{}", answer_steering_under(steering))
}

/// What steers an answer in this process, spelled for a store key: the
/// query budgets. Every store holding a projected answer carries it (a
/// persisted Surface, a warm stub's Surface).
pub(super) fn answer_steering() -> &'static str {
    static S: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    S.get_or_init(|| answer_steering_under(&Steering::of_process()))
}

fn answer_steering_under(steering: &Steering) -> String {
    under_budgets(String::new(), steering.budgets)
}

/// A stored answer is the answer under the query budgets that solved it: one
/// its budget cut is open there and may be whole under another, so a run
/// under other budgets reads none of them.
fn under_budgets(fp: String, budgets: crate::util::query_budget::Budgets) -> String {
    format!("{fp}+budget={}", budgets.spelled())
}

#[cfg(test)]
mod fingerprint_tests {
    use super::*;

    /// Budgets steer the answers a stored system solves and a Surface projects.
    #[test]
    fn the_query_budgets_are_in_the_derivation_and_surface_keys() {
        use crate::util::query_budget::{Budgets, UNBOUNDED};
        let plain = Steering::default_run();
        let default = plain.budgets;
        for tuned in [
            Budgets { work: 1000, ..default },
            Budgets { bytes: 7, ..default },
            Budgets::UNBOUNDED,
        ] {
            let t = plain.clone().with_budgets(tuned);
            assert_ne!(derivation_fingerprint_under(&t), derivation_fingerprint_under(&plain));
            assert_ne!(surface_stamp_under(&t), surface_stamp_under(&plain));
        }
        let one = plain.clone().with_budgets(Budgets { work: UNBOUNDED, bytes: 1 });
        let other = plain.clone().with_budgets(Budgets { work: 1, bytes: UNBOUNDED });
        assert_ne!(surface_stamp_under(&one), surface_stamp_under(&other));
    }
}

/// Create the schema and run every version gate, as ONE `BEGIN IMMEDIATE`
/// transaction. Two writers open the same DB (resolver thread + workspace
/// indexer); with the check and its rebuild split across autocommit
/// statements, both read "no stamp" on a fresh file, both rebuild, and one
/// fails mid-rebuild with `table … already exists`. Under the write lock the
/// second opener waits, then finds the schema finished and changes nothing.
pub fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    in_immediate_txn(conn, || init_schema_in_txn(conn))
}

fn init_schema_in_txn(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(sql::SCHEMA_CREATE.registered())?;
    // Row-format generation for the derived tables (see REF_ROWS_VERSION).
    let rows_version: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["ref_rows_version"], |row| row.get(0))
        .ok();
    // The stamp alone is trusted too far: a DB stamped current by a build
    // whose migration didn't actually reshape the tables would never
    // re-migrate, leaving every shred failing on a missing column while
    // composition quietly masks it (refs stay resident, retrieval dead,
    // diagnostics typeless). Probe the shape the current format requires so
    // a lying stamp still triggers the rebuild.
    let shape_ok = conn
        .prepare(sql::SHAPE_FILES.registered())
        .map(|_| ())
        .and_then(|_| conn.prepare(sql::SHAPE_REFS.registered()).map(|_| ()))
        .and_then(|_| conn.prepare(sql::SHAPE_SYMS.registered()).map(|_| ()))
        .and_then(|_| conn.prepare(sql::SHAPE_HELD.registered()).map(|_| ()))
        .and_then(|_| conn.prepare(sql::SHAPE_CALLS.registered()).map(|_| ()))
        .is_ok()
        // The columns the current format DROPPED must be gone. Probing only
        // for what the new shape HAS would pass on the old twelve-column
        // table (it has those two as well), so a lying stamp would keep a
        // pre-dedup table alive and every shred would fail on the columns
        // it no longer writes.
        && conn.prepare(sql::SHAPE_REFS_DROPPED_COLUMN.registered()).is_err();
    if rows_version.as_deref() != Some(REF_ROWS_VERSION) || !shape_ok {
        // DROP, not DELETE: a format change may alter the table SHAPE, and
        // `CREATE TABLE IF NOT EXISTS` above no-ops on the old shape — a
        // row-only wipe would leave every future shred failing on a missing
        // column while composition quietly masks it (refs stay resident,
        // retrieval dead). Recreate from scratch.
        conn.execute_batch(sql::ROWS_REBUILD.registered())?;
        conn.execute(sql::META_SET.registered(), params!["ref_rows_version", REF_ROWS_VERSION])?;
        // The rebuild above DROPPED `strings`; every id a live writer memoized
        // for the previous generation is now dangling.
        bump_strings_generation(conn)?;
    }

    // The retired conclusions lane: its rows answer nothing any more.
    conn.execute_batch(sql::CONCLUSIONS_DROP.registered())?;
    // Stored systems: a DB stamped current by a build whose migration did
    // not reshape the table would keep serving rows whose stamp columns do
    // not exist, so the shape is probed as well. A row is re-solved the next time its key
    // is asked, so a rebuild costs one solve per key, never a decode.
    let stored_version: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["stored_rows_version"], |row| row.get(0))
        .ok();
    let stored_shape_ok = conn.prepare(sql::SHAPE_STORED_ROWS.registered()).is_ok();
    if stored_version.as_deref() != Some(STORED_ROWS_VERSION) || !stored_shape_ok {
        conn.execute_batch(sql::STORED_ROWS_REBUILD.registered())?;
        conn.execute(sql::META_SET.registered(), params!["stored_rows_version", STORED_ROWS_VERSION])?;
    }
    // Pre-existing tables (same schema version) predate `deps_stamp`; add it
    // in place rather than bumping SCHEMA_VERSION (a bump drops every row —
    // old rows carry 0, which validates only for empty-closure analyses, so
    // stale pack rows re-analyze while Perl caches survive the upgrade).
    let _ = conn.execute_batch(sql::MODULES_ADD_DEPS_STAMP.registered());
    // Same in-place treatment for the split-out witness bag. Pre-existing
    // rows keep their bag inside `analysis` and get a NULL here; they are
    // never READ as post-split rows, because the split bumped
    // `EXTRACT_VERSION` and every reader filters on it. So they age out by
    // re-resolution rather than needing a migration or a format probe.
    let _ = conn.execute_batch(sql::MODULES_ADD_BAG.registered());
    // Stub generation gate — stamped here so every fresh DB is writable by
    // the persist writers (their per-chunk `stub_version_current` check
    // would otherwise fail-closed until the first warm scan stamped it).
    validate_stub_version_in_txn(conn)?;

    let version: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["schema_version"], |row| row.get(0))
        .ok();

    match version.as_deref() {
        Some(SCHEMA_VERSION) => Ok(()),
        Some(_) => {
            conn.execute_batch(sql::MODULES_DROP.registered())?;
            clear_derived_rows(conn)?;
            conn.execute_batch(sql::MODULES_CREATE.registered())?;
            conn.execute(sql::META_SET.registered(), params!["schema_version", SCHEMA_VERSION])?;
            Ok(())
        }
        None => {
            conn.execute(sql::META_SET.registered(), params!["schema_version", SCHEMA_VERSION])?;
            Ok(())
        }
    }
}

/// Wipe the derived tables (`refs`/`syms`/`held`/`files`/`strings`/`stubs`/
/// `surfaces`). Runs
/// alongside every `DELETE FROM modules` hard-clear: the rows are shredded
/// from the blobs, so a generation that invalidates the blobs invalidates
/// the rows with it. Cheap to rebuild — the next warm re-shreds from the
/// decoded analyses it is loading anyway. Callers hold the write transaction
/// of the check that decided to clear, so the wipe and its generation bump
/// land together.
pub fn clear_derived_rows(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(sql::DERIVED_ROWS_CLEAR.registered())?;
    bump_strings_generation(conn)
}

/// Invalidate every cached `str_id`. The shredder memoizes interned strings
/// for the writer's lifetime — without this, a wipe would leave those ids
/// pointing at rows that no longer exist and the refs rows written after it
/// would carry dangling `name_id`s: retrieval silently dead, nothing failing
/// loudly. Every path that empties `strings` bumps this.
pub fn bump_strings_generation(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(sql::STRINGS_GENERATION_BUMP.registered(), [])
        .map(|_| ())
}

/// The current `strings` generation. `0` when unstamped (a fresh DB) — the
/// memo keys on it, so an unstamped and a stamped-1 database never share
/// cached ids.
pub fn strings_generation(conn: &Connection) -> i64 {
    conn.query_row(sql::META_GET.registered(), params!["strings_generation"], |row| {
        row.get::<_, String>(0)
    })
    .ok()
    .and_then(|v| v.parse().ok())
    .unwrap_or(0)
}

/// `meta` keys no reader asks any more: the store-wide dependency gates
/// (`inc_hash`, then `dependency_map`) — a dependency row is valid by its own
/// stamp — and the retired conclusions lane's stamps. `--gc-cache` deletes
/// them.
const RETIRED_META_KEYS: &[&str] = &[
    "inc_hash",
    "dependency_map",
    "conclusion_rows_version",
    "conclusion_generation",
    "conclusion_fingerprint",
];

/// Delete the `RETIRED_META_KEYS` rows; returns how many were present.
pub fn forget_retired_meta(conn: &Connection) -> usize {
    RETIRED_META_KEYS
        .iter()
        .map(|k| conn.execute(sql::META_DELETE.registered(), params![k]).unwrap_or(0))
        .sum()
}

/// Hydrate the in-memory `builtins` mirror from SQLite, parsing
/// `perlfunc.pod` and writing rows on first use (or when what they were
/// written from changed, `ParsedBuiltins::stamp`). Returns the populated
/// map. Keyed in `meta` under `builtins_perl_version`: mismatch wipes
/// the table and re-parses, same pattern as `validate_plugin_fingerprint`.
pub fn hydrate_builtins(conn: &Connection) -> rusqlite::Result<DashMap<String, String>> {
    let map: DashMap<String, String> = DashMap::new();

    let stored: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["builtins_perl_version"], |row| row.get(0))
        .ok();

    let parsed = crate::index::builtins_pod::parse_perlfunc();

    let need_parse = match (&stored, &parsed) {
        (Some(s), Some(p)) => *s != p.stamp(),
        (None, Some(_)) => true,
        _ => false, // no parse + no cache rows we trust → leave map empty
    };

    if need_parse {
        if let Some(p) = parsed.as_ref() {
            // Clear, refill and stamp together: a stamp that lands without its
            // rows would serve an empty table as current from then on.
            in_immediate_txn(conn, || {
                conn.execute(sql::BUILTINS_CLEAR.registered(), [])?;
                let mut stmt = conn.prepare(sql::BUILTINS_INSERT.registered())?;
                for (name, doc) in &p.entries {
                    stmt.execute(params![name, doc])?;
                }
                conn.execute(
                    sql::META_SET.registered(),
                    params!["builtins_perl_version", p.stamp()],
                )?;
                Ok(())
            })?;
            log::info!("Indexed {} Perl builtins from {}", p.entries.len(), p.perl_version);
        }
    }

    // Read whatever's in the table now (either freshly written, or
    // the same rows from a prior run) into the in-memory mirror.
    let mut stmt = conn.prepare(sql::BUILTINS_ALL.registered())?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for r in rows {
        if let Ok((name, doc)) = r {
            map.insert(name, doc);
        }
    }
    Ok(map)
}

/// Drop the stored systems when the derivation that solved them changed.
///
/// Deliberately NOT a `modules` wipe. A source change invalidates what a
/// stored system MEANS while leaving every blob valid, so the right cost is
/// one solve per key asked again, never a re-parse of the corpus.
///
/// Same meta-row shape as `validate_plugin_fingerprint`, including the
/// IMMEDIATE transaction: two validators racing on a missing stamp would both
/// clear, and the second would delete rows the first had just written.
pub fn validate_derivation_fingerprint(
    conn: &Connection,
    fingerprint: &str,
) -> rusqlite::Result<()> {
    in_immediate_txn(conn, || validate_derivation_fingerprint_inner(conn, fingerprint))
}

fn validate_derivation_fingerprint_inner(
    conn: &Connection,
    fingerprint: &str,
) -> rusqlite::Result<()> {
    let stored: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["derivation_fingerprint"], |row| row.get(0))
        .ok();
    if stored.as_deref() != Some(fingerprint) {
        log::info!(
            "Derivation changed (was {:?}, now {}), clearing stored systems \
             (blobs kept — each key is solved again when it is next asked)",
            stored,
            fingerprint
        );
        conn.execute(sql::STORED_ROWS_CLEAR.registered(), [])?;
        conn.execute(sql::META_SET.registered(), params!["derivation_fingerprint", fingerprint])?;
    }
    Ok(())
}

/// Drop the module cache when the plugin set has changed since the last
/// run. `fingerprint` is the value returned by
/// `plugin::rhai_host::plugin_fingerprint()` — a hash over bundled
/// plugin sources plus every `.rhai` in `$PERL_LSP_PLUGIN_DIR`.
///
/// Without this check, a plugin author who edits a `.rhai`, restarts
/// the LSP, and inspects a cross-file query will see the *old*
/// plugin's emissions in the cached `FileAnalysis` blobs — making
/// plugin QA impossible.
pub fn validate_plugin_fingerprint(conn: &Connection, fingerprint: &str) -> rusqlite::Result<()> {
    // IMMEDIATE: check-and-stamp must be atomic against the other writer
    // (resolver thread vs workspace indexer) — two validators both reading
    // a missing stamp would both hard-clear, the second deleting rows the
    // first writer committed in between.
    in_immediate_txn(conn, || validate_plugin_fingerprint_inner(conn, fingerprint))
}

fn validate_plugin_fingerprint_inner(conn: &Connection, fingerprint: &str) -> rusqlite::Result<()> {
    let stored: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["plugin_fingerprint"], |row| row.get(0))
        .ok();

    if stored.as_deref() != Some(fingerprint) {
        log::info!(
            "Plugin set changed (was {:?}, now {}), clearing module cache",
            stored,
            fingerprint
        );
        conn.execute(sql::MODULES_CLEAR.registered(), [])?;
        clear_derived_rows(conn)?;
        // A stored row may carry a plugin's contract for its reader to
        // apply (`StoredQuestion::Stated`): a new plugin set states others.
        conn.execute(sql::STORED_ROWS_CLEAR.registered(), [])?;
        conn.execute(sql::META_SET.registered(), params!["plugin_fingerprint", fingerprint])?;
    }
    Ok(())
}

/// Drop the modules table when the driver's external analysis inputs (the
/// C++ toolchain: system include roots, predefined macros — or its probe
/// FAILURE) changed since the rows were written. Same meta-row pattern as
/// `validate_plugin_fingerprint`: a generation built under degraded/different
/// inputs must not be served under the current ones (H8).
pub fn validate_input_fingerprint(conn: &Connection, fingerprint: u64) -> rusqlite::Result<()> {
    // Same atomic check-and-stamp rationale as `validate_plugin_fingerprint`.
    in_immediate_txn(conn, || validate_input_fingerprint_inner(conn, fingerprint))
}

fn validate_input_fingerprint_inner(conn: &Connection, fingerprint: u64) -> rusqlite::Result<()> {
    let fingerprint = format!("{:016x}", fingerprint);
    let stored: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["input_fingerprint"], |row| row.get(0))
        .ok();

    if stored.as_deref() != Some(&fingerprint) {
        log::info!(
            "Analysis inputs changed (was {:?}, now {}), clearing module cache",
            stored,
            fingerprint
        );
        conn.execute(sql::MODULES_CLEAR.registered(), [])?;
        clear_derived_rows(conn)?;
        conn.execute(sql::META_SET.registered(), params!["input_fingerprint", fingerprint])?;
    }
    Ok(())
}

/// Run `body` inside `BEGIN IMMEDIATE`, committing on `Ok` and rolling back
/// on `Err`. IMMEDIATE takes the write lock up front, so a check-and-stamp
/// validator's read cannot race the other writer's clear.
///
/// A failed COMMIT rolls back too: the gates run on the connection that later
/// becomes the persist writer, and a transaction left open there holds the
/// write lock and fails every later chunk's BEGIN.
pub(crate) fn in_immediate_txn<T>(
    conn: &Connection,
    body: impl FnOnce() -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    conn.execute_batch(sql::TXN_BEGIN_IMMEDIATE.registered())?;
    let finished = body().and_then(|v| conn.execute_batch(sql::TXN_COMMIT.registered()).map(|()| v));
    if finished.is_err() {
        let _ = conn.execute_batch(sql::TXN_ROLLBACK.registered());
    }
    finished
}

/// Run `body` as one savepoint: every write it makes lands, or none does.
/// Nests inside the caller's transaction (a persist chunk) or another unit —
/// SQLite resolves the shared name to the innermost — and is its own
/// transaction outside one, so a single-file writer gets the same unit.
pub(crate) fn in_savepoint<T>(
    conn: &Connection,
    body: impl FnOnce() -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    conn.execute_batch(sql::SAVEPOINT_UNIT.registered())?;
    let finished =
        body().and_then(|v| conn.execute_batch(sql::RELEASE_UNIT.registered()).map(|()| v));
    if finished.is_err() {
        let _ = conn.execute_batch(sql::ROLLBACK_TO_UNIT.registered());
        let _ = conn.execute_batch(sql::RELEASE_UNIT.registered());
    }
    finished
}
