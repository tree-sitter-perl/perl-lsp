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

/// Row format of the `conclusions` lane. Moves on any change to the row's
/// SHAPE or to what its stamp means (`cache-epochs/conclusion-rows/`).
///
/// Separate from `REF_ROWS_VERSION` because the lanes fail differently: a
/// stale ref row answers a retrieval wrongly, a stale conclusion row answers
/// a TYPE wrongly. Sharing one version would make either change wipe both.
pub(super) const CONCLUSION_ROWS_VERSION: &str = crate::util::cache_epochs::CONCLUSION_ROWS;

/// Row format of the `stored_systems` lane (`cache-epochs/stored-rows/`).
/// Its own gate: a stored system's shape moves with the solver's terms, which
/// is no reason to wipe conclusions, and the reverse.
pub(super) const STORED_ROWS_VERSION: &str = crate::util::cache_epochs::STORED_ROWS;

/// Fingerprint over everything that can change what a derivation CONCLUDES,
/// computed by `build.rs` at compile time.
///
/// Deliberately not a hand-maintained integer like its neighbours above. Those
/// guard SHAPE: a stale one is caught the moment a decode fails loudly. This
/// guards MEANING — a reducer edit leaves bytes that decode perfectly and
/// answer wrongly — and there is nothing downstream to notice. A version
/// someone has to remember to bump is the wrong instrument for a failure
/// nothing else can see (`docs/adr/conclusion-layer.md`).
pub(super) const CONCLUSION_SOURCE_FINGERPRINT: &str = env!("PERL_LSP_CONCLUSION_FINGERPRINT");

/// The source fingerprint, plus the ENV that steers what a bake produces.
///
/// Source alone is not the derivation. `PERL_LSP_MINT_LINKS` and
/// `PERL_LSP_NO_BAKE` change what gets STORED, and their output outlives the
/// process that wrote it — so one measurement run under a flag leaves every
/// later run reading maps it would never have baked, with nothing to notice.
/// Caught the honest way: a `--check` under `MINT_LINKS=1` took a gold row from
/// PASS to FAIL for every subsequent run until the cache was wiped by hand, and
/// the failure looked exactly like a code regression.
///
/// Consult-side flags (`PERL_LSP_CONCL_EQUIV`, `PERL_LSP_NO_TRUST_ABSENT`)
/// deliberately stay OUT: they change how a stored map is READ, not what it
/// contains, so folding them in would discard a good cache on every
/// measurement.
pub fn conclusion_fingerprint() -> &'static str {
    static FP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FP.get_or_init(|| conclusion_fingerprint_under(&Steering::of_process()))
}

/// The projection version a persisted `Surface` is stamped with.
///
/// `Surface::project` reads the witness bag, so a warm lane that re-projects
/// from a bag-EVICTED copy records a different surface for the same unchanged
/// file than the cold lane did — measured at 76.7% of conclusions rows
/// rejected against rows that were in fact correct, and a warm-start freshness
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
/// steers an answer as the conclusion fingerprint does: the solver's
/// switches and the query budgets. A run under `--query-work 1000` persists
/// returns its budget cut, and a default run must re-project them rather
/// than read them as answers that charge nothing.
pub fn surface_version() -> &'static str {
    static STAMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STAMP.get_or_init(|| surface_stamp_under(&Steering::of_process()))
}

/// The extract version a blob is stamped with: `EXTRACT_VERSION`, moved by
/// a switch that changes what the builder extracts (`EXTRACT_STEERING_FLAGS`),
/// so a blob made under one setting is stale under another, both ways.
pub fn extract_version() -> i64 {
    static V: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *V.get_or_init(|| extract_version_under(&Steering::of_process()))
}

/// The env vars that change what a bake STORES. Consult-side flags do not
/// belong here — see `conclusion_fingerprint`. The solver's switches
/// (`ANSWER_STEERING_FLAGS`) are the tail: they change the answers a bake
/// stores and a Surface projects. `PERL_LSP_READ_AUDIT` is not one (it
/// compares the asker's answer with a shared one and serves the asker's),
/// nor `PERL_LSP_BUDGET_TRACE` (it writes a file).
const BAKE_STEERING_FLAGS: [&str; 8] = [
    "PERL_LSP_MINT_LINKS",
    "PERL_LSP_NO_BAKE",
    "PERL_LSP_SAFE_CUTS",
    "PERL_LSP_RECV_CLASS",
    "PERL_LSP_READ_ARGS",
    "PERL_LSP_LOOP_STOPS",
    "PERL_LSP_BUDGET_COLD",
    // A dependency's persisted surface is solved or structure-only by it.
    "PERL_LSP_EAGER_DEPS",
];

/// The switches that change what an answer IS: the tail of
/// `BAKE_STEERING_FLAGS`.
fn answer_steering_flags() -> &'static [&'static str] {
    &BAKE_STEERING_FLAGS[2..]
}

/// The switches that change what the builder extracts: `SAFE_CUTS`'s
/// `callbacks` cut decides whether a closure's part write mints a join
/// (`control.rs::body_joins`, run by the builder).
const EXTRACT_STEERING_FLAGS: [&str; 1] = ["PERL_LSP_SAFE_CUTS"];

/// What a process's environment and command line steer its stores by: each
/// steering flag's value, and the query budgets. Split from the env read so
/// a test can key a store under other steering than its own process's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Steering {
    flags: Vec<(&'static str, Option<String>)>,
    budgets: crate::util::query_budget::Budgets,
}

impl Steering {
    pub(super) fn of_process() -> Steering {
        Steering {
            flags: BAKE_STEERING_FLAGS.iter().map(|f| (*f, std::env::var(f).ok())).collect(),
            budgets: crate::util::query_budget::configured(),
        }
    }

    /// No switch set, under the default budgets.
    #[cfg(test)]
    pub(super) fn default_run() -> Steering {
        Steering {
            flags: BAKE_STEERING_FLAGS.iter().map(|f| (*f, None)).collect(),
            budgets: crate::index::cache_policy::query_budgets(None, None),
        }
    }

    #[cfg(test)]
    pub(super) fn with_flag(mut self, flag: &str, value: &str) -> Steering {
        let slot = self.flags.iter_mut().find(|(f, _)| *f == flag).expect("a steering flag");
        slot.1 = Some(value.to_string());
        self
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

    /// `+FLAG=value` for each of `among` that is set, in declaration order.
    fn spelled(&self, among: &[&str]) -> String {
        let mut out = String::new();
        for (flag, value) in &self.flags {
            if let (true, Some(v)) = (among.contains(flag), value) {
                out.push('+');
                out.push_str(flag);
                out.push('=');
                out.push_str(v);
            }
        }
        out
    }
}

pub(super) fn conclusion_fingerprint_under(steering: &Steering) -> String {
    under_budgets(format!("{CONCLUSION_SOURCE_FINGERPRINT}{}", steering.spelled(&BAKE_STEERING_FLAGS)), steering.budgets)
}

pub(super) fn surface_stamp_under(steering: &Steering) -> String {
    let source: &str = env!("PERL_LSP_SURFACE_FINGERPRINT");
    format!("{source}{}", answer_steering_under(steering))
}

/// What steers an answer in this process, spelled for a store key: the
/// solver's switches and the query budgets. Every store holding a projected
/// answer carries it (a persisted Surface, a warm stub's Surface).
pub(super) fn answer_steering() -> &'static str {
    static S: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    S.get_or_init(|| answer_steering_under(&Steering::of_process()))
}

fn answer_steering_under(steering: &Steering) -> String {
    under_budgets(steering.spelled(answer_steering_flags()), steering.budgets)
}

pub(super) fn extract_version_under(steering: &Steering) -> i64 {
    let spelled = steering.spelled(&EXTRACT_STEERING_FLAGS);
    if spelled.is_empty() {
        return EXTRACT_VERSION;
    }
    // FNV-1a: the same in every process and on every toolchain.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in EXTRACT_VERSION.to_le_bytes().iter().chain(spelled.as_bytes()) {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h as i64
}

/// A baked answer is the answer under the query budgets that baked it: one
/// its budget cut is open there and may be whole under another, so a run
/// under other budgets reads none of them.
fn under_budgets(fp: String, budgets: crate::util::query_budget::Budgets) -> String {
    format!("{fp}+budget={}", budgets.spelled())
}

#[cfg(test)]
mod fingerprint_tests {
    use super::*;

    /// Every steering switch, set to any value, moves the key of every store
    /// it reaches, because what it steers OUTLIVES the process that wrote it.
    ///
    /// Base-verify by dropping a flag from `BAKE_STEERING_FLAGS`: this fails,
    /// and the failure it stands in for does not — one `--check` under
    /// `PERL_LSP_MINT_LINKS=1` left a gold row failing for every later run
    /// until the cache was wiped by hand, looking exactly like a code
    /// regression.
    #[test]
    fn a_steering_flag_changes_the_key_of_every_store_it_reaches() {
        let plain = Steering::default_run();
        for flag in BAKE_STEERING_FLAGS {
            for value in ["0", "1", "audit"] {
                let tuned = plain.clone().with_flag(flag, value);
                assert_ne!(
                    conclusion_fingerprint_under(&tuned),
                    conclusion_fingerprint_under(&plain),
                    "{flag}={value} does not move the conclusion fingerprint"
                );
                if answer_steering_flags().contains(&flag) {
                    assert_ne!(surface_stamp_under(&tuned), surface_stamp_under(&plain), "{flag}={value}: surface stamp");
                }
                if EXTRACT_STEERING_FLAGS.contains(&flag) {
                    assert_ne!(extract_version_under(&tuned), extract_version_under(&plain), "{flag}={value}: extract version");
                }
            }
        }
        assert_eq!(extract_version_under(&plain), EXTRACT_VERSION, "a default run keeps the epoch's own version");
        let a = plain.clone().with_flag("PERL_LSP_SAFE_CUTS", "splat");
        let b = plain.clone().with_flag("PERL_LSP_SAFE_CUTS", "append");
        assert_ne!(extract_version_under(&a), extract_version_under(&b), "values of one switch do not collide");
        assert_ne!(
            conclusion_fingerprint_under(&plain.clone().with_flag("PERL_LSP_MINT_LINKS", "1")),
            conclusion_fingerprint_under(&plain.clone().with_flag("PERL_LSP_NO_BAKE", "1")),
        );
    }

    /// Budgets steer the answers a bake stores and a Surface projects.
    #[test]
    fn the_query_budgets_are_in_the_conclusion_and_surface_keys() {
        use crate::util::query_budget::{Budgets, UNBOUNDED};
        let plain = Steering::default_run();
        let default = plain.budgets;
        for tuned in [
            Budgets { work: 1000, ..default },
            Budgets { bytes: 7, ..default },
            Budgets::UNBOUNDED,
        ] {
            let t = plain.clone().with_budgets(tuned);
            assert_ne!(conclusion_fingerprint_under(&t), conclusion_fingerprint_under(&plain));
            assert_ne!(surface_stamp_under(&t), surface_stamp_under(&plain));
            assert_eq!(extract_version_under(&t), extract_version_under(&plain), "extraction reads no answer");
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

    // The conclusions lane's own version + shape probe, same policy and same
    // reason: a DB stamped current by a build whose migration did not reshape
    // the table would keep serving rows whose stamp columns do not exist, and
    // every validity compare would fail open to "no stamp" — which reads as a
    // usable row rather than an unusable one.
    //
    // Wipe and re-bake, never a blob drop: the blobs are the derivation of
    // record and the repair frontier re-bakes from them.
    let concl_version: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["conclusion_rows_version"], |row| row.get(0))
        .ok();
    let concl_shape_ok = conn
        .prepare(sql::SHAPE_CONCLUSIONS.registered())
        .is_ok();
    if concl_version.as_deref() != Some(CONCLUSION_ROWS_VERSION) || !concl_shape_ok {
        conn.execute_batch(sql::CONCLUSIONS_REBUILD.registered())?;
        conn.execute(
            sql::META_SET.registered(),
            params!["conclusion_rows_version", CONCLUSION_ROWS_VERSION],
        )?;
    }
    // Stored systems: same policy. A row is re-solved the next time its key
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
    // Pre-existing DBs predate the conclusion store; create it rather than
    // bumping SCHEMA_VERSION, which drops every blob row. An empty store is
    // correct on arrival — absent means "not baked", never "no answer".
    let _ = conn.execute_batch(sql::CONCLUSIONS_CREATE_LEGACY.registered());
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
/// (`inc_hash`, then `dependency_map`). A dependency row is valid by its own
/// stamp, so nothing replaced them; `--gc-cache` deletes them.
const RETIRED_META_KEYS: &[&str] = &["inc_hash", "dependency_map"];

/// Delete the `RETIRED_META_KEYS` rows; returns how many were present.
pub fn forget_retired_meta(conn: &Connection) -> usize {
    RETIRED_META_KEYS
        .iter()
        .map(|k| conn.execute(sql::META_DELETE.registered(), params![k]).unwrap_or(0))
        .sum()
}

/// Hydrate the in-memory `builtins` mirror from SQLite, parsing
/// `perlfunc.pod` and writing rows on first use (or when the perl
/// version tag changes since the last run). Returns the populated
/// map. Keyed in `meta` under `builtins_perl_version`: mismatch wipes
/// the table and re-parses, same pattern as `validate_plugin_fingerprint`.
pub fn hydrate_builtins(conn: &Connection) -> rusqlite::Result<DashMap<String, String>> {
    let map: DashMap<String, String> = DashMap::new();

    let stored: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["builtins_perl_version"], |row| row.get(0))
        .ok();

    let parsed = crate::index::builtins_pod::parse_perlfunc();

    let need_parse = match (&stored, &parsed) {
        (Some(s), Some(p)) => *s != p.perl_version,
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
                    params!["builtins_perl_version", p.perl_version],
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

/// Drop the conclusion store when the derivation that produced it changed.
///
/// Deliberately NOT a `modules` wipe. A source change invalidates what the
/// conclusions MEAN while leaving every blob perfectly valid, so the right
/// cost is one re-bake per file — a decode of a blob we already have, which
/// is precisely the decode stage 1 made cheaper. Dropping blobs here would
/// turn a re-bake into a re-parse of the whole corpus for no reason.
///
/// Same meta-row shape as `validate_plugin_fingerprint`, including the
/// IMMEDIATE transaction: two validators racing on a missing stamp would both
/// clear, and the second would delete rows the first had just written.
pub fn validate_conclusion_fingerprint(
    conn: &Connection,
    fingerprint: &str,
) -> rusqlite::Result<()> {
    in_immediate_txn(conn, || validate_conclusion_fingerprint_inner(conn, fingerprint))
}

fn validate_conclusion_fingerprint_inner(
    conn: &Connection,
    fingerprint: &str,
) -> rusqlite::Result<()> {
    let stored: Option<String> = conn
        .query_row(sql::META_GET.registered(), params!["conclusion_fingerprint"], |row| row.get(0))
        .ok();
    if stored.as_deref() != Some(fingerprint) {
        log::info!(
            "Conclusion derivation changed (was {:?}, now {}), clearing conclusions \
             (blobs kept — each file re-bakes from the blob it already has)",
            stored,
            fingerprint
        );
        conn.execute(sql::CONCLUSIONS_CLEAR.registered(), [])?;
        // A stored system is a derivation too: the same change voids it.
        conn.execute(sql::STORED_ROWS_CLEAR.registered(), [])?;
        conn.execute(sql::META_SET.registered(), params!["conclusion_fingerprint", fingerprint])?;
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
