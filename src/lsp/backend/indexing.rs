//! Lazy workspace indexing, the cold-open bounded waits
//! (`await_*`), and the shared work-done-progress spellings.

use super::*;

impl Backend {
    /// Fire-and-forget re-index for one saved file.
    ///
    /// Spawned rather than awaited, the same shape `schedule_pack_invalidate`
    /// uses and for the same reason: tower-lsp runs notifications on one task,
    /// so awaiting a re-parse + re-register inside `did_save` would hold every
    /// following didChange behind it — and a save is the most frequent trigger
    /// this path has.
    pub(super) fn spawn_reindex_saved_perl(&self, path: PathBuf) {
        let module_index = Arc::clone(&self.module_index);
        let ctx = self.diag.clone();
        tokio::spawn(async move {
            let dirty = Self::reindex_perl_blocking(
                module_index,
                vec![(path, FileChangeType::CHANGED)],
            )
            .await;
            ctx.republish_dirty(&dirty);
        });
    }

    /// Re-index changed Perl files and refresh whoever depended on them,
    /// awaiting the result. `didChangeWatchedFiles` uses this; a save uses the
    /// spawned twin above.
    pub(super) async fn reindex_saved_perl(
        &self,
        perl_changes: Vec<(PathBuf, FileChangeType)>,
    ) {
        let dirty = Self::reindex_perl_blocking(
            Arc::clone(&self.module_index),
            perl_changes,
        )
        .await;
        self.diag.republish_dirty(&dirty);
    }

    /// Re-index Perl files whose bytes on disk changed, and name everyone who
    /// must be refreshed because of it.
    ///
    /// Two seams reach this, and for a while only one of them existed.
    /// `didChangeWatchedFiles` is the obvious one — and it is the one that does
    /// not fire when the editor saves a buffer it has open, which is how a
    /// developer actually edits a dependency. `did_save` is the other, and its
    /// absence meant that saving a module left every consumer in the session
    /// answering from the version before the save, for the rest of the
    /// session. The pack languages were given this (`schedule_pack_invalidate`,
    /// the H1 fix); Perl was not. `e2e/saved_dep_edit.lua` is the guard.
    ///
    /// Over Arcs only, so the spawned caller can move it into a task.
    async fn reindex_perl_blocking(
        module_index: Arc<ModuleIndex>,
        perl_changes: Vec<(PathBuf, FileChangeType)>,
    ) -> std::collections::HashSet<PathBuf> {
        if perl_changes.is_empty() {
            return Default::default();
        }
        tokio::task::spawn_blocking(move || {
            // Externally changed deps break their consumers' enrichment too
            // — collect the dirty closure while the records are in hand and
            // hand it back for the open-doc republish below.
            let mut dirty_all: std::collections::HashSet<PathBuf> = Default::default();
            let ws_root = module_index.workspace_root();
            let conn = crate::index::module_cache::open_cache_db(ws_root.as_ref().map(|r| r.cache_key()), "perl");
            for (path, typ) in perl_changes {
                let canon = crate::util::canonical_path::CanonicalPath::resolve(path.as_path()).into_path_buf();
                // A file under the dependency map's tier root is the tier's,
                // never a workspace file, though the watcher's glob hears it.
                if module_index.dependency_map().is_some_and(|m| m.owns(&canon)) {
                    continue;
                }
                match typ {
                    FileChangeType::DELETED => {
                        // Consumers of the departed file's packages, BEFORE
                        // the record (and its provided names) are removed.
                        dirty_all.extend(module_index.dirty_consumers(&canon));
                        // The hub's path/name registrations must go too, or
                        // the dead file stays a retrieval candidate and a
                        // phantom module in name lookups.
                        module_index.unregister_workspace_path(&canon);
                    }
                    _ => {
                        // Re-index the file (created or changed). The fresh
                        // copy registers WHOLE (refs + bag):
                        // its persisted generation was just invalidated, so
                        // the resident copy is the only source until the
                        // next bulk index re-persists.
                        // TODO(perl-watcher-cap): read through
                        // `source_files::analyze_file` under the driver's cap and
                        // take the DELETED arm when it refuses, as the pack
                        // invalidator does; a file saved past 1 MB keeps
                        // registering here although the walk would skip it.
                        if let Ok(source) = crate::util::text::read_source(&path) {
                            let mut parser = crate::index::module_resolver::create_parser();
                            if let Some(tree) = parser.parse(&source, None) {
                                let mut analysis = crate::build::builder::build(&tree, source.as_bytes());
                                analysis.set_origin(Some(&path));
                                let arc = Arc::new(analysis);
                                // A save can name a module nothing asked for yet.
                                module_index.request_demand_of(&arc);
                                module_index.record_workspace_projections(&canon, &arc);
                                // register_workspace_resident routes through
                                // record_and_dirty: the dirty set is bound to
                                // the record, so a re-register can't drop it.
                                let sd = module_index
                                    .register_workspace_resident(canon.clone(), arc.clone());
                                dirty_all.extend(sd.dirty);
                                // A file the index first hears of here was
                                // created: whoever names it, or the classes
                                // it extends, read their answers without it.
                                if sd.verdict == crate::model::surface::SurfaceVerdict::FirstSeen {
                                    dirty_all.extend(module_index.dirty_consumers(&canon));
                                }
                            }
                        }
                    }
                }
                // The persisted generation (blob + ref rows) is stale: drop
                // it so warm starts re-parse and the relational retrieval
                // can't serve outdated spans. After the registration, which
                // reads what the file answered before off that row, and
                // whose fresh in-RAM copy is FULL (never stripped), so the
                // resident sweep covers it until the next bulk index
                // persists a new generation.
                if let Some(ref conn) = conn {
                    crate::index::module_cache::invalidate_generation(conn, &canon.to_string_lossy());
                    if canon != path {
                        crate::index::module_cache::invalidate_generation(
                            conn,
                            &path.to_string_lossy(),
                        );
                    }
                }
                module_index.invalidate_derived_copies(&canon);
            }
            dirty_all
        })
        .await
        .unwrap_or_default()
    }
    pub(super) fn diagnostic_options(&self) -> symbols::DiagnosticOptions {
        *self.diag_options.lock().unwrap()
    }

    /// The configured method-override fan-out scope for references + rename.
    pub(super) fn override_scope(&self) -> crate::index::resolve::OverrideScope {
        self.rename_options.lock().unwrap().override_scope
    }

    /// Index the served language's workspace, once, in the background.
    /// Perl → the `.pm/.pl/.t` scan; a pack language (C++/Python/…) → its
    /// pack scan.
    pub(super) fn ensure_workspace_indexed(&self) {
        use std::sync::atomic::Ordering;
        let want_enrichment =
            crate::build::language_driver::LanguageRegistry::served().caps().hub_enrichment;
        if self.indexed.swap(true, Ordering::Relaxed) {
            return; // already indexed (or in flight)
        }
        let client = self.client.clone();
        let module_index = Arc::clone(&self.module_index);
        let root = self.module_index.workspace_root();
        // Server-initiated progress requires the client capability; a client
        // that never advertised it may also never ANSWER the create request —
        // and indexing must proceed regardless (LSP spec).
        let progress = self
            .work_done_progress
            .load(std::sync::atomic::Ordering::Relaxed);
        let index_ready = Arc::clone(&self.index_ready);
        let index_progress = Arc::clone(&self.index_progress);
        let heal_ctx = self.pack_heal_ctx();
        let diag = self.diag.clone();
        let bag_cache_bytes =
            self.max_cache_mb.load(std::sync::atomic::Ordering::Relaxed).saturating_mul(1024 * 1024);
        // H9-2: mark the pack index in flight BEFORE it is scheduled, so a save
        // racing the scheduling defers into the invalidator's reconcile set
        // instead of hitting an unattached (no-op) invalidation. Perl uses the
        // direct re-index path and never touches the invalidator.
        let pack_invalidator = (!want_enrichment).then(|| Arc::clone(&self.pack_invalidator));
        if let Some(ref inv) = pack_invalidator {
            inv.begin_bulk_index();
        }
        tokio::task::spawn_blocking(move || {
            // Announces completion (or the no-root early-out) to bounded waiters
            // on Drop — every exit path of this closure, panic included.
            let _done = IndexDoneGuard { ready: index_ready };
            // Every perl exit path below opens the gate BEFORE running the
            // heal sweep (`open_perl_gate_then_heal`): a `publish_diagnostics`
            // that read "index in flight" and deferred is guaranteed its doc
            // is already in the store when the sweep collects — the doc
            // insert precedes the publish, and the publish's gate check
            // precedes open(). Without that order a doc opened between the
            // sweep's collection and the guard's open() would defer into a
            // window nobody republishes.
            let Some(root) = root else {
                // Pack keeps its early-out shape (no heal without a root);
                // perl must still sweep so a publish deferred against the
                // kickoff-to-early-out window converges.
                if want_enrichment {
                    Self::open_perl_gate_then_heal(&_done, &heal_ctx, &diag, true);
                }
                return;
            };
            let root_path = root.dir().to_path_buf();
            let rt = tokio::runtime::Handle::current();
            let token = NumberOrString::String("perl-lsp/workspace-index".into());
            if progress {
                // tower-lsp holds the server→client request's oneshot SENDER in
                // its pending map until the reply lands, and panics ("receiver
                // already dropped") if that reply arrives after we dropped the
                // RECEIVER. A bare `timeout(.., send_request)` drops the receiver
                // on timeout, so a slow client's late `create` reply would take
                // the whole server down (#36). Spawn the request onto a DETACHED
                // task instead: dropping its `JoinHandle` on timeout leaves the
                // task — and its receiver — alive, so a late reply routes to a
                // live receiver (a harmless `Ok`) rather than panicking. The 2s
                // cap only bounds how long we wait; indexing must proceed even if
                // a capable-but-slow client never answers.
                let create = rt.spawn({
                    let client = client.clone();
                    let token = token.clone();
                    async move {
                        let _ = client
                            .send_request::<request::WorkDoneProgressCreate>(
                                WorkDoneProgressCreateParams { token },
                            )
                            .await;
                    }
                });
                let _ = rt.block_on(tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    create,
                ));
                rt.block_on(client.send_notification::<notification::Progress>(ProgressParams {
                    token: token.clone(),
                    value: ProgressParamsValue::WorkDone(WorkDoneProgress::Begin(
                        WorkDoneProgressBegin {
                            title: "Indexing workspace".into(),
                            cancellable: Some(false),
                            message: Some("Scanning files...".into()),
                            percentage: Some(0),
                        },
                    )),
                }));
            }
            // Throttled percentage progress. The Rayon index workers call `cb`
            // per file (cheap: an atomic `fetch_max` guard); only a ≥2% advance
            // (or the final tick) crosses the channel, where a tokio task owns
            // the actual `Report` notification. This keeps `send_notification`
            // OFF the Rayon worker threads — no `block_on` from the pool — and
            // bounds emissions to ~50 per index regardless of file count.
            let emitter = progress.then(|| {
                let (tx, mut rx) =
                    tokio::sync::mpsc::unbounded_channel::<(u32, usize, usize)>();
                let client_e = client.clone();
                let token_e = token.clone();
                let handle = rt.spawn(async move {
                    while let Some((pct, done, total)) = rx.recv().await {
                        client_e
                            .send_notification::<notification::Progress>(ProgressParams {
                                token: token_e.clone(),
                                value: ProgressParamsValue::WorkDone(
                                    WorkDoneProgress::Report(WorkDoneProgressReport {
                                        cancellable: Some(false),
                                        message: Some(format!("{done}/{total} files")),
                                        percentage: Some(pct),
                                    }),
                                ),
                            })
                            .await;
                    }
                });
                (tx, handle)
            });
            let last_pct = std::sync::atomic::AtomicU8::new(0);
            let cb = {
                let tx = emitter.as_ref().map(|(tx, _)| tx.clone());
                let counts = Arc::clone(&index_progress);
                move |done: usize, total: usize| {
                    counts.total.store(total, std::sync::atomic::Ordering::Relaxed);
                    counts.done.fetch_max(done, std::sync::atomic::Ordering::Relaxed);
                    let Some(tx) = &tx else { return };
                    let pct = if total == 0 {
                        100u8
                    } else {
                        ((done * 100 / total).min(100)) as u8
                    };
                    let prev = last_pct.fetch_max(pct, std::sync::atomic::Ordering::Relaxed);
                    if pct >= prev.saturating_add(2) || done >= total {
                        let _ = tx.send((pct as u32, done, total));
                    }
                }
            };
            let cb_ref: Option<&(dyn Fn(usize, usize) + Sync)> = Some(&cb);
            let count = if want_enrichment {
                // Once the walk finishes, the persist writer may keep
                // draining for minutes on a large tree — announce that phase
                // instead of sitting at 100% looking hung.
                let walk_done = progress.then(|| {
                    let client = client.clone();
                    let token = token.clone();
                    let rt = rt.clone();
                    move || {
                        rt.block_on(client.send_notification::<notification::Progress>(
                            ProgressParams {
                                token: token.clone(),
                                value: ProgressParamsValue::WorkDone(WorkDoneProgress::Report(
                                    WorkDoneProgressReport {
                                        cancellable: Some(false),
                                        message: Some(
                                            "Saving index to cache...".into(),
                                        ),
                                        percentage: Some(100),
                                    },
                                )),
                            },
                        ));
                    }
                });
                let walk_done_ref: Option<&(dyn Fn() + Sync)> =
                    walk_done.as_ref().map(|c| c as &(dyn Fn() + Sync));
                crate::index::module_resolver::index_workspace_with_index(
                    &root_path,
                    &module_index,
                    cb_ref,
                    walk_done_ref,
                )
            } else {
                crate::index::module_resolver::index_pack_language(
                    crate::build::language_driver::LanguageRegistry::served(),
                    &root_path,
                    Some(root.cache_key()),
                    &module_index,
                    cb_ref,
                    bag_cache_bytes,
                )
            };
            // Everything from here to `open_perl_gate_then_heal` is still
            // inside the readiness gate, so it is part of the "100% walked,
            // still not ready" window even though the walk and the writer are
            // both done. Timed as one segment because the window's SIZE has
            // been attributed to the writer drain, and an attribution is only
            // worth anything if the other terms were measured rather than
            // assumed.
            let _to_gate = crate::util::timings::PhaseGuard::start("index.indexer_return_to_gate");
            // Drop the sender(s) so the emitter's channel closes, then drain it
            // — guarantees the final Report lands before End.
            drop(cb);
            if let Some((tx, handle)) = emitter {
                drop(tx);
                let _ = rt.block_on(handle);
            }
            if progress {
                rt.block_on(client.send_notification::<notification::Progress>(ProgressParams {
                    token,
                    value: ProgressParamsValue::WorkDone(WorkDoneProgress::End(
                        WorkDoneProgressEnd {
                            message: Some(if want_enrichment {
                                format!("Indexed {} Perl files", count)
                            } else {
                                format!(
                                    "Indexed {} {} files",
                                    count,
                                    crate::build::language_driver::LanguageRegistry::display_name(
                                        crate::build::language_driver::LanguageRegistry::served().id(),
                                    ),
                                )
                            }),
                        },
                    )),
                }));
            }
            // H9-2: the pack bulk index is done — the invalidator
            // reconciles every save deferred during the index exactly once
            // (its own lock + H9-1 generation guard; open docs are covered by
            // `heal_open_docs` below, so no per-path refresh set is needed).
            if let Some(inv) = pack_invalidator {
                inv.finish_bulk_index(Some(root.cache_key()), &module_index);
            }
            // Heal the cold-open degraded window: the index has now LANDED
            // (the latch marked KICKOFF; this is the completion signal).
            // Re-analyze + re-publish every open doc so pull-verb answers baked in the cached-only open window
            // (truncated cross-file closure, `None` gd/hover) self-heal without
            // the user re-triggering.
            Self::open_perl_gate_then_heal(&_done, &heal_ctx, &diag, want_enrichment);
            if index_progress.told.load(std::sync::atomic::Ordering::Relaxed) {
                rt.block_on(client.show_message(
                    MessageType::INFO,
                    "perl-lsp has read the whole project. Ask again for the full list.",
                ));
            }
        });
    }

    /// Perl: open the ready gate, THEN run the heal sweep — the order that
    /// makes deferred publishes race-free (see the comment at the guard).
    /// Costs pull-verb waiters a slightly earlier wakeup (they answer from
    /// the raw open doc while the sweep's enrichment is still running — the
    /// same degraded window the deferral accepts). Pack keeps the guard's
    /// drop-time open: its degraded window is owned by `degraded_open`.
    fn open_perl_gate_then_heal(
        done: &IndexDoneGuard,
        ctx: &PackHealCtx,
        diag: &DiagCtx,
        want_enrichment: bool,
    ) {
        if want_enrichment {
            done.ready.open();
        }
        Self::heal_open_docs(ctx, diag, want_enrichment);
    }

    /// Re-derive + re-publish every OPEN document after the workspace index /
    /// macro gather lands — the pull-verb heal for the
    /// cold-open degraded window. Pack docs get a full OFF-lock re-analysis
    /// (their `did_open` gather was cached-only + the cross-file index is now
    /// warm); perl docs re-derive enrichment + diagnostics through
    /// `DiagCtx::refresh_open`.
    fn heal_open_docs(ctx: &PackHealCtx, diag: &DiagCtx, want_enrichment: bool) {
        log::debug!("cold-window heal: index landed");
        if want_enrichment {
            diag.refresh_open();
        } else {
            let mut uris: Vec<Url> = Vec::new();
            ctx.open_docs.for_each_open(|uri, doc| {
                // Only gather-dependent docs have a cold-open window to heal
                // (a context-free analyze was already full quality).
                if crate::build::language_driver::LanguageRegistry::caps(doc.language)
                    .context_gather
                {
                    uris.push(uri.clone());
                }
            });
            // Route each through the single-flight registry: a doc already
            // mid-gather coalesces instead of double-gathering its cone.
            for uri in uris {
                ctx.request_gather(uri);
            }
        }
    }

    /// `WaitPolicy` → millisecond cap. `cold_wait_ms == 0` is the global
    /// "never block" opt-out and wins over any policy.
    pub(super) fn wait_cap(&self, policy: WaitPolicy) -> u64 {
        let interactive = self
            .cold_wait_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        match policy {
            _ if interactive == 0 => 0,
            WaitPolicy::Interactive | WaitPolicy::Partial => interactive,
            // Generous ceiling: bounded (a wedged index can't hang the verb
            // forever) but far beyond any real build/index time.
            WaitPolicy::Complete | WaitPolicy::Whole => 120_000,
        }
    }

    /// The wait ran out and `missing` has not landed: what the policy owes
    /// the reader then. `Err` is the verb's answer. A list has no field that
    /// says it is incomplete, and a client asks for nothing twice, so the
    /// reader is told beside it.
    pub(super) async fn fell_short(&self, policy: WaitPolicy, missing: Missing) -> tower_lsp::jsonrpc::Result<()> {
        let still = missing.still(&self.index_progress);
        match policy {
            WaitPolicy::Interactive => {}
            WaitPolicy::Partial | WaitPolicy::Complete => {
                // Typing a search asks once per letter.
                let told = matches!(missing, Missing::Index)
                    && self.index_progress.told.swap(true, std::sync::atomic::Ordering::Relaxed);
                if !told {
                    self.client
                        .show_message(
                            MessageType::WARNING,
                            format!("perl-lsp is {still}, so this list is incomplete. Ask again when it is done."),
                        )
                        .await;
                }
            }
            WaitPolicy::Whole => {
                return Err(tower_lsp::jsonrpc::Error {
                    code: REQUEST_FAILED,
                    message: format!("perl-lsp is {still}, so nothing was changed. Try again when it is done.").into(),
                    data: None,
                });
            }
        }
        Ok(())
    }

    /// Bounded wait for the workspace index to finish, when — and ONLY when — it is actually in-flight: KICKED OFF
    /// (`ensure_workspace_indexed` flipped the latch at `did_open`) but not yet
    /// DONE. This closes the residual cold-open window for PULL verbs
    /// (goto-def / hover / references): unlike completion (`isIncomplete`) and
    /// diagnostics (server re-push), a one-shot gd/hover the user fired in the
    /// window got its degraded answer and is gone. Blocking the handler briefly
    /// for the imminent index lets it resolve against the warm cross-file index
    /// instead (e.g. references `op_free` 1 → 118).
    ///
    /// Zero added latency in the common cases: the warm session (index already
    /// `done` → returns before awaiting) and the no-index case (latch never set).
    /// Bounded by `cold_wait_ms` (0 opts out) so it can never wedge, and on
    /// timeout `fell_short` says what the verb does.
    ///
    /// GUARD DISCIPLINE: holds NO OpenDocs guard across the await — it touches
    /// only the `ReadyGate`. Callers snapshot `analysis` fresh AFTER it, picking up any heal (see the hazard note on
    /// `OpenDocs::for_each_open`).
    pub(super) async fn await_index_ready(&self, policy: WaitPolicy) -> tower_lsp::jsonrpc::Result<()> {
        use std::sync::atomic::Ordering;
        let gate = &self.index_ready;
        // Only wait when an index is actually coming: kicked off but not done.
        if !self.indexed.load(Ordering::Relaxed) || gate.is_open() {
            return Ok(());
        }
        if let Some(waited) = gate.armed_wait(|| false) {
            let cap = self.wait_cap(policy);
            if !self.bounded_wait_with_progress(cap, waited, "Waiting for workspace index").await {
                return self.fell_short(policy, Missing::Index).await;
            }
        }
        Ok(())
    }

    /// Bounded wait for a freshly-opened document's INITIAL build, when it is
    /// still in flight (`did_open` runs the build off the message loop so the
    /// loop stays responsive during the ~1.3 s cold build of a big C file). A
    /// read verb calls this before `get_open`: a small/medium file (build <
    /// cap) resolves warm on the first pull exactly as before; a pathological
    /// file degrades after the cap and heals once the build lands + republishes.
    ///
    /// GUARD DISCIPLINE: holds NO OpenDocs / DashMap guard across the await —
    /// it snapshots the `ReadyGate` Arc out of the `opening` map and drops that
    /// guard before awaiting. Callers snapshot `analysis` fresh AFTER it.
    pub(super) async fn await_open_ready(&self, uri: &Url, policy: WaitPolicy) {
        /// Interactive floor for THIS wait specifically. The 400 ms
        /// `cold_wait_ms` default was sized for the workspace-index wait; the
        /// document's own initial build is the thing the verb is ABOUT, and a
        /// giant Perl file's build is seconds — answering early means
        /// answering null, which the client caches as "nothing there". Post
        /// the fold fixes almost every build fits under this floor, so the
        /// common case is a correct answer a moment later, and only the
        /// multi-MB tail falls through to the ContentModified terminal
        /// (`not_ready_or_null`). `cold_wait_ms == 0` still opts out of
        /// waiting entirely.
        const OPEN_BUILD_WAIT_MS: u64 = 5_000;
        if self.open_docs.get_open(uri).is_some() {
            return; // already built
        }
        let Some(gate) = self.opening.get(uri).map(|n| Arc::clone(n.value())) else {
            return; // not an in-flight open (unknown/closed file)
        };
        let mut cap = self.wait_cap(policy);
        if cap == 0 {
            return; // opt-out
        }
        if matches!(policy, WaitPolicy::Interactive) {
            cap = cap.max(OPEN_BUILD_WAIT_MS);
        }
        let waited = gate.armed_wait(|| self.open_docs.get_open(uri).is_some());
        if let Some(waited) = waited {
            self.bounded_wait_with_progress(cap, waited, "Waiting for file analysis")
                .await;
        }
    }

    /// The degraded terminal for a pull verb whose document ISN'T in the
    /// store after the bounded wait. A `null` here is a lie the client
    /// believes: LSP `null` means "nothing at this position" — a final
    /// answer, cached, never re-requested — so a build that outruns the wait
    /// makes the editor look dead until a server-initiated refresh happens to
    /// cover the verb (tokens have one; hover/definition don't). When the
    /// initial build is still in flight, answer `ContentModified` instead —
    /// the protocol's "computed against in-flux state, retry" — and keep the
    /// honest null for a URI with no build coming.
    pub(super) fn not_ready_or_null<T>(
        &self,
        uri: &Url,
    ) -> tower_lsp::jsonrpc::Result<Option<T>> {
        if self.opening.contains_key(uri) {
            Err(tower_lsp::jsonrpc::Error {
                code: tower_lsp::jsonrpc::ErrorCode::ContentModified,
                message: "initial analysis still in flight; retry".into(),
                data: None,
            })
        } else {
            Ok(None)
        }
    }

    /// Bounded wait for the open document's FULL-quality analysis — past the
    /// degraded cached-only-gather window (`degraded_open`). Only cross-file
    /// act-on-able verbs (references / rename / implementations) call this,
    /// AFTER `await_open_ready`: their answers read the cross-file closure,
    /// and inside the window they return a subset that looks complete (curl:
    /// 4 reference sites vs 155). Per-file verbs (outline, hover, completion)
    /// deliberately don't — their answers don't need the gather, and waiting
    /// would regress open→outline latency for nothing. `Interactive` policy
    /// returns immediately: fast-best-effort verbs keep today's behavior.
    pub(super) async fn await_open_full(&self, uri: &Url, policy: WaitPolicy) -> tower_lsp::jsonrpc::Result<()> {
        if policy == WaitPolicy::Interactive {
            return Ok(());
        }
        let Some(gate) = self.degraded_open.get(uri).map(|n| Arc::clone(n.value())) else {
            return Ok(()); // not degraded (perl doc, heal already landed, or never opened)
        };
        let waited = gate.armed_wait(|| !self.degraded_open.contains_key(uri));
        if let Some(waited) = waited {
            let cap = self.wait_cap(policy);
            if !self.bounded_wait_with_progress(cap, waited, "Waiting for cross-file analysis").await {
                return self.fell_short(policy, Missing::Includes).await;
            }
        }
        Ok(())
    }

    /// Bounded wait that surfaces as client progress once it actually
    /// BLOCKS. Silent for the first 500 ms — warm paths and every
    /// `Interactive` wait (cap ≤ ~400 ms) resolve inside it, so no UI
    /// noise; only a `Complete` wait that outlives the quiet window mints
    /// a work-done token, keeping the honest-answer block visible instead
    /// of reading as a hung request. `false` when `cap_ms` ran out first.
    async fn bounded_wait_with_progress<F>(&self, cap_ms: u64, wait: F, title: &str) -> bool
    where
        F: std::future::Future<Output = ()>,
    {
        use std::time::Duration;
        const QUIET_MS: u64 = 500;
        tokio::pin!(wait);
        let quiet = cap_ms.min(QUIET_MS);
        if tokio::time::timeout(Duration::from_millis(quiet), &mut wait)
            .await
            .is_ok()
        {
            return true;
        }
        let remaining = cap_ms.saturating_sub(quiet);
        if remaining == 0 {
            return false;
        }
        // Server-initiated progress requires the client capability; a client
        // that never advertised it may also never answer the create request.
        if !self
            .work_done_progress
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return tokio::time::timeout(Duration::from_millis(remaining), &mut wait).await.is_ok();
        }
        static WAIT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let token = NumberOrString::String(format!(
            "perl-lsp/wait-{}",
            WAIT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        progress_create_and_begin(&self.client, &token, title).await;
        let landed = tokio::time::timeout(Duration::from_millis(remaining), &mut wait).await.is_ok();
        progress_end(&self.client, token).await;
        landed
    }
}

/// The one spelling of "create + begin a work-done progress" — reused by the
/// blocking-wait announcement (`bounded_wait_with_progress`) and the degraded
/// diagnostics announcement (`PackHealCtx::begin_progress`). The detached
/// create-request task keeps the oneshot receiver alive past the 2 s timeout,
/// so a late reply can't panic tower-lsp's pending map (#36). Capability
/// gating is the caller's responsibility — a token minted here presumes the
/// client advertised `window/workDoneProgress`.
pub(super) async fn progress_create_and_begin(client: &Client, token: &NumberOrString, title: &str) {
    let create = tokio::spawn({
        let client = client.clone();
        let token = token.clone();
        async move {
            let _ = client
                .send_request::<request::WorkDoneProgressCreate>(WorkDoneProgressCreateParams {
                    token,
                })
                .await;
        }
    });
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), create).await;
    client
        .send_notification::<notification::Progress>(ProgressParams {
            token: token.clone(),
            value: ProgressParamsValue::WorkDone(WorkDoneProgress::Begin(WorkDoneProgressBegin {
                title: title.into(),
                cancellable: Some(false),
                message: None,
                percentage: None,
            })),
        })
        .await;
}

/// Reserve the per-window progress slot for `uri` atomically. Returns `true`
/// exactly once per window — the first caller mints the token; every later
/// caller reuses it (returns `false`), so a keystroke burst inside one degraded
/// window announces itself with a single Begin, not one per change. Releasing
/// the slot (`clear_degraded`/close removes the entry) lets the next window
/// reserve again. The DashMap entry guard is dropped before return — no lock is
/// held across the caller's subsequent `.await`.
pub(super) fn reserve_degraded_token(
    map: &dashmap::DashMap<Url, NumberOrString>,
    uri: &Url,
    token: NumberOrString,
) -> bool {
    use dashmap::mapref::entry::Entry;
    match map.entry(uri.clone()) {
        Entry::Occupied(_) => false,
        Entry::Vacant(v) => {
            v.insert(token);
            true
        }
    }
}

/// The one spelling of "end a work-done progress".
pub(super) async fn progress_end(client: &Client, token: NumberOrString) {
    client
        .send_notification::<notification::Progress>(ProgressParams {
            token,
            value: ProgressParamsValue::WorkDone(WorkDoneProgress::End(WorkDoneProgressEnd {
                message: None,
            })),
        })
        .await;
}
