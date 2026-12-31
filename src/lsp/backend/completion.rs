//! Pack-language completion gathering: member/qualified-path/enum-domain slots
//! plus the macro + include-closure cross-file identifier universes.

use super::*;

/// Pack-language completion: member access (sentinel reparse → receiver
/// span → type → members) with an in-scope-symbol fallback. Shared by the
/// LSP completion handler and the CLI/--batch mirror so the editor and
/// gold agree. Perl completion stays in `cursor_context`.
///
/// The returned flag is LSP `is_incomplete`: true when the bare-identifier
/// half consulted prefix-gated cross-file sources (macros / include-closure
/// symbols) — those are filtered server-side by the typed prefix, so the
/// client must re-request as the prefix changes instead of trusting its
/// cached list. Member completion and closure-less languages return a
/// complete list (false).
pub fn pack_completion(
    open_docs: &crate::index::open_docs::OpenDocs,
    analysis: &crate::model::file_analysis::FileAnalysis,
    source: &str,
    tree: &tree_sitter::Tree,
    point: tree_sitter::Point,
    language: &str,
    path: Option<&crate::util::canonical_path::CanonicalPath>,
    module_index: &ModuleIndex,
    cursor: Option<&crate::build::cursor_sentinel::DocCursor>,
    types: symbols::MethodTypes<'_>,
) -> (Vec<CompletionItem>, bool) {
    // Scope member/type resolution to the file's include closure.
    let scoped = crate::index::resolve::origin_scope(module_index, analysis, path);
    let (mut items, is_incomplete) =
        pack_completion_untyped(open_docs, analysis, source, tree, point, language, path, module_index, &scoped, cursor);
    symbols::finish_method_rows(&mut items, types, analysis, &scoped);
    (items, is_incomplete)
}

#[allow(clippy::too_many_arguments)]
fn pack_completion_untyped(
    open_docs: &crate::index::open_docs::OpenDocs,
    analysis: &crate::model::file_analysis::FileAnalysis,
    source: &str,
    tree: &tree_sitter::Tree,
    point: tree_sitter::Point,
    language: &str,
    path: Option<&crate::util::canonical_path::CanonicalPath>,
    module_index: &ModuleIndex,
    xidx: &dyn crate::model::file_analysis::CrossFileLookup,
    cursor: Option<&crate::build::cursor_sentinel::DocCursor>,
) -> (Vec<CompletionItem>, bool) {
    let base_idx: &dyn crate::model::file_analysis::CrossFileLookup = module_index;
    // The slot verdict — Member (sentinel reparse → receiver span →
    // type) or the bare-identifier fallback (no registered driver / no
    // LangPack / no dangling member access) — comes from the one
    // cursor-tier entry (`docs/adr/cursor-slots.md`); this adapter only
    // projects it onto LSP items.
    let crate::lsp::cursor_slot::DetectedSlot { mut slot, arm, names } =
        crate::lsp::cursor_slot::detect_slot(analysis, tree, source, point, language, path.map(|p| p.as_path()), Some(xidx), cursor);
    if let crate::lsp::cursor_slot::Slot::Member { receiver, prefix, .. } = &slot {
        if let Some(ty) = receiver.receiver_type.as_ref() {
            // Mode A: the member items carry the operator-swap edit
            // (`p.` → `p->`) when the receiver's pointer depth wants
            // a different operator than was typed. The diagnostic
            // path (Mode B) is the universal fallback.
            if let Some(items) = symbols::member_completion_for_type(
                analysis, ty, xidx, receiver.op_fix.clone(), receiver.offers, &receiver.words, receiver.replace, prefix, point,
            ) {
                return items;
            }
        }
    }
    // `fmtx::|` — a qualified path completes to the OWNER's members
    // (workspace + dependency roles), never the global pool: the qualifier
    // is a hard filter by meaning. The gather is the CandidateSet's
    // qualified-path projection (pack lane), anchored on the same qualifier
    // detection goto-def uses. `use Vendor\Pa|` completes the loadable
    // module names instead, as Perl's `use` line does. Either falls through
    // to the bare-identifier universe when it gathers nothing (e.g. a
    // macro-guarded namespace open left members unattributed, or no map
    // lists the name), mirroring gd's owner-anchored fall-through.
    if let crate::lsp::cursor_slot::Slot::ModulePath { ref prefix, .. } = slot {
        let cs = crate::index::resolve::resolve(
            open_docs,
            analysis,
            crate::index::open_docs::FileKey::Path(path.cloned().unwrap_or_default()),
            point,
            Some(base_idx),
            crate::index::resolve::OverrideScope::default(),
        );
        if arm == crate::lsp::cursor_slot::DetectorArm::UseModule {
            let candidates = cs.complete_module_candidates(prefix);
            if !candidates.is_empty() {
                // A vendor tree lists thousands of names under a short
                // prefix; the shared finisher ranks, cuts to the cap and
                // marks the list incomplete, as on Perl's `use` line.
                let items = candidates.into_iter().map(symbols::candidate_to_completion_item).collect();
                return symbols::finish_completion(items, &slot, false);
            }
            // The universe it falls through to is filtered by the word
            // typed, as at any bare identifier.
            let cursor = crate::build::cursor_sentinel::point_to_byte(source, point);
            slot = crate::lsp::cursor_slot::Slot::Identifier {
                prefix: crate::lsp::cursor_slot::identifier_prefix(source, cursor).to_string(),
            };
        } else {
            let candidates = cs.complete_qualified_path(xidx, prefix, false);
            if !candidates.is_empty() {
                return (
                    candidates.into_iter().map(symbols::candidate_to_completion_item).collect(),
                    false,
                );
            }
        }
    }
    // `o->op_type == |` — the equality's field operand types the slot to
    // an enum DOMAIN. Rank that enum's members first (never prune the
    // bare-identifier universe): the type-constrained-completion payoff of
    // the `Slot::expected_type` seam (`docs/adr/cursor-slots.md`).
    if let crate::lsp::cursor_slot::Slot::ArgPosition { .. } = &slot {
        let expected = slot.expected_type(analysis, point, Some(xidx));
        if let Some(enum_name) = expected.as_ref().and_then(|t| t.class_name()) {
            let members = analysis.enum_members(enum_name, Some(xidx));
            if !members.is_empty() {
                let mut items = symbols::in_scope_completion(analysis, point);
                let macros_live = macro_completion(source, point, language, path, &mut items);
                let elsewhere_live = names_elsewhere(
                    open_docs, analysis, source, point, path, module_index, names.as_ref(), &mut items);
                rank_domain_members(&mut items, &members, enum_name);
                return symbols::finish_completion(
                    items, &slot, macros_live || elsewhere_live,
                );
            }
        }
    }
    let mut items = symbols::in_scope_completion(analysis, point);
    // `f(ti|` — the word may be a value or a label: the callee's named
    // inputs join the identifier universe, ahead of it.
    if let crate::lsp::cursor_slot::Slot::Label { labels, .. } = &slot {
        items.extend(labels.iter().cloned().map(symbols::candidate_to_completion_item));
    }
    let macros_live = macro_completion(source, point, language, path, &mut items);
    let elsewhere_live = names_elsewhere(
        open_docs, analysis, source, point, path, module_index, names.as_ref(), &mut items);
    // The shared finisher — the same cap, prefix rule, and flag
    // composition the Perl assembly exits through.
    symbols::finish_completion(items, &slot, macros_live || elsewhere_live)
}

/// Move a domain's enum members to the front of the completion list with a
/// leading sort_text so the client ranks them first, without pruning the
/// bare-identifier universe already gathered. Members keep declaration order
/// (their numeric enum order) via a fixed-width index, and any copy already
/// present in the gathered list (an in-scope enumerator) is de-duplicated so
/// the ranked entry is the only one.
fn rank_domain_members(items: &mut Vec<CompletionItem>, members: &[String], enum_name: &str) {
    let member_set: std::collections::HashSet<&str> =
        members.iter().map(String::as_str).collect();
    items.retain(|i| !member_set.contains(i.label.as_str()));
    // "000" leads: '0' (0x30) sorts before every identifier first char.
    let mut ranked: Vec<CompletionItem> = members
        .iter()
        .enumerate()
        .map(|(i, m)| CompletionItem {
            label: m.clone(),
            kind: Some(CompletionItemKind::ENUM_MEMBER),
            detail: Some(enum_name.to_string()),
            sort_text: Some(format!("000{:04}{}", i, m)),
            ..Default::default()
        })
        .collect();
    ranked.append(items);
    *items = ranked;
}

/// The names other files declare for the word typed: where the language
/// imports by name (`names`), every one the index and the dependency map
/// know, each with the import it still needs (`CandidateSet::complete_names`);
/// in a file with an `#include` closure, the file-scope symbols of its
/// headers, for the closure is C's import list. Both wait for a prefix, and
/// a name this file declares is offered once, as its own; what comes from
/// elsewhere sorts after it (`~` sorts past every identifier char).
/// Cross-file `#define`s arrive via `macro_completion`, which also reaches
/// headers the workspace index never parsed; it runs first, so its
/// `#define`-body detail wins for names both sources know.
///
/// Returns whether either source is live for the file: the `is_incomplete`
/// signal, whatever the current prefix matched.
#[allow(clippy::too_many_arguments)]
fn names_elsewhere(
    open_docs: &crate::index::open_docs::OpenDocs,
    analysis: &crate::model::file_analysis::FileAnalysis,
    source: &str,
    point: tree_sitter::Point,
    path: Option<&crate::util::canonical_path::CanonicalPath>,
    module_index: &ModuleIndex,
    names: Option<&crate::build::cursor_sentinel::NameSite>,
    items: &mut Vec<CompletionItem>,
) -> bool {
    let includes = !analysis.pack.include_closure.is_empty();
    if !includes && names.is_none() {
        return false;
    }
    let cs = crate::index::resolve::resolve(
        open_docs,
        analysis,
        crate::index::open_docs::FileKey::Path(path.cloned().unwrap_or_default()),
        point,
        Some(module_index),
        crate::index::resolve::OverrideScope::default(),
    );
    let mut found = Vec::new();
    if let Some(names) = names {
        found = crate::util::timings::phase("completion.names", || cs.complete_names(names));
    }
    let cursor = crate::build::cursor_sentinel::point_to_byte(source, point);
    let prefix = identifier_prefix(source, cursor);
    if includes && !prefix.is_empty() {
        let seen: std::collections::HashSet<&str> = items.iter().map(|i| i.label.as_str()).collect();
        let candidates = crate::util::timings::phase("completion.closure_symbols", || cs.complete(prefix, false));
        found.extend(candidates.into_iter().filter(|c| !seen.contains(c.label.as_str())));
    }
    items.extend(found.into_iter().map(|c| {
        let mut row = symbols::candidate_to_completion_item(c);
        row.sort_text = row.sort_text.map(|s| format!("~{s}"));
        row
    }));
    true
}

/// The file's OWN `#define`s are already symbols (in `items`); this adds the
/// cross-file ones. Prefix-filtered server-side (a macro-heavy include
/// closure reaches thousands — perl.h alone is ~2000), and the header cache
/// is warm from analyze, so the re-gather is cheap.
///
/// Returns whether this source is live for the file (C preprocessor + a
/// path to gather from) — the `is_incomplete` signal, independent of
/// whether the current prefix matched anything.
fn macro_completion(
    source: &str,
    point: tree_sitter::Point,
    language: &str,
    path: Option<&crate::util::canonical_path::CanonicalPath>,
    items: &mut Vec<CompletionItem>,
) -> bool {
    if !crate::build::language_driver::LanguageRegistry::has_preprocessor_macros(language) {
        return false; // the pack declares its preprocessor; asked, never named
    }
    let Some(p) = path else { return false };
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    let Some(driver) = reg.for_id(language) else { return false };
    let cursor = crate::build::cursor_sentinel::point_to_byte(source, point);
    let prefix = identifier_prefix(source, cursor);
    if prefix.is_empty() {
        return true; // no bare-cursor dump of the whole macro table
    }
    let mut parser = driver.make_parser();
    let macros = crate::build::cpp_reparse::included_macros(p, source, &mut parser);
    let seen: std::collections::HashSet<String> =
        items.iter().map(|i| i.label.clone()).collect();
    for (name, m) in macros.iter() {
        if !name.starts_with(prefix) || seen.contains(name) {
            continue;
        }
        let (kind, detail) = match &m.params {
            Some(params) => (
                CompletionItemKind::FUNCTION,
                format!("#define {}({})", name, params.join(", ")),
            ),
            None => (
                CompletionItemKind::CONSTANT,
                format!("#define {} {}", name, m.body.trim()),
            ),
        };
        items.push(CompletionItem {
            label: name.clone(),
            kind: Some(kind),
            detail: Some(detail),
            // Cross-file candidates rank after own-file symbols (which
            // carry no sort_text, so clients sort them by bare label).
            sort_text: Some(format!("~{}", name)),
            ..Default::default()
        });
    }
    true
}
