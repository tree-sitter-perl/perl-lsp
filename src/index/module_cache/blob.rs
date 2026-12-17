//! The FileAnalysis blob codec (bincode+zstd), the stamp currencies
//! (file / mtime-nanos / closure), keyed single-file rehydration with
//! WAL-race recovery, and the blob-row writers.

use super::*;

/// zstd compression level for the `analysis` blob. Lower numbers are faster;
/// 3 is zstd's default and gives a solid space/speed tradeoff.
pub(super) const ZSTD_LEVEL: i32 = 3;

/// Discriminated rehydration failure — the honest replacement for the
/// collapsed "loader returned None". Every arm names a distinct on-disk
/// reality so the strict-residency panic points at a mechanism, not a
/// shrug.
#[derive(Debug, Clone)]
pub enum RehydrateMiss {
    /// Couldn't even open the cache DB read-only (SQLite error text).
    OpenerFailed(String),
    /// The `modules` table has no row for any candidate path spelling — not
    /// even through a read-write open (so not the recoverable WAL race).
    NoRow,
    /// Row(s) exist but every candidate blob is NULL/empty.
    EmptyBlob,
    /// Blob present but zstd/bincode decode failed (shape/version skew).
    DecodeFailed,
}

impl std::fmt::Display for RehydrateMiss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RehydrateMiss::OpenerFailed(e) => write!(f, "opener failed: {e}"),
            RehydrateMiss::NoRow => write!(f, "no row for path (read-only and read-write both empty)"),
            RehydrateMiss::EmptyBlob => write!(f, "row present but blob empty/NULL"),
            RehydrateMiss::DecodeFailed => write!(f, "blob decode failed"),
        }
    }
}

/// The row validation stamp: (mtime hashed at NANOSECOND precision, size).
/// Whole seconds miss two same-length writes within one second (generated
/// files, rapid saves) — the M1 staleness window. The `mtime_secs` column
/// name is historical; the value is an opaque equality-checked stamp.
pub fn file_stamp(path: &std::path::Path) -> Option<(i64, i64)> {
    use std::hash::{Hash, Hasher};
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let nanos = mtime
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    nanos.hash(&mut h);
    let size = meta.len() as i64;
    Some((h.finish() as i64, size))
}

/// Raw mtime in nanoseconds since the epoch — an ORDERED source-generation
/// currency, unlike `file_stamp`'s hashed-and-sized equality token. A later
/// save has a strictly greater value (editors write mtime = now, monotone
/// forward even across git operations), so the registration guard can reject
/// a re-analysis built from an EARLIER generation: the `PackInvalidator` swap
/// registers a result only when its event generation is ≥ the one already
/// registered for that path (H9-1 stale-winner race). `None` if unstattable.
pub fn file_mtime_nanos(path: &std::path::Path) -> Option<i64> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let nanos = mtime
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(nanos as i64)
}

/// Stamp over every file in an analysis' include closure — the ANALYSIS-INPUT
/// half of a pack row's validation key. A consumer `.c` row bakes its headers'
/// macro splices and type witnesses; its own (stamp, size) can't see a header
/// edit, so the closure stamp must (M2). Perl analyses have an empty closure
/// → 0, so the Perl path pays nothing. `stat_memo` dedups stats across a warm
/// run (closures overlap heavily — op.c and sv.c share ~90% of perl5's tree).
pub(super) fn closure_stamp(
    closure: &crate::model::file_analysis::path_intern::ClosureList,
    stat_memo: &mut std::collections::HashMap<String, (i64, i64)>,
) -> i64 {
    use std::hash::{Hash, Hasher};
    if closure.is_empty() {
        return 0;
    }
    // Commutative fold: the id-list iterates in global mint order, which
    // varies run-to-run (Rayon interning races) — an order-sensitive hash
    // would invalidate every warm row every session, and sorting per file
    // per warm row is n·log n string compares on the path the stamp exists
    // to make cheap. Hash each member independently, fold order-free.
    let mut acc: u64 = 0;
    for p in closure.iter_strs() {
        let stamp = *stat_memo
            .entry(p.as_ref().to_owned())
            .or_insert_with(|| file_stamp(std::path::Path::new(p.as_ref())).unwrap_or((0, -1)));
        let mut h = std::collections::hash_map::DefaultHasher::new();
        p.as_ref().hash(&mut h);
        stamp.hash(&mut h);
        acc = acc.wrapping_add(h.finish());
    }
    acc as i64
}

/// A stored analysis, split into the lane every reader needs and the lane
/// most readers throw away.
///
/// The two halves travel together so a writer cannot persist one without the
/// other: a row whose `analysis` is post-split but whose `bag` never landed
/// would answer every type query with an empty bag — absence read as an
/// answer, which is the failure this whole storage layer is arranged to
/// prevent.
pub struct EncodedAnalysis {
    /// The analysis with its witness bag taken out.
    pub analysis: Vec<u8>,
    /// The baked conclusions for this analysis, zstd+bincode. Rides with the
    /// other halves for the same reason they ride with each other: a writer
    /// that persisted the blob and forgot the map would leave the store
    /// answering ABSENT for the file, and absent means "no answer" rather than
    /// "not baked".
    pub conclusions: Vec<u8>,
    /// The span-free `Surface` projected from the analysis these bytes were
    /// encoded from, ready to persist.
    ///
    /// Carried rather than re-projected at the read side because the READ side
    /// cannot produce it: the warm lane hands out bag-evicted copies, and
    /// `Surface::project` reads the bag. Persisting the cold projection is the
    /// only way the two lanes record the same surface for the same file —
    /// `docs/adr/storage-engine.md`.
    pub surface: Vec<u8>,
    /// The surface fingerprint of the analysis these bytes were baked from —
    /// the row's self-validation stamp. Carried here rather than looked up at
    /// write time so the value describes exactly what was encoded: a writer
    /// that re-read the index could stamp a fingerprint the map does not
    /// correspond to, which is the one lie the compare cannot catch.
    pub source_fingerprint: u64,
    /// The witness bag alone. NEVER empty for a row this code writes — the
    /// `bag IS NULL` test is how a reader tells a pre-split row (bag inline
    /// in `analysis`) from a post-split one, so an empty encoding here would
    /// silently make a new row look old. `zstd` always emits a frame header,
    /// and `encoded_bag_is_never_empty` pins it.
    pub bag: Vec<u8>,
}

impl EncodedAnalysis {
    /// Total stored size, for the writers' byte accounting.
    #[allow(dead_code)] // byte accounting for a writer that now measures its own chunks
    pub fn len(&self) -> usize {
        self.analysis.len() + self.bag.len() + self.conclusions.len()
    }

    /// Re-decode both halves into the analysis they came from.
    ///
    /// For the bulk writers' failure recovery: a chunk that failed to commit
    /// leaves its resident copies stripped with no committed blob to
    /// rehydrate from, so the in-hand encoding is the only remaining source
    /// and it must come back WHOLE — a bag-less recovery would pin a copy
    /// that answers every type query with silence.
    pub fn decode_whole(&self) -> Option<FileAnalysis> {
        decode_analysis_parts(&self.analysis, Some(&self.bag), true)
    }

    /// The baked map, decoded.
    #[allow(dead_code)] // decodes the encoded map; the flush takes `bake_conclusion_map` instead
    pub fn conclusion_map(&self) -> Option<crate::model::witnesses::ConclusionMap> {
        let bin = unzstd(&self.conclusions)?;
        bincode::deserialize(&bin).ok()
    }
}

/// Decompress one stored blob on this thread's decoding context. A fresh
/// context per blob costs an allocation and a table build each time, which
/// a sweep that rehydrates every file pays once per file.
pub(crate) fn unzstd(blob: &[u8]) -> Option<Vec<u8>> {
    use zstd::zstd_safe::{DCtx, InBuffer, OutBuffer, ResetDirective};
    thread_local! {
        static CONTEXT: std::cell::RefCell<DCtx<'static>> = std::cell::RefCell::new(DCtx::create());
    }
    CONTEXT.with(|context| {
        let mut context = context.borrow_mut();
        // A failed decode leaves the context mid-frame.
        context.reset(ResetDirective::SessionOnly).ok()?;
        let mut out: Vec<u8> = Vec::with_capacity(blob.len().saturating_mul(4).max(DCtx::out_size()));
        let mut input = InBuffer::around(blob);
        loop {
            if out.capacity() - out.len() < DCtx::out_size() {
                out.reserve(out.capacity().max(DCtx::out_size()));
            }
            let (at, read) = (out.len(), input.pos);
            let mut output = OutBuffer::around_pos(&mut out, at);
            let pending = context.decompress_stream(&mut output, &mut input).ok()?;
            let moved = output.pos() > at || input.pos > read;
            // Zero pending is a frame decoded and flushed.
            if pending == 0 && input.pos == blob.len() {
                return Some(out);
            }
            if !moved {
                return None;
            }
        }
    })
}

/// Serialize FileAnalysis via bincode then compress with zstd, splitting the
/// witness bag into its own blob.
///
/// The split is why: a refs/symbols reader decodes `analysis` alone, and the
/// bag is 52.9% of the uncompressed bytes bincode would otherwise walk. On
/// the backward-walk workloads that own this path (references, rename,
/// documentHighlight, callHierarchy incoming, heatmap fan-in) 94.9% of
/// decodes want no bag at all.
///
/// A degraded analysis (parse/extract failure, skipped gather) has no
/// encoding: a persisted row would validate on the source file's stamp alone
/// and re-serve the degraded blob every session (H8). Refusing it here means
/// no writer has to remember the check.
pub fn encode_analysis(fa: &FileAnalysis) -> Option<EncodedAnalysis> {
    encode_analysis_projected(fa, crate::model::surface::SurfaceDepth::Solved).map(|(enc, _)| enc)
}

/// `encode_analysis`, handing back the surface it projected for the row's
/// stamp and its persisted surface, for a caller that records the same
/// projection in the freshness index rather than projecting a second time.
/// At `SurfaceDepth::Equations` nothing is solved: no conclusions are baked
/// and the surface states structure only.
pub fn encode_analysis_projected(
    fa: &FileAnalysis,
    depth: crate::model::surface::SurfaceDepth,
) -> Option<(EncodedAnalysis, crate::model::surface::Surface)> {
    if fa.degraded {
        return None;
    }
    let enc = encode_whole(fa, depth);
    if enc.is_none() {
        log::warn!("Failed to encode an analysis; its prior row, if any, stays");
    }
    enc
}

fn encode_whole(
    fa: &FileAnalysis,
    depth: crate::model::surface::SurfaceDepth,
) -> Option<(EncodedAnalysis, crate::model::surface::Surface)> {
    // Split off the bag by value: `bincode` has no field-skipping hook, so
    // the alternative is serializing a clone of the whole analysis. The bag
    // goes back before this returns, so `fa` is observably unchanged.
    let mut owned;
    let (bagless, bag) = {
        owned = fa.clone();
        let bag = std::mem::take(&mut owned.witnesses);
        (&owned, bag)
    };
    let bin = bincode::serialize(bagless).ok()?;
    let analysis = zstd::encode_all(bin.as_slice(), ZSTD_LEVEL).ok()?;
    let bag_bin = bincode::serialize(&bag).ok()?;
    let bag_blob = zstd::encode_all(bag_bin.as_slice(), ZSTD_LEVEL).ok()?;
    debug_assert!(
        !bag_blob.is_empty(),
        "an empty bag blob would read as a pre-split row"
    );
    // Baked here rather than in the writer so the map cannot be forgotten:
    // the same reason the bag and the analysis travel together. Measured at
    // 0.31 ms/file against a 5.4 ms build — 5.8%.
    // Escape hatch and A/B control, same shape as `PERL_LSP_PD_NO_COMBINE`:
    // a new cost on the persist path should be switchable off without a
    // rebuild, so its price can be measured rather than argued about.
    let conclusions = if crate::model::witnesses::bake_disabled()
        || depth == crate::model::surface::SurfaceDepth::Equations
    {
        Vec::new()
    } else {
        bake_conclusions_blob(fa, &bag)
    };
    // ONE projection, used for both the stamp and the persisted surface: the
    // row's stamp, its map, and the surface a warm lane will record all
    // describe one state by construction rather than by three callers
    // agreeing.
    let projected = crate::model::surface::Surface::project_at(fa, depth);
    // The persist path shares one answer memo between the bake and the
    // projections (`index_perl`); under the equivalence net both are asked
    // again with a memo open and with none, and must not tell them apart.
    if crate::model::witnesses::fold_memo_equiv_enabled() && depth == crate::model::surface::SurfaceDepth::Solved {
        check_shared_memo_equiv(fa, &bag, &projected);
    }
    let source_fingerprint = crate::model::surface::surface_fingerprint(&projected);
    let surface = encode_surface(&projected).unwrap_or_default();
    Some((
        EncodedAnalysis {
            analysis,
            bag: bag_blob,
            conclusions,
            surface,
            source_fingerprint,
        },
        projected,
    ))
}


fn check_shared_memo_equiv(
    fa: &FileAnalysis,
    bag: &crate::model::witnesses::WitnessBag,
    persisted: &crate::model::surface::Surface,
) {
    let ask = || (bake_conclusion_map(fa, bag), crate::model::surface::Surface::project(fa));
    let shared = {
        let _memo = crate::model::witnesses::FoldMemoScope::enter();
        ask()
    };
    let control = crate::model::witnesses::without_fold_memo(ask);
    let verdicts = [
        ("bake", shared.0 == control.0),
        ("surface", shared.1 == control.1),
        ("persisted_surface", *persisted == control.1),
    ];
    for (what, agree) in verdicts {
        crate::util::ghost_stats::count(if agree { "fold_memo.equiv.agree" } else { "fold_memo.equiv.differ" });
        if !agree {
            log::error!("fold-memo equivalence: {what} differs with the shared memo");
            #[cfg(test)]
            panic!("fold-memo: the shared memo changed the {what}");
        }
    }
}

/// Bake one analysis's conclusions and encode them for the store.
///
/// Factored out of `encode_analysis` because the REPAIR path bakes the same
/// thing from an already-persisted blob, and two bakes that could drift is
/// precisely the failure the derivation fingerprint exists to catch: bytes
/// that decode cleanly and answer wrongly. One speller, two callers.
///
/// The bag is a parameter rather than read off `fa` because the persist path
/// has already taken it out (it travels in its own column); the repair path
/// passes the analysis's own.
pub fn bake_conclusions_blob(
    fa: &FileAnalysis,
    bag: &crate::model::witnesses::WitnessBag,
) -> Vec<u8> {
    let map = bake_conclusion_map(fa, bag);
    bincode::serialize(&map)
        .ok()
        .and_then(|b| zstd::encode_all(b.as_slice(), ZSTD_LEVEL).ok())
        .unwrap_or_default()
}

/// The bake itself, before encoding.
///
/// The flush driver wants the map, not the bytes: it evaluates the fresh map
/// against the rest of the store to decide whether the file's answers moved,
/// and only the files that moved get encoded. Going through the blob would
/// serialize-and-decode every candidate to throw most of them away.
pub fn bake_conclusion_map(
    fa: &FileAnalysis,
    bag: &crate::model::witnesses::WitnessBag,
) -> crate::model::witnesses::ConclusionMap {
    crate::util::ghost_stats::timed("persist.bake", || {
        // Every declared sub/method becomes a key, not just those the bag
        // indexed — see `bake_with_symbols`. Without this, a method resolved
        // purely through edges is absent from the map, and absence is read as
        // a proven `None`.
        let syms: Vec<(Option<String>, String, bool)> = fa
            .symbols()
            .iter()
            .map(|s| {
                (
                    s.package.clone(),
                    s.name.clone(),
                    matches!(
                        s.kind,
                        crate::model::file_analysis::SymKind::Sub
                            | crate::model::file_analysis::SymKind::Method
                    ),
                )
            })
            .collect();
        let parents: Vec<(String, Vec<String>)> = fa
            .packages
            .keys()
            .map(|c| (c.clone(), fa.declared_parents(c).to_vec()))
            .collect();
        // The file's OWN context, index deliberately withheld. Without this
        // the bake could not walk even a local parent chain.
        let local_ctx = crate::model::witnesses::BagContext {
            file: fa.origin(),
            scopes: &fa.scopes,
            symbols: fa.symbols(),
            package_framework: &fa.packages,
            index: crate::model::witnesses::IndexReads::withheld(),
            package_parents: &fa.packages,
            app_surface_consumers: &fa.plugin.app_surface_consumers,
            lattice: crate::model::conventions::lattice_for(&fa.language),

            member_spaces: crate::model::conventions::member_spaces_for(&fa.language),

            iteration: &crate::model::conventions::conventions_of(&fa.language).iteration,
        };
        let map = crate::model::witnesses::bake_in_context(
            &bag,
            crate::model::witnesses::shared_registry(),
            &fa.packages.keys().cloned().collect(),
            &syms,
            &parents,
            Some(&local_ctx),
        );
        map
    })
}

/// Decompress + deserialize an analysis blob, installing `bag` when the
/// caller wants the witness lane.
///
/// Row format is NOT inferred here. Pre-split rows carry their bag inside
/// `analysis` and would be indistinguishable from a post-split row whose bag
/// column went missing — both arrive as a `None` bag over an analysis with no
/// witnesses, one benign and one an invariant break. `EXTRACT_VERSION` is
/// bumped for the split and every reader filters on it, so a row reaching
/// this function is always post-split and the ambiguity does not exist.
///
/// A `None` bag therefore means exactly one of two things:
///
///   * `want_bag` false — the caller never fetched the column. Mark the
///     analysis bag-EVICTED so a later type query rehydrates rather than
///     reading an empty bag as "no type facts".
///   * `want_bag` true — the column was NULL on a row that must have one.
///     Same marker, because degrading honestly is what the rest of this
///     layer does with a broken invariant, plus a counter so it is visible
///     instead of silent.
pub fn decode_analysis_parts(
    blob: &[u8],
    bag: Option<&[u8]>,
    want_bag: bool,
) -> Option<FileAnalysis> {
    let mut fa = decode_analysis(blob)?;
    match bag {
        Some(b) => {
            let bin = crate::util::ghost_stats::timed("decode.2_zstd_bag", || unzstd(b))?;
            fa.witnesses = crate::util::ghost_stats::timed("decode.3_bincode_bag", || {
                bincode::deserialize(&bin)
            })
            .ok()?;
        }
        None => {
            if want_bag {
                crate::util::ghost_stats::count("decode.bag_column_missing");
                log::warn!(
                    "post-split row had no bag column; serving bag-evicted \
                     (types for this file are incomplete until it is rewritten)"
                );
            }
            fa.evict_to(crate::model::file_analysis::Residency::RowsOnly);
        }
    }
    Some(fa)
}

/// Decompress + deserialize an analysis blob.
/// Public for the bulk writers' failure recovery: a failed chunk commit
/// un-strips its resident copies by decoding the blobs it still holds.
pub fn decode_analysis(blob: &[u8]) -> Option<FileAnalysis> {
    // Split because "512 us per rehydrate" is a composite of three stages
    // here plus the SQL fetch outside, and which one dominates decides the
    // fix: a batched fetch only helps stage 1, a codec change only stage 2,
    // and if `after_deserialize` dominates then none of them help — the fix
    // is to stop asking for a fully-indexed analysis per lookup.
    let t = std::time::Instant::now();
    let bin = crate::util::ghost_stats::timed("decode.2_zstd", || unzstd(blob))?;
    let mut fa: FileAnalysis = crate::util::ghost_stats::timed("decode.3_bincode", || {
        bincode::deserialize(&bin)
    })
    .ok()?;
    crate::util::ghost_stats::timed("decode.4_after_deser", || fa.after_deserialize());
    // The mean describes two populations: a 512 us average against ~260 ms
    // for the giant blobs the thrash chews on is a 500x spread, and a fix
    // tuned to the mean can miss the tail entirely. Bucket both axes.
    decode_bucket("decode.us", t.elapsed().as_micros() as u64);
    decode_bucket("decode.blob_kb", (blob.len() / 1024) as u64);
    Some(fa)
}

/// Log-ish bucket counter — the distribution behind an average, at the cost
/// of one counter increment.
fn decode_bucket(tag: &str, v: u64) {
    if !crate::util::ghost_stats::enabled() {
        return;
    }
    let label = match v {
        0..=9 => "0-9",
        10..=99 => "10-99",
        100..=999 => "100-999",
        1_000..=9_999 => "1k-10k",
        10_000..=99_999 => "10k-100k",
        100_000..=999_999 => "100k-1M",
        _ => "1M+",
    };
    crate::util::ghost_stats::count(&format!("{tag}.{label}"));
}

/// Keyed single-file decode — the Slice-2 rehydration primitive
/// (`docs/adr/memory-slice-2-lru.md`). Loads ONE file's persisted analysis
/// (full witness bag present) by path, without warming the whole table. The
/// resident pack-index copy has its bag evicted after indexing; a type query
/// that reaches into an evicted file rehydrates the exact bag through here.
/// No mtime/closure validation: the caller (`PackBagCache`) invalidates its
/// entry on file change, and the row's shape is EXTRACT_VERSION-pinned.
pub fn load_one(conn: &Connection, path: &str) -> Option<FileAnalysis> {
    load_one_diag(conn, path, true).ok()
}

/// `load_one` that discriminates the failure (see `RehydrateMiss`) instead
/// of collapsing to `None`, so the rehydration tripwire can name the cause.
///
/// `want_bag` false selects a narrower row: the `bag` column is not named in
/// the SELECT, so SQLite never reads its overflow pages and the decode never
/// walks its bytes. That is the whole point of the split — on backward-walk
/// traffic 94.9% of decodes take this path.
pub fn load_one_diag(
    conn: &Connection,
    path: &str,
    want_bag: bool,
) -> Result<FileAnalysis, RehydrateMiss> {
    // Every tier keys its row by path, so a path has one row unless a writer
    // keyed it otherwise. When it has several, prefer a row whose stamp
    // matches the disk (one persist may have failed or lagged, leaving a
    // stale generation); workspace-first is only the tiebreak, applied in Rust
    // because an ORDER BY would run a sorter on every rehydrate. Single-row
    // paths deliberately skip stamp validation — the registered generation
    // may legitimately predate an unsaved edit, and the caller invalidates
    // the LRU on file change.
    //
    // The `extract_version` filter is what lets `decode_analysis_parts` skip
    // format inference: a pre-split row carries its bag inside `analysis` and
    // would decode as a post-split row whose bag column vanished. Filtering
    // makes such a row invisible here rather than plausible.
    let load = if want_bag { sql::MODULE_LOAD_WITH_BAG } else { sql::MODULE_LOAD_NO_BAG };
    let mut stmt = conn.prepare(load.registered()).map_err(|_| RehydrateMiss::NoRow)?;
    // Stage 1 of the rehydrate: the SQL roundtrip that fetches the bytes.
    // Timed separately from the decode because batching the fetch is only
    // worth doing if THIS is the dominant term.
    let mut rows: Vec<(Option<Vec<u8>>, i64, i64, Option<Vec<u8>>, bool)> =
        crate::util::ghost_stats::timed("decode.1_sql_fetch", || {
            stmt.query_map(params![path, super::extract_version()], |row| {
                Ok((
                    row.get::<_, Option<Vec<u8>>>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                    row.get::<_, bool>(4)?,
                ))
            })
            .map(|rows| rows.flatten().collect::<Vec<_>>())
        })
        .map_err(|_| RehydrateMiss::NoRow)?;
    // Stable: rows of one tier keep the order SQLite returned them in.
    rows.sort_by_key(|row| !row.4);
    if rows.is_empty() {
        return Err(RehydrateMiss::NoRow);
    }
    // The bag rides with the blob it was split from: picking them separately
    // could pair a workspace row's analysis with an import row's bag.
    let pick = |require_stamp: bool| -> Option<(&Vec<u8>, Option<&Vec<u8>>)> {
        rows.iter().find_map(|(blob, m, sz, bag, _)| {
            let blob = blob.as_ref().filter(|b| !b.is_empty())?;
            if require_stamp && file_stamp(std::path::Path::new(path)) != Some((*m, *sz)) {
                return None;
            }
            Some((blob, bag.as_ref().filter(|b| !b.is_empty())))
        })
    };
    let (blob, bag) = pick(rows.len() > 1)
        .or_else(|| pick(false))
        .ok_or(RehydrateMiss::EmptyBlob)?;
    decode_analysis_parts(blob, bag.map(|b| b.as_slice()), want_bag)
        .ok_or(RehydrateMiss::DecodeFailed)
}

/// The bag-cache rehydration loader body, shared by every per-lang loader
/// closure (Perl and pack languages alike). Tries each candidate path spelling
/// (canonical vs raw walk path — the blob is written canonical but a
/// resident copy may be keyed raw) and survives the readonly-open CANTOPEN
/// race via `load_with_wal_fallback`'s read-write recovery. Every failure is
/// discriminated for the strict-residency tripwire.
#[cfg(not(test))]
pub fn open_and_load_diag(
    cache_key: Option<&str>,
    lang: &str,
    paths: &[String],
    want_bag: bool,
) -> Result<FileAnalysis, RehydrateMiss> {
    let dir = cache_dir_for_workspace(cache_key)
        .ok_or_else(|| RehydrateMiss::OpenerFailed("no cache dir for workspace".into()))?;
    load_with_wal_fallback(&db_path_for(&dir, lang), paths, want_bag)
}

#[cfg(test)]
pub fn open_and_load_diag(
    _cache_key: Option<&str>,
    _lang: &str,
    _paths: &[String],
    _want_bag: bool,
) -> Result<FileAnalysis, RehydrateMiss> {
    Err(RehydrateMiss::NoRow)
}

/// `open_and_load_diag` with the happy path on a RETAINED connection — the
/// same per-call-open disease the conclusion loader had (`RetainedReader`):
/// every bag-LRU miss paid a fresh open + WAL handshake before its decode.
/// A row served by the long-lived reader pays no open at all; ANY other
/// outcome — no retained conn obtainable, row invisible, read error — falls
/// back to the full per-call policy, whose RW recovery genuinely needs fresh
/// opens and whose failure discrimination the residency tripwire reads.
/// The fallback re-runs the readonly probe (a genuine miss pays ~one extra
/// open); hits are the overwhelming population and hits pay zero.
///
/// WHY the blob lane may ride a retained connection even though
/// `load_one_diag`'s single-row path skips stamp validation (its caller
/// invalidates on file change — the note above `load_one_diag` is the other
/// half of this invariant): the two eviction branches close by two
/// DIFFERENT arguments, and both must hold.
///
/// CAPACITY eviction (`PackBagCache::evict_to_cap` — the common branch on a
/// working set over the cap) is not downstream of any commit, but its
/// rehydrates are for UNCHANGED files: under an out-of-process clear the
/// retained old inode serves last-committed data that still matches the
/// files as they are — consistent-but-old, degrading together with every
/// other read on the same snapshot.
///
/// The stale-vs-new hazard — a CHANGED file's pre-change blob served after
/// its re-index — needs the CHANGE branch, and there eviction happens only
/// AFTER the new blob's chunk COMMITS (the residency discipline's own
/// ordering), so the loader call and the per-call inode recheck inside
/// `with` postdate the commit they must observe: either the writer still
/// holds the old inode (reads of it see its own writes — consistent) or
/// the recheck sees the recreated file and reopens. The multi-row
/// (dual-homed) path additionally prefers a stamp-matching row.
///
/// A future lane on this connection whose reads neither self-validate nor
/// fit one of these two arguments re-opens the hole — do not reuse the
/// retained reader for such a lane without its own argument.
#[cfg(not(test))]
pub fn open_and_load_diag_retained(
    retained: &RetainedReader,
    cache_key: Option<&str>,
    lang: &str,
    paths: &[String],
    want_bag: bool,
) -> Result<FileAnalysis, RehydrateMiss> {
    if let Some(dir) = cache_dir_for_workspace(cache_key) {
        let db = db_path_for(&dir, lang);
        let hit = retained
            .with(
                || open_reader_retrying(&db).ok(),
                |conn| {
                    paths
                        .iter()
                        .find_map(|p| load_one_diag(conn, p, want_bag).ok())
                },
            )
            .flatten();
        if let Some(fa) = hit {
            return Ok(fa);
        }
    }
    crate::util::ghost_stats::count("bagload.retained_fallback");
    open_and_load_diag(cache_key, lang, paths, want_bag)
}

#[cfg(test)]
pub fn open_and_load_diag_retained(
    _retained: &RetainedReader,
    _cache_key: Option<&str>,
    _lang: &str,
    _paths: &[String],
    _want_bag: bool,
) -> Result<FileAnalysis, RehydrateMiss> {
    Err(RehydrateMiss::NoRow)
}

/// Rehydrate one file from an explicit cache DB, discriminating every
/// failure and surviving the readonly/WAL-checkpoint race. Path-taking so the
/// whole policy is unit-testable.
///
/// The captured cause: a fresh open of the WAL-mode cache DB transiently
/// returns `SQLITE_CANTOPEN` for BOTH read-only and read-write modes while a
/// sibling writer is mid-`wal_checkpoint`/WAL-reset — SQLite can't set up the
/// `-wal`/`-shm` auxiliaries in that window, and `busy_timeout` doesn't cover
/// the open. The blob is on disk the whole time. `open_reader_retrying` waits
/// the window out with bounded backoff; a recovering read-write read then
/// `wal_checkpoint`s so the next open faces a folded WAL. The strict-residency
/// tripwire still fires only when the window never clears or even a read-write
/// open can't produce the row — a genuinely unreadable/absent blob, a real
/// invariant break.
pub fn load_with_wal_fallback(
    db_path: &std::path::Path,
    paths: &[String],
    want_bag: bool,
) -> Result<FileAnalysis, RehydrateMiss> {
    // `open_reader_retrying` waits out the transient CANTOPEN window; the
    // rw_open closure below then handles the (rarer) opened-but-row-invisible
    // case. Both are the WAL-checkpoint recovery.
    rehydrate_from_opens(
        open_reader_retrying(db_path),
        || open_rw_shared_at(db_path),
        paths,
        want_bag,
    )
}

/// The fallback POLICY, split from the openers so the read-only-open-failure
/// branch is deterministically testable (the real `SQLITE_CANTOPEN` race
/// can't be forced from static file state). `ro` is the read-only open
/// result (`Err` = the open itself failed — the captured CANTOPEN cause);
/// `rw_open` lazily opens the read-write recovery connection.
pub(super) fn rehydrate_from_opens(
    ro: Result<Connection, String>,
    rw_open: impl FnOnce() -> Option<Connection>,
    paths: &[String],
    want_bag: bool,
) -> Result<FileAnalysis, RehydrateMiss> {
    let ro_err = ro.as_ref().err().cloned();
    let mut last = RehydrateMiss::NoRow;
    if let Ok(conn) = &ro {
        for p in paths {
            match load_one_diag(conn, p, want_bag) {
                Ok(fa) => return Ok(fa),
                Err(RehydrateMiss::NoRow) => {}
                Err(other) => last = other,
            }
        }
    }
    // RW fallback covers BOTH a failed readonly open (CANTOPEN race) and a
    // readonly conn that opened but couldn't see the row. Skip it only when
    // readonly gave a definitive non-NoRow verdict (empty/undecodable blob).
    if ro_err.is_some() || matches!(last, RehydrateMiss::NoRow) {
        if let Some(rw) = rw_open() {
            for p in paths {
                if let Ok(fa) = load_one_diag(&rw, p, want_bag) {
                    let _ = rw.execute_batch(sql::WAL_CHECKPOINT_TRUNCATE.registered());
                    return Ok(fa);
                }
            }
        } else if let Some(e) = ro_err {
            // Neither open worked: surface the readonly error text so the
            // tripwire names it (a truly unreadable DB is a real break).
            return Err(RehydrateMiss::OpenerFailed(e));
        }
    }
    Err(last)
}

/// One file's generation as the store keeps it: the blob, its derived rows,
/// its baked side tables and, optionally, a warm stub. Every writer persists
/// through `save_generation`, so "blob + rows describe one generation" has
/// one speller.
pub struct PersistedGeneration<'a> {
    /// The `modules` key: the file's path, for every tier.
    pub module_name: &'a str,
    pub path: &'a std::path::Path,
    pub include_closure: &'a crate::model::file_analysis::path_intern::ClosureList,
    pub blob: &'a EncodedAnalysis,
    pub seeds: &'a crate::model::file_analysis::RowSeeds,
    pub source: &'a str,
    /// The file's `(mtime, size)` when it was READ, not when it is written:
    /// stamping at write time would bless a stale parse with a fresh stamp
    /// when the file changed in between, and the next warm would serve the
    /// pre-edit analysis as valid.
    pub stamp: (i64, i64),
    /// Written only when the caller knows the stubs table is at the current
    /// version; otherwise the path is left with no stub.
    pub stub: Option<&'a [u8]>,
}

/// Exit status of a process whose store refused a write (sysexits' EX_IOERR).
pub const EXIT_PERSIST_FAILURE: i32 = 74;

/// A write the derived store refused. Fatal by design: a copy is stripped
/// only against a generation that landed, so every way of carrying on after
/// a refusal either pins the copies whole without bound or drops answers
/// without saying so, and a full disk refuses the next write as well. The
/// caller that meets one ends the process with [`PersistFailure::exit`].
#[derive(Debug)]
pub struct PersistFailure {
    store: String,
    error: String,
}

impl PersistFailure {
    pub fn new(conn: &Connection, error: impl std::fmt::Display) -> Self {
        PersistFailure { store: conn.path().unwrap_or_default().to_string(), error: error.to_string() }
    }

    /// Say what failed and leave with [`EXIT_PERSIST_FAILURE`]. The first
    /// caller wins: a second writer meeting the same full disk waits here
    /// for the exit instead of saying it again.
    pub fn exit(self) -> ! {
        static EXITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _held = EXITING.lock().unwrap_or_else(|e| e.into_inner());
        eprintln!("perl-lsp: {self}");
        crate::util::ghost_stats::exit_flushed(EXIT_PERSIST_FAILURE, "persist-failure")
    }
}

impl std::fmt::Display for PersistFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "cannot write the cache store {}: {}. If its disk is full, free space; otherwise clear the \
             store with `perl-lsp --clear-cache <project root>`. Then start perl-lsp again.",
            self.store, self.error
        )
    }
}

/// Persist one generation as a unit: `Ok` when the blob and its rows both
/// landed, which is the strip licence. On a failure the whole savepoint
/// rolls back, so the PREVIOUS generation stays intact instead of a new
/// blob sitting beside partial rows that the `files` marker claims are
/// complete.
pub fn save_generation(conn: &Connection, g: &PersistedGeneration<'_>) -> Result<(), PersistFailure> {
    let path_str = g.path.to_string_lossy();
    let r = in_savepoint(conn, || {
        let deps = closure_stamp(g.include_closure, &mut std::collections::HashMap::new());
        conn.execute(
            sql::MODULE_SAVE.registered(),
            params![
                g.module_name,
                path_str,
                g.stamp.0,
                g.stamp.1,
                g.source,
                Some(&g.blob.analysis),
                Some(&g.blob.bag),
                super::extract_version(),
                deps
            ],
        )?;
        persist_conclusions(conn, &path_str, g.blob);
        persist_surface(conn, &path_str, g.blob);
        // A rewritten modules row orphans any prior stub for the path — a
        // stale skeleton paired with a fresh stamp would be served as valid
        // on the next warm.
        delete_stub(conn, &path_str);
        shred_derived_rows(conn, &path_str, g.source, g.seeds)?;
        if let Some(stub) = g.stub {
            save_stub(conn, &path_str, stub);
        }
        Ok(())
    });
    r.map_err(|e| PersistFailure::new(conn, format_args!("persisting {path_str}: {e}")))
}

/// Write the baked map beside the blob it was derived from.
///
/// At the CURRENT generation, not a new one: persisting a file is that file
/// joining the world as it stands, not a round advancing it. Only a flush
/// advances a generation, and the flush driver is not built yet — until it is,
/// every reader pins the same generation and the retention machinery is
/// correct-but-idle rather than wrong.
///
/// A failure here is logged, never fatal. The blob is already written and
/// remains the derivation of record; a missing map costs a decode, which is
/// the cost we had before this layer existed.
/// bincode + zstd, the same codec every other derived blob here uses.
pub fn encode_surface(s: &crate::model::surface::Surface) -> Option<Vec<u8>> {
    let bin = bincode::serialize(s).ok()?;
    zstd::encode_all(bin.as_slice(), ZSTD_LEVEL).ok()
}

/// Store one file's projected surface at the CURRENT projection version.
///
/// Version stamped per row rather than per database: a reader wants "is THIS
/// row's surface one my `Surface::project` would produce", and a
/// database-wide stamp answers that only until the first mixed write.
pub fn persist_surface(conn: &Connection, path: &str, enc: &EncodedAnalysis) {
    // Delete unconditionally FIRST, the way a modules-row rewrite drops the
    // path's stub: every exit below this line — empty encode, failed insert —
    // must leave the row ABSENT, never carrying the previous content's
    // projection at the current version. A stale row is the one outcome the
    // reader cannot detect (`load_surface` keys on (path, version), and
    // `paths_needing_repair` only sees NOT EXISTS), so it would pair a
    // pre-edit fingerprint with a post-edit blob and read Unchanged forever.
    let _ = conn.execute(sql::SURFACE_DELETE.registered(), params![path]);
    if enc.surface.is_empty() {
        return;
    }
    let r = conn.execute(
        sql::SURFACE_SAVE.registered(),
        params![path, super::surface_version(), enc.surface],
    );
    if let Err(e) = r {
        log::warn!("Failed to save surface for '{path}': {e}");
    }
}

/// Drop a path's persisted surface — the blob it was projected from is gone.
pub fn forget_surface(conn: &Connection, path: &str) {
    let _ = conn.execute(sql::SURFACE_DELETE.registered(), params![path]);
}

/// One file's persisted surface, or `None` when there is none AT THE CURRENT
/// PROJECTION VERSION.
///
/// A version mismatch reads absent rather than stale: the caller re-projects,
/// which is exactly what it did before this store existed. Absence is a cost
/// here, never a wrong answer.
pub fn load_surface(conn: &Connection, path: &str) -> Option<crate::model::surface::Surface> {
    load_surface_stamped(conn, path, super::surface_version())
}

/// `load_surface` as a process stamping its surfaces `stamp` reads it.
pub(super) fn load_surface_stamped(conn: &Connection, path: &str, stamp: &str) -> Option<crate::model::surface::Surface> {
    let blob: Vec<u8> = conn
        .query_row(
            sql::SURFACE_LOAD.registered(),
            params![path, stamp],
            |row| row.get(0),
        )
        .ok()?;
    let bin = unzstd(&blob)?;
    bincode::deserialize(&bin).ok()
}

fn persist_conclusions(conn: &Connection, path: &str, enc: &EncodedAnalysis) {
    if enc.conclusions.is_empty() {
        // The bake produced nothing encodable. Leaving no row is right: absent
        // from the STORE means "not baked" (the reader falls back to a decode),
        // which is a different question from a key being absent from a map.
        return;
    }
    let at = current_generation(conn);
    let r = conn.execute(
        sql::CONCLUSIONS_SAVE.registered(),
        params![path, at.0, enc.conclusions, enc.source_fingerprint as i64, at.0],
    );
    if let Err(e) = r {
        log::warn!("Failed to save conclusions for '{path}': {e}");
    }
}

/// Recompute a persisted row's `deps_stamp` from CURRENT disk state without
/// touching its blob/rows/stub. For consumers of an Unchanged-surface edit:
/// their content is still valid, but a closure member's mtime moved, so the
/// stored stamp would fail the next warm scan and re-trigger the very cold
/// storm the gate prevents in-session. The file's own mtime/size stamp is
/// left alone — a consumer that itself changed on disk stays invalid.
pub fn refresh_deps_stamp(
    conn: &Connection,
    path: &str,
    include_closure: &crate::model::file_analysis::path_intern::ClosureList,
    stat_memo: &mut std::collections::HashMap<String, (i64, i64)>,
) {
    let deps = closure_stamp(include_closure, stat_memo);
    let _ = conn.execute(sql::MODULE_DEPS_STAMP_UPDATE.registered(), params![deps, path]);
}

/// Persist one parsed file as a whole generation (`save_generation`).
/// Returns the strip licence: whether a generation that can rehydrate this
/// copy is on disk. `None` writes nothing: a miss is never remembered.
pub fn save_to_db(
    conn: &Connection,
    module_name: &str,
    result: &Option<Arc<CachedModule>>,
    source: &str,
) -> Result<bool, PersistFailure> {
    let Some(cached) = result else {
        return Ok(false);
    };
    Ok(save_to_db_projected(conn, module_name, cached, source)?.0)
}

/// `save_to_db` for one copy, also handing back the surface the encode
/// projected (`None` when nothing was encoded: a bag-evicted copy, which IS
/// the persisted generation, or one with no encoding).
pub fn save_to_db_projected(
    conn: &Connection,
    module_name: &str,
    cached: &Arc<CachedModule>,
    source: &str,
) -> Result<(bool, Option<crate::model::surface::Surface>), PersistFailure> {
    // A bag-evicted copy IS the already-persisted generation — re-encoding
    // it would overwrite the good blob with a bagless one.
    if cached.analysis.bag_is_evicted() {
        return Ok((true, None));
    }
    // No encoding (degraded, or the codec failed): the prior row stays.
    let depth = super::surface_depth_of_source(source);
    let Some((blob, projected)) = encode_analysis_projected(&cached.analysis, depth) else {
        return Ok((false, None));
    };
    let seeds = cached.analysis.row_seeds();
    save_generation(
        conn,
        &PersistedGeneration {
            module_name,
            path: &cached.path,
            include_closure: &cached.analysis.pack.include_closure,
            blob: &blob,
            seeds: &seeds,
            source,
            stamp: file_stamp(&cached.path).unwrap_or((0, 0)),
            stub: None,
        },
    )?;
    Ok((true, Some(projected)))
}

#[cfg(test)]
pub(super) mod bag_share_probe {
    //! What share of a stored FileAnalysis is the witness bag?
    //!
    //! `rows_for_diag` decodes the whole blob and then strips the bag, so a
    //! rows-axis reader pays zstd + bincode for a lane it discards. That is
    //! only worth acting on if the bag is a large share of the BYTES, and
    //! only in the population whose decodes actually cost — so this reports
    //! the DISTRIBUTION by blob size, never a corpus mean. A mean would
    //! average a few giant analyses into thousands of tiny ones and say the
    //! opposite of what the giants do.
    //!
    //! `cargo test --release bag_share -- --ignored --nocapture`
    use crate::model::file_analysis::FileAnalysis;

    #[test]
    #[ignore]
    fn probe_bag_share_of_stored_bytes() {
        let root = std::path::Path::new("gold-corpus/local/lib/perl5");
        if !root.is_dir() {
            eprintln!("substrate absent — skipping");
            return;
        }
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        collect_pm(root, &mut files, 0);
        files.sort();
        // The single-point grammar accessor — `layering_tests` forbids
        // naming the grammar outside the builder, and it is right to.
        let mut parser = crate::build::builder::create_parser();

        // (zstd bytes whole, zstd bytes bagless, bincode whole, bincode bagless)
        let mut rows: Vec<(usize, usize, usize, usize)> = Vec::new();
        for path in files.iter() {
            let Ok(src) = crate::util::text::read_source(path) else { continue };
            if src.len() > 1_000_000 {
                continue;
            }
            let Some(tree) = parser.parse(&src, None) else { continue };
            let fa = crate::build::builder::build(&tree, src.as_bytes());
            let mut bagless = fa.clone();
            bagless.witnesses = Default::default();
            let (Some(w), Some(b)) = (
                super::encode_analysis(&fa),
                super::encode_analysis(&bagless),
            ) else {
                continue;
            };
            let bw = bincode::serialize(&fa).map(|v| v.len()).unwrap_or(0);
            let bb = bincode::serialize(&bagless).map(|v| v.len()).unwrap_or(0);
            rows.push((w.len(), b.len(), bw, bb));
        }
        assert!(!rows.is_empty(), "no analyses built");

        // Bucketed by STORED size, because the decode cost that matters
        // tracks blob size and the two populations behave differently.
        let buckets: [(&str, usize, usize); 5] = [
            ("   <4 KB", 0, 4 * 1024),
            (" 4-16 KB", 4 * 1024, 16 * 1024),
            ("16-64 KB", 16 * 1024, 64 * 1024),
            ("64-256KB", 64 * 1024, 256 * 1024),
            ("  >256KB", 256 * 1024, usize::MAX),
        ];
        println!("\n{} analyses, sizes are the STORED (zstd) blob\n", rows.len());
        println!("{:<9} {:>6} {:>12} {:>10} {:>10}", "bucket", "n", "zstd bytes", "bag% zstd", "bag% bin");
        let mut tot_w = 0usize;
        let mut tot_b = 0usize;
        for (label, lo, hi) in buckets {
            let sel: Vec<_> = rows.iter().filter(|r| r.0 >= lo && r.0 < hi).collect();
            if sel.is_empty() {
                continue;
            }
            let zw: usize = sel.iter().map(|r| r.0).sum();
            let zb: usize = sel.iter().map(|r| r.1).sum();
            let bw: usize = sel.iter().map(|r| r.2).sum();
            let bb: usize = sel.iter().map(|r| r.3).sum();
            tot_w += zw;
            tot_b += zb;
            println!(
                "{:<9} {:>6} {:>12} {:>9.1}% {:>9.1}%",
                label, sel.len(), zw,
                100.0 * (zw - zb) as f64 / zw as f64,
                100.0 * (bw - bb) as f64 / bw as f64,
            );
        }
        let tot_bw: usize = rows.iter().map(|r| r.2).sum();
        let tot_bb: usize = rows.iter().map(|r| r.3).sum();
        println!(
            "\nwhole corpus: {} zstd bytes, bag is {:.1}% of them",
            tot_w, 100.0 * (tot_w - tot_b) as f64 / tot_w as f64
        );
        // The stage that costs most is bincode deserialize, and it works on
        // the UNCOMPRESSED bytes — so this, not the zstd share, is the bag's
        // share of the expensive half.
        println!(
            "              {} bincode bytes, bag is {:.1}% of them",
            tot_bw, 100.0 * (tot_bw - tot_bb) as f64 / tot_bw as f64
        );
        // Where the BYTES live, which is where the decode seconds live.
        let mut by_size: Vec<_> = rows.clone();
        by_size.sort_by_key(|r| std::cmp::Reverse(r.0));
        let top: usize = (rows.len() / 100).max(1);
        let top_w: usize = by_size[..top].iter().map(|r| r.0).sum();
        let top_b: usize = by_size[..top].iter().map(|r| r.1).sum();
        println!(
            "largest 1% ({} files): {:.1}% of all stored bytes, bag is {:.1}% of them",
            top, 100.0 * top_w as f64 / tot_w as f64,
            100.0 * (top_w - top_b) as f64 / top_w as f64
        );
    }


    /// How big is the CONCLUSION layer next to the derivation it would
    /// replace?
    ///
    /// The conclusion measured here is the POST-FOLD one — the resolved
    /// return per sub, taken through the same registry path a query uses —
    /// not `MethodSurface::ret`, which is projected with no module index and
    /// is therefore the pre-enrichment answer. Two providers with different
    /// enriched returns project byte-identical surfaces, so persisting that
    /// one would store a value the query does not agree with.
    ///
    /// This is a floor on the layer's size, not the whole design: it does not
    /// carry the `ReturnExpr` SHAPES (`Receiver`, `ReceiverPolymorphic`),
    /// where the conclusion is "returns its invocant" rather than a value —
    /// a handful of bytes each, but they must be represented, so the real
    /// layer is somewhat larger than this.
    #[test]
    #[ignore]
    fn probe_conclusion_layer_size() {
        use crate::model::file_analysis::SymKind;
        let root = std::path::Path::new("gold-corpus/local/lib/perl5");
        if !root.is_dir() {
            eprintln!("substrate absent — skipping");
            return;
        }
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        super::bag_share_probe::collect_pm(root, &mut files, 0);
        files.sort();
        let mut parser = crate::build::builder::create_parser();
        let (mut bag_z, mut concl_z, mut bag_b, mut concl_b) = (0usize, 0usize, 0usize, 0usize);
        let (mut subs, mut typed) = (0usize, 0usize);
        for path in files.iter() {
            let Ok(src) = crate::util::text::read_source(path) else { continue };
            if src.len() > 1_000_000 {
                continue;
            }
            let Some(tree) = parser.parse(&src, None) else { continue };
            let fa = crate::build::builder::build(&tree, src.as_bytes());
            let concl: Vec<(String, Option<crate::model::file_analysis::InferredType>)> = fa
                .symbols()
                .iter()
                .filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method))
                .map(|s| {
                    let t = fa.sub_return_type_at_arity(&s.name, None);
                    (s.name.clone(), t)
                })
                .collect();
            subs += concl.len();
            typed += concl.iter().filter(|(_, t)| t.is_some()).count();
            let (Ok(cb), Ok(bb)) = (
                bincode::serialize(&concl),
                bincode::serialize(&fa.witnesses),
            ) else {
                continue;
            };
            let (Some(cz), Some(bz)) = (
                zstd::encode_all(cb.as_slice(), super::ZSTD_LEVEL).ok(),
                zstd::encode_all(bb.as_slice(), super::ZSTD_LEVEL).ok(),
            ) else {
                continue;
            };
            concl_b += cb.len();
            bag_b += bb.len();
            concl_z += cz.len();
            bag_z += bz.len();
        }
        println!("\nsubs: {subs}, of which the fold gives a return type: {typed} ({:.1}%)",
                 100.0 * typed as f64 / subs.max(1) as f64);
        println!("bag        : {bag_b:>10} bincode  {bag_z:>9} zstd");
        println!("conclusions: {concl_b:>10} bincode  {concl_z:>9} zstd");
        println!("conclusions are {:.1}% of the bag by bincode, {:.1}% by zstd",
                 100.0 * concl_b as f64 / bag_b.max(1) as f64,
                 100.0 * concl_z as f64 / bag_z.max(1) as f64);
    }

    pub(super) fn collect_pm(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>, depth: u32) {
        if depth > 12 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.filter_map(|e| e.ok()) {
            let p = e.path();
            if p.is_dir() {
                collect_pm(&p, out, depth + 1);
            } else if p.extension().map(|x| x == "pm").unwrap_or(false) {
                out.push(p);
            }
        }
    }
}

/// How the conclusion bake classifies a real corpus, and how big the map is
/// next to the bag it summarizes.
///
/// `cargo test --release probe_conclusion_bake -- --ignored --nocapture`
#[cfg(test)]
mod bake_probe {
    #[test]
    #[ignore]
    fn probe_conclusion_bake() {
        let root = std::path::Path::new("gold-corpus/local/lib/perl5");
        if !root.is_dir() {
            eprintln!("substrate absent — skipping");
            return;
        }
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        super::bag_share_probe::collect_pm(root, &mut files, 0);
        files.sort();
        let mut parser = crate::build::builder::create_parser();
        let registry = crate::model::witnesses::ReducerRegistry::with_defaults();

        let (mut value, mut return_of, mut open, mut link) = (0usize, 0usize, 0usize, 0usize);
        let (mut demoted, mut no_bare) = (0usize, 0usize);
        let (mut map_bytes, mut bag_bytes, mut n) = (0usize, 0usize, 0usize);
        let mut bake_nanos: u64 = 0;
        let mut build_nanos: u64 = 0;
        for path in files.iter() {
            let Ok(src) = crate::util::text::read_source(path) else { continue };
            if src.len() > 1_000_000 {
                continue;
            }
            let Some(tree) = parser.parse(&src, None) else { continue };
            let tb = std::time::Instant::now();
            let fa = crate::build::builder::build(&tree, src.as_bytes());
            build_nanos += tb.elapsed().as_nanos() as u64;
            let before_demoted = demoted;
            let t0 = std::time::Instant::now();
            let syms: Vec<(Option<String>, String, bool)> = fa
                .symbols()
                .iter()
                .map(|s| {
                    (
                        s.package.clone(),
                        s.name.clone(),
                        matches!(
                            s.kind,
                            crate::model::file_analysis::SymKind::Sub
                                | crate::model::file_analysis::SymKind::Method
                        ),
                    )
                })
                .collect();
            let parents: Vec<(String, Vec<String>)> = fa
                .packages
                .keys()
                .map(|c| (c.clone(), fa.declared_parents(c).to_vec()))
                .collect();
            let local_ctx = crate::model::witnesses::BagContext {
                file: fa.origin(),
                scopes: &fa.scopes,
                symbols: fa.symbols(),
                package_framework: &fa.packages,
                index: crate::model::witnesses::IndexReads::withheld(),
                package_parents: &fa.packages,
                app_surface_consumers: &fa.plugin.app_surface_consumers,
                lattice: crate::model::conventions::lattice_for(&fa.language),

                member_spaces: crate::model::conventions::member_spaces_for(&fa.language),

                iteration: &crate::model::conventions::conventions_of(&fa.language).iteration,
            };
            let map = crate::model::witnesses::bake_in_context(
                &fa.witnesses,
                &registry,
                &fa.packages.keys().cloned().collect(),
                &syms,
                &parents,
                Some(&local_ctx),
            );
            bake_nanos += t0.elapsed().as_nanos() as u64;
            let _ = before_demoted;
            for c in map.0.values() {
                match c {
                    crate::model::witnesses::Conclusion::Value(_) => value += 1,
                    crate::model::witnesses::Conclusion::ReturnOf(_) => return_of += 1,
                    crate::model::witnesses::Conclusion::Link { .. } => link += 1,
                    crate::model::witnesses::Conclusion::OpenNone(_) => open += 1,
                }
            }
            map_bytes += bincode::serialize(&map).map(|v| v.len()).unwrap_or(0);
            bag_bytes += bincode::serialize(&fa.witnesses).map(|v| v.len()).unwrap_or(0);
            n += 1;
        }
        let _ = (&mut demoted, &mut no_bare);
        let total = value + return_of + open + link;
        println!("\n{n} files, {total} conclusions");
        println!("  Value      {value:>7} ({:.1}%)", pct(value, total));
        println!("  ReturnOf   {return_of:>7} ({:.1}%)", pct(return_of, total));
        println!("  Link       {link:>7} ({:.1}%)", pct(link, total));
        println!("  OpenNone   {open:>7} ({:.1}%)", pct(open, total));
        println!(
            "\nmap {map_bytes} bincode bytes vs bag {bag_bytes} — {:.1}% of the bag",
            pct(map_bytes, bag_bytes)
        );
        // The bake's MARGINAL cost against the build it would ride along with.
        // A bake that costs as much as the analysis it summarizes cannot live
        // in the persist path, whatever it saves later.
        println!(
            "bake {:.0} ms over {n} files ({:.2} ms/file) vs build {:.0} ms — bake is {:.1}% of build",
            bake_nanos as f64 / 1e6,
            bake_nanos as f64 / 1e6 / n.max(1) as f64,
            build_nanos as f64 / 1e6,
            pct(bake_nanos as usize, build_nanos as usize)
        );
    }

    fn pct(a: usize, b: usize) -> f64 {
        if b == 0 { 0.0 } else { 100.0 * a as f64 / b as f64 }
    }
}
