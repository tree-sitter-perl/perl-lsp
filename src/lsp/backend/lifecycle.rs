//! Backend construction, the `PackHealCtx` single-flight gather heal,
//! debounced pack rebuilds, pack invalidation, and diagnostics publishing.

use super::*;

impl PackHealCtx {
    /// Single-flight gather request. If a gather loop is already running for
    /// `uri`, coalesces into it (no new task); otherwise registers the URI and
    /// spawns the loop. Never awaits a gather — the change path stays
    /// cached-only + fire-and-forget.
    pub(super) fn request_gather(&self, uri: Url) {
        if !self.gather_reg.request(&uri) {
            return; // a loop already owns this URI; the request coalesced in
        }
        let ctx = self.clone();
        tokio::spawn(async move {
            ctx.run_gather_loop(uri).await;
        });
    }

    /// One gather owner per URI: gather → (maybe) re-run once if the buffer
    /// moved mid-gather → retire. When the loop retires it clears the degraded
    /// window and ends the provisional-diagnostics progress — i.e. progress
    /// ends exactly when full-quality diagnostics have published.
    async fn run_gather_loop(self, uri: Url) {
        loop {
            self.run_gather_once(&uri).await;
            if !self.gather_reg.finish(&uri) {
                break;
            }
        }
        self.clear_degraded(&uri).await;
        self.pull_refresh.nudge(&self.client);
    }

    /// Announce the degraded window: begin a work-done progress that says the
    /// gather is warming and diagnostics are provisional. Idempotent per
    /// window — the token is reserved once and reused across keystrokes (no
    /// spam), and released by `clear_degraded`/close. Capability-gated: a no-op
    /// when the client never advertised `window/workDoneProgress`.
    pub(super) async fn begin_progress(&self, uri: &Url, language: &str) {
        if !self.work_done.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        static DEGRADED_TOKEN: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let token = NumberOrString::String(format!(
            "perl-lsp/degraded-{}",
            DEGRADED_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        // Reserve the slot atomically so two concurrent begins for the same
        // URI mint exactly one token.
        if !reserve_degraded_token(&self.degraded_progress, uri, token.clone()) {
            return; // this window already announced itself; reuse the token
        }
        let title = format!("{language} index warming — diagnostics are provisional");
        progress_create_and_begin(&self.client, &token, &title).await;
    }

    /// End the degraded window's progress if one is live (removes the token —
    /// bounded, one End per Begin).
    async fn end_progress(&self, uri: &Url) {
        if let Some((_, token)) = self.degraded_progress.remove(uri) {
            progress_end(&self.client, token).await;
        }
    }

    /// Clear the degraded-open mark, wake `await_open_full` waiters, and end
    /// the provisional-diagnostics progress. The window is over.
    async fn clear_degraded(&self, uri: &Url) {
        if let Some((_, g)) = self.degraded_open.remove(uri) {
            g.open();
        }
        self.end_progress(uri).await;
    }

    /// One cross-file gather + full-quality re-analyze + re-publish for an open
    /// pack document. Cold gather allowed (this task has cached-only OFF).
    /// Does NOT clear the degraded window or spawn a successor — the enclosing
    /// `run_gather_loop` owns retirement. A stale-text result is dropped
    /// (no clobber); the loop's `finish` decides whether to re-run.
    async fn run_gather_once(&self, uri: &Url) {
        // Every requester decided this doc has something to re-gather: a
        // gather-dependent language's heal, or the invalidator naming a doc
        // whose path inputs changed (a python module re-filed by a marker).
        let Some((text, path, language)) = self
            .open_docs
            .get_open(uri)
            .map(|d| (d.text.clone(), d.path.clone(), d.language))
        else {
            return;
        };
        let snapshot = text.clone();
        // Full analyze on a blocking thread so the ~1.5 s gather never stalls
        // the executor.
        let analysis = tokio::task::spawn_blocking(move || {
            crate::build::language_driver::LanguageRegistry::compiled()
                .for_id(language)
                .map(|d| d.analyze_with_path(&text, path.as_deref()))
        })
        .await
        .ok()
        .flatten();
        let Some(analysis) = analysis else {
            return;
        };
        // A keystroke may have landed while we gathered; the debounced rebuild
        // owns the newer text, so don't clobber it with this stale build (the
        // loop re-runs against the latest text — the gather cache stays warm
        // for unchanged included files, so the re-run is cheap).
        if self
            .open_docs
            .get_open(uri)
            .map(|d| d.text != snapshot)
            .unwrap_or(true)
        {
            return;
        }
        // Ask for what the file names (non-blocking).
        self.module_index.request_demand_of(&analysis);
        if let Some(mut doc) = self.open_docs.get_open_mut(uri) {
            doc.apply_rebuilt(&snapshot, analysis);
        }
        self.diag.publish_rebuilt(uri).await;
    }
}

impl Backend {
    /// Build the shared context a background pack-gather heal runs with.
    pub(super) fn pack_heal_ctx(&self) -> PackHealCtx {
        PackHealCtx {
            open_docs: Arc::clone(&self.open_docs),
            module_index: self.module_index.clone(),
            client: self.client.clone(),
            diag: self.diag.clone(),
            degraded_open: Arc::clone(&self.degraded_open),
            degraded_progress: Arc::clone(&self.degraded_progress),
            gather_reg: Arc::clone(&self.gather_reg),
            work_done: Arc::clone(&self.work_done_progress),
            pull_refresh: Arc::clone(&self.pull_refresh),
        }
    }

    pub fn new(client: Client) -> Self {
        let open_docs: Arc<OpenDocs> = Arc::new(OpenDocs::new());

        // Two-phase init: the index's refresh callback reads a DiagCtx, which
        // holds the index, so the callback gets a cell filled right after.
        let diag_options = Arc::new(std::sync::Mutex::new(symbols::DiagnosticOptions::default()));

        let diag_holder: Arc<std::sync::OnceLock<DiagCtx>> = Arc::default();

        let pull_refresh: Arc<PullRefresh> = Arc::default();
        let module_index =
            IndexHandle::new(client.clone(), make_on_refresh(Arc::clone(&diag_holder)));
        let indexed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let index_ready: Arc<ReadyGate> = Arc::default();
        let diag = DiagCtx {
            open_docs: Arc::clone(&open_docs),
            module_index: module_index.clone(),
            client: client.clone(),
            options: Arc::clone(&diag_options),
            indexed: Arc::clone(&indexed),
            index_ready: Arc::clone(&index_ready),
            gates: Arc::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(REFRESHES_AT_ONCE)),
            pull_refresh: Arc::clone(&pull_refresh),
        };
        let _ = diag_holder.set(diag.clone());

        Backend {
            module_index,
            client,
            open_docs,
            change_debounce: Arc::new(dashmap::DashMap::new()),
            diag,
            indexed,
            work_done_progress: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pull_refresh,
            type_hierarchy_dynamic: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pack_invalidator: Arc::new(crate::index::pack_invalidator::PackInvalidator::default()),
            diag_options,
            rename_options: Arc::new(std::sync::Mutex::new(crate::index::resolve::RenameOptions::default())),
            index_ready,
            index_progress: Arc::default(),
            cold_wait_ms: Arc::new(std::sync::atomic::AtomicU64::new(DEFAULT_COLD_WAIT_MS)),
            method_types_per_row: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            max_cache_mb: Arc::new(std::sync::atomic::AtomicUsize::new(max_cache_mb_default())),
            opening: Arc::new(dashmap::DashMap::new()),
            degraded_open: Arc::new(dashmap::DashMap::new()),
            degraded_progress: Arc::new(dashmap::DashMap::new()),
            gather_reg: Arc::new(GatherRegistry::default()),
        }
    }

    /// Debounced pack rebuild for `uri`: OFF the document lock (snapshot text
    /// → `spawn_blocking` build → write back) + publish diagnostics — only
    /// the edit that survives the settle window rebuilds, so a burst of
    /// keystrokes collapses to ONE analysis after typing settles.
    pub(super) fn spawn_debounced_rebuild(&self, uri: Url) {
        let gate = Arc::clone(
            self.change_debounce
                .entry(uri.clone())
                .or_default()
                .value(),
        );
        let debounce = Arc::clone(&gate.debounce);
        let open_docs = Arc::clone(&self.open_docs);
        let module_index = self.module_index.clone();
        let diag = self.diag.clone();
        let degraded_open = Arc::clone(&self.degraded_open);
        let heal_ctx = self.pack_heal_ctx();
        let handle = tokio::runtime::Handle::current();
        debounce.fire(&handle, std::time::Duration::from_millis(150), move |latest| async move {
            // One rebuild per URI at a time. The settle window collapses fires
            // that are superseded BEFORE they start; a burst spaced wider than
            // it would otherwise run several ~0.7s analyses of this file
            // concurrently, each holding its own text + tree + analysis. The
            // `still` re-probe below drops a superseded RESULT — it can't
            // un-spend that work, so the coalescing has to happen here.
            let _serialized = gate.run.lock().await;
            if !latest.still() {
                return;
            }
            // Snapshot the latest text off the lock; build on a blocking
            // thread so the ~0.7s analysis never stalls completion/hover.
            let Some((text, path, language)) = open_docs
                .get_open(&uri)
                .map(|d| (d.text.clone(), d.path.clone(), d.language))
            else {
                return;
            };
            // A pack file's cross-file GATHER is cold on the first change after
            // a cold open (did_open's gather bails once the text changes, so it
            // can't warm us). Paying the ~24 s cold gather HERE would make the
            // first keystroke's diagnostics land 24 s late. Run CACHED-ONLY for
            // fast, degraded diagnostics — same as did_open — then heal via a
            // background gather refresh below. The flag is a thread-local no-op
            // for perl. See docs/open-forks.md.
            let analysis = tokio::task::spawn_blocking(move || {
                crate::build::cpp_reparse::gathering_cached_only(|| {
                    crate::build::language_driver::LanguageRegistry::compiled()
                        .for_id(language)
                        .map(|d| d.analyze_with_path(&text, path.as_deref()))
                })
                .map(|analysis| (text, analysis))
            })
            .await
            .ok()
            .flatten();
            let Some((text, analysis)) = analysis else {
                return;
            };
            if !latest.still() {
                return; // a newer keystroke superseded this build
            }
            // Ask for what the file names (non-blocking).
            module_index.request_demand_of(&analysis);
            if let Some(mut doc) = open_docs.get_open_mut(&uri) {
                doc.apply_rebuilt(&text, analysis);
            }
            diag.publish_rebuilt(&uri).await;
            // Heal: warm the cross-file gather off this task and re-publish
            // full-quality diagnostics when it lands. The cached-only rebuild
            // just re-opened the degraded window for cross-file verbs; mark it
            // (so `await_open_full` holds Complete verbs until the heal lands),
            // announce it via progress (Part 1), then route the heal through
            // the single-flight registry (Part 2) so a typing burst coalesces
            // into ONE gather instead of abandoning one per keystroke. A
            // language with no gather has nothing to heal and is skipped.
            if crate::build::language_driver::LanguageRegistry::caps(language).context_gather {
                degraded_open
                    .entry(uri.clone())
                    .or_insert_with(|| Arc::new(ReadyGate::default()));
                heal_ctx.begin_progress(&uri, language).await;
                heal_ctx.request_gather(uri);
            }
        });
    }

    /// A pack file's bytes changed on disk (save or watcher event) — forward
    /// the fact to the invalidation owner off the message loop, then publish
    /// its outcome: every returned open URI re-gathers through the
    /// single-flight registry (Part 2), so a consumer already mid-gather
    /// coalesces (re-runs once against the freshly evicted caches) instead
    /// of double-gathering the same cone. Which analyses are stale, the
    /// serialization, and the H9 disciplines are all `PackInvalidator`'s.
    pub(super) fn schedule_pack_invalidate(&self, path: PathBuf, deleted: bool) {
        let open_docs = Arc::clone(&self.open_docs);
        let module_index = self.module_index.clone();
        let invalidator = Arc::clone(&self.pack_invalidator);
        let root = self.module_index.workspace_root();
        let heal_ctx = self.pack_heal_ctx();
        tokio::spawn(async move {
            let outcome = module_index
                .read(move |index| {
                    invalidator.file_changed(root.as_ref().map(|r| r.cache_key()), index, &open_docs, &path, deleted)
                })
                .await;
            let Ok(outcome) = outcome else { return };
            if outcome.deferred {
                // Reconciled at end-of-index; `heal_open_docs` re-publishes
                // the open docs then.
                return;
            }
            for uri in outcome.refresh_open {
                heal_ctx.request_gather(uri);
            }
        });
    }

    /// Debounced, OFF-pipeline diagnostics refresh for one open doc: surface
    /// record → publish → dirty-consumer republish, the exact sequence
    /// `did_open`/`did_change`/`did_save` used to run INLINE in their handler
    /// futures. tower-lsp polls every handler future (and the stdin reader)
    /// inside ONE joined task, so the synchronous enrichment this sequence
    /// pays (minutes against a 100k-file index) head-of-line blocked every
    /// other verb — the post-cold-index availability hole. Here the fire is
    /// (a) debounced per URI so a keystroke burst pays one enrichment,
    /// (b) serialized per URI so bodies never stack, and (c) derived on the
    /// blocking pool so no reactor thread ever runs it.
    pub(super) fn schedule_diag_refresh(&self, uri: Url) {
        let ctx = self.diag.clone();
        let gate = ctx.gate(&uri);
        let handle = tokio::runtime::Handle::current();
        let debounce = Arc::clone(&gate.edits);
        debounce.fire(&handle, std::time::Duration::from_millis(150), move |latest| async move {
            // One refresh body per URI at a time; a waiter superseded while
            // queued drops instead of replaying a stale generation.
            let _serialized = gate.run.lock().await;
            if !latest.still() {
                return;
            }
            // The record projects what the edit's build shows (`BuiltSurface`).
            let recorded = ctx.record_surface(&uri).await;
            ctx.publish(&uri).await;
            // Surface-gated consumer refresh: a body edit stops here
            // (Unchanged → empty dirty set); a contract change republishes
            // the open docs that can see it.
            if let Some(sd) = recorded {
                ctx.republish_dirty(sd.dirty);
            }
        });
    }
}

/// How many documents' refreshes derive at once. More than one, so a
/// document waiting for its dependencies to land doesn't hold up the
/// others; bounded, because each holds a private copy of its analysis while
/// it derives. An edit's own publish takes no slot, so the document being
/// typed in never queues behind these.
const REFRESHES_AT_ONCE: usize = 4;

/// One document's diagnostics gate. `run` lets one derivation at a time
/// publish the document, whatever caused it, so an older answer never lands
/// on top of a newer one. Edits and refreshes collapse apart: a refresh
/// must not swallow an edit's surface record.
#[derive(Default)]
pub(super) struct DiagGate {
    edits: Arc<DebouncedLatest>,
    refreshes: Arc<DebouncedLatest>,
    run: tokio::sync::Mutex<()>,
}

/// Everything a background diagnostics derivation needs, detached from
/// `Backend` so it can move into spawned tasks (the diagnostics twin of
/// `PackHealCtx`). Holds Arcs/handles only.
#[derive(Clone)]
pub(super) struct DiagCtx {
    open_docs: Arc<OpenDocs>,
    module_index: IndexHandle,
    client: Client,
    options: Arc<std::sync::Mutex<symbols::DiagnosticOptions>>,
    indexed: Arc<std::sync::atomic::AtomicBool>,
    index_ready: Arc<ReadyGate>,
    /// Per open document; `did_close` drops its entry.
    gates: Arc<dashmap::DashMap<Url, Arc<DiagGate>>>,
    slots: Arc<tokio::sync::Semaphore>,
    pull_refresh: Arc<PullRefresh>,
}

impl DiagCtx {
    fn gate(&self, uri: &Url) -> Arc<DiagGate> {
        Arc::clone(self.gates.entry(uri.clone()).or_default().value())
    }

    /// The document closed: its gate has no further fires to collapse. An
    /// in-flight one holds its own Arc and finishes against that (its
    /// publish then reads a closed doc → empty diagnostics).
    pub(super) fn forget(&self, uri: &Url) {
        self.gates.remove(uri);
    }

    /// Something outside these documents moved (a dependency landed, the
    /// index finished, a file they read changed): re-derive and publish each
    /// on its own task, so every document's warnings go out as soon as they
    /// are ready. The one path for every multi-document refresh. A refresh
    /// that a newer one overtakes while it queues drops, so a burst costs
    /// each document at most the run it is in and one more.
    ///
    /// Returns at once; call from a tokio context.
    fn refresh(&self, uris: Vec<Url>) {
        let handle = tokio::runtime::Handle::current();
        for uri in uris {
            let ctx = self.clone();
            let gate = self.gate(&uri);
            let debounce = Arc::clone(&gate.refreshes);
            debounce.fire(&handle, std::time::Duration::ZERO, move |latest| async move {
                // The slot before the gate: queued for a slot, a refresh
                // must not hold off its own document's edits.
                let _slot = ctx.slots.acquire().await;
                let _serialized = gate.run.lock().await;
                if latest.still() && ctx.publish(&uri).await {
                    // The hints and highlighting the client holds were
                    // answered before the move too.
                    ctx.pull_refresh.nudge(&ctx.client);
                }
            });
        }
    }

    /// `refresh` every open document.
    pub(super) fn refresh_open(&self) {
        let mut uris: Vec<Url> = Vec::new();
        self.open_docs.for_each_open(|uri, _| uris.push(uri.clone()));
        self.refresh(uris);
    }

    /// The freshness engine's consumption half for OPEN docs: after an
    /// edit to `uri` rebuilt its analysis, record the new surface. An
    /// `Unchanged` verdict is the early-cutoff — a body edit refreshes
    /// nobody. Records `Document::baseline_surface` — the build-time,
    /// pre-enrichment projection — through `record_and_dirty_value`, the
    /// shared record→verdict→dirty seam. Enrichment state can't reach the
    /// record by construction, so this may run before or after any publish.
    /// The caller acts on the returned set (republish). Hub languages only —
    /// pack freshness is the invalidator's disk-side gate.
    async fn record_surface(&self, uri: &Url) -> Option<crate::index::module_index::SurfaceDirty> {
        let (open_docs, uri) = (Arc::clone(&self.open_docs), uri.clone());
        self.module_index
            .read(move |index| Self::record_surface_in(&open_docs, index, &uri))
            .await
            .ok()
            .flatten()
    }

    /// `record_surface` for a reader already on the blocking pool.
    fn record_surface_in(
        open_docs: &OpenDocs,
        index: &ModuleIndex,
        uri: &Url,
    ) -> Option<crate::index::module_index::SurfaceDirty> {
        let built = {
            let doc = open_docs.get_open(uri)?;
            if !crate::build::language_driver::LanguageRegistry::caps(doc.language)
                .hub_enrichment
            {
                return None;
            }
            doc.baseline_surface.clone()?
        };
        let canon = open_docs.file_path_of(uri)?;
        Some(index.record_open_doc(&canon, &built))
    }

    /// A document just opened: record what it shows other files now, ahead of
    /// the refresh that settles first. Until the record lands the file names
    /// no dependencies, so a change to one of them marks nobody.
    ///
    /// The dirty set is acted on here: this record takes the transition, so
    /// the refresh after it finds the surface unchanged and nobody to tell.
    ///
    /// Returns at once; call from a tokio context.
    pub(super) fn record_opened(&self, uri: Url) {
        let ctx = self.clone();
        let gate = self.gate(&uri);
        tokio::spawn(async move {
            let _serialized = gate.run.lock().await;
            if let Some(sd) = ctx.record_surface(&uri).await {
                ctx.republish_dirty(sd.dirty);
            }
        });
    }

    /// `refresh` every OPEN doc in a dirty closure — the one speller of the
    /// membership rule (`ModuleIndex::is_stale`), shared by the in-editor
    /// verdict path, didClose and the watcher's aggregated closure. Asked on
    /// its own task: the first ask after a change builds the load graph, and
    /// the message pipeline must not wait for that.
    pub(super) fn republish_dirty(&self, dirty: crate::index::module_index::Stale) {
        let checks_needs = self.options.lock().unwrap().argument_breaks_sub && dirty.may_move_needs();
        if dirty.is_empty() && !checks_needs {
            return;
        }
        let ctx = self.clone();
        tokio::spawn(async move {
            let mut open: Vec<(Url, crate::util::canonical_path::CanonicalPath, Arc<crate::model::file_analysis::FileAnalysis>)> = Vec::new();
            ctx.open_docs.for_each_open(|u, doc| {
                if u.to_file_path().is_ok() {
                    open.push((u.clone(), doc.canonical_path.clone(), Arc::clone(&doc.analysis)));
                }
            });
            // Outside the walk over the open files, which holds their locks.
            let stale = ctx.module_index.read(move |index| {
                open.retain(|(_, path, fa)| index.is_stale(path, &dirty) || checks_needs && index.needs_moved(path, fa));
                open.into_iter().map(|(uri, ..)| uri).collect()
            });
            ctx.refresh(stale.await.unwrap_or_default());
        });
    }

    /// Publish a document a background rebuild just replaced, in turn with
    /// every other publish of it. Nothing to say of one that closed meanwhile.
    pub(super) async fn publish_rebuilt(&self, uri: &Url) {
        if self.open_docs.get_open(uri).is_none() {
            return;
        }
        let gate = self.gate(uri);
        let _serialized = gate.run.lock().await;
        self.publish(uri).await;
    }

    /// Publish `uri`'s diagnostics — a pure read over the derived enriched
    /// analysis. The one enrichment writer is `OpenDocs::enrich_open`
    /// (clone-and-enrich off the store lock, ptr-guarded swap); this path
    /// reads the artifact it returns, never mutates a stored analysis.
    /// The derivation (enrichment + collection) runs on the BLOCKING pool:
    /// it is minutes of synchronous CPU against a large index, and any
    /// future that runs it inline stalls tower-lsp's single serve task.
    /// `false` when the publish was deferred to the index's landing.
    pub(super) async fn publish(&self, uri: &Url) -> bool {
        crate::util::ghost_stats::count("publish_diagnostics");
        let options = *self.options.lock().unwrap();
        let language = self.open_docs.get_open(uri).map(|d| d.language);
        let diagnostics = match language {
            Some(l) if crate::build::language_driver::LanguageRegistry::caps(l).hub_enrichment => {
                // Deferred while the Perl workspace index is landing: an
                // enrichment cascade started mid-registration builds the
                // overlay closure against keys the landing providers
                // immediately invalidate (~75% of warm-open overlay builds
                // were these rebuilds), and its diagnostics are derived from
                // a half-loaded index anyway. Skip the publish entirely —
                // no empty array either, which would clear prior diags on a
                // didChange inside the window. Coverage: `heal_open_docs`
                // republishes every open Perl doc at index completion, and
                // the gate opens BEFORE its sweep collects, so a doc whose
                // publish deferred is in the store by the time the sweep
                // runs — nothing can slip between.
                use std::sync::atomic::Ordering;
                if self.indexed.load(Ordering::Relaxed) && !self.index_ready.is_open()
                {
                    crate::util::ghost_stats::count("publish_diagnostics.deferred");
                    return false;
                }
                let ctx = self.clone();
                let uri = uri.clone();
                self.module_index.read(move |idx| {
                    // One session for the stamp and the lints after it, so
                    // they share each receiver's resolution.
                    let _session =
                        crate::model::witnesses::ResolutionSession::enter_with_receivers(idx);
                    // A class a lint reaches that nobody holds is asked
                    // and waited for here (a blocking-pool thread), so a
                    // hint no landing would take back is all that publishes.
                    idx.waiting(|| {
                        let Some(doc) = ctx.open_docs.enrich_open(&uri, idx) else { return vec![] };
                        if doc.read_again {
                            if let Some(moved) = Self::record_surface_in(&ctx.open_docs, idx, &uri) {
                                ctx.republish_dirty(moved.dirty);
                            }
                        }
                        symbols::collect_diagnostics(&doc.analysis, idx, options)
                    })
                })
                .await
                .unwrap_or_default()
            }
            // Pack languages stay honest-silent EXCEPT the always-on
            // member-access operator mismatch and the opt-in use-after-move
            // (gated by `DiagnosticOptions.use_after_move`).
            Some(_) => {
                // The analysis, not the document: an edit waits for whoever
                // holds the document.
                match self.open_docs.get_open(uri).map(|doc| Arc::clone(&doc.analysis)) {
                    Some(analysis) => self
                        .module_index
                        .read(move |index| symbols::pack_diagnostics(&analysis, index, options))
                        .await
                        .unwrap_or_default(),
                    None => vec![],
                }
            }
            None => vec![],
        };
        self.client
            .publish_diagnostics(uri.clone(), diagnostics, None)
            .await;
        true
    }
}

/// The resolver thread's diagnostics-refresh callback. Each resolved module
/// fires it (~33 in ~400ms opening a Perl file with a dozen `use`s);
/// `DebouncedLatest` collapses the burst, and the fire that survives the
/// settle window refreshes every open document, each on its own
/// (`DiagCtx::refresh_open`).
///
/// `holder` is empty until the `ModuleIndex` this callback is built into
/// exists.
fn make_on_refresh(holder: Arc<std::sync::OnceLock<DiagCtx>>) -> impl Fn() + Send + Sync + 'static {
    let debounce = Arc::new(DebouncedLatest::default());
    // Captured here because the callback runs on the resolver thread, which
    // has no tokio context.
    let handle = tokio::runtime::Handle::current();
    move || {
        let holder = Arc::clone(&holder);
        crate::util::ghost_stats::count("on_refresh.fired");
        log::debug!("diag-refresh fired");
        debounce.fire(&handle, std::time::Duration::from_millis(120), move |_| async move {
            let Some(ctx) = holder.get() else { return };
            crate::util::ghost_stats::count("on_refresh.executed");
            log::debug!("diag-refresh executing");
            ctx.refresh_open();
        });
    }
}

/// `(RefLocation, text)` pairs → one `WorkspaceEdit` (per-member texts).
pub(super) fn edit_pairs_to_workspace_edit(
    edits: Vec<(crate::index::resolve::RefLocation, String)>,
) -> Option<WorkspaceEdit> {
    if edits.is_empty() {
        return None;
    }
    let mut all_changes: std::collections::HashMap<Url, Vec<TextEdit>> =
        std::collections::HashMap::new();
    for (loc, text) in edits {
        if let Some(uri) = loc.to_url() {
            all_changes.entry(uri).or_default().push(TextEdit {
                range: symbols::span_to_range(loc.span),
                new_text: text,
            });
        }
    }
    if all_changes.is_empty() {
        None
    } else {
        Some(WorkspaceEdit { changes: Some(all_changes), ..Default::default() })
    }
}


pub(super) fn refs_to_locations(results: Vec<crate::index::resolve::RefLocation>) -> Option<Vec<Location>> {
    let mut locations: Vec<Location> = results
        .into_iter()
        .filter_map(|r| {
            let uri = r.to_url()?;
            Some(Location {
                uri,
                range: symbols::span_to_range(r.span),
            })
        })
        .collect();
    if locations.is_empty() {
        return None;
    }
    locations.sort_by(|a, b| {
        a.uri.as_str().cmp(b.uri.as_str())
            .then_with(|| a.range.start.line.cmp(&b.range.start.line))
            .then_with(|| a.range.start.character.cmp(&b.range.start.character))
    });
    locations.dedup_by(|a, b| a.uri == b.uri && a.range == b.range);
    Some(locations)
}

/// How often the parent-liveness monitor polls the client `processId`. ~10s is
/// the cadence vscode-languageserver-node / lsp4j / jdt.ls use — cheap enough to
/// run unconditionally, tight enough that a leaked server dies within a poll.
const PARENT_LIVENESS_POLL: std::time::Duration = std::time::Duration::from_secs(10);

/// Spawn a detached timer that self-exits when the LSP client (parent) process
/// dies. This is INDEPENDENT of the stdin read loop by design: the leak cases
/// are exactly when the read loop isn't running (server wedged mid-analysis, or
/// a hard SIGKILL of the editor that delivered no clean EOF). `None` disables
/// the check — per spec, a null `processId` means the client didn't fork us.
pub(super) fn spawn_parent_liveness_monitor(process_id: Option<u32>) {
    let Some(pid) = process_id else { return };
    if pid == 0 {
        return;
    }
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(PARENT_LIVENESS_POLL).await;
            if !parent_process_alive(pid) {
                // Client gone. Exit hard so background `spawn_blocking`
                // indexing (which parks on `send_request` once the client
                // vanishes) can't keep the runtime — and a multi-GB workspace
                // index — alive; the instrumentation still lands first.
                crate::util::ghost_stats::exit_flushed(0, "parent-gone");
            }
        }
    });
}

/// Linux liveness probe: `/proc/<pid>` vanishes once the process is reaped. No
/// new dependency, no signal side effects (unlike `kill(pid, 0)`).
#[cfg(target_os = "linux")]
fn parent_process_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Off Linux there's no cheap dependency-free probe, so assume alive — never
/// false-positive into an exit. The stdin-EOF path still covers clean shutdown.
#[cfg(not(target_os = "linux"))]
fn parent_process_alive(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod refresh_tests {
    use super::*;
    use futures::StreamExt;
    use tower::{Service, ServiceExt};
    use tower_lsp::LspService;

    /// A document still being worked on (its gate held) doesn't hold up the
    /// ones refreshed after it: `fast.pl`'s warnings go out first, and
    /// `slow.pl`'s once its gate frees.
    #[tokio::test]
    async fn a_busy_document_does_not_hold_up_the_others_warnings() {
        let (mut service, mut socket) = LspService::new(Backend::new);
        // The socket drops what the server sends before `initialize`.
        let init = tower_lsp::jsonrpc::Request::build("initialize")
            .params(serde_json::json!({ "capabilities": {} }))
            .id(1)
            .finish();
        service.ready().await.unwrap().call(init).await.unwrap();

        let backend = service.inner();
        let slow = Url::parse("file:///refresh/slow.pl").unwrap();
        let fast = Url::parse("file:///refresh/fast.pl").unwrap();
        for uri in [&slow, &fast] {
            assert!(backend.open_docs.open(uri.clone(), "use strict;\n$undeclared = 1;\n".into()));
        }
        let gate = backend.diag.gate(&slow);
        let busy = gate.run.lock().await;
        backend.diag.refresh(vec![slow.clone(), fast.clone()]);

        assert_eq!(next_published(&mut socket).await, (fast, 1));
        drop(busy);
        assert_eq!(next_published(&mut socket).await, (slow, 1));
    }

    /// The next `publishDiagnostics`: its document and how many warnings.
    async fn next_published(socket: &mut tower_lsp::ClientSocket) -> (Url, usize) {
        loop {
            let sent = socket.next().await.expect("the server is running");
            if sent.method() == "textDocument/publishDiagnostics" {
                let params: PublishDiagnosticsParams =
                    serde_json::from_value(sent.params().unwrap().clone()).unwrap();
                return (params.uri, params.diagnostics.len());
            }
        }
    }
}
