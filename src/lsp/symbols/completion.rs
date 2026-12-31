//! Completion items: candidate conversion, in-scope + native paths, auto-import edits.

use crate::model::file_analysis::{add_unnamed, callers_may_say_more, Acquire};
use super::*;

pub(crate) fn fa_completion_kind(kind: &FaSymKind) -> CompletionItemKind {
    match kind {
        FaSymKind::Sub => CompletionItemKind::FUNCTION,
        FaSymKind::Method => CompletionItemKind::METHOD,
        FaSymKind::Variable => CompletionItemKind::VARIABLE,
        FaSymKind::Field => CompletionItemKind::FIELD,
        FaSymKind::Enumerator => CompletionItemKind::ENUM_MEMBER,
        FaSymKind::Package => CompletionItemKind::CLASS,
        FaSymKind::Class => CompletionItemKind::CLASS,
        FaSymKind::Module => CompletionItemKind::MODULE,
        FaSymKind::HashKeyDef => CompletionItemKind::PROPERTY,
        FaSymKind::Handler => CompletionItemKind::EVENT,
        FaSymKind::Namespace => CompletionItemKind::MODULE,
    }
}

/// Rank scope-variable candidates whose value suits `expected`
/// (`Value::suits`) first, keeping every other candidate in place (never
/// prunes). A matching variable keeps its `PRIORITY_LOCAL` slot while the non-matching locals it
/// leads are nudged one tier down, so the client's sort_text agrees with the
/// stable reorder the CLI/gold sees.
fn rank_candidates_by_expected_type(
    candidates: &mut Vec<CompletionCandidate>,
    expected: &InferredType,
    analysis: &FileAnalysis,
    point: Point,
    module_index: Option<&dyn CrossFileLookup>,
) {
    let order = analysis.type_order(module_index);
    let is_match = |c: &CompletionCandidate| -> bool {
        matches!(c.kind, FaSymKind::Variable)
            && analysis
                .variable_type_whole(&c.label, crate::model::witnesses::ReadPoint::position(point), module_index)
                .is_some_and(|t| t.suits(expected, &order))
    };
    let mut tagged: Vec<(bool, CompletionCandidate)> =
        candidates.drain(..).map(|c| (is_match(&c), c)).collect();
    // Demote every non-match by one from ITS OWN tier, rather than only
    // variables sitting exactly on `PRIORITY_LOCAL`. The old guard never
    // fired on the path this function actually serves: an in-scope `my` in
    // `complete_general` carries `PRIORITY_FILE_WIDE`, so `$total` and
    // `$label` both shipped as `010…` and the type-match ranking existed
    // ONLY as the position this reorder gave them — invisible while the
    // under-cap list went out unsorted, and lost the moment it is sorted
    // (`010$label` sorts before `010$total`).
    //
    // One step is enough and cannot cross a tier: the priority constants are
    // at least two apart, so a demoted candidate stays between its own tier
    // and the next.
    for (m, c) in tagged.iter_mut() {
        if !*m {
            c.sort_priority = c.sort_priority.saturating_add(1);
        }
    }
    tagged.sort_by_key(|(m, _)| !*m); // stable: matches (key false) lead
    *candidates = tagged.into_iter().map(|(_, c)| c).collect();
}

/// Payload ceiling for one completion response. The unbounded tiers (the
/// auto-import export firehose, the module-name universe, a pack include
/// closure) scale with the WORKSPACE, not the cursor — measured 7.8 MB /
/// ~50k items per keystroke at the 138k-file corpus. An editor renders
/// ~a dozen rows; 200 leaves client-side fuzzy filtering ample headroom
/// between keystrokes while keeping the worst-case payload ~30 KB
/// (~160 B/item measured), and it sits ABOVE the bounded tiers' typical
/// sizes (in-scope + imports + builtins ≈ low hundreds) so ordinary files
/// still get their complete list with `isIncomplete: false`.
pub const MAX_COMPLETION_ITEMS: usize = 200;

/// Rank-then-cut to `MAX_COMPLETION_ITEMS`. Returns `true` when the list
/// was reduced — the LSP `isIncomplete` flag, the honest "there are more,
/// re-query as you type" signal (a silently truncated list that claims
/// completeness makes the client cache it and never ask again).
///
/// Order of operations is the design: narrow by the TYPED prefix first
/// (each keystroke re-queries under `isIncomplete`, so the server-side
/// filter converges to the complete answer), then rank by the same key the
/// client sorts on (`sort_text`, label fallback) so the cut keeps the
/// useful half — local/in-scope/imported tiers carry lower sort_text than
/// the workspace firehose by construction. Under the cap nothing changes:
/// the full list returns as a complete (client-cacheable) response.
pub(crate) fn cap_completion_items(items: &mut Vec<CompletionItem>, typed_prefix: &str) -> bool {
    // Sorted whether or not anything is cut. The tiers assemble from
    // hash-backed stores, so an unsorted list ships in iteration order and
    // differs between two runs of the same binary on the same file — 173 of
    // 1,458 positions over four cold runs (`bench/sweep`), every one of them
    // under the cap. It also means the priority tiers and the type-match
    // ranking were computed and then DISCARDED below 200 items, which is
    // where most lists live.
    //
    // This does not claim users saw scrambled lists: a conforming client
    // re-sorts by `sort_text`. It makes our own output reproducible, and it
    // is what puts the ranking work into effect at all.
    if items.len() <= MAX_COMPLETION_ITEMS {
        sort_completion_items(items);
        return false;
    }
    if !typed_prefix.is_empty() {
        items.retain(|i| {
            i.filter_text
                .as_deref()
                .unwrap_or(&i.label)
                .starts_with(typed_prefix)
        });
    }
    if items.len() > MAX_COMPLETION_ITEMS {
        sort_completion_items(items);
        items.truncate(MAX_COMPLETION_ITEMS);
    }
    true
}

/// The ONE finishing step of every completion assembly, Perl and pack
/// (`docs/adr/sibling-forks.md` — the two-bug fork's shared skeleton):
/// the slot's typed prefix narrows the over-cap cut, the cap
/// ranks-then-cuts, and `isIncomplete` composes as "the cut happened OR a
/// prefix-gated source is live". A list complete for THIS prefix but not
/// for the next keystroke must say so whichever lane assembled it — the
/// flag half of exactly the divergence where one lane answered null while
/// its sibling branch preserved an incomplete-empty response.
/// A variable slot's labels carry its sigil (`$name`, `$name[]`), so it
/// narrows by the sigil and the name typed after it.
pub(crate) fn finish_completion(
    mut items: Vec<CompletionItem>,
    slot: &crate::lsp::cursor_slot::Slot,
    live_prefix_gated_sources: bool,
) -> (Vec<CompletionItem>, bool) {
    use crate::lsp::cursor_slot::Slot;
    let typed_prefix = match slot {
        Slot::Identifier { prefix } | Slot::Label { prefix, .. } => prefix.clone(),
        Slot::Variable { sigil, prefix, .. } => format!("{sigil}{prefix}"),
        Slot::ModulePath { typed, .. } => typed.clone(),
        _ => String::new(),
    };
    let capped = cap_completion_items(&mut items, &typed_prefix);
    (items, capped || live_prefix_gated_sources)
}

/// The order the client sorts on (`sort_text`, label fallback), with label
/// then kind as tie-breaks so the comparator is TOTAL. `sort_by` is stable,
/// so two candidates agreeing on every key would otherwise keep the order
/// the producing map iterated in — the nondeterminism this exists to remove.
fn sort_completion_items(items: &mut [CompletionItem]) {
    items.sort_by(|a, b| {
        let ka = a.sort_text.as_deref().unwrap_or(&a.label);
        let kb = b.sort_text.as_deref().unwrap_or(&b.label);
        ka.cmp(kb)
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| format!("{:?}", a.kind).cmp(&format!("{:?}", b.kind)))
    });
}

/// Leave out the members a list holds back until the typed word names them
/// (`MemberRank::waits_for_prefix`): one is named once the word is a
/// non-empty start of its label. Returns whether any was left out, which
/// makes the list incomplete so the client asks again as the word grows.
pub(crate) fn hold_back_members(candidates: &mut Vec<CompletionCandidate>, typed: &str) -> bool {
    let before = candidates.len();
    candidates.retain(|c| {
        !c.member_rank.is_some_and(|r| r.waits_for_prefix()) || (!typed.is_empty() && c.label.starts_with(typed))
    });
    candidates.len() != before
}

/// Where a list's method rows say what each method returns.
#[derive(Clone, Copy)]
pub enum MethodTypes<'a> {
    /// In the list, for a client that shows a row only as it was listed.
    InList,
    /// When the client asks for one row of the list made in this document
    /// (`completionItem/resolve`).
    PerRow(&'a Url),
}

/// What a listed method row carries for the client to hand back.
#[derive(serde::Serialize, serde::Deserialize)]
struct ListedRow {
    uri: Url,
    row: MethodRow,
}

/// The last step of every list: its method rows, which
/// `candidate_to_completion_item` left untyped, are typed here in one pass or
/// addressed to be typed one by one.
pub(crate) fn finish_method_rows(
    items: &mut [CompletionItem],
    types: MethodTypes<'_>,
    analysis: &FileAnalysis,
    module_index: &dyn crate::model::file_analysis::CrossFileLookup,
) {
    let (mut listed, mut rows) = (Vec::new(), Vec::new());
    for item in items.iter_mut() {
        let Some(row) = item.data.take().and_then(|d| serde_json::from_value::<MethodRow>(d).ok()) else { continue };
        match types {
            MethodTypes::InList => {
                listed.push(item);
                rows.push(row);
            }
            MethodTypes::PerRow(uri) => item.data = serde_json::to_value(ListedRow { uri: uri.clone(), row }).ok(),
        }
    }
    for (item, typed) in listed.into_iter().zip(analysis.typed_rows(&rows, Some(module_index))) {
        item.detail = Some(typed);
    }
}

/// The document and method of a row `MethodTypes::PerRow` listed.
pub(crate) fn listed_method_row(item: &CompletionItem) -> Option<(Url, MethodRow)> {
    let ListedRow { uri, row } = serde_json::from_value(item.data.clone()?).ok()?;
    Some((uri, row))
}

/// A candidate as a list row. A method's row is named, not typed: it carries
/// its `MethodRow` to `finish_method_rows`.
pub(crate) fn candidate_to_completion_item(c: CompletionCandidate) -> CompletionItem {
    let (detail, data) = match c.detail {
        Some(CandidateDetail::Method(row)) => (Some(row.place()), serde_json::to_value(row).ok()),
        Some(CandidateDetail::Text(text)) => (Some(text), None),
        None => (None, None),
    };
    let additional_text_edits = if c.additional_edits.is_empty() {
        None
    } else {
        Some(
            c.additional_edits
                .iter()
                .map(|(span, text)| TextEdit {
                    range: span_to_range(*span),
                    new_text: text.clone(),
                })
                .collect(),
        )
    };
    // `filter_text` is what LSP clients match the typed prefix against
    // when narrowing the completion list client-side. By default it's
    // the label. But when `insert_text` differs (e.g. dispatch-target
    // candidates insert `'connect'` while the label is just `connect`),
    // some clients fall back to `insert_text` for filtering — then
    // typing `c` after `(` stops matching because insert_text starts
    // with `'`. Set filter_text explicitly to the bare label so
    // client-side filtering keys on the name regardless.
    let filter_text = Some(c.label.clone());

    // Sort text places dispatch handlers ABOVE anything
    // complete_general can produce. Both default to sort_priority 0;
    // tied at "000" they interleave alphabetically (connect, fire,
    // message, wire) which makes handlers look like they're mixed
    // into noise. Prefixing with a space character ensures the
    // handler group sorts first as a block — space (0x20) < digit
    // (0x30) lexicographically.
    //
    // The label is the intra-priority tie-break in every case (module /
    // import-list / qualified-path candidates carry it explicitly, and
    // it's what a client falls back to for equal sortText anyway — so
    // spelling it here is ranking-neutral for the identifier/member/key
    // arms and lets this one projection reproduce those arms byte-for-byte).
    // A receiver's member carries its rank between tier and label.
    let rank = c.member_rank.map(|r| r.sort_key()).unwrap_or_default();
    let sort_text = if matches!(c.kind, FaSymKind::Handler) {
        Some(format!(" {:03}{}{}", c.sort_priority, rank, c.label))
    } else {
        Some(format!("{:03}{}{}", c.sort_priority, rank, c.label))
    };
    let kind = if let Some(ref d) = c.display_override {
        handler_display_to_completion_kind(d)
    } else {
        fa_completion_kind(&c.kind)
    };
    CompletionItem {
        label: c.label,
        kind: Some(kind),
        detail,
        data,
        insert_text: c.insert_text,
        filter_text,
        sort_text,
        additional_text_edits,
        ..Default::default()
    }
}

/// Language-agnostic in-scope completion: every symbol visible from
/// `point` — top-level definitions (functions / classes / packages,
/// globally addressable) plus the locals / params / methods / fields a
/// scope on the cursor's lookup chain binds — as plain CompletionItems. The
/// client filters by the typed prefix (sigils and all). This is the
/// pack-language completion path (half 1): no cursor context, no member
/// resolution — the `.`/`->` receiver seam is a separate design.
pub fn in_scope_completion(analysis: &FileAnalysis, point: Point) -> Vec<CompletionItem> {
    use std::collections::HashSet;
    let bound: HashSet<_> = analysis
        .scope_at(point)
        .map(|s| {
            analysis
                .bindings_seen_from(s)
                .into_iter()
                .filter(|sym| analysis.in_completion_view(sym, point))
                .map(|sym| sym.id)
                .collect()
        })
        .unwrap_or_default();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut items = Vec::new();
    for sym in analysis.symbols().every() {
        // Top-level defs are addressable anywhere; everything else
        // (params, locals, a class's methods/fields) only where a scope
        // on the cursor's lookup chain binds it.
        let top_level = matches!(
            sym.kind,
            FaSymKind::Sub | FaSymKind::Class | FaSymKind::Package
        );
        if !top_level && !bound.contains(&sym.id) {
            continue;
        }
        // A closure's name is only what it is shown as.
        let unnamed = sym.name.is_empty() || sym.flags.contains(crate::model::file_analysis::SymbolFlags::ANONYMOUS);
        if unnamed || !seen.insert(sym.name.as_str()) {
            continue;
        }
        items.push(CompletionItem {
            label: analysis.written_at(point, sym).unwrap_or_else(|| sym.name.clone()),
            kind: Some(fa_completion_kind(&sym.kind)),
            ..Default::default()
        });
    }
    items
}

#[allow(clippy::too_many_arguments)]
pub fn completion_items(
    files: &crate::index::open_docs::OpenDocs,
    origin_key: &crate::index::open_docs::FileKey,
    analysis: &FileAnalysis,
    tree: &Tree,
    source: &str,
    pos: Position,
    module_index: &ModuleIndex,
    stable_packages: Option<&[(String, usize)]>,
    types: MethodTypes<'_>,
) -> (Vec<CompletionItem>, bool) {
    // The asker's view: which copy of a module it loads is its own.
    let scoped = crate::index::resolve::origin_scope(module_index, analysis, origin_key.canonical_path());
    let (mut items, is_incomplete) =
        completion_items_untyped(files, origin_key, analysis, tree, source, pos, module_index, &scoped, stable_packages);
    finish_method_rows(&mut items, types, analysis, &scoped);
    (items, is_incomplete)
}

#[allow(clippy::too_many_arguments)]
fn completion_items_untyped(
    files: &crate::index::open_docs::OpenDocs,
    origin_key: &crate::index::open_docs::FileKey,
    analysis: &FileAnalysis,
    tree: &Tree,
    source: &str,
    pos: Position,
    index: &ModuleIndex,
    module_index: &crate::model::file_analysis::ScopedLookup<'_>,
    stable_packages: Option<&[(String, usize)]>,
) -> (Vec<CompletionItem>, bool) {
    let point = position_to_point(pos);

    // Plugin query hook — runs BEFORE the native path. A plugin can
    // contribute items and optionally claim exclusivity for the slot
    // (e.g. Minion's arg-0 task-name completion: pure tasks, no
    // Minion instance-method firehose).
    if let Some(qctx) = cursor_context::build_plugin_query_context(analysis, tree, source.as_bytes(), point, Some(module_index)) {
        let registry = crate::build::plugin::plugin_registry(crate::model::conventions::PERL_LANGUAGE);
        let (uses, parents, framework) = analysis.trigger_view_at(point);
        let query = crate::build::plugin::TriggerQuery {
            package_uses: &uses,
            package_parents: &parents,
            framework,
        };
        let mut plugin_items: Vec<CompletionItem> = Vec::new();
        let mut exclusive = false;
        for p in registry.applicable(&query) {
            if let Some(answer) = p.on_completion(&qctx) {
                if answer.exclusive { exclusive = true; }
                for c in answer.items {
                    plugin_items.push(plugin_completion_to_item(c));
                }
                // Plugin-delegated dispatch-target completion: walk
                // Handler symbols whose owner matches and contribute
                // their names as items. Saves each plugin from
                // reimplementing the symbol-table scan.
                if let Some(req) = answer.dispatch_targets_for {
                    plugin_items.extend(dispatch_target_items_for(
                        analysis, module_index, &req.owner.node(), &req.dispatcher_names,
                    ));
                }
            }
        }
        if exclusive {
            return (plugin_items, false);
        }
        if !plugin_items.is_empty() {
            let (native, is_incomplete) = completion_items_native(files, origin_key, analysis, tree, source, pos, index, module_index, stable_packages);
            let mut out = plugin_items;
            out.extend(native);
            return (out, is_incomplete);
        }
    }

    completion_items_native(files, origin_key, analysis, tree, source, pos, index, module_index, stable_packages)
}

/// Test-only convenience: completion against a bare analysis with an empty
/// store (gathering still routes through the CandidateSet; visibility
/// defaults to the full VISIBLE universe).
#[cfg(test)]
pub fn completion_items_for_test(
    analysis: &FileAnalysis,
    tree: &Tree,
    source: &str,
    pos: Position,
    module_index: &ModuleIndex,
    stable_packages: Option<&[(String, usize)]>,
) -> Vec<CompletionItem> {
    let files = crate::index::open_docs::OpenDocs::new();
    let key = crate::index::open_docs::FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/test/origin.pl")));
    completion_items(&files, &key, analysis, tree, source, pos, module_index, stable_packages, MethodTypes::InList).0
}

/// The native completion path — the plugin-aware `completion_items`
/// wrapper above falls through to it.
#[allow(clippy::too_many_arguments)]
fn completion_items_native(
    files: &crate::index::open_docs::OpenDocs,
    origin_key: &crate::index::open_docs::FileKey,
    analysis: &FileAnalysis,
    tree: &Tree,
    source: &str,
    pos: Position,
    index: &ModuleIndex,
    module_index: &crate::model::file_analysis::ScopedLookup<'_>,
    stable_packages: Option<&[(String, usize)]>,
) -> (Vec<CompletionItem>, bool) {
    let point = position_to_point(pos);
    // Candidate GATHERING routes through the resolution CandidateSet — the
    // same visible universe references/rename/goto-def project from
    // (docs/adr/resolution-candidate-set.md). The cursor-context matching
    // below decides which slot the cursor is in; the set decides where the
    // identifier names come from.
    let cs = crate::index::resolve::resolve(
        files,
        analysis,
        origin_key.clone(),
        point,
        Some(index),
        crate::index::resolve::OverrideScope::default(),
    );

    // The slot verdict (`docs/adr/cursor-slots.md`) — Perl's detector
    // wraps `cursor_context`'s tree-then-text chain unchanged.
    let crate::lsp::cursor_slot::DetectedSlot { slot, arm: slot_arm, names: _ } = crate::lsp::cursor_slot::detect_slot(
        analysis, tree, source, point, "perl", None, Some(module_index), None);

    // Mid-string completion for plugin-emitted MethodCallRefs. When the
    // cursor sits inside the span of a MethodCallRef emitted by a plugin
    // (e.g. `->to('Users#lis|')` in mojo-routes), offer methods on the
    // target class — prefix-filtered by whatever's been typed since the
    // `#` (or the whole prefix if none). This generalizes: any plugin
    // that drops a MethodCallRef at a string span gets scoped method
    // completion for free. Runs first so it preempts the generic paths.
    if let Some(refs) = refs_at_point_matching(analysis, point, |r|
        matches!(r.kind, RefKind::MethodCall { .. })
    ) {
        for r in &refs {
            if let RefKind::MethodCall { invocant, .. } = &r.kind {
                let Some(token) = analysis.invocant_token(invocant, Some(module_index)) else { continue };
                let early = mid_string_methodref_completions(
                    analysis, module_index, &token, source, point, r.span,
                );
                if !early.is_empty() {
                    return (early, false);
                }
            }
        }
    }

    // Dispatch-target completions are orthogonal to the context match:
    // inside `$obj->emit(^)` the cursor is both after a `->` (tree
    // detects `Method`) and inside call args. Pull the call context out
    // once, prepend handler completions at arg-0, and SUPPRESS the global
    // sub/module firehose at arg-N>0 so comma-triggered completion in a
    // dispatch call doesn't dump hundreds of unrelated symbols (sig help
    // is the right affordance past arg-0).
    //
    // Dispatch items go in a separate vec so we can retarget their
    // textEdit range to the string-content span mid-string, without
    // having to filter the shared `candidates` buffer by kind later.
    let mut dispatch_items: Vec<CompletionItem> = Vec::new();
    let mut candidates: Vec<CompletionCandidate> = Vec::new();
    let mut suppress_firehose = false;
    if let Some(call_ctx) = cursor_context::find_call_context(tree, source.as_bytes(), point) {
        if call_ctx.is_method {
            let dispatch_class = analysis.written_receiver_classes(call_ctx.receiver.as_ref(), Some(module_index));
            let has_any_handlers = dispatch_class.anywhere().any(|c|
                class_has_dispatch_handlers(analysis, module_index, c, &call_ctx.name)
            );
            // Debug line for dispatch completion — one-shot diagnoses
            // every "starting to type kills completion" / "no routes
            // offered" report. Includes the four values that together
            // determine whether dispatch fires and which handlers pass
            // the ancestor-walk filter: call name, invocant text,
            // resolved class (None = inferred_type miss), active_param
            // (>0 short-circuits to vars-only), and has_any_handlers
            // (false = bridges empty or filter mismatch).
            log::debug!(
                "completion dispatch: method={:?} invocant={:?} class={:?} active_param={} has_handlers={}",
                call_ctx.name, call_ctx.receiver, dispatch_class,
                call_ctx.active_param, has_any_handlers,
            );

            if call_ctx.active_param == 0 && has_any_handlers {
                // arg-0 of a known dispatcher: handlers at the top,
                // suppress the global sub/module firehose that would
                // otherwise drown them.
                let dispatch_cands = dispatch_target_completions(
                    analysis,
                    module_index,
                    &dispatch_class,
                    &call_ctx.name,
                    point,
                    tree,
                );
                dispatch_items.extend(
                    dispatch_cands.into_iter().map(candidate_to_completion_item),
                );
                // When the cursor is inside the string arg
                // (`url_for('/us|ers/profile')`) pin each item's
                // textEdit to the string-content span. The client's
                // default word-at-cursor (nvim's `iskeyword` default
                // excludes `/`, `#`, `:`) can't see across those
                // chars, so filter_text alone is dropped for labels
                // like `/users/profile` or `Users#list`. textEdit.range
                // tells the client "filter by the whole in-range
                // text" — works regardless of keyword class.
                if let Some(span) = string_content_span_at(tree, point) {
                    retarget_items_to_span(&mut dispatch_items, span);
                }
                suppress_firehose = true;
            } else if call_ctx.active_param > 0 && has_any_handlers
                && !matches!(slot, Slot::Key { .. })
                && call_arg_labels(analysis, module_index, tree, source.as_bytes(), point, &call_ctx).is_none()
            {
                // Past arg-0 in a known dispatcher: the only sensible
                // completion is variables-in-scope (candidates for
                // passing as the next arg). Sig help handles shape
                // guidance. Short-circuit the context match entirely.
                //
                // EXCEPT when the cursor is sitting inside a nested
                // hash literal — that's a HashKey context and the
                // callee (or a plugin) has real keys to offer for it
                // (Minion's `enqueue(..., [...], { | })` options).
                // Skipping the short-circuit there lets the HashKey
                // match run and populate `priority`/`queue`/etc.
                let vars_only: Vec<CompletionCandidate> = cs.complete("", false)
                    .into_iter()
                    .filter(|c| matches!(c.kind, FaSymKind::Variable | FaSymKind::Field))
                    .collect();
                candidates.extend(vars_only);
                return (candidates.drain(..).map(candidate_to_completion_item).collect(), false);
            }
        }
    }

    let mut held_back = false;
    candidates.extend::<Vec<CompletionCandidate>>(match slot {
        Slot::Member { ref receiver, ref prefix, .. } => {
            // In-scope lexical methods ride every `->` completion with their
            // mandatory `&` prefix — they're excluded from the class-keyed
            // walks below, so this is their one entry (empty for pack
            // languages, which mint no lexical subs).
            let mut member_cands = analysis.complete_lexical_methods_at(point);
            // Ref types get deref snippet completions (handled below).
            let classes = receiver.receiver_type.as_ref().map(|t| analysis.dispatch_classes_of(t, Some(module_index)));
            member_cands.extend(analysis.complete_methods(classes.as_ref(), Some(module_index)));
            // An object the sub's own body does not name, its callers may.
            if let Some(written) = receiver.written.as_ref().filter(|_| callers_may_say_more(receiver.receiver_type.as_ref())) {
                let theirs = analysis.from_callers(point, module_index).map(|callers| callers.members(written)).unwrap_or_default();
                add_unnamed(&mut member_cands, theirs);
            }
            if receiver.written.as_ref().is_some_and(|r| analysis.written_receiver_names_class(r, Some(module_index))) {
                for rank in member_cands.iter_mut().filter_map(|c| c.member_rank.as_mut()) {
                    rank.on_class_receiver();
                }
            }
            held_back = hold_back_members(&mut member_cands, prefix);
            member_cands
        }
        Slot::Key { ref owner } => {
            // Keys already written in the enclosing hash literal —
            // they shouldn't re-appear in the suggestions. Scoped to
            // the hash_expression directly so unrelated nearby calls
            // don't interfere. Works for both class-typed hashes and
            // sub-owned ones.
            // A hash literal written as a call's argument holds the keys of
            // the parameter that argument binds.
            if let Some(labels) = cursor_context::find_call_context(tree, source.as_bytes(), point)
                .and_then(|ctx| call_arg_labels(analysis, module_index, tree, source.as_bytes(), point, &ctx))
            {
                labels
            } else {
            let used = cursor_context::used_keys_in_enclosing_hash(tree, source.as_bytes(), point);
            let classes = owner.owner_type.as_ref().map(|t| analysis.column_classes_of(t, Some(module_index))).unwrap_or_default();
            let mut candidates = if !classes.is_empty() {
                let owners = crate::model::file_analysis::KeyOwners::each(classes.into_iter().map(crate::model::file_analysis::HashKeyOwner::Class));
                analysis.complete_hash_keys_for_owners(&owners, Some(module_index))
            } else if let Some(held) = &owner.held {
                analysis.complete_hash_keys_for_owners(held, Some(module_index))
            } else if let Some(ref sub_name) = owner.source_sub {
                // Routes to HashKeyOwner::Sub { name } — catches both
                // plugin-emitted HashKeyDefs (minion enqueue options)
                // AND body-derived keys from `$opts->{...}` accesses
                // in a final-hashref param. Previously this branch
                // was skipped when owner_type was None, so real hash
                // literals at a call-arg position returned nothing.
                analysis.complete_hash_keys_for_sub(sub_name, point, Some(module_index))
            } else {
                analysis.complete_hash_keys(&owner.var_text, point, Some(module_index))
            };
            // Keys an owner declares come first, with where they are declared;
            // the value's type names the rest.
            let stated = owner.owner_type.as_ref().map(|t| FileAnalysis::complete_stated_keys(t.stated_keys())).unwrap_or_default();
            add_unnamed(&mut candidates, stated);
            // A hash the sub's own body does not say the keys of, its callers
            // may: the body's own reads of it are all it lists.
            if let Some(written) = owner.written.as_ref().filter(|_| callers_may_say_more(owner.owner_type.as_ref())) {
                let theirs = analysis.from_callers(point, module_index).map(|callers| callers.keys(written)).unwrap_or_default();
                add_unnamed(&mut candidates, theirs);
            }
            candidates.into_iter().filter(|c| !used.contains(&c.label)).collect()
            }
        }
        Slot::Import { ref module } => {
            if let Some(ref name) = module {
                // The export surface is entity content on `CachedModule`;
                // the "still indexing" placeholder is a slot affordance
                // (no entity to gather yet), so it stays adapter-side.
                // Union across every candidate file of the module — a split
                // exporter's surface spans the set (dedup by label, first
                // candidate's detail wins).
                let cands = module_index.visible_def_candidates(name, Acquire::Land);
                if cands.is_empty() {
                    return (vec![import_list_loading_placeholder(name)], false);
                }
                let mut seen = std::collections::HashSet::new();
                return (
                    cands
                        .iter()
                        .flat_map(|cached| {
                            module_index.whole_present(cached).import_list_candidates(name, module_index)
                        })
                        .filter(|c| seen.insert(c.label.clone()))
                        .map(candidate_to_completion_item)
                        .collect(),
                    false,
                );
            }
            Vec::new()
        }
        Slot::RuntimeWord(ref at) => {
            let words = crate::model::conventions::conventions_of(&analysis.language).runtime_words(&at.vocabulary);
            let items = words.iter().map(|word| replacing(keyword_item(word), at.typed, at.unquoted));
            return (items.collect(), false);
        }
        Slot::Class(ref at) => {
            let classes = cs.complete_class_names(&at.prefix, at.declared_here, !at.inherits);
            let mut items: Vec<CompletionItem> = classes
                .into_iter()
                .map(|c| replacing(candidate_to_completion_item(c), at.typed, at.unquoted))
                .collect();
            // A flag quotes itself.
            let flag = at.flag.as_deref().filter(|flag| flag.starts_with(&at.prefix));
            items.extend(flag.map(|flag| replacing(keyword_item(flag), at.typed, false)));
            return finish_completion(items, &slot, false);
        }
        Slot::ModulePath { ref prefix, .. } => {
            // `use Foo::<cursor>` → the loadable-module half; `Foo::<cursor>`
            // mid-expression → the qualified-path drill (subs + sub-packages).
            // Both are candidate-level on the set; this branch is the answer,
            // so it returns directly (the global firehose is suppressed). The
            // arm (not a local field) tells the two renders apart.
            let candidates = if slot_arm == crate::lsp::cursor_slot::DetectorArm::UseModule {
                let mut loadable = cs.complete_module_candidates(prefix);
                loadable.extend(analysis.complete_versions(prefix));
                loadable
            } else {
                let import_slot = cursor_context::takes_use_line(tree, point);
                let mut drill = cs.complete_qualified_path(module_index, prefix, import_slot);
                write_import_edits(&mut drill, analysis, point, stable_packages);
                drill
            };
            let items: Vec<CompletionItem> =
                candidates.into_iter().map(candidate_to_completion_item).collect();
            return finish_completion(items, &slot, false);
        }
        Slot::Variable { sigil, ref prefix, replaces: Some(replaced), .. } => {
            let typed = format!("{sigil}{prefix}");
            let mut variables = analysis.complete_runtime_variables(sigil, &[]);
            variables.retain(|c| c.label.starts_with(&typed));
            let range = span_to_range(replaced);
            let items = variables.into_iter().map(|c| {
                let new_text = format!("{sigil}{}", c.insert_text.as_deref().unwrap_or_default());
                CompletionItem {
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text })),
                    insert_text: None,
                    ..candidate_to_completion_item(c)
                }
            });
            return (items.collect(), false);
        }
        Slot::Jump { ref labels } => {
            let items = labels.iter().enumerate().map(|(nearness, label)| CompletionItem {
                label: label.clone(),
                kind: Some(CompletionItemKind::REFERENCE),
                sort_text: Some(format!("{nearness:03}{label}")),
                ..Default::default()
            });
            return (items.collect(), false);
        }
        Slot::Variable { sigil, declaring, .. } => {
            let mut variables = analysis.complete_variables(point, sigil);
            if !declaring {
                let runtime = analysis.complete_runtime_variables(sigil, &variables);
                variables.extend(runtime);
            }
            variables
        }
        Slot::Identifier { ref prefix } => {
            let mut items = Vec::new();
            // Keyval arg completions if inside a call at key position.
            // (Dispatch-target completions are handled above the match
            // regardless of context, so they apply whether the slot
            // resolves to Member, Identifier, or anything else.)
            if let Some(call_ctx) =
                cursor_context::find_call_context(tree, source.as_bytes(), point)
            {
                // The call's callee answers first, through the one call →
                // callee binding — or, inside the arguments a dispatch hands
                // its handler, the handler. The hashref-parameter body scan
                // stays the fallback.
                let _session = crate::model::witnesses::ResolutionSession::enter(Some(module_index));
                if let Some(labels) = call_arg_labels(analysis, module_index, tree, source.as_bytes(), point, &call_ctx) {
                    items.extend(labels);
                } else if call_ctx.at_key_position {
                    items.extend(analysis.complete_keyval_args(
                        &call_ctx.name,
                        call_ctx.is_method,
                        call_ctx.receiver.as_ref(),
                        point,
                        &call_ctx.used_keys,
                        Some(module_index),
                    ));
                }
            }
            // Identifier universe from the CandidateSet: in-scope names,
            // plus the import-sourced firehose when the slot has an
            // import affordance. The firehose is useful at top-level
            // positions, harmful when we just offered dispatch handlers
            // at arg-0 (they'd drown in it) — `suppress_firehose` is set
            // above when the cursor is at arg-0 of a known dispatcher
            // call, and withholds the affordance. The candidates carry the
            // importable-from FACT; the edit is composed here, fact + slot
            // affordance (`write_import_edits`).
            let mut import_sourced = cs.complete("", !suppress_firehose);
            if !suppress_firehose {
                if cursor_context::takes_use_line(tree, point) {
                    // The class names scale with what is installed, so they
                    // wait for a letter, and the client is told to ask again.
                    if prefix.is_empty() {
                        held_back = true;
                    } else {
                        import_sourced.extend(cs.complete_classes(prefix));
                    }
                }
                write_import_edits(&mut import_sourced, analysis, point, stable_packages);
            }
            items.extend(import_sourced);

            items
        }
        // Perl's slot detector never produces these — ArgPosition is
        // `detect_call_slot`'s question (sig-help's), TypePosition has no
        // Perl detector at all, and Label is the pack sentinel's (Perl's
        // labels ride the Identifier arm's call context above).
        Slot::TypePosition { .. } | Slot::ArgPosition { .. } | Slot::Label { .. } => Vec::new(),
    });

    // Type-constrained ranking: when the cursor sits at a call arg whose
    // callee has a typed param, scope variables whose inferred type matches
    // rank first (`Slot::expected_type` — the seam's Perl consumer). Purely
    // a reorder + priority boost on the gathered candidates; nothing is
    // pruned (a mid-refactor mismatch stays visible).
    if let Some(expected) = crate::lsp::cursor_slot::detect_call_slot(tree, source.as_bytes(), point)
        .and_then(|s| s.slot.expected_type(analysis, point, Some(module_index)))
    {
        rank_candidates_by_expected_type(&mut candidates, &expected, analysis, point, Some(module_index));
    }

    let mut items: Vec<CompletionItem> = candidates
        .drain(..)
        .map(candidate_to_completion_item)
        .collect();
    // Dispatch items stay at the top — their sort_text already leads
    // with a space so they group above the priority-numbered rest,
    // but the authoritative ordering is "dispatch first" so they're
    // prepended explicitly.
    if !dispatch_items.is_empty() {
        let mut with_dispatch = dispatch_items;
        with_dispatch.extend(items);
        items = with_dispatch;
    }

    // Ref-type deref snippets when completing after ->
    if let Slot::Member { ref receiver, .. } = slot {
        let kinds = receiver.receiver_type.as_ref().map(InferredType::reference_kinds);
        items.extend(kinds.into_iter().flatten().map(deref_snippet));
    }

    // Payload cap over the assembled universe (the identifier slot's
    // auto-import firehose is the workspace-scaled tier); the shared
    // finisher owns the prefix rule and the flag composition.
    finish_completion(items, &slot, held_back)
}

fn keyword_item(word: &str) -> CompletionItem {
    CompletionItem { label: word.to_string(), kind: Some(CompletionItemKind::KEYWORD), ..Default::default() }
}

/// `item` with its label in place of the word `typed` spans, as a string
/// where the word stands outside quotes.
fn replacing(item: CompletionItem, typed: crate::model::file_analysis::Span, unquoted: bool) -> CompletionItem {
    let new_text = if unquoted { format!("'{}'", item.label) } else { item.label.clone() };
    CompletionItem {
        text_edit: Some(CompletionTextEdit::Edit(TextEdit { range: span_to_range(typed), new_text })),
        insert_text: None,
        ..item
    }
}

/// The `use Module qw(|)` "still indexing" affordance — shown while the
/// named module's export surface (the entity) isn't cached yet. Not an
/// entity candidate, so it's built here rather than via the projection.
fn import_list_loading_placeholder(module_name: &str) -> CompletionItem {
    CompletionItem {
        label: format!("loading {}...", module_name),
        kind: Some(CompletionItemKind::TEXT),
        detail: Some("Module is being indexed".to_string()),
        insert_text: Some(String::new()),
        sort_text: Some("999".to_string()),
        ..Default::default()
    }
}

/// How a `->` after a reference of this kind goes on.
fn deref_snippet(kind: crate::solver::graph::NeedRep) -> CompletionItem {
    use crate::solver::graph::NeedRep;
    let (label, detail, insert) = match kind {
        NeedRep::Array => ("[index]", "array dereference", "[$0]"),
        NeedRep::Code => ("(args)", "code dereference", "($0)"),
        NeedRep::Hash => ("{key}", "hash dereference", "{$0}"),
    };
    CompletionItem {
        label: label.to_string(),
        kind: Some(CompletionItemKind::SNIPPET),
        detail: Some(detail.to_string()),
        insert_text: Some(insert.to_string()),
        insert_text_format: Some(InsertTextFormat::SNIPPET),
        sort_text: Some("000".to_string()),
        ..Default::default()
    }
}

/// Language-agnostic hover for pack languages: the symbol's declaration
/// line in a language-appropriate code fence + its kind. Resolves a
/// cursor on a def directly, or on a call/ref to the local def it names.
/// The Perl `hover_info` renderer is Perl-specific (```perl fences,
/// method-resolution prose); pack languages get this instead.
/// Member completion for a pack language: the members of the `.`/`->`
/// receiver's type (resolved by the sentinel) as items. The
/// tree work (sentinel reparse → receiver → type, incl. chains) happens in
/// the backend; this is the tree-free type → members → items half.
/// `op_fix = Some((operator_span, correct_operator))` attaches an
/// `additionalTextEdit` to every item that swaps the typed `.`/`->` for the
/// one the receiver's pointer depth requires (Mode A — accepting `width` on
/// `p.` yields `p->width`). `None` leaves the items untouched (operator
/// already correct, or DEEP receiver shown-only). `offers` narrows the
/// members to what the operator reaches, `words` are offered beside them
/// as keywords, and `replace` is the range every item replaces.
#[allow(clippy::too_many_arguments)]
pub fn member_completion_for_type(
    analysis: &FileAnalysis,
    receiver: &crate::model::file_analysis::InferredType,
    module_index: &dyn crate::model::file_analysis::CrossFileLookup,
    op_fix: Option<(crate::model::file_analysis::Span, String)>,
    offers: Option<crate::model::file_analysis::MemberReach>,
    words: &[String],
    replace: Option<crate::model::file_analysis::Span>,
    typed: &str,
    point: Point,
) -> Option<(Vec<CompletionItem>, bool)> {
    // The access-specifier gate needs to know whether the
    // CURSOR itself is lexically inside `class`'s own body — self-access
    // sees non-public members, an external receiver doesn't.
    let requesting_class = analysis
        .scope_at(point)
        .and_then(|sc| analysis.enclosing_class_for_scope(sc));
    let on_receiver = analysis.runs_on_at(point).is_some();
    let classes = analysis.dispatch_classes_of(receiver, Some(module_index));
    let mut candidates = analysis.shared_members(&classes, |class| {
        analysis.complete_members_for_class(class, Some(module_index), requesting_class.as_deref(), on_receiver, offers)
    });
    // A class whose every member the operator leaves out (instance methods
    // only, at a `::` that cannot reach them) still answers its words; a
    // receiver that names no class answers nothing here.
    if candidates.is_empty() && (words.is_empty() || classes.is_empty()) {
        return None;
    }
    let held_back = hold_back_members(&mut candidates, typed);
    let mut items: Vec<CompletionItem> = candidates
        .into_iter()
        .map(|mut c| {
            if let Some((span, text)) = &op_fix {
                c.additional_edits.push((*span, text.clone()));
            }
            candidate_to_completion_item(c)
        })
        .collect();
    items.extend(words.iter().map(|w| CompletionItem {
        label: w.clone(),
        kind: Some(CompletionItemKind::KEYWORD),
        ..Default::default()
    }));
    if let Some(span) = replace {
        super::signature::retarget_items_to_span(&mut items, span);
    }
    Some((items, held_back))
}

// ---- Import resolution helpers ----

/// Turn each candidate's `ImportFact` into the edit accepting it makes.
/// Placement needs the LSP-side stable outline, so it is the adapter's, not
/// the model's.
fn write_import_edits(
    candidates: &mut [CompletionCandidate],
    analysis: &FileAnalysis,
    point: Point,
    stable_packages: Option<&[(String, usize)]>,
) {
    use crate::model::file_analysis::{ImportFact, Span};
    if candidates.iter().all(|c| c.import_fact.is_none()) {
        return;
    }
    let insert_at = auto_import_span(analysis, point, stable_packages);
    for c in candidates {
        let edit = match &c.import_fact {
            Some(ImportFact::AddToQw { name, qw_close }) => (Span { start: *qw_close, end: *qw_close }, format!(" {name}")),
            Some(ImportFact::NewUse { module, name }) => (insert_at, format!("use {module} qw({name});\n")),
            Some(ImportFact::Load { module }) => (insert_at, format!("use {module};\n")),
            None => continue,
        };
        c.additional_edits.push(edit);
    }
}

/// `use_insertion_position` as the empty span an edit inserts at.
fn auto_import_span(
    analysis: &FileAnalysis,
    point: Point,
    stable_packages: Option<&[(String, usize)]>,
) -> crate::model::file_analysis::Span {
    let p = position_to_point(super::code_actions::use_insertion_position(analysis, point, stable_packages));
    crate::model::file_analysis::Span { start: p, end: p }
}

/// `analysis` is the asker's: the label reads in its language's vocabulary.
pub(super) fn format_imported_signature(
    analysis: &FileAnalysis,
    name: &str,
    sub_info: &SubInfo<'_>,
    module_index: Option<&dyn crate::model::file_analysis::CrossFileLookup>,
) -> String {
    let mut sig = crate::model::file_analysis::format_cross_file_signature(name, sub_info);
    if let Some(rt) = sub_info.return_type(None).and_then(|t| analysis.shown(t, module_index)) {
        sig.push_str(&format!(" → {}", analysis.render_type(&rt)));
    }
    sig
}

#[cfg(test)]
mod cap_tests {
    use super::*;

    fn item(label: &str, priority: u8) -> CompletionItem {
        CompletionItem {
            label: label.to_string(),
            sort_text: Some(format!("{:03}{}", priority, label)),
            filter_text: Some(label.to_string()),
            ..Default::default()
        }
    }

    /// The finisher's flag composition — the #143 class: an EMPTY list
    /// with a live prefix-gated source is an incomplete-empty response
    /// (`isIncomplete: true`), never a complete null the client caches.
    /// Both lanes exit through this one speller now; the divergence where
    /// one lane dropped the flag its sibling branch preserved is
    /// unrepresentable.
    #[test]
    fn empty_with_live_prefix_gated_source_is_incomplete() {
        let slot = crate::lsp::cursor_slot::Slot::Identifier { prefix: "xy".into() };
        let (items, incomplete) = finish_completion(Vec::new(), &slot, true);
        assert!(items.is_empty());
        assert!(incomplete, "a live prefix-gated source keeps the client re-asking");
        let (_, complete) = finish_completion(Vec::new(), &slot, false);
        assert!(!complete, "no cut, no live source: the empty list is genuinely complete");
    }

    /// A variable slot's labels carry the sigil, so it narrows by the sigil
    /// and the typed name: a bare sigil keeps the whole cut list, `$var1|`
    /// keeps the names it starts.
    #[test]
    fn variable_slot_narrows_by_sigil_and_name() {
        use crate::lsp::cursor_slot::Slot;
        let scalar = crate::model::conventions::Sigil::Scalar.char();
        let over: Vec<CompletionItem> =
            (0..250).map(|i| item(&format!("$var{i:03}"), 0)).collect();
        let bare = Slot::Variable { sigil: scalar, prefix: String::new(), declaring: false, replaces: None };
        let (kept, incomplete) = finish_completion(over.clone(), &bare, false);
        assert!(incomplete);
        assert_eq!(kept.len(), MAX_COMPLETION_ITEMS, "cut, but never prefix-emptied");
        let typed = Slot::Variable { sigil: scalar, prefix: "var1".into(), declaring: false, replaces: None };
        let (narrowed, _) = finish_completion(over, &typed, false);
        assert_eq!(narrowed.len(), 100, "`$var1` starts $var100..$var199");
    }

    /// Under the cap the list is untouched and reported complete — ordinary
    /// files keep the exact behavior they had before the cap existed.
    #[test]
    fn under_cap_is_complete_and_untouched() {
        let mut items: Vec<CompletionItem> =
            (0..50).map(|i| item(&format!("name{i:03}"), 25)).collect();
        let before: Vec<String> = items.iter().map(|i| i.label.clone()).collect();
        assert!(!cap_completion_items(&mut items, ""));
        assert_eq!(before, items.iter().map(|i| i.label.clone()).collect::<Vec<_>>());
    }

    /// Over the cap: rank by sort_text THEN cut, so the low-priority tiers
    /// (local/in-scope/imported) survive and the workspace firehose is what
    /// gets truncated. The flag is the LSP isIncomplete signal.
    #[test]
    fn over_cap_keeps_the_ranked_head() {
        let mut items: Vec<CompletionItem> = Vec::new();
        // Firehose tier first in gathering order — ranking must still save
        // the locals appended after it.
        for i in 0..MAX_COMPLETION_ITEMS + 50 {
            items.push(item(&format!("export{i:05}"), 25));
        }
        for i in 0..10 {
            items.push(item(&format!("local{i}"), 0));
        }
        assert!(cap_completion_items(&mut items, ""));
        assert_eq!(items.len(), MAX_COMPLETION_ITEMS);
        for i in 0..10 {
            let l = format!("local{i}");
            assert!(items.iter().any(|it| it.label == l), "local tier survived the cut: {l}");
        }
    }

    /// A typed prefix narrows server-side before the rank+cut — each
    /// keystroke's re-query (isIncomplete) converges on the complete answer.
    #[test]
    fn typed_prefix_narrows_before_the_cut() {
        let mut items: Vec<CompletionItem> = Vec::new();
        for i in 0..MAX_COMPLETION_ITEMS + 50 {
            items.push(item(&format!("noise{i:05}"), 25));
        }
        items.push(item("get_config", 25));
        assert!(cap_completion_items(&mut items, "get_"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "get_config");
    }
}

/// The cursor's place among a call's written arguments, against the
/// callee it is written to: inside the arguments a dispatch hands its
/// handler, the handler; else the call's own callee.
fn call_arg_site(
    analysis: &FileAnalysis,
    module_index: &dyn CrossFileLookup,
    tree: &tree_sitter::Tree,
    source: &[u8],
    point: tree_sitter::Point,
    call_ctx: &cursor_context::CallContext,
) -> Option<(crate::model::file_analysis::Callee, cursor_context::ArgSite, bool)> {
    let handler = analysis.handler_regions().find_map(|(call, region)| {
        let site = match region {
            crate::model::file_analysis::HandlerRegion::Elements(s) => {
                cursor_context::arg_site_in_array(tree, source, (s.start, s.end), point)
            }
            crate::model::file_analysis::HandlerRegion::After(s) => call_ctx.site.after(s.start),
        }?;
        Some((analysis.callee_of(call, Some(module_index))?, site, true))
    });
    handler.or_else(|| {
        let callee = call_ctx.name_start.and_then(|at| analysis.callee_at(at, Some(module_index)))?;
        Some((callee, call_ctx.site.clone(), false))
    })
}

/// The keys the cursor may write at its place in a call: a key in a hash
/// literal argument is the parameter's that argument binds, a flat one is
/// among the names the callee collects after its places. `None` when the
/// cursor is at no key or the callee declares none.
fn call_arg_labels(
    analysis: &FileAnalysis,
    module_index: &dyn CrossFileLookup,
    tree: &tree_sitter::Tree,
    source: &[u8],
    point: tree_sitter::Point,
    call_ctx: &cursor_context::CallContext,
) -> Option<Vec<CompletionCandidate>> {
    let (callee, site, in_region) = call_arg_site(analysis, module_index, tree, source, point, call_ctx)?;
    let (at_key, used, place) = match &site.hash {
        Some((at_key, used)) => (*at_key, used.clone(), Some(site.place as u32)),
        None => {
            // A handler region holds the handler's names from its first
            // element, as the builder pair-walks it: what the dispatcher
            // passes ahead of them is no place in the region.
            let offset = if in_region {
                0
            } else {
                match callee.names_start(analysis, Some(module_index)) {
                    Some(None) => return None,
                    Some(Some(k)) => k,
                    None => 0,
                }
            };
            let (at_key, used) = site.named_key_after(offset);
            (at_key, used, None)
        }
    };
    let labels = callee.labels_at(analysis, Some(module_index), place);
    if !at_key || labels.is_empty() {
        return None;
    }
    let used: Vec<String> = used.into_iter().collect();
    Some(crate::model::file_analysis::FileAnalysis::complete_call_labels(
        &callee,
        &labels,
        &used,
        crate::model::conventions::NAMED_ARG_WRITTEN,
    ))
}
