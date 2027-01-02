//! The relational row store (`files`/`strings`/`refs`/`syms`):
//! shredding, invalidation, chunked deferred writes, and the retrieval
//! views (ref candidates, workspace/symbol rows, dead exports).

use bincode::Options as _;
use super::*;
use crate::model::file_analysis::NameSpellings;
use rusqlite::OptionalExtension;

/// String-intern cache for the shredder, held for the WRITER's lifetime
/// rather than rebuilt per file.
///
/// Interning was two statements per name per file, and a cold corpus index
/// re-interned the same few thousand names (`$self`, `@_`, `new`) across
/// every file — millions of round trips against the unique index, all
/// redundant. Keyed by `strings_generation` so a `clear_derived_rows` (or a
/// row-format rebuild) that empties `strings` can never leave a cached
/// `str_id` pointing at a row that is gone: a dangling `name_id` writes rows
/// that no retrieval can ever match, which fails silently rather than loudly.
///
/// Thread-local because the bulk indexers shred from Rayon workers; each
/// keeps its own cache and they converge on the same ids.
struct InternMemo {
    generation: i64,
    map: std::collections::HashMap<String, i64>,
    /// [`INTERN_MEMO_CAP`]; a test crosses a smaller one.
    cap: usize,
}

/// Entry cap. The redundancy this memo removes is concentrated in a few
/// thousand names (`$self`, `@_`, `new`) repeated across every file; the
/// long tail is interned once anyway and caching it buys nothing. Left
/// unbounded, a worker thread would accumulate the corpus's whole unique-name
/// set — 556k strings at 138k files, times a Rayon worker each — so it is
/// capped rather than byte-accounted, per the residency discipline that says
/// a derived cache must be bounded by construction.
const INTERN_MEMO_CAP: usize = 32_768;

impl InternMemo {
    fn reset_if_stale(&mut self, generation: i64) {
        if self.generation != generation {
            self.map.clear();
            self.generation = generation;
        }
    }

    fn remember(&mut self, s: &str, id: i64) {
        // Clear-on-overflow rather than an LRU: the hot set re-warms within a
        // few files, and eviction bookkeeping would cost more than the misses.
        if self.map.len() >= self.cap {
            self.map.clear();
        }
        self.map.insert(s.to_string(), id);
    }
}

thread_local! {
    static INTERN_MEMO: std::cell::RefCell<InternMemo> = std::cell::RefCell::new(InternMemo {
        // No real generation is negative, so the first shred always resets.
        generation: -1,
        map: std::collections::HashMap::new(),
        cap: INTERN_MEMO_CAP,
    });
}

/// `f` with this thread's intern memo capped at `cap` entries.
#[cfg(test)]
pub(crate) fn with_intern_memo_cap<R>(cap: usize, f: impl FnOnce() -> R) -> R {
    let was = INTERN_MEMO.with(|m| std::mem::replace(&mut m.borrow_mut().cap, cap));
    let out = f();
    INTERN_MEMO.with(|m| m.borrow_mut().cap = was);
    out
}

/// Replace one file's derived rows — refs AND symbols — in the relational
/// index. One function so both families are the same generation by
/// construction (`files` presence is the single "already shredded" marker;
/// a marker per family would let them drift). One savepoint: a failure
/// partway leaves the file's previous rows and marker, never the marker over
/// a partial set. Upserts the `files` row even for an empty file.
pub fn shred_derived_rows(
    conn: &Connection,
    path: &str,
    source: &str,
    seeds: &crate::model::file_analysis::RowSeeds,
) -> rusqlite::Result<()> {
    // Accumulated, never printed per file: the row-store write cost is what
    // an index change on these tables moves, and the persist writer runs
    // this once per file.
    crate::util::ghost_stats::timed("persist.shred", || {
        in_savepoint(conn, || {
            shred_derived_rows_inner(conn, path, source, seeds)
        })
    })
}

/// The rows of a project file whose stored analysis stands and whose rows are
/// gone (a new row format), read from that analysis whole.
pub fn shred_stored_rows(conn: &Connection, path: &std::path::PathBuf) -> rusqlite::Result<()> {
    let path = path.to_string_lossy();
    match super::load_one(conn, &path).and_then(|whole| whole.row_seeds()) {
        Some(seeds) => shred_derived_rows(conn, &path, "workspace", &seeds),
        None => Ok(()),
    }
}

fn shred_derived_rows_inner(
    conn: &Connection,
    path: &str,
    source: &str,
    seeds: &crate::model::file_analysis::RowSeeds,
) -> rusqlite::Result<()> {
    let crate::model::file_analysis::RowSeeds { refs, syms, held, calls } = seeds;
    // Sticky workspace tier: project lib/ files are inside the walk AND on
    // the dependency map's search path, so the resolver could re-shred them
    // as a dependency. The walk's verdict wins — downgrading would let the map's
    // hard-clear take an editable file's generation out from under its
    // stripped resident copy.
    conn.execute(sql::FILES_UPSERT.registered(), params![path, source])?;
    let file_id: i64 =
        conn.query_row(sql::FILE_ID_BY_PATH.registered(), params![path], |row| row.get(0))?;
    conn.execute(sql::REFS_DELETE_FILE_ID.registered(), params![file_id])?;
    conn.execute(sql::SYMS_DELETE_FILE_ID.registered(), params![file_id])?;
    conn.execute(sql::HELD_DELETE_FILE_ID.registered(), params![file_id])?;
    conn.execute(sql::CALLS_DELETE_FILE_ID.registered(), params![file_id])?;

    let generation = crate::index::module_cache::strings_generation(conn);
    INTERN_MEMO.with(|cell| -> rusqlite::Result<()> {
        let mut memo = cell.borrow_mut();
        memo.reset_if_stale(generation);

        let mut intern = conn.prepare_cached(sql::STRINGS_INTERN.registered())?;
        let mut lookup = conn.prepare_cached(sql::STRINGS_LOOKUP.registered())?;
        // SELECT first. `INSERT OR IGNORE` for a name already interned is a
        // write statement that does nothing, and at corpus scale almost every
        // name is already there — `$self` was re-interned once per FILE.
        let mut intern_str = |s: &str, memo: &mut InternMemo| -> rusqlite::Result<i64> {
            if let Some(id) = memo.map.get(s) {
                return Ok(*id);
            }
            let id: i64 = match lookup.query_row(params![s], |row| row.get(0)) {
                Ok(id) => id,
                Err(_) => {
                    intern.execute(params![s])?;
                    lookup.query_row(params![s], |row| row.get(0))?
                }
            };
            memo.remember(s, id);
            Ok(id)
        };

        // Only the (name, file) PAIR is stored, so a file's thousands of
        // `$self` refs are ONE row. Deduping HERE rather than leaning on the
        // primary key's conflict handling is the point: it collapses the
        // statement count along with the row count, and the statements were
        // the write pressure.
        // OR IGNORE, not a bare INSERT: the per-file DELETE above should
        // leave every pair fresh.
        let mut insert = conn.prepare_cached(sql::REFS_INSERT.registered())?;
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for seed in refs {
            if !seen.insert(seed.key.as_str()) {
                continue;
            }
            let name_id = intern_str(&seed.key, &mut memo)?;
            insert.execute(params![name_id, file_id])?;
        }
        drop(insert);

        // Symbols keep their full row shape — every column has a reader
        // (`sym_rows_matching`, the dead-export view, workspace/symbol).
        let mut insert_sym = conn.prepare_cached(sql::SYMS_INSERT.registered())?;
        for seed in syms {
            let name_id = intern_str(&seed.name, &mut memo)?;
            // A symbol row carries BOTH names: `name_id` is what it is called
            // (`Mojolicious::Sessions` — what workspace/symbol searches and
            // reports), `key_id` is what a REFERENCE to it is keyed by
            // (`Sessions` — `Ref::match_key` keeps only the last segment).
            // Retrieval probes the key, so a row that stored only the display
            // name was undiscoverable for every qualified symbol: a package's
            // own declaration could not be found through the `syms` union that
            // exists to make declaration-only files candidates.
            let key = &seed.key;
            let key_id = if *key == seed.name {
                name_id
            } else {
                intern_str(key, &mut memo)?
            };
            let container_id = match seed.container.as_deref() {
                Some(c) => Some(intern_str(c, &mut memo)?),
                None => None,
            };
            insert_sym.execute(params![
                file_id,
                name_id,
                key_id,
                seed.kind,
                seed.span.start.row as i64,
                seed.span.start.column as i64,
                seed.span.end.row as i64,
                seed.span.end.column as i64,
                container_id,
                seed.flags,
            ])?;
        }
        drop(insert_sym);

        // A gated emission's names are candidates only: present in the
        // views whose gate fires. They never join `refs`/`syms`, whose rows
        // every view shows; a retrieval that must find those views asks
        // `held`.
        let mut insert_held = conn.prepare_cached(sql::HELD_INSERT.registered())?;
        for name in held {
            let name_id = intern_str(name, &mut memo)?;
            insert_held.execute(params![name_id, file_id])?;
        }
        let mut insert_calls = conn.prepare_cached(sql::CALLS_INSERT.registered())?;
        // Only what the project's own files call is ever asked for.
        for (name, sites) in calls.iter().filter(|_| source == "workspace") {
            let name_id = intern_str(name, &mut memo)?;
            let sites = calls_codec().serialize(sites).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e))?;
            insert_calls.execute(params![name_id, file_id, sites])?;
        }
        Ok(())
    })?;
    Ok(())
}

/// Reclaim interned strings nothing references any more.
///
/// `strings` is append-only in normal operation: every deletion path
/// (`delete_ref_rows`, the tier-scoped eraser, a file re-shredding under a
/// changed name set) drops `refs`/`syms` rows and leaves their names behind.
/// Measured over 300 substrate modules, deleting half the files orphans
/// 34.6% of the table and deleting all of them orphans 100% — the table
/// never shrinks, so a long-lived workspace accumulates every name it has
/// ever seen.
///
/// Shaped as a set-difference (`sql::STRINGS_GC`) that builds the live set in
/// one pass over each table.
///
/// Returns the number of strings reclaimed. Bumps `strings_generation` when
/// it reclaims any, because the shredder memoizes `str_id`s for the writer's
/// lifetime and a freed id must never be handed out again — that would write
/// refs rows nothing joins to, the silent failure the generation guard
/// exists for.
///
/// Callers must run this at a point where no shred is mid-flight. SQLite
/// serialises writers, so a shred's intern-and-insert cannot interleave with
/// the delete below; what the generation bump protects is the memo a writer
/// built in an EARLIER transaction.
pub fn gc_strings(conn: &Connection) -> usize {
    // The delete and its bump commit together: between two autocommits a
    // writer could read the old generation and keep handing out freed ids.
    in_immediate_txn(conn, || {
        let n = conn.execute(sql::STRINGS_GC.registered(), [])?;
        if n > 0 {
            bump_strings_generation(conn)?;
        }
        Ok(n)
    })
    .unwrap_or(0)
}

/// `--gc-cache`: drop every dependency row no landing can take again — its
/// file is gone or changed, or another extract version wrote it. A current
/// row the map no longer reaches stays: it describes its file, not the map
/// that placed it, and another map (an editor's `PERL5LIB`, the next
/// manifest) may place that file again.
pub fn gc_dependency_rows(conn: &Connection) -> usize {
    let stale: Vec<String> = conn
        .prepare(sql::GC_DEPENDENCY_STAMPS.registered())
        .and_then(|mut stmt| {
            let rows = stmt.query_map(params![DEPENDENCY_SOURCE], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
            })?;
            Ok(rows
                .filter_map(Result::ok)
                .filter(|(path, mtime, size, version)| {
                    !matches!(classify_row_generation(path, *mtime, *size, *version), RowGeneration::Current(_))
                })
                .map(|(path, ..)| path)
                .collect())
        })
        .unwrap_or_default();
    for path in &stale {
        invalidate_generation_tier(conn, path, DEPENDENCY_SOURCE);
    }
    stale.len()
}

/// The dependency map kept for the project at `root`, when its inputs
/// still carry the stamps it was kept with. A row that does not hold is
/// simply not served; the caller reads afresh and writes over it.
pub fn load_dependency_map(conn: &Connection, root: &str) -> Option<Vec<u8>> {
    let (stamps, map): (Vec<u8>, Vec<u8>) = conn
        .query_row(
            sql::DEPENDENCY_MAP_LOAD.registered(),
            params![root, crate::util::cache_epochs::DEPENDENCY_MAP],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    crate::build::dependency_map::DependencyMap::stamps_hold(&stamps).then_some(map)
}

/// Keep `map` for the project at `root` with its inputs' stamps as they
/// are now. A map whose reader read something its inputs do not stamp is
/// not kept.
pub fn save_dependency_map(conn: &Connection, root: &str, map: &crate::build::dependency_map::DependencyMap) -> bool {
    let Some(bytes) = map.encode() else { return false };
    conn.execute(
        sql::DEPENDENCY_MAP_SAVE.registered(),
        params![root, crate::util::cache_epochs::DEPENDENCY_MAP, map.encode_stamps(), bytes],
    )
    .is_ok()
}

/// `--gc-cache`'s sweep of kept maps: drop each a load would not serve —
/// another epoch's, or one whose inputs moved since.
pub fn gc_dependency_maps(conn: &Connection) -> usize {
    let stale: Vec<String> = conn
        .prepare(sql::DEPENDENCY_MAP_ALL.registered())
        .and_then(|mut stmt| {
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?))
            })?;
            Ok(rows
                .filter_map(Result::ok)
                .filter(|(_, version, stamps)| {
                    version != crate::util::cache_epochs::DEPENDENCY_MAP
                        || !crate::build::dependency_map::DependencyMap::stamps_hold(stamps)
                })
                .map(|(root, ..)| root)
                .collect())
        })
        .unwrap_or_default();
    for root in &stale {
        let _ = conn.execute(sql::DEPENDENCY_MAP_DELETE.registered(), params![root]);
    }
    stale.len()
}

/// Drop one file's whole persisted generation — blob row AND derived ref
/// rows, together (the eraser twin of the write invariant "blob + rows
/// describe one generation"). Every invalidation seam calls this; nobody
/// else spells modules-table SQL.
pub fn invalidate_generation(conn: &Connection, path: &str) {
    let _ = conn.execute(sql::MODULES_DELETE_PATH.registered(), params![path]);
    delete_stub(conn, path);
    delete_ref_rows(conn, path);
    forget_orphaned_derivations(conn, path);
}

/// Drop a path's derivations once no blob is left to have derived them: its
/// persisted surface and its stored systems.
///
/// A derivation must not outlive its source: a surviving surface would let
/// the warm lane adopt a projection of a file the store no longer holds.
/// Conditioned on the modules row rather than unconditional, because the
/// tier-scoped eraser legitimately leaves one behind: a dual-homed file whose
/// import-tier rows the walk GC'd still has a valid workspace blob, and its
/// derivations still describe it.
fn forget_orphaned_derivations(conn: &Connection, path: &str) {
    let still_persisted: bool = conn
        .query_row(sql::MODULES_PATH_EXISTS.registered(), params![path], |_| Ok(()))
        .is_ok();
    if !still_persisted {
        super::forget_stored_rows(conn, path);
        super::forget_surface(conn, path);
    }
}

/// Tier-scoped eraser: drops the generation ONLY when its rows carry
/// `source` — the walk's dead-row GC must not take a file the dependency
/// tier persisted (project-lib files leave the walk when gitignored but
/// stay valid @INC modules).
pub fn invalidate_generation_tier(conn: &Connection, path: &str, source: &str) {
    let _ = conn.execute(sql::MODULES_DELETE_PATH_TIER.registered(), params![path, source]);
    // Stubs are workspace-tier only — a dependency-tier invalidation must
    // not orphan a workspace stub.
    if source == "workspace" {
        delete_stub(conn, path);
    }
    if let Ok(file_id) = conn.query_row(
        sql::FILE_ID_BY_PATH_TIER.registered(),
        params![path, source],
        |row| row.get::<_, i64>(0),
    ) {
        delete_rows_of(conn, file_id);
    }
    let _ = conn.execute(sql::FILES_DELETE_PATH_TIER.registered(), params![path, source]);
    forget_orphaned_derivations(conn, path);
}

/// Remove a deleted file's rows (the removal half of `shred_derived_rows`).
pub fn delete_ref_rows(conn: &Connection, path: &str) {
    if let Ok(file_id) =
        conn.query_row(sql::FILE_ID_BY_PATH.registered(), params![path], |row| row.get::<_, i64>(0))
    {
        delete_rows_of(conn, file_id);
    }
    let _ = conn.execute(sql::FILES_DELETE_PATH.registered(), params![path]);
}

fn delete_rows_of(conn: &Connection, file_id: i64) {
    let _ = conn.execute(sql::REFS_DELETE_FILE_ID.registered(), params![file_id]);
    let _ = conn.execute(sql::SYMS_DELETE_FILE_ID.registered(), params![file_id]);
    let _ = conn.execute(sql::HELD_DELETE_FILE_ID.registered(), params![file_id]);
    let _ = conn.execute(sql::CALLS_DELETE_FILE_ID.registered(), params![file_id]);
}

/// Has `path` been shredded into the relational index? (`files` presence is
/// the marker — `shred_derived_rows` upserts it even for empty files.)
#[cfg(test)]
pub fn has_ref_rows(conn: &Connection, path: &str) -> bool {
    conn.query_row(sql::FILE_ID_BY_PATH.registered(), params![path], |_| Ok(()))
        .is_ok()
}

/// The retrieval half: every indexed file containing at least one ref row
/// whose match key is one of `keys` — the candidate-file set `refs_to`'s
/// SQL arms rehydrate and run the (unchanged) matcher over.
pub fn ref_candidate_files(conn: &Connection, keys: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    // Usage candidacy comes from ref rows; DECLARATION candidacy from sym
    // rows — a file that declares `helper` but never mentions it again has
    // no matching ref row, and without the syms half the backward walk's
    // matcher (whose declaration half reads symbols) never rehydrates it.
    // HELD candidacy from `held` rows: a name only the views whose gate
    // fires show. Every half feeds one `seen` set, which is the whole dedup.
    let (Ok(mut refs_half), Ok(mut syms_half), Ok(mut held_half)) = (
        conn.prepare_cached(sql::REF_CANDIDATES_REFS.registered()),
        conn.prepare_cached(sql::REF_CANDIDATES_SYMS.registered()),
        conn.prepare_cached(sql::REF_CANDIDATES_HELD.registered()),
    ) else {
        return out;
    };
    let mut seen = std::collections::HashSet::new();
    for key in keys {
        for stmt in [&mut refs_half, &mut syms_half, &mut held_half] {
            let rows = stmt.query_map(params![key], |row| row.get::<_, String>(0));
            if let Ok(rows) = rows {
                for r in rows {
                    match r {
                        Ok(p) => {
                            if seen.insert(p.clone()) {
                                out.push(p);
                            }
                        }
                        // A step-level error (corrupt page, IO) ends the scan —
                        // the candidate list is TRUNCATED, which reads as
                        // "fewer references" with no other witness. Say so.
                        Err(e) => {
                            log::warn!("ref candidate scan aborted mid-iteration: {}", e);
                            break;
                        }
                    }
                }
            }
        }
    }
    out
}

/// How a file's calls are written: small numbers in one byte, as nearly all of
/// a row is rows and columns.
fn calls_codec() -> impl bincode::Options {
    bincode::DefaultOptions::new()
}

/// The project files that call `name`, each with its calls of it.
pub fn calls_named(conn: &Connection, name: &str) -> Vec<(String, Vec<crate::model::file_analysis::CallSite>)> {
    let read = || -> rusqlite::Result<Vec<_>> {
        let mut stmt = conn.prepare_cached(sql::CALLS_NAMED.registered())?;
        let rows = stmt.query_map(params![name], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)))?;
        rows.collect()
    };
    match read() {
        Ok(rows) => rows.into_iter().filter_map(|(path, sites)| Some((path, calls_codec().deserialize(&sites).ok()?))).collect(),
        Err(e) => {
            log::warn!("callers of '{name}' could not be read: {e}");
            Vec::new()
        }
    }
}

/// One workspace/symbol row hit: (path, name, kind code, selection span,
/// container, flags). The caller applies the adapter's kind/flag filters
/// and skips paths a fresher resident copy already answered.
pub struct SymRowHit {
    pub path: String,
    pub name: String,
    pub kind: u8,
    pub start_row: usize,
    pub start_col: usize,
    pub end_row: usize,
    pub end_col: usize,
    pub container: Option<String>,
    pub flags: u8,
}

/// The rows-backed workspace/symbol scan: every WORKSPACE-tier symbol row
/// whose name contains `query`, case-insensitively — the same containment
/// test the resident sweep applies. The `files.source` filter keeps the
/// import tier (@INC deps) out: the resident sweeps never enumerated it,
/// and folding it in would flood project searches with CPAN internals.
pub fn sym_rows_matching(conn: &Connection, query: &str) -> Vec<SymRowHit> {
    let mut out = Vec::new();
    // SQLite LIKE is case-insensitive for ASCII only; the resident sweep
    // lowercases with full Unicode semantics. ASCII queries (the hot path)
    // stay an indexed-ish LIKE; a non-ASCII query walks the name strings
    // with the SAME Rust containment test so an evicted file's `sub Übung`
    // matches exactly like a resident one.
    if !query.is_ascii() {
        let Ok(mut stmt) = conn.prepare_cached(sql::SYM_ROWS_WORKSPACE.registered()) else {
            return out;
        };
        let q = query.to_lowercase();
        let rows = stmt.query_map([], |row| {
            Ok(SymRowHit {
                path: row.get(0)?,
                name: row.get(1)?,
                kind: row.get::<_, i64>(2)? as u8,
                start_row: row.get::<_, i64>(3)? as usize,
                start_col: row.get::<_, i64>(4)? as usize,
                end_row: row.get::<_, i64>(5)? as usize,
                end_col: row.get::<_, i64>(6)? as usize,
                container: row.get(7)?,
                flags: row.get::<_, i64>(8)? as u8,
            })
        });
        if let Ok(rows) = rows {
            for r in rows {
                match r {
                    Ok(hit) => {
                        if hit.name.to_lowercase().contains(&q) {
                            out.push(hit);
                        }
                    }
                    Err(e) => {
                        log::warn!("sym row scan aborted mid-iteration: {}", e);
                        break;
                    }
                }
            }
        }
        return out;
    }
    let Ok(mut stmt) = conn.prepare_cached(sql::SYM_ROWS_WORKSPACE_LIKE.registered()) else {
        return out;
    };
    // LIKE wildcards in the user's query are literals, not patterns.
    let escaped = query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    let rows = stmt.query_map(params![escaped], |row| {
        Ok(SymRowHit {
            path: row.get(0)?,
            name: row.get(1)?,
            kind: row.get::<_, i64>(2)? as u8,
            start_row: row.get::<_, i64>(3)? as usize,
            start_col: row.get::<_, i64>(4)? as usize,
            end_row: row.get::<_, i64>(5)? as usize,
            end_col: row.get::<_, i64>(6)? as usize,
            container: row.get(7)?,
            flags: row.get::<_, i64>(8)? as u8,
        })
    });
    if let Ok(rows) = rows {
        for r in rows {
            match r {
                Ok(hit) => out.push(hit),
                Err(e) => {
                    log::warn!("sym row scan aborted mid-iteration: {}", e);
                    break;
                }
            }
        }
    }
    out
}

/// Run one probe: `None` when the file was never shredded or the read
/// failed, else whether any half hit.
///
/// Each probe is ONE statement (`sql::SYM_MEMBER_PROBE` and siblings) because
/// each statement is its own read transaction, and every read transaction takes
/// the database file's WAL shared-memory mutex (shared by every connection in
/// the process) and `fstat`s the file: at five statements per probe, one
/// networkx heatmap paid 3.1M fstats.
fn run_probe(
    conn: &Connection,
    probe: sql::Sql,
    path: &str,
    names: &NameSpellings,
    name: &str,
    container: Option<&str>,
) -> Option<bool> {
    let norm = probe_spelling(name, names);
    let norm = (norm != name).then_some(norm);
    let mut stmt = conn.prepare_cached(probe.registered()).ok()?;
    let row = match container {
        Some(c) => stmt.query_row(params![path, name, norm, c], |row| row.get::<_, bool>(0)),
        None => stmt.query_row(params![path, name, norm], |row| row.get::<_, bool>(0)),
    };
    row.optional().ok()?
}

/// Can the row store rule out a member named `name` attributed to container
/// `container` in `path`'s file? Three-valued, and the caller's license to
/// skip a decode hangs on the distinction:
///
/// - `None` — the file was never shredded (`files` presence is the single
///   shredded marker), so the store cannot speak for it. Fail open.
/// - `Some(true)` — a matching sym row exists; the decode is warranted.
/// - `Some(false)` — the file is covered and no row matches: the only
///   verdict that licenses skipping the rehydrate.
///
/// Deliberately kind-blind, and matching `name_id` OR `key_id`: the walk's
/// member test also accepts class-content variables/fields, which rows cannot
/// express — so ANY symbol row under `(name|key, container)` forces the
/// decode. Over-approximation toward the decode is the sound direction: a
/// wasted rehydrate, never a hidden member
/// (`docs/prompt-relational-iteration.md`).
pub fn sym_member_row_exists(
    conn: &Connection,
    path: &str,
    names: &NameSpellings,
    name: &str,
    container: &str,
) -> Option<bool> {
    // The container stays EXACT-match: it is a package name, and its match
    // key strips the qualifier, which would let `Base` claim `My::Base`'s rows.
    run_probe(conn, sql::SYM_MEMBER_PROBE, path, names, name, Some(container))
}

/// The store's spelling policy, in ONE place: callers pass the RAW name and
/// every per-file probe also matches its match-key normalization, because
/// refs rows are keyed by `Ref::match_key()` while syms rows carry both the
/// raw symbol name and its key. A caller threading spellings itself is the
/// bug this replaces — a qualified query name (`My::Pkg::helper`) probed raw
/// would miss the `helper`-keyed row and turn fail-open into a wrong skip.
/// The key is computed under the PROBED FILE's spellings (`names`), the
/// same ones its rows were shredded with.
fn probe_spelling(name: &str, names: &NameSpellings) -> String {
    crate::model::file_analysis::name_match_key(name, names)
}

/// The name-only sibling of `sym_member_row_exists`: can the store rule out
/// ANY symbol named `name` (under any container) in `path`'s file? Same
/// three-valued contract — `Some(false)` is the only skip license; `None`
/// (never shredded) must stay distinguishable from it.
///
/// For the bridged-entity walk: a plugin namespace's entities are standard
/// symbols of THEIR file, but their container is the plugin's canonical home
/// package — not the bridged class — so the (name, container) probe cannot
/// serve that walk and a container-blind one can. Over-approximation is
/// still toward the decode.
pub fn sym_name_row_exists(
    conn: &Connection,
    path: &str,
    names: &NameSpellings,
    name: &str,
) -> Option<bool> {
    run_probe(conn, sql::SYM_NAME_PROBE, path, names, name, None)
}

/// The widest per-file mention probe: can the store rule out ANY row —
/// ref (use-site) or sym (declaration) — named `name` in `path`'s file?
/// Same three-valued contract as its siblings; `Some(false)` is the only
/// skip license, `None` (never shredded) must stay distinguishable.
///
/// For the registry consult pre-filter's un-attributed flavor
/// (`Member{.., name, Holds}`): a slot's value witness is minted from a member
/// declaration or WRITE, so a file with no row for the name provably
/// carries no such witness. The syms half rides along for over-approximation — a
/// wasted decode is the cheap error.
pub fn name_row_exists(
    conn: &Connection,
    path: &str,
    names: &NameSpellings,
    name: &str,
) -> Option<bool> {
    run_probe(conn, sql::NAME_PROBE, path, names, name, None)
}

/// How many FILES carry a ref row for one match key.
///
/// Deliberately not called a reference count: rows are `(name_id, file_id)`
/// pairs, so this is a CANDIDATE count — how many files the backward walk
/// would rehydrate — and it is an over-approximation of the answer by
/// construction. That over-approximation is load-bearing (`unused_exported_-
/// syms` is sound only because absence means zero, while presence means
/// "maybe"), so nothing may present this as "how many times X is used".
#[cfg(test)]
pub fn ref_candidate_file_count(conn: &Connection, key: &str) -> u64 {
    conn.query_row(sql::REF_CANDIDATE_FILE_COUNT.registered(), params![key], |row| {
        row.get::<_, i64>(0)
    })
    .map(|n| n as u64)
    .unwrap_or(0)
}

/// Deferred-write chunking: N items per `BEGIN IMMEDIATE`…`COMMIT`, the
/// SQLITE_BUSY_SNAPSHOT-safe shape every post-scan backfill shares (writing
/// inside a streaming SELECT's snapshot turns a concurrent commit into an
/// unretried BUSY_SNAPSHOT abort). The first BEGIN, item or COMMIT the store
/// refuses rolls its chunk back and ends the backfill with that
/// `PersistFailure`, fatal like every other refused persist.
pub fn write_in_chunks<T>(
    conn: &Connection,
    items: &[T],
    chunk_size: usize,
    label: &str,
    per_item: impl Fn(&Connection, &T) -> rusqlite::Result<()>,
) -> Result<(), PersistFailure> {
    for chunk in items.chunks(chunk_size) {
        conn.execute_batch(sql::TXN_BEGIN_IMMEDIATE.registered())
            .map_err(|e| PersistFailure::new(conn, format_args!("{label}: BEGIN: {e}")))?;
        let written = chunk
            .iter()
            .try_for_each(|item| per_item(conn, item))
            .and_then(|()| conn.execute_batch(sql::TXN_COMMIT.registered()));
        if let Err(e) = written {
            let _ = conn.execute_batch(sql::TXN_ROLLBACK.registered());
            return Err(PersistFailure::new(conn, format_args!("{label}: {e}")));
        }
    }
    Ok(())
}

/// Total SOURCE bytes of every persisted analysis (all tiers — a sweep
/// rehydrates @INC providers alongside workspace files). The scale signal
/// `cache_policy` sizes a batch sweep's rehydration cache from: persisted
/// at index time, so a warm start reads it for free.
pub fn persisted_source_bytes(conn: &Connection) -> u64 {
    conn.query_row(sql::MODULES_SOURCE_BYTES.registered(), [], |r| r.get::<_, i64>(0))
        .map(|n| n.max(0) as u64)
        .unwrap_or(0)
}

/// Every path that currently has shredded derived rows — the bulk twin of
/// `has_ref_rows` for warm scans (one query instead of one per file).
pub fn paths_with_ref_rows(conn: &Connection) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    let Ok(mut stmt) = conn.prepare(sql::FILES_ALL_PATHS.registered()) else {
        return out;
    };
    if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
        for p in rows.flatten() {
            out.insert(p);
        }
    }
    out
}

/// Every DISTINCT name key present in the `refs` table. The general
/// pre-prune set for `--heatmap`'s per-declaration references projection: a
/// declaration whose name key is ABSENT here has no reference row in any
/// indexed file, so — because rows over-approximate references — the
/// projection is provably empty and the walk can be skipped. Retrieval only;
/// the caller owns the coverage decision (trust "absent ⇒ zero references"
/// only when the store actually covers the files the walk would scan).
pub fn names_with_ref_rows(conn: &Connection) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    // `held` too: a gated emission's refs reference their names in the views
    // whose gate fires, so absence must mean absent from every view.
    for names in [sql::REF_NAMES_ALL, sql::REF_NAMES_HELD] {
        let Ok(mut stmt) = conn.prepare(names.registered()) else {
            return std::collections::HashSet::new();
        };
        let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else {
            continue;
        };
        out.extend(rows.flatten());
    }
    out
}

/// One unused-exported symbol row: an `@EXPORT`/`@EXPORT_OK` name with no
/// reference row in any OTHER file. Carries the identity the caller matches a
/// reported symbol against — path + name + the selection-span start.
pub struct DeadExportRow {
    pub path: String,
    pub name: String,
    pub start_row: usize,
    pub start_col: usize,
}

/// The unused-exports view (`docs/adr/relational-ref-index.md`): every
/// WORKSPACE-tier symbol row flagged exported (`SymRowSeed::FLAG_EXPORTED`)
/// whose name key has ZERO ref rows in any OTHER file. Same-file refs are
/// excluded on purpose — a module calling its own exported sub does not make
/// that export live for a *consumer*.
///
/// The result is SOUND IN EXACTLY ONE DIRECTION, and the asymmetry is the
/// point. Ref rows are name-match CANDIDATES — an over-approximation of real
/// references, since the per-`RefKind` matcher still runs per row — so:
///   * zero cross-file candidate rows ⇒ no cross-file reference can exist ⇒
///     the export is TRULY unused by any consumer (a sound "dead export").
///   * one or more candidate rows ⇒ UNKNOWN: a candidate may or may not
///     survive the matcher. Never read this as "used".
/// The right polarity for a dead-export review queue: it never fabricates a
/// dead export; at worst it MISSES one whose sole consumer's candidate row
/// would not have survived the matcher.
pub fn unused_exported_syms(conn: &Connection) -> Vec<DeadExportRow> {
    let mut out = Vec::new();
    let Ok(mut stmt) = conn.prepare(sql::UNUSED_EXPORTS.registered()) else {
        return out;
    };
    let flag = crate::model::file_analysis::SymRowSeed::FLAG_EXPORTED as i64;
    let rows = stmt.query_map(params![flag], |row| {
        Ok(DeadExportRow {
            path: row.get(0)?,
            name: row.get(1)?,
            start_row: row.get::<_, i64>(2)? as usize,
            start_col: row.get::<_, i64>(3)? as usize,
        })
    });
    if let Ok(rows) = rows {
        for r in rows {
            match r {
                Ok(hit) => out.push(hit),
                Err(e) => {
                    log::warn!("unused-exports scan aborted mid-iteration: {}", e);
                    break;
                }
            }
        }
    }
    out
}
