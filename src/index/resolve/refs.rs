//! The reference walks: `refs_to`, `SharedWalks`, group rename edits,
//! `implementations_of`, and specialization families.
use crate::model::file_analysis::{Acquire, CachedModule, ClassSet, FileRole};
use crate::util::canonical_path::CanonicalPath;
use super::sites::{Asked, AsksOfFile, FileSites, HeldFile, Hit, Lane, NameSites, SiteFile};
use super::*;
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

/// Group construction shared by the local arm (cursor in the class
/// file: spans are origin-local) and the consumer arm (group minted
/// from the class's cached analysis: spans pin to the class file). The
/// rename chain on the Method target is computed against the CLASS
/// analysis — the only one that knows its parents.
pub(super) fn group_from_projections(
    p: crate::model::file_analysis::FieldProjections,
    class_analysis: &FileAnalysis,
    pinned_path: Option<CanonicalPath>,
    module_index: Option<&dyn CrossFileLookup>,
) -> ResolvedTarget {
    let mut members = Vec::new();
    if p.has_reader {
        // A Corinna `field`'s reader is per-class (private storage), so scope it
        // precisely (Dispatch) — never fan to an ancestor's same-named reader,
        // which would rewrite that class's own private field decl and corrupt
        // it. A `has`/column accessor IS shared down the hierarchy, but its
        // identity is the OWNING class: `owned_accessor` roots the family at
        // `p.class` and its descendants, never upward at a framework ancestor
        // that defines a real same-named `sub` (e.g. an `id` column colliding
        // with `DBIx::Class::PK::id`).
        let mut target = if p.private {
            TargetRef::method(
                p.bare.clone(),
                p.class.clone(),
                Some(p.reader_kind),
                class_analysis,
                module_index,
                OverrideScope::Dispatch,
            )
        } else {
            TargetRef::owned_accessor(
                p.bare.clone(),
                p.class.clone(),
                p.reader_kind,
                class_analysis,
                module_index,
            )
        };
        target.def_paths = pack_class_def_paths(&target, class_analysis, module_index);
        members.push(GroupMember {
            target,
            rename: MemberRename::Bare,
        });
    }
    if let Some(crate::model::file_analysis::HashKeyOwner::Input { package, name, slot }) = &p.input {
        members.push(GroupMember {
            target: TargetRef::new(
                p.bare.clone(),
                TargetKind::HashKeyOfInput { package: package.as_deref().map(str::to_string), name: name.to_string(), slot: *slot },
                class_analysis,
            ),
            rename: MemberRename::Bare,
        });
    }
    if p.has_internal {
        members.push(GroupMember {
            target: TargetRef::new(
                p.bare.clone(),
                TargetKind::InternalHashKey { class: p.class.clone() },
                class_analysis,
            ),
            rename: MemberRename::Bare,
        });
    }
    if p.has_class_key {
        // `Bridged`-backed attr (DBIC column): a `HashKeyOfBridged` member catches
        // the column's condition-arg keys (`search`/`find`/`update`), owned by the
        // `Bridged` namespace — NOT a `$row->{col}` deref (a column isn't a slot).
        members.push(GroupMember {
            target: TargetRef::new(
                p.bare.clone(),
                TargetKind::HashKeyOfBridged(p.class.clone()),
                class_analysis,
            ),
            rename: MemberRename::Bare,
        });
    }
    for m in &p.mapped {
        // Name-mapped accessors (`has_size` for attr `size`) are class-owned
        // too — same owner-rooted family as the reader (never a framework
        // ancestor's same-named `sub`).
        members.push(GroupMember {
            target: TargetRef::owned_accessor(
                m.method.clone(),
                p.class.clone(),
                MemberKind::CALLABLE,
                class_analysis,
                module_index,
            ),
            rename: match &m.affix {
                Some((pre, suf)) => MemberRename::Affixed {
                    prefix: pre.clone(),
                    suffix: suf.clone(),
                },
                None => MemberRename::Skip,
            },
        });
    }
    match pinned_path {
        None => ResolvedTarget::Group {
            local_spans: p.variable_spans,
            pinned_spans: Vec::new(),
            decl_spans: p.decl_spans.into_iter().map(|s| (None, s)).collect(),
            members,
        },
        Some(path) => ResolvedTarget::Group {
            local_spans: Vec::new(),
            pinned_spans: p
                .variable_spans
                .into_iter()
                .map(|s| (path.clone(), s))
                .collect(),
            decl_spans: p
                .decl_spans
                .into_iter()
                .map(|s| (Some(path.clone()), s))
                .collect(),
            members,
        },
    }
}

/// Which files the backward walk visits. Everything else is shared by
/// construction inside `walk_refs` — the session memo, the site reader
/// (`sites`), and the sort+dedup —
/// so "highlights is the origin-file slice of references" is ONE code
/// path with a smaller enumeration, not a sibling implementation kept in
/// agreement by a test. A new cross-cutting axis (a session concern, an
/// alias kind, a mask behavior) lands in `walk_refs` above the scope
/// split and both projections inherit it; it cannot be added to
/// references and forgotten in highlights.
pub(super) enum WalkScope<'a> {
    /// Every file the mask + closure gate admit: open docs, relational
    /// row candidates, the workspace sweep, the dependency sweep.
    Workspace,
    /// The origin document only — the highlights / linked-editing
    /// enumeration. Two deliberate asymmetries, stated here once: no
    /// closure gate (the origin minted the target at its own cursor, so
    /// it sees it by definition — and a fragment origin, seen only by
    /// textual inclusion, must still answer its own highlights); and the
    /// analysis is the origin's own copy handed to `resolve()` — already
    /// whole and enriched, so it takes no `read_view` routing.
    Origin { key: &'a FileKey, analysis: &'a FileAnalysis },
}

/// `refs_to` narrowed to ONE file — the origin scope of the same driver,
/// so the highlights image is the in-file slice of `references()` without
/// paying the workspace walk per cursor move.
pub(super) fn refs_to_in_file(
    files: &OpenDocs,
    module_index: Option<&dyn CrossFileLookup>,
    target: &TargetRef,
    key: &FileKey,
    analysis: &FileAnalysis,
    mask: RoleMask,
) -> Vec<RefLocation> {
    walk_refs(files, module_index, target, mask, WalkScope::Origin { key, analysis })
}

/// Reject a `newName` that would corrupt rather than rename: empty,
/// whitespace, or just the language's sigils. The LSP client normally validates
/// the new name, but the server must not emit a token-*deleting* edit set when
/// it doesn't — both rename entry points (LSP handler + CLI) gate on this.
/// Keyword/identifier-shape validation stays the client's job; this is the
/// safety floor against silent corruption.
pub fn is_valid_rename_name(new_name: &str, names: &crate::model::file_analysis::NameSpellings) -> bool {
    !names.strip_sigils(new_name.trim()).trim().is_empty()
}

/// Rename edit set for a projection group: every span paired with ITS
/// member's replacement text (bare for plain spellings, re-derived for
/// affixed accessors). Bare-member spans win collisions — a synthesized
/// accessor's decl token IS the group decl the bare edit covers.
#[allow(clippy::too_many_arguments)]
pub fn group_rename_edits(
    files: &OpenDocs,
    module_index: Option<&dyn CrossFileLookup>,
    origin: &FileKey,
    local_spans: &[Span],
    pinned_spans: &[(CanonicalPath, Span)],
    members: &[GroupMember],
    bare_new: &str,
    mask: RoleMask,
) -> Result<Vec<(RefLocation, String)>, String> {
    let mut out: Vec<(RefLocation, String)> = local_spans
        .iter()
        .map(|span| {
            (
                RefLocation::at(origin.clone(), *span, AccessKind::Read),
                bare_new.to_string(),
            )
        })
        .collect();
    out.extend(pinned_spans.iter().map(|(path, span)| {
        (
            RefLocation::at(FileKey::Path(path.clone()), *span, AccessKind::Read),
            bare_new.to_string(),
        )
    }));
    // Bare members before affixed ones, so a same-span collision keeps the
    // bare edit (dedup below keeps the first).
    let mut ordered: Vec<&GroupMember> = members
        .iter()
        .filter(|m| matches!(m.rename, MemberRename::Bare))
        .collect();
    ordered.extend(
        members
            .iter()
            .filter(|m| !matches!(m.rename, MemberRename::Bare)),
    );
    for m in ordered {
        let Some(text) = m.rename.text_for(bare_new) else { continue };
        for loc in refs_to(files, module_index, &m.target, mask) {
            out.push((loc, text.clone()));
        }
    }
    // A union site appears in the image of each member it dispatches to; it
    // is safe only when every class it names is one of them, so what no
    // member's image covers is what its `also_on` lists share. A covered
    // site rewrites; an uncovered one keeps the classes left over.
    let mut uncovered: std::collections::HashMap<(PathBuf, Span), Vec<String>> =
        std::collections::HashMap::new();
    for (loc, _) in &out {
        let at = (key_for_sort(&loc.key), loc.span);
        match uncovered.get_mut(&at) {
            Some(left) => left.retain(|c| loc.rewrite.also_on().contains(c)),
            None => {
                uncovered.insert(at, loc.rewrite.also_on().to_vec());
            }
        }
    }
    // A key site holds the sources no member's image claims: a member
    // that is one of its sources reaches it as that source.
    let mut unclaimed: std::collections::HashMap<(PathBuf, Span), Vec<KeySource>> =
        std::collections::HashMap::new();
    for (loc, _) in &out {
        let at = (key_for_sort(&loc.key), loc.span);
        let here = match &loc.rewrite {
            SiteRewrite::KeyShared { sources } => sources.clone(),
            _ => Vec::new(),
        };
        match unclaimed.get_mut(&at) {
            Some(left) => left.retain(|s| here.contains(s)),
            None => {
                unclaimed.insert(at, here);
            }
        }
    }
    for (loc, _) in &mut out {
        let at = (key_for_sort(&loc.key), loc.span);
        match &mut loc.rewrite {
            SiteRewrite::Shared { also_on } => {
                *also_on = uncovered[&at].clone();
                if also_on.is_empty() {
                    loc.rewrite = SiteRewrite::Yes;
                }
            }
            SiteRewrite::KeyShared { sources } => {
                *sources = unclaimed[&at].clone();
                if sources.is_empty() {
                    loc.rewrite = SiteRewrite::Yes;
                }
            }
            _ => {}
        }
    }
    let name = members.first().map_or(bare_new, |m| m.target.name.as_str());
    if let Some(names) = members.first().map(|m| &m.target.names) {
        release_reached_sources(files, module_index, name, names, &mut out, |(loc, _)| loc, mask);
    }
    let mut out = settle_rename_sites(name, out, |(loc, _)| loc)?;
    let mut seen = std::collections::HashSet::new();
    out.retain(|(loc, _)| seen.insert((key_for_sort(&loc.key), loc.span)));
    Ok(out)
}

/// A key site that also holds hashes the target is not splits one runtime
/// hash only through a source with a site of the key the rename leaves
/// behind. A source whose every site of `name` is already in the image is
/// renamed whole by it, so the site rewrites; one with a site outside
/// keeps the site refusing, and records that site — where to rename from.
/// Each source's sites are read once per rename, and only when the image
/// holds a shared key site.
pub(crate) fn release_reached_sources<T>(
    files: &OpenDocs,
    module_index: Option<&dyn CrossFileLookup>,
    name: &str,
    names: &crate::model::file_analysis::NameSpellings,
    sites: &mut [T],
    loc: impl Fn(&mut T) -> &mut RefLocation,
    mask: RoleMask,
) {
    if !sites.iter_mut().any(|s| matches!(loc(s).rewrite, SiteRewrite::KeyShared { .. })) {
        return;
    }
    let image: std::collections::HashSet<(PathBuf, Span)> =
        sites.iter_mut().map(|s| { let l = loc(s); (key_for_sort(&l.key), l.span) }).collect();
    let mut left_by: std::collections::HashMap<(crate::model::file_analysis::HashKeyOwner, Option<CanonicalPath>), Option<(PathBuf, Span)>> =
        std::collections::HashMap::new();
    for s in sites.iter_mut() {
        let l = loc(s);
        let site_key = l.key.clone();
        let SiteRewrite::KeyShared { sources } = &mut l.rewrite else { continue };
        for source in sources.iter_mut() {
            let memo = (source.owner.clone(), source.home.clone());
            let left = left_by
                .entry(memo)
                .or_insert_with(|| {
                    source_sites(files, module_index, name, names, source, &site_key, mask)
                        .into_iter()
                        .find(|at| !image.contains(at))
                })
                .clone();
            source.left = left;
        }
        sources.retain(|s| s.left.is_some());
        if sources.is_empty() {
            l.rewrite = SiteRewrite::Yes;
        }
    }
}

/// Every site of the key `name` in `source`'s hashes: the target its owner
/// is when another file can reach it, else the sites its home file reads
/// it at.
fn source_sites(
    files: &OpenDocs,
    module_index: Option<&dyn CrossFileLookup>,
    name: &str,
    names: &crate::model::file_analysis::NameSpellings,
    source: &KeySource,
    site: &FileKey,
    mask: RoleMask,
) -> Vec<(PathBuf, Span)> {
    use crate::model::file_analysis::HashKeyOwner;
    let kind = match &source.owner {
        HashKeyOwner::Class(class) => Some(TargetKind::InternalHashKey { class: class.clone() }),
        owner => super::identity::key_target_kind(owner),
    };
    if let Some(kind) = kind {
        let target = TargetRef::spelled(name.to_string(), kind, names);
        return refs_to(files, module_index, &target, mask).iter().map(|l| (key_for_sort(&l.key), l.span)).collect();
    }
    let home = match &source.home {
        Some(p) => FileKey::Path(p.clone()),
        None => site.clone(),
    };
    let Some(fa) = super::hierarchy::analysis_for_key(files, module_index, &home) else { return Vec::new() };
    let path = key_for_sort(&home);
    let mut out: Vec<(PathBuf, Span)> = fa
        .key_refs_named(name)
        .filter(|r| fa.key_owner(r, module_index).contains(&source.owner))
        .map(|r| (path.clone(), r.span))
        .collect();
    out.extend(
        fa.key_defs_named(name, &source.owner)
            .map(|d| (path.clone(), d.selection_span)),
    );
    out
}

/// The rename policy every rename path applies to its image: any site whose
/// `SiteRewrite` refuses refuses the whole rename (a partial edit would
/// silently break code there); otherwise the edits are the sites that
/// rewrite.
pub(crate) fn settle_rename_sites<T>(
    name: &str,
    sites: Vec<T>,
    loc: impl Fn(&T) -> &RefLocation,
) -> Result<Vec<T>, String> {
    if let Some(why) = sites.iter().find_map(|s| site_refusal(name, loc(s))) {
        return Err(why);
    }
    Ok(sites.into_iter().filter(|s| loc(s).rewrite.rewrites()).collect())
}

/// Why renaming `name` refuses at `loc`, when it does.
fn site_refusal(name: &str, loc: &RefLocation) -> Option<String> {
    match &loc.rewrite {
        SiteRewrite::Yes | SiteRewrite::Skip => None,
        SiteRewrite::ThroughMacro => Some(format!(
            "rename of `{name}` would leave sites spelled through a delegating macro \
             unchanged (the macro body is not rewritten) — refusing rather than \
             emitting a partial edit"
        )),
        SiteRewrite::Construction => Some(format!(
            "rename of `{name}` would leave its constructions unchanged (they spell the \
             class, not the constructor) — refusing rather than emitting a partial edit"
        )),
        SiteRewrite::NamedByLanguage => Some(format!("`{name}` is a name the language gives, so it can't be renamed")),
        SiteRewrite::KeyShared { sources } => {
            let source = sources.first()?;
            let owner = source.owner.display_name();
            let here = format!("{}:{}", key_for_sort(&loc.key).display(), loc.span.start.row + 1);
            Some(match &source.left {
                Some((path, span)) => format!(
                    "`{name}` at {here} also holds {owner}'s hash, whose `{name}` at {}:{} this rename \
                     would miss; rename from there to rename them together",
                    path.display(),
                    span.start.row + 1,
                ),
                None => format!("`{name}` at {here} may also be {owner}'s; rename from there to rename them together"),
            })
        }
        SiteRewrite::Shared { also_on } => {
            let at = match &loc.key {
                FileKey::Path(p) => p.display().to_string(),
                FileKey::Url(u, _) => u.to_string(),
            };
            Some(format!(
                "`{}` at {}:{} may also be {}'s; rename from there to rename them together",
                name,
                at,
                loc.span.start.row + 1,
                also_on.join(" or "),
            ))
        }
    }
}

/// Sweep-wide memo over the relational retrieval — opened by a batch verb
/// that mints one backward walk per declaration (`--heatmap`) and whose
/// index is frozen for the run: every declaration of `new` probes the same
/// key, and every walk re-fetched the whole shredded-path set (one
/// `SELECT path FROM files` per declaration, ~3 s of a 113 s BMO run) under
/// the single retained-reader mutex, which a parallel gather would
/// serialize on. Entries are keyed by index identity + `resolution_epoch`,
/// so a shape mutation invalidates them like every other epoch memo.
/// Closed (the default) ⇒ every walk queries the store, exactly as before.
struct RetrievalMemo {
    candidates: dashmap::DashMap<(usize, u64, Vec<String>), std::sync::Arc<Vec<CanonicalPath>>>,
    indexed: dashmap::DashMap<(usize, u64), std::sync::Arc<std::collections::HashSet<CanonicalPath>>>,
    /// The dependency sweep's file partition, per index: every walk visited
    /// every cached file only to skip the shredded non-candidates (networkx
    /// heatmap: 693 files × 8,287 walks, 20.6 s of a 51 s gather).
    dep_files: dashmap::DashMap<(usize, u64), std::sync::Arc<DepFiles>>,
    /// The files defining a set of classes, per asking scope: every member
    /// of a class asks for its class's (`class_def_paths`).
    class_def_paths: dashmap::DashMap<(usize, u64, ClassSet), Arc<Vec<String>>>,
    /// The files that see one set of defining files through a textual
    /// inclusion (`Gate`), one sweep of every cached file each.
    by_inclusion: dashmap::DashMap<(usize, u64, Arc<Vec<String>>), Arc<HashSet<String>>>,
}

/// One cached-file snapshot split by the rows narrowing: files the rows
/// don't cover (always swept) and every file by path (candidates are looked
/// up, never scanned for).
struct DepFiles {
    unindexed: Vec<std::sync::Arc<crate::model::file_analysis::CachedModule>>,
    by_path: std::collections::HashMap<CanonicalPath, std::sync::Arc<crate::model::file_analysis::CachedModule>>,
}

static RETRIEVAL_MEMO: std::sync::RwLock<Option<RetrievalMemo>> = std::sync::RwLock::new(None);

/// Opens the retrieval memo for one batch sweep; closes (and drops) it on
/// drop.
pub struct RetrievalMemoGuard(());

impl RetrievalMemoGuard {
    pub(in crate::index) fn open() -> Self {
        if let Ok(mut slot) = RETRIEVAL_MEMO.write() {
            *slot = Some(RetrievalMemo {
                candidates: dashmap::DashMap::new(),
                indexed: dashmap::DashMap::new(),
                dep_files: dashmap::DashMap::new(),
                class_def_paths: dashmap::DashMap::new(),
                by_inclusion: dashmap::DashMap::new(),
            });
        }
        RetrievalMemoGuard(())
    }
}

impl Drop for RetrievalMemoGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = RETRIEVAL_MEMO.write() {
            *slot = None;
        }
    }
}

fn index_identity(idx: &dyn CrossFileLookup) -> (usize, u64) {
    (
        idx.identity(),
        idx.resolution_epoch(),
    )
}

/// `idx.ref_candidate_paths(keys)`, memoized while a sweep memo is open.
fn retrieve_candidates(idx: &dyn CrossFileLookup, keys: &[String]) -> std::sync::Arc<Vec<CanonicalPath>> {
    if let Ok(slot) = RETRIEVAL_MEMO.read() {
        if let Some(memo) = slot.as_ref() {
            let (id, epoch) = index_identity(idx);
            let k = (id, epoch, keys.to_vec());
            if let Some(hit) = memo.candidates.get(&k) {
                crate::util::ghost_stats::count("refs.retrieval.memo_hit");
                return std::sync::Arc::clone(hit.value());
            }
            let fresh = std::sync::Arc::new(idx.ref_candidate_paths(keys));
            memo.candidates.insert(k, std::sync::Arc::clone(&fresh));
            return fresh;
        }
    }
    std::sync::Arc::new(idx.ref_candidate_paths(keys))
}

/// `idx.ref_indexed_paths()`, memoized while a sweep memo is open.
fn retrieve_indexed(idx: &dyn CrossFileLookup) -> std::sync::Arc<std::collections::HashSet<CanonicalPath>> {
    if let Ok(slot) = RETRIEVAL_MEMO.read() {
        if let Some(memo) = slot.as_ref() {
            let k = index_identity(idx);
            if let Some(hit) = memo.indexed.get(&k) {
                return std::sync::Arc::clone(hit.value());
            }
            let fresh = std::sync::Arc::new(idx.ref_indexed_paths());
            memo.indexed.insert(k, std::sync::Arc::clone(&fresh));
            return fresh;
        }
    }
    std::sync::Arc::new(idx.ref_indexed_paths())
}

/// The dependency sweep's partition against `rows_indexed`, while a sweep
/// memo is open. Keyed like `retrieve_indexed`, which `rows_indexed` came
/// from, so the two always describe the same index state.
fn retrieve_dep_files(
    idx: &dyn CrossFileLookup,
    rows_indexed: &std::collections::HashSet<CanonicalPath>,
) -> Option<std::sync::Arc<DepFiles>> {
    let slot = RETRIEVAL_MEMO.read().ok()?;
    let memo = slot.as_ref()?;
    let k = index_identity(idx);
    if let Some(hit) = memo.dep_files.get(&k) {
        return Some(std::sync::Arc::clone(hit.value()));
    }
    let mut df = DepFiles { unindexed: Vec::new(), by_path: Default::default() };
    idx.for_each_cached_file(&mut |cached| {
        if !rows_indexed.contains(&cached.path) {
            df.unindexed.push(std::sync::Arc::clone(cached));
        }
        df.by_path
            .entry(cached.path.clone())
            .or_insert_with(|| std::sync::Arc::clone(cached));
    });
    let df = std::sync::Arc::new(df);
    memo.dep_files.insert(k, std::sync::Arc::clone(&df));
    Some(df)
}

/// What `work_out` answers for `(idx, asked)`, kept while a sweep memo is
/// open. Two workers may work one out at once; they answer alike.
fn swept<K: std::hash::Hash + Eq, V: Clone>(
    memo: impl Fn(&RetrievalMemo) -> &dashmap::DashMap<K, V>,
    key: K,
    work_out: impl FnOnce() -> V,
) -> V {
    let slot = RETRIEVAL_MEMO.read().ok();
    let Some(memo) = slot.as_ref().and_then(|s| s.as_ref()).map(memo) else { return work_out() };
    if let Some(hit) = memo.get(&key) {
        return hit.value().clone();
    }
    let fresh = work_out();
    memo.insert(key, fresh.clone());
    fresh
}

/// The files defining `classes` as `idx`'s asker sees them.
pub(super) fn class_def_paths(idx: &dyn CrossFileLookup, classes: &ClassSet, work_out: impl FnOnce() -> Vec<String>) -> Arc<Vec<String>> {
    let (id, epoch) = index_identity(idx);
    swept(|m| &m.class_def_paths, (id, epoch, classes.clone()), || Arc::new(work_out()))
}

/// The analysis view one closed file's sites are read from: the rows-axes
/// view (`refs_present` — refs + symbols, bag not promised), upgraded to
/// `whole_present` only when `needs_bag` says some site's verdict isn't
/// baked (`Ref::match_verdict_baked`), so that reading it asks the file's
/// witness bag: a bag-stripped view would silently drop the site.
///
/// `needs_bag` runs on the rows view's OWN refs, so the decision can never
/// miss a row the reader would see. A file that needs no upgrade caches
/// bag-stripped at ~half the bytes, and whole copies past the LRU's cap are
/// decoded again by every walk.
fn read_view(idx: &dyn CrossFileLookup, cached: &Arc<CachedModule>, needs_bag: &dyn Fn(&FileAnalysis) -> bool) -> Arc<FileAnalysis> {
    let view = idx.refs_present(cached);
    if needs_bag(&view) {
        crate::util::ghost_stats::count("refs.matcher_upgrade");
        // The whole copy is completed from this one when nobody else holds it.
        drop(view);
        return idx.whole_present(cached);
    }
    crate::util::ghost_stats::count("refs.matcher_rows_view");
    view
}

/// Whether a direct walk of `target` reads `view`'s bag: a handler's gated
/// dispatches resolve their receiver through it, and its qualifier is read
/// off the marked value.
fn direct_needs_bag(target: &TargetRef, view: &FileAnalysis) -> bool {
    use crate::model::file_analysis::SymbolDetail;
    let TargetKind::Handler { name, qualifier, .. } = &target.kind else { return false };
    !view.provisional_dispatches.is_empty()
        || (qualifier.is_some()
            && view.symbols().named(name).any(|s| matches!(&s.detail, SymbolDetail::Handler { qualifier: Some(_), .. })))
}

/// Collect every reference to `target` across the files whose role matches
/// `mask`. Deterministic: sorted by (path, span.start.row, span.start.col).
/// Deduped on (path, span) — a single file present in multiple roles
/// (OPEN + WORKSPACE during transition) collects once.
pub fn refs_to(
    files: &OpenDocs,
    module_index: Option<&dyn CrossFileLookup>,
    target: &TargetRef,
    mask: RoleMask,
) -> Vec<RefLocation> {
    walk_refs(files, module_index, target, mask, WalkScope::Workspace)
}

/// A target's visibility gate: which files can see one of its defining
/// files. The role mask picks the tier; this decides per file.
struct Gate<'t> {
    target: &'t TargetRef,
    ids: Vec<Option<u32>>,
    /// Textual-inclusion extension: a file whose own closure reaches no def
    /// path still sees the target when a DIRECT seer includes it (`ae.c:
    /// #include "ae_epoll.c"` — the fragment compiles inside the includer's
    /// TU with the includer's preamble, so its `zmalloc(...)` calls are real
    /// references). One sweep collects the union of the direct seers'
    /// closures; membership is the reverse edge. Empty def_paths (no gate —
    /// every Perl target) skips the sweep.
    by_inclusion: Arc<HashSet<String>>,
}

impl<'t> Gate<'t> {
    fn of(target: &'t TargetRef, module_index: Option<&dyn CrossFileLookup>) -> Self {
        let ids = def_path_ids(target);
        let by_inclusion = match module_index.filter(|_| !target.def_paths.is_empty()) {
            None => Arc::default(),
            Some(idx) => {
                let (id, epoch) = index_identity(idx);
                swept(|m| &m.by_inclusion, (id, epoch, Arc::clone(&target.def_paths)), || {
                    let mut seen: HashSet<String> = HashSet::new();
                    idx.for_each_cached_file(&mut |cached| {
                        if file_sees_target_ids(target, &ids, &cached.analysis, &cached.path.to_string_lossy()) {
                            seen.extend(cached.analysis.pack.include_closure.iter_strs().map(|a| a.as_ref().to_owned()));
                        }
                    });
                    Arc::new(seen)
                })
            }
        };
        Gate { target, ids, by_inclusion }
    }

    fn admits(&self, analysis: &FileAnalysis, file: &CanonicalPath) -> bool {
        if self.target.def_paths.is_empty() {
            return true;
        }
        let file = file.to_string_lossy();
        file_sees_target_ids(self.target, &self.ids, analysis, &file) || self.by_inclusion.contains(file.as_ref())
    }
}

/// What `NameSites` asks a target about a file, for one walk.
struct Asker<'t> {
    /// `None` for the origin scope, which has no gate (`WalkScope::Origin`).
    gate: Option<Gate<'t>>,
    target: &'t TargetRef,
    index: Option<&'t dyn CrossFileLookup>,
    /// The origin document, for a walk of that one file.
    origin: Option<&'t FileAnalysis>,
    /// Whether any file declaring the target's class says its name hoists;
    /// asked once, and only of a target with bare words to judge.
    may_hoist: OnceLock<bool>,
}

impl<'t> Asker<'t> {
    fn new(gate: Option<Gate<'t>>, target: &'t TargetRef, index: Option<&'t dyn CrossFileLookup>, origin: Option<&'t FileAnalysis>) -> Self {
        Asker { gate, target, index, origin, may_hoist: OnceLock::new() }
    }

    fn hoists_in(&self, class: &str, analysis: &FileAnalysis, path: &CanonicalPath) -> bool {
        let scoped = super::sites::scanned_file_scope(self.index, analysis, path);
        let index = scoped.as_ref().map(|s| s as &dyn CrossFileLookup).or(self.index);
        class_member_bare_constant(&self.target.name, class, analysis, index).unwrap_or(false)
    }
}

impl AsksOfFile for Asker<'_> {
    fn sees(&self, file: &SiteFile) -> bool {
        match (&self.gate, &file.held) {
            (Some(gate), Some(held)) => gate.admits(held.resident(), &file.path),
            _ => true,
        }
    }

    fn hoists(&self, file: &SiteFile) -> bool {
        if self.target.bare_constant {
            return true;
        }
        let TargetKind::Method { class } = &self.target.kind else { return false };
        let unindexed = !matches!(file.held, Some(HeldFile::Indexed(_)));
        let may = unindexed
            || *self.may_hoist.get_or_init(|| {
                self.index.is_some_and(|idx| {
                    idx.def_candidates(class, Acquire::Land)
                        .iter()
                        .any(|c| declares_bare_constant(&self.target.name, class, &idx.whole_present(c)) == Some(true))
                })
            });
        may && match (&file.held, self.origin) {
            (Some(held), _) => self.hoists_in(class, &held.with_symbols(self.index), &file.path),
            (None, Some(origin)) => self.hoists_in(class, origin, &file.path),
            (None, None) => false,
        }
    }
}

/// One file of a walk: where it is, what the walk may keep of it, and the
/// view to read.
struct Walked<'a> {
    key: FileKey,
    path: &'a CanonicalPath,
    held: HeldFile,
    view: &'a FileAnalysis,
}

/// What `read` says of every file of `mask` that may hold a site under `keys`
/// and that `admits` lets in, each once and from its best copy, in the
/// order the files are found.
fn read_candidate_files<T: Send>(
    files: &OpenDocs,
    module_index: Option<&dyn CrossFileLookup>,
    keys: &[String],
    mask: RoleMask,
    admits: &dyn Fn(&FileAnalysis, &CanonicalPath) -> bool,
    needs_bag: &(dyn Fn(&FileAnalysis) -> bool + Sync),
    read: &(dyn Fn(Walked<'_>, Option<&dyn CrossFileLookup>) -> T + Sync),
) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    // Open docs (canonical — their index entries are skipped). Even when
    // open isn't in the mask their paths are covered, so a WORKSPACE walk
    // doesn't read an open file's pre-close state. An open doc reached
    // through a symlinked root must shadow its own persisted generation, so
    // it claims the spelling candidate rows carry.
    let mut covered: HashSet<CanonicalPath> = HashSet::new();
    files.for_each_open(|url, doc| {
        if url.to_file_path().is_ok() {
            covered.insert(doc.canonical_path.clone());
        }
        if mask.contains(RoleMask::OPEN) && admits(&doc.analysis, &doc.canonical_path) {
            let walked = Walked {
                key: FileKey::Url(url.clone(), doc.canonical_path.clone()),
                path: &doc.canonical_path,
                held: HeldFile::Open(Arc::clone(&doc.analysis)),
                view: &doc.analysis,
            };
            out.push(read(walked, module_index));
        }
    });
    let Some(idx) = module_index.filter(|_| mask.intersects(RoleMask::WORKSPACE | RoleMask::DEPENDENCY)) else { return out };

    // Each file is admitted by its OWN tier (`index_role`): a front-door
    // registration rides WORKSPACE, the rest (@INC) DEPENDENCY, or an
    // EDITABLE rename would walk read-only deps (and vice versa).
    let mut held: Vec<Arc<CachedModule>> = Vec::new();
    let mut keep = |cached: &Arc<CachedModule>| {
        if mask.contains(index_role(idx, &cached.path)) && covered.insert(cached.path.clone()) && admits(&cached.analysis, &cached.path) {
            held.push(Arc::clone(cached));
        }
    };

    // Relational retrieval (`docs/adr/relational-ref-index.md`): the files
    // holding name-keyed candidate rows, read through the SAME reader as
    // every resident copy.
    let candidates = crate::util::ghost_stats::timed("refs.retrieval.candidates", || retrieve_candidates(idx, keys));
    crate::util::ghost_stats::count("refs.walks");
    crate::util::ghost_stats::add_n("refs.candidates", candidates.len() as u64);
    if crate::util::settings::Instrument::RefsDebug.on() {
        eprintln!("[refs-debug] keys={:?} candidates={}", keys, candidates.len());
    }
    for path in candidates.iter() {
        if let Some(cached) = idx.cached_by_path(path) {
            keep(&cached);
        }
    }

    // The sweep behind it contributes the files without rows (degraded,
    // persistence off, mid-index lag). Per FILE (`for_each_cached_file`):
    // the name-keyed view both repeats files and HIDES a file that lost
    // every name tie. A file WITH rows but ABSENT from the candidates has no
    // matching ref/sym row, so — rows over-approximate references — it
    // provably matches nothing and is skipped; this is what makes the walk's
    // cost track the candidate count, not the tree's size. An empty candidate
    // set is an answer, not an outage: a name no row carries narrows every
    // shredded file away (a rename's collision probe asks for exactly such a
    // name). An unavailable store answers no indexed paths, which skips
    // nothing. A CANDIDATE is never skipped: `cached_by_path` can fail to
    // resolve one (path-spelling gaps under warm-stub registration —
    // observed on curl: server-warm references 4 sites vs the sweep's 155).
    let sweeping = crate::util::ghost_stats::ScopedNs::start("refs.sweep.deps");
    let indexed = crate::util::ghost_stats::timed("refs.retrieval.indexed_paths", || retrieve_indexed(idx));
    let candidates: HashSet<&CanonicalPath> = candidates.iter().collect();
    // Narrowed, a sweep visits exactly the unshredded files plus the
    // candidates — so a sweep memo enumerates those instead of every cached
    // file.
    let partition = if indexed.is_empty() { None } else { retrieve_dep_files(idx, &indexed) };
    match partition {
        Some(df) => {
            df.unindexed.iter().for_each(&mut keep);
            candidates.iter().filter_map(|p| df.by_path.get(*p)).for_each(&mut keep);
        }
        None => idx.for_each_cached_file(&mut |cached| {
            if !indexed.contains(&cached.path) || candidates.contains(&cached.path) {
                keep(cached);
            }
        }),
    }
    drop(sweeping);
    let read_held = |idx: &dyn CrossFileLookup, cached: &Arc<CachedModule>| {
        let _file = crate::util::timings::current_file_scope(crate::util::slow_files::Work::Searching, Some(&cached.path));
        let view = crate::util::ghost_stats::timed("refs.cand.view", || read_view(idx, cached, needs_bag));
        crate::util::ghost_stats::timed("refs.cand.collect", || {
            let walked = Walked { key: FileKey::Path(cached.path.clone()), path: &cached.path, held: HeldFile::Indexed(Arc::clone(cached)), view: &view };
            read(walked, Some(idx))
        })
    };
    out.extend(on_every_core(idx, &held, &read_held));
    out
}

/// Files a walk reads one after another on one thread, sharing what they work
/// out. Which files those are never depends on the threads.
const FILES_PER_RUN: usize = 4;

/// `read` of every file, in the files' order, however many threads read them:
/// each run of files has a session and an answer memo of its own, so no answer
/// depends on what a thread read before it.
///
/// A walk already on a worker of the pool reads its files itself. A sweep's
/// workers wait for each other's walks (`Shared`), and one that took up
/// another's file while its own walk was half done could wait for itself.
fn on_every_core<T: Send>(
    idx: &dyn CrossFileLookup,
    files: &[Arc<CachedModule>],
    read: &(dyn Fn(&dyn CrossFileLookup, &Arc<CachedModule>) -> T + Sync),
) -> Vec<T> {
    use rayon::prelude::*;
    let split = files.len() > FILES_PER_RUN && rayon::current_thread_index().is_none();
    let Some(shared) = idx.from_any_thread().filter(|_| split) else {
        return files.iter().map(|f| read(idx, f)).collect();
    };
    let terms = crate::index::module_index::ReadTerms::of_this_thread();
    let walk = crate::model::witnesses::SharedWalk::of_the_open_session();
    let run = |files: &[Arc<CachedModule>]| -> Vec<T> {
        terms.on_this_thread(|| {
            walk.part(shared, || {
                let _memo = crate::model::witnesses::FoldMemoScope::for_request(shared);
                files.iter().map(|file| read(shared, file)).collect()
            })
        })
    };
    let out: Vec<Vec<T>> = files.par_chunks(FILES_PER_RUN).with_max_len(1).map(run).collect();
    walk.close();
    terms.close();
    out.into_iter().flatten().collect()
}

/// Every site of `asked` in the files of `mask` that `admits` lets in.
fn read_sites(
    files: &OpenDocs,
    module_index: Option<&dyn CrossFileLookup>,
    asked: &[Asked],
    mask: RoleMask,
    admits: &dyn Fn(&FileAnalysis, &CanonicalPath) -> bool,
) -> NameSites {
    let keys: Vec<String> = asked.iter().map(|a| a.key.clone()).collect();
    let needs_bag = |view: &FileAnalysis| asked.iter().any(|a| a.needs_bag(view));
    let read = |w: Walked<'_>, idx: Option<&dyn CrossFileLookup>| {
        let file = SiteFile { key: w.key, path: w.path.clone(), held: Some(w.held) };
        FileSites::read(file, w.view, idx, asked)
    };
    let mut sites = NameSites::default();
    read_candidate_files(files, module_index, &keys, mask, admits, &needs_bag, &read).into_iter().for_each(|f| sites.add(f));
    sites
}

/// THE backward walk. Both reference-shaped projections are this one
/// driver — `references()` at `WalkScope::Workspace`, highlights /
/// linked-editing at `WalkScope::Origin` — differing ONLY in which files
/// the scope enumerates (see `WalkScope` for the origin scope's two
/// stated asymmetries).
fn walk_refs(
    files: &OpenDocs,
    module_index: Option<&dyn CrossFileLookup>,
    target: &TargetRef,
    mask: RoleMask,
    scope: WalkScope<'_>,
) -> Vec<RefLocation> {
    // One backward walk issues a top-level type query per candidate call
    // site, and each re-derives the same cross-file `Member`
    // lattice. The session is the memo that spans them (plus the consult
    // budget that bounds the walk when even the memo isn't enough) —
    // `docs/adr/resolution-session.md`. Entered for BOTH scopes: a
    // cursor-move storm of highlight queries re-derives the same lattice
    // a workspace walk would.
    let _session = crate::model::witnesses::ResolutionSession::enter(module_index);
    let mut hits: Vec<Hit> = Vec::new();
    let lane = Lane::of(target);
    match (scope, lane) {
        (WalkScope::Origin { key, analysis }, Some(lane)) => {
            let mut sites = NameSites::default();
            let (FileKey::Path(path) | FileKey::Url(_, path)) = key;
            let file = SiteFile { key: key.clone(), path: path.clone(), held: None };
            sites.add(FileSites::read(file, analysis, module_index, &Asked::by(target, lane)));
            sites.reached_by(target, &Asker::new(None, target, module_index, Some(analysis)), &mut hits);
        }
        (WalkScope::Origin { key, analysis }, None) => {
            let mut out = Vec::new();
            collect_direct(key, analysis, target, module_index, &mut out);
            hits.extend(out.into_iter().map(|l| (0, l)));
        }
        (WalkScope::Workspace, Some(lane)) => {
            let gate = Gate::of(target, module_index);
            let sites = read_sites(files, module_index, &Asked::by(target, lane), mask, &|fa, path| gate.admits(fa, path));
            sites.reached_by(target, &Asker::new(None, target, module_index, None), &mut hits);
        }
        (WalkScope::Workspace, None) => {
            let gate = Gate::of(target, module_index);
            let keys = target.retrieval_keys(&target.names);
            let read = |w: Walked<'_>, idx: Option<&dyn CrossFileLookup>| {
                let mut out = Vec::new();
                collect_direct(&w.key, w.view, target, idx, &mut out);
                out
            };
            let admits = |fa: &FileAnalysis, path: &CanonicalPath| gate.admits(fa, path);
            let needs_bag = |view: &FileAnalysis| direct_needs_bag(target, view);
            let found = read_candidate_files(files, module_index, &keys, mask, &admits, &needs_bag, &read);
            hits.extend(found.into_iter().flatten().map(|l| (0, l)));
        }
    }
    target.image(hits)
}

/// The references images of many declarations, for a verb that asks for
/// every one of them (`--heatmap`). Each name's sites are read once, whoever
/// asks, and declarations that name one target share one image. Holds what
/// it has read until it is dropped, so a sweep keeps one per name.
pub struct SharedWalks<'a> {
    files: &'a OpenDocs,
    index: Option<&'a (dyn CrossFileLookup + Sync)>,
    sites: Shared<(Asked, u8), NameSites>,
    targets: Shared<(TargetRef, u8), ReferenceImage>,
    groups: Shared<GroupKey, ReferenceImage>,
}

/// A group's spellings: its spans, each in its file, and its members, each
/// with the mask it is walked under.
type GroupKey = (Vec<(PathBuf, Span)>, Vec<(TargetRef, u8)>);

/// One answer per key: the first asker works it out and any other waits.
struct Shared<K, V>(dashmap::DashMap<K, Arc<OnceLock<Arc<V>>>>);

impl<K: std::hash::Hash + Eq, V> Shared<K, V> {
    fn get(&self, key: K, work_out: impl FnOnce() -> V) -> Arc<V> {
        // The entry's lock is dropped before the work: working one answer
        // out asks for others.
        let slot = Arc::clone(self.0.entry(key).or_default().value());
        Arc::clone(slot.get_or_init(|| Arc::new(work_out())))
    }
}

impl<'a> SharedWalks<'a> {
    pub fn new(files: &'a OpenDocs, index: Option<&'a (dyn CrossFileLookup + Sync)>) -> Self {
        SharedWalks { files, index, sites: Shared(dashmap::DashMap::new()), targets: Shared(dashmap::DashMap::new()), groups: Shared(dashmap::DashMap::new()) }
    }

    fn index(&self) -> Option<&dyn CrossFileLookup> {
        self.index.map(|i| i as &dyn CrossFileLookup)
    }

    /// How many names' sites have been read.
    #[cfg(test)]
    pub(super) fn names_read(&self) -> usize {
        self.sites.0.len()
    }

    pub(super) fn target(&self, target: &TargetRef, mask: RoleMask) -> Arc<ReferenceImage> {
        self.targets.get((target.as_family(), mask.bits()), || {
            let Some(lane) = Lane::of(target) else {
                return ReferenceImage::of(refs_to(self.files, self.index(), target, mask));
            };
            let _session = crate::model::witnesses::ResolutionSession::enter(self.index());
            let asker = Asker::new(Some(Gate::of(target, self.index())), target, self.index(), None);
            let mut hits = Vec::new();
            for asked in Asked::by(target, lane) {
                let sites = self.sites.get((asked.clone(), mask.bits()), || {
                    read_sites(self.files, self.index(), std::slice::from_ref(&asked), mask, &|_, _| true)
                });
                sites.reached_by(target, &asker, &mut hits);
            }
            ReferenceImage::of(target.image(hits))
        })
    }

    pub(super) fn group(&self, spans: Vec<(FileKey, Span)>, members: &[(&TargetRef, RoleMask)]) -> Arc<ReferenceImage> {
        let mut at: Vec<(PathBuf, Span)> = spans.iter().map(|(k, s)| (key_for_sort(k), *s)).collect();
        at.sort_by(|a, b| (&a.0, a.1.start, a.1.end).cmp(&(&b.0, b.1.start, b.1.end)));
        let named = members.iter().map(|(t, mask)| (t.as_family(), mask.bits())).collect();
        self.groups.get((at, named), || {
            let members = members.iter().map(|(t, mask)| self.target(t, *mask)).collect::<Vec<_>>();
            ReferenceImage::of(group_union(spans, members.iter().map(|m| m.locs.as_slice())))
        })
    }
}

/// A group's image: its spans and its members' images, each span once.
pub(super) fn group_union<'l>(spans: Vec<(FileKey, Span)>, members: impl Iterator<Item = &'l [RefLocation]>) -> Vec<RefLocation> {
    let spans = spans.into_iter().map(|(key, span)| (0, RefLocation::at(key, span, AccessKind::Read)));
    let members = members.enumerate().flat_map(|(i, locs)| locs.iter().map(move |l| (i as u32 + 1, l.clone())));
    sorted_deduped(spans.chain(members).collect())
}

/// Every reference to one target, counted by file.
pub struct ReferenceImage {
    pub(super) locs: Vec<RefLocation>,
    /// Each file with a site: its path, where its sites start in `locs`, and
    /// how many uses the files before it hold.
    files: Vec<(PathBuf, usize, usize)>,
    uses: usize,
}

impl ReferenceImage {
    pub(super) fn of(locs: Vec<RefLocation>) -> Self {
        let mut files: Vec<(PathBuf, usize, usize)> = Vec::new();
        let mut uses = 0;
        for (i, l) in locs.iter().enumerate() {
            let path = key_for_sort(&l.key);
            if files.last().is_none_or(|(p, _, _)| *p != path) {
                files.push((path, i, uses));
            }
            uses += usize::from(l.access != AccessKind::Declaration);
        }
        ReferenceImage { locs, files, uses }
    }

    /// The uses, a declaration's own sites left out.
    pub fn uses(&self) -> usize {
        self.uses
    }

    fn file(&self, path: &std::path::Path) -> Option<(&[RefLocation], usize)> {
        let i = self.files.binary_search_by(|(p, _, _)| p.as_path().cmp(path)).ok()?;
        let (_, start, before) = self.files[i];
        let (end, after) = self.files.get(i + 1).map_or((self.locs.len(), self.uses), |(_, s, u)| (*s, *u));
        Some((&self.locs[start..end], after - before))
    }

    /// The uses in the file at `path`.
    pub fn uses_in(&self, path: &std::path::Path) -> usize {
        self.file(path).map_or(0, |(_, uses)| uses)
    }

    /// Whether `span` in the file at `path` is one of the uses.
    pub fn is_use(&self, path: &std::path::Path, span: Span) -> bool {
        let Some((locs, _)) = self.file(path) else { return false };
        let from = locs.partition_point(|l| l.span.start < span.start);
        locs[from..].iter().take_while(|l| l.span.start == span.start).any(|l| l.span == span && l.access != AccessKind::Declaration)
    }
}

/// The tier an index-held file rides, from the role on its record. A path
/// the index holds no file at is nothing the project can edit.
pub(super) fn index_role(idx: &dyn CrossFileLookup, path: &CanonicalPath) -> RoleMask {
    match idx.file_role(path) {
        Some(FileRole::Workspace) => RoleMask::WORKSPACE,
        Some(FileRole::Dependency) | None => RoleMask::DEPENDENCY,
    }
}

impl TargetRef {
    /// What a walk that reached `hits` answers: for a target of `main`, less
    /// those in another program's.
    fn image(&self, hits: Vec<Hit>) -> Vec<RefLocation> {
        let mut out = sorted_deduped(hits);
        if let Some(main) = &self.main_of {
            main.narrow(&mut out);
        }
        out
    }
}

/// Stable output order + (path, span) dedup — the one spelling every walk
/// exits through. Of two sites at one start the earlier in its file leads.
fn sorted_deduped(mut hits: Vec<Hit>) -> Vec<RefLocation> {
    hits.sort_by_cached_key(|(order, l)| (key_for_sort(&l.key), l.span.start.row, l.span.start.column, *order));
    let mut out: Vec<RefLocation> = hits.into_iter().map(|(_, l)| l).collect();
    out.dedup_by(|a, b| file_key_eq(&a.key, &b.key) && a.span == b.span);
    out
}

/// `textDocument/implementation`: defs of `name` on every class that
/// participates in the target method's dispatch for some concrete
/// descendant — the transitive descendants of the Method target's class
/// PLUS their co-ancestors (sibling parents contributed by multi-parent
/// composition: `load_components`, Moo/Moose `with`, multi-base `use base`).
/// On a role's `requires` marker that's "every composer's def of the
/// contract"; on a class method it's "every override that can win dispatch".
/// Goto-def stays on the contract/def itself; call sites stay on
/// references — this is the third verb, not a variant of either.
///
/// A descendant role's own re-`requires` marker is a contract
/// re-declaration, not an implementation — `role_requires` is the
/// recorded fact that identifies (and excludes) it.
pub fn implementations_of(
    origin: &FileAnalysis,
    module_index: Option<&dyn CrossFileLookup>,
    target: &TargetRef,
) -> Vec<RefLocation> {
    // On a class/package name: the specialization FAMILY view — every spec
    // of the primary template (`formatter` → all `formatter<...>` defs).
    // gr on the primary stays "uses of the primary"; the family is this
    // verb's answer (fork 4, docs/adr/cpp-templates.md).
    if matches!(target.kind, TargetKind::Package) {
        let mut out = specialization_family(origin, module_index, &target.name);
        // A plain base class (not a template primary): its "implementations"
        // are the concrete subclasses — the INHERITS_INV descendants' class
        // def sites. The edge graph gates this: an unrelated same-named nested
        // class (SkipList::Iterator) has no INHERITS edge to the target, so it
        // never appears in the descendant set even though the by-name index
        // holds a Class of the same spelling.
        if let Some(idx) = module_index {
            let probe = crate::model::graph::GraphView::new(origin, Some(idx));
            let mut descendants: Vec<String> = Vec::new();
            probe.walk(
                crate::model::graph::Node::Class(target.name.clone()),
                crate::model::graph::EdgeKindMask::INHERITS_INV,
                &mut |n| {
                    if let crate::model::graph::Node::Class(c) = n {
                        descendants.push(c.clone());
                    }
                    crate::model::graph::WalkControl::Continue
                },
            );
            for pkg in &descendants {
                for cached in idx.def_candidates(pkg, Acquire::Land) {
                    // Declaration-site scan reads symbols only.
                    let whole = idx.symbols_present(&cached);
                    for s in whole.symbols().types_named(pkg) {
                        if matches!(s.kind, SymKind::Class) {
                            out.push(RefLocation::at(FileKey::Path(cached.path.clone()), s.selection_span, AccessKind::Declaration).with_rewrite(SiteRewrite::Skip));
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| {
            key_for_sort(&a.key).cmp(&key_for_sort(&b.key)).then_with(|| {
                (a.span.start.row, a.span.start.column)
                    .cmp(&(b.span.start.row, b.span.start.column))
            })
        });
        out.dedup_by(|a, b| file_key_eq(&a.key, &b.key) && a.span == b.span);
        return out;
    }
    // Both class-bearing target kinds seed the dispatch fan-out: a
    // `Method{class}` (call-site cursor) and a `Sub{package: Some}` (cursor
    // ON a `sub NAME` decl inside a package). Perl has no sub/method
    // distinction — any sub in a package is dispatchable as a method — so the
    // decl of `sub update` in `DBIx::Class::Row` is as much an implementation
    // root as an `$obj->update` call whose invocant types to that class.
    let class = match &target.kind {
        TargetKind::Method { class } => class,
        TargetKind::Sub { package: Some(pkg) } => pkg,
        _ => return Vec::new(),
    };
    let Some(idx) = module_index else {
        return Vec::new();
    };
    // The composer fan-out is a graph walk: INHERITS_INV from the
    // contract's class — the first strangler-fig consumer ported onto
    // the one walker (docs/prompt-graph-walking.md).
    let probe = crate::model::graph::GraphView::new(origin, Some(idx));
    // Descendants PLUS their co-ancestors: an override can live on a SIBLING
    // PARENT of a shared descendant (DBIC's `Ordered` sits alongside `Row` in
    // `Track`'s MRO, not beneath it), which an INHERITS_INV sweep alone never
    // reaches. `dispatch_participants` is that gather, shared with
    // `member_override_family` — while each had its own walk, this verb found
    // the sibling and `references` did not, from the same cursor.
    let mut implementers = origin.dispatch_participants(class, Some(idx));
    // The target and its own ancestry are the CONTRACT side, not an
    // implementation: goto-def lands on the target itself, and a superclass
    // method sits BEHIND the target in every descendant's MRO (shadowed by the
    // target's own def — it never wins). Exclude both so the verb reports only
    // the classes that override at or ahead of the contract.
    let mut contract_line: std::collections::HashSet<String> =
        std::iter::once(class.clone()).collect();
    probe.walk(
        crate::model::graph::Node::Class(class.clone()),
        crate::model::graph::EdgeKindMask::INHERITS
            | crate::model::graph::EdgeKindMask::RAIL,
        &mut |n| {
            if let crate::model::graph::Node::Class(c) = n {
                contract_line.insert(c.clone());
            }
            crate::model::graph::WalkControl::Continue
        },
    );
    implementers.retain(|p| !contract_line.contains(p));

    let mut out: Vec<RefLocation> = Vec::new();
    for pkg in &implementers {
        // class → home module(s): exact cache key for the common
        // single-package file; the names index covers cross-named and
        // multi-package homes.
        // EVERY file declaring `pkg` is a home (the package relation is
        // name → set of files); the names index covers cross-named and
        // multi-package homes when the direct registration is empty.
        let mut homes: Vec<std::sync::Arc<crate::model::file_analysis::CachedModule>> =
            idx.visible_def_candidates(pkg, Acquire::Land);
        if homes.is_empty() {
            for m in idx.modules_with_symbol(pkg) {
                for c in idx.visible_def_candidates(&m, Acquire::Land) {
                    let declares = idx.symbols_present(&c).symbols().types_named(pkg).next().is_some();
                    if declares {
                        homes.push(c);
                    }
                }
            }
        }
        for cached in homes {
            let is_marker = cached
                .analysis
                .role_requires(pkg.as_str())
                .iter()
                .any(|r| r == &target.name);
            if is_marker {
                continue;
            }
            // Override-def scan reads symbols only (role markers read the
            // pinned `packages` lane on the resident copy above).
            let whole = idx.symbols_present(&cached);
            for s in whole.symbols().callables_in(&target.name, Some(pkg.as_str())) {
                out.push(RefLocation::at(FileKey::Path(cached.path.clone()), s.selection_span, AccessKind::Declaration));
            }
        }
    }
    out.sort_by(|a, b| {
        key_for_sort(&a.key)
            .cmp(&key_for_sort(&b.key))
            .then_with(|| {
                (a.span.start.row, a.span.start.column)
                    .cmp(&(b.span.start.row, b.span.start.column))
            })
    });
    out.dedup_by(|a, b| file_key_eq(&a.key, &b.key) && a.span == b.span);
    out
}

/// The specialization family of primary template `name`: every spec class's
/// def site, cross-file. Spec NAMES come off the graph's `Specializes` edges
/// (local `FileAnalysis.pack.specializes` + the index's spec map); def sites
/// resolve through the by-name index (spec Class symbols are indexed under
/// their canonical spelling). `rewritable: false` — a spec's selection span
/// is the whole `X<args>` spelling; renaming the primary rewrites the base
/// TOKEN inside it via its PackageRef, never this span wholesale.
pub(super) fn specialization_family(
    origin: &FileAnalysis,
    module_index: Option<&dyn CrossFileLookup>,
    primary: &str,
) -> Vec<RefLocation> {
    let mut specs: Vec<String> = Vec::new();
    let probe = crate::model::graph::GraphView::new(origin, module_index);
    probe.walk(
        crate::model::graph::Node::Class(primary.to_string()),
        crate::model::graph::EdgeKindMask::SPECIALIZES,
        &mut |n| {
            if let crate::model::graph::Node::Class(c) = n {
                specs.push(c.clone());
            }
            crate::model::graph::WalkControl::Continue
        },
    );
    let mut out: Vec<RefLocation> = Vec::new();
    for spec in &specs {
        // Def sites resolve through the index alone (the origin file is
        // itself indexed, so its own specs surface with a real path key).
        // `def_candidates` is the by-name candidate table the pack index
        // keys everything on — every file defining this spec spelling.
        let Some(idx) = module_index else { continue };
        for cached in idx.def_candidates(spec, Acquire::Land) {
            // Spec-class def-site scan reads symbols only.
            let whole = idx.symbols_present(&cached);
            for s in whole.symbols().types_named(spec) {
                if matches!(s.kind, SymKind::Class) {
                    out.push(RefLocation::at(FileKey::Path(cached.path.clone()), s.selection_span, AccessKind::Declaration).with_rewrite(SiteRewrite::Skip));
                }
            }
        }
    }
    out.sort_by(|a, b| {
        key_for_sort(&a.key)
            .cmp(&key_for_sort(&b.key))
            .then_with(|| {
                (a.span.start.row, a.span.start.column)
                    .cmp(&(b.span.start.row, b.span.start.column))
            })
    });
    out.dedup_by(|a, b| file_key_eq(&a.key, &b.key) && a.span == b.span);
    out
}
