//! What the walks read of one file beside its `sites`: the two targets only
//! a cursor asks for (`collect_direct`), `references_mask_for`, and the
//! raw-word / pack def-path helpers.
use crate::model::file_analysis::{Acquire, ClassSet, HandlerKey};
use super::*;
use std::sync::Arc;

/// The identifier under `point` in `source`, or `None` if the cursor is not
/// on a `[A-Za-z0-9_]` word. Byte-scan (macros vanish from the analysis under
/// the expand-and-reparse policy, so the raw word is the reliable key).
pub fn word_at_point(source: &str, point: tree_sitter::Point) -> Option<&str> {
    let cursor = crate::build::cursor_sentinel::point_to_byte(source, point);
    let b = source.as_bytes();
    let is_id = |c: u8| c == b'_' || c.is_ascii_alphanumeric();
    if cursor > b.len() {
        return None;
    }
    let mut start = cursor;
    while start > 0 && is_id(b[start - 1]) {
        start -= 1;
    }
    let mut end = cursor;
    while end < b.len() && is_id(b[end]) {
        end += 1;
    }
    (start < end).then(|| &source[start..end])
}

/// Is the identifier at `point` CALL-SHAPED — its token immediately followed
/// (skipping whitespace) by `(`? The C preprocessor expands a function-like
/// macro ONLY at this shape, so a PARENLESS token (`OP** p`, the `OP` in a
/// `typedef`) is never a function-like macro's use and a `#define OP(p)` must
/// not claim it. Object-like macros claim regardless (they expand at any
/// occurrence). This is the SITE half of the shape gate; the def's
/// `params.is_some()` is the candidate half.
pub(crate) fn token_is_call_shaped(source: &str, point: tree_sitter::Point) -> bool {
    let cursor = crate::build::cursor_sentinel::point_to_byte(source, point);
    let b = source.as_bytes();
    let is_id = |c: u8| c == b'_' || c.is_ascii_alphanumeric();
    if cursor > b.len() {
        return false;
    }
    let mut end = cursor;
    while end < b.len() && is_id(b[end]) {
        end += 1;
    }
    while end < b.len() && b[end].is_ascii_whitespace() {
        end += 1;
    }
    end < b.len() && b[end] == b'('
}

/// The full `Base<...>` spelling at a type ref: `span` covers the base token;
/// when `<` follows immediately, extend to the balanced `>` and canonicalize
/// (`canonical_template_spelling` — the identity key specs are filed under).
/// `None` for plain type refs, unbalanced brackets, or a statement boundary
/// before the close (a stray comparison, not template args).
pub(super) fn template_instance_spelling(source: &str, span: Span) -> Option<String> {
    let start = crate::build::cursor_sentinel::point_to_byte(source, span.start);
    let mut i = crate::build::cursor_sentinel::point_to_byte(source, span.end);
    let b = source.as_bytes();
    if i >= b.len() || b[i] != b'<' {
        return None;
    }
    let mut depth = 0usize;
    while i < b.len() {
        match b[i] {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(crate::model::file_analysis::canonical_template_spelling(
                        &source[start..=i],
                    ));
                }
            }
            b';' | b'{' | b'}' => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Is `s` addressable as `owner::<its name>` — the owner-membership predicate
/// shared by owner-anchored goto-def (`member_def_location`) and the
/// qualified-completion gather (`complete_pack_qualified`), so "resolvable"
/// and "offered" never drift apart. Methods/subs key by package; a data
/// member (or enum constant) must be the owner's OWN content, not a sub-body
/// local carrying the owner as sticky package.
/// Membership of `s` in an owner set already expanded through
/// inline-namespace transparency (`pack_inline_owner_set`). The set is passed
/// in — never a single raw package — so goto-def's owner lookup
/// (`member_def_location`) and completion agree with the references gate that
/// a symbol filed under an `inline namespace head` satisfies a query keyed on
/// its transparent parent `absl`.
pub(super) fn pack_member_of(
    fa: &crate::model::file_analysis::FileAnalysis,
    s: &crate::model::file_analysis::Symbol,
    owners: &[String],
) -> bool {
    let in_owners = |p: Option<&str>| p.is_some_and(|p| owners.iter().any(|o| o == p));
    match s.kind {
        SymKind::Method | SymKind::Sub => in_owners(s.package.as_deref()),
        SymKind::Variable | SymKind::Field | SymKind::Enumerator => {
            if !fa.symbol_is_class_content(s) {
                return false;
            }
            if in_owners(s.package.as_deref()) {
                return true;
            }
            // Unscoped-enum leak: `dynamic::STRING` / `level::info`
            // where the enumerator's enum is nested in a class OR
            // namespace `owner`. C++ makes an unscoped enum's
            // enumerators members of EVERY enclosing named scope,
            // addressable by that scope's name — but extraction files
            // the enumerator under its tightest container (the enum),
            // so the direct package match above misses the outer
            // scope. Bridge it structurally: the enumerator's span
            // lives inside a container symbol named `owner`
            // (span-contained, and not the enumerator itself). Works
            // whether the scope is a struct (`dynamic`) or a namespace
            // (`level`), without depending on how either tags package.
            matches!(s.kind, SymKind::Enumerator)
                && owners.iter().flat_map(|o| fa.symbols().named(o)).any(|c| {
                    c.span != s.span
                        && (c.span.start.row, c.span.start.column)
                            <= (s.span.start.row, s.span.start.column)
                        && (s.span.end.row, s.span.end.column)
                            <= (c.span.end.row, c.span.end.column)
                })
        }
        _ => false,
    }
}

/// `owner` plus every inline namespace nested under it (transitively), per
/// C++'s inline-namespace transparency: `namespace fmt { inline namespace
/// v11 { ... } }` makes `v11`'s members addressable as `fmt::` members.
/// Extraction tags inline namespaces with the "inline" attribute; a plain
/// nested namespace never joins the set (its members need their own
/// qualifier).
pub(super) fn pack_inline_owner_set(fa: &crate::model::file_analysis::FileAnalysis, owner: &str) -> Vec<String> {
    let mut owners = vec![owner.to_string()];
    let mut asked = 0;
    while let Some(parent) = owners.get(asked) {
        let inline: Vec<&str> = fa.symbols().inline_namespaces_in(parent).map(|s| s.name.as_str()).collect();
        for name in inline {
            if !owners.iter().any(|o| o == name) {
                owners.push(name.to_string());
            }
        }
        asked += 1;
    }
    owners
}

/// The `::`-qualifier owning the identifier under `point` — `dynamic` for the
/// cursor anywhere in `STRING` of `dynamic::STRING`. Walks back to the token
/// start (like `word_at_point`), then scans a leading `::` scope.
/// `None` when the token has no leading `::` scope.
///
/// `::` here is an OWNER operator, not the namespace separator: C++ spells
/// both with it, PHP spells static access with it and namespaces with `\`,
/// Python has none. `NameSpellings` has no owner-operator field yet, so this
/// stays C++'s spelling (`layering_tests::qualified_names_split_through_the_spellings`).
pub(crate) fn qualifier_at_point(source: &str, point: tree_sitter::Point) -> Option<&str> {
    let cursor = crate::build::cursor_sentinel::point_to_byte(source, point);
    let b = source.as_bytes();
    let is_id = |c: u8| c == b'_' || c.is_ascii_alphanumeric();
    if cursor > b.len() {
        return None;
    }
    let mut start = cursor;
    while start > 0 && is_id(b[start - 1]) {
        start -= 1;
    }
    // Bytes, not a str slice: `start - 2` can land inside a multi-byte
    // character (`'¯\_(ツ)_/¯'` with the cursor after `)`).
    if start < 2 || b[start - 2..start] != *b"::" {
        return None;
    }
    let e = start - 2;
    let mut s = e;
    while s > 0 && is_id(b[s - 1]) {
        s -= 1;
    }
    (s < e).then(|| &source[s..e])
}

/// Every `#define` of `word` across the origin file + the cached modules,
/// ranked config-active first by the SAME total order goto-def and hover both
/// consume (`docs/adr/macro-handling.md`): reachability rank, then
/// (path, row, col) so the winner is deterministic across processes (the
/// cache iterates in randomized DashMap order). Empty when `word` names no
/// macro. This is the one place the variant set is gathered +
/// reachability-classified — `definitions()` returns all of them (never
/// pruned), hover walks the top one's alias chain to its leaf.
pub(crate) fn ranked_macro_variants(
    analysis: &FileAnalysis,
    word: &str,
    origin_key: &FileKey,
    module_index: &dyn CrossFileLookup,
) -> Vec<(crate::model::file_analysis::MacroDef, FileKey, crate::build::cpp_macro_model::Reachability)> {
    use crate::build::cpp_macro_model::classify;
    use crate::model::file_analysis::MacroDef;
    use std::collections::HashSet;

    // One pass over every cached module + this file: collect the def sites for
    // `word` (config variants live in different headers — win32.h vs perl.h; we
    // keep them ALL, never the last-writer only) AND the reachability config
    // (the whole macro universe). Enumerating the cache directly is robust to a
    // cold reverse index — `modules_with_symbol` can be empty before it warms.
    let mut sites: Vec<(MacroDef, FileKey)> = Vec::new();
    let mut seen: HashSet<(PathBuf, usize, usize)> = HashSet::new();
    let mut defined: HashSet<String> = HashSet::new();
    let mut universe: HashSet<String> = HashSet::new();
    let mut push = |m: &MacroDef, k: &FileKey, sites: &mut Vec<(MacroDef, FileKey)>| {
        let key = (key_for_sort(k), m.selection_span.start.row, m.selection_span.start.column);
        if seen.insert(key) {
            sites.push((m.clone(), k.clone()));
        }
    };
    let note = |m: &MacroDef, defined: &mut HashSet<String>, universe: &mut HashSet<String>| {
        universe.insert(m.name.clone());
        if m.guards.is_empty() {
            defined.insert(m.name.clone());
        }
    };
    for m in &analysis.pack.macro_defs {
        note(m, &mut defined, &mut universe);
        if m.name == word {
            push(m, origin_key, &mut sites);
        }
    }
    // Per-FILE sweep: the name-keyed cache view both repeats files and hides
    // a file that lost every name tie.
    module_index.for_each_cached_file(&mut |cached| {
        let file_key = FileKey::Path(cached.path.clone());
        for m in &cached.analysis.pack.macro_defs {
            note(m, &mut defined, &mut universe);
            if m.name == word {
                push(m, &file_key, &mut sites);
            }
        }
    });

    if sites.is_empty() {
        return Vec::new();
    }

    // The include-guard idiom `#ifndef X … #define X … #endif` guards a macro's
    // definition on its OWN not-yet-defined-ness. At that guard X is not yet
    // defined, so X's own name must not count as `defined` when ranking X's
    // variants — else every arm reads as unreachable. General over the pattern,
    // not a per-name rule.
    defined.remove(word);
    // Toolchain predefined macros (`__GNUC__`, …) are ON here exactly as they
    // are in build-side variant selection — navigation and minting share the
    // one seeding point so they can't disagree on which arm is Active.
    let cfg = crate::build::cpp_reparse::known_config_with_toolchain(defined, universe);

    // Rank, active-first. Never prune — a lower-ranked (e.g. win32) def stays,
    // labeled. The secondary (path, line, col) key is a TOTAL order so the
    // result is deterministic across processes.
    let mut ranked: Vec<(MacroDef, FileKey, _)> = sites
        .into_iter()
        .map(|(m, k)| {
            let r = classify(&m.guards, &cfg);
            (m, k, r)
        })
        .collect();
    ranked.sort_by(|(ma, ka, ra), (mb, kb, rb)| {
        ra.rank()
            .cmp(&rb.rank())
            .then_with(|| key_for_sort(ka).cmp(&key_for_sort(kb)))
            .then_with(|| ma.selection_span.start.row.cmp(&mb.selection_span.start.row))
            .then_with(|| ma.selection_span.start.column.cmp(&mb.selection_span.start.column))
    });
    ranked
}

/// Resolve a pack-language symbol NAME (a delegate callee, a free function) to
/// its def location — local symbols and the cross-file index, preferring a
/// DEFINITION over a prototype: a definition's body mints a scope spanning
/// the symbol (the universal `(function_definition) @scope`), a declaration
/// doesn't, so `fix_optchain` see-through lands in op.c, not proto.h. Ties
/// break local-first then (path, position) so the pick is deterministic
/// across the cache's randomized iteration order.
pub(super) fn pack_symbol_def_location(
    analysis: &FileAnalysis,
    origin_key: &FileKey,
    name: &str,
    module_index: &dyn CrossFileLookup,
) -> Option<RefLocation> {
    let wanted = |k: &SymKind| matches!(k, SymKind::Sub | SymKind::Variable | SymKind::Class);
    let has_body = |a: &FileAnalysis, s: &crate::model::file_analysis::Symbol| {
        a.scopes.iter().any(|sc| sc.span == s.span)
    };
    // (bodied, local, path, row, col) — the bodied/local flags are inverted
    // in the sort below so `true` ranks first.
    let mut candidates: Vec<(bool, bool, PathBuf, usize, usize, RefLocation)> = Vec::new();
    for sym in analysis.symbols().named(name).filter(|s| wanted(&s.kind)) {
        candidates.push((
            has_body(analysis, sym),
            true,
            key_for_sort(origin_key),
            sym.selection_span.start.row,
            sym.selection_span.start.column,
            RefLocation::at(origin_key.clone(), sym.selection_span, AccessKind::Declaration),
        ));
    }
    // The FULL candidate table for `name` — a definition legitimately lives
    // in a file the one-winner `get_cached` view (or the include closure)
    // never serves (`Perl_fix_optchain`'s body is in peep.c; proto.h wins
    // the scoped lookup).
    let mut seen_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for cached in module_index.def_candidates(name, Acquire::Land) {
        if !seen_paths.insert(cached.path.to_path_buf()) {
            continue;
        }
        let whole = module_index.whole_present(&cached);
        for sym in whole.symbols().named(name).filter(|s| wanted(&s.kind)) {
            candidates.push((
                has_body(&whole, sym),
                false,
                cached.path.to_path_buf(),
                sym.selection_span.start.row,
                sym.selection_span.start.column,
                RefLocation::at(FileKey::Path(cached.path.clone()), sym.selection_span, AccessKind::Declaration),
            ));
        }
    }
    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0) // bodied first
            .then_with(|| b.1.cmp(&a.1)) // then local
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| (a.3, a.4).cmp(&(b.3, b.4)))
    });
    candidates.into_iter().next().map(|c| c.5)
}

pub(crate) fn key_for_sort(k: &FileKey) -> PathBuf {
    match k {
        FileKey::Path(p) => p.to_path_buf(),
        FileKey::Url(u, _) => k.canonical_path().map_or_else(|| PathBuf::from(u.as_str()), |p| p.to_path_buf()),
    }
}

pub(crate) fn file_key_eq(a: &FileKey, b: &FileKey) -> bool {
    key_for_sort(a) == key_for_sort(b)
}

/// The classes whose declarations a callable rename should match: the override
/// FAMILY for `Hierarchy` (root + every overrider/inheritor), the dispatch
/// CHAIN for `Dispatch` (cursor class up to the def its dispatch lands on).
pub(super) fn method_classes_for(
    origin: &FileAnalysis,
    class: &str,
    name: &str,
    member_kind: Option<MemberKind>,
    module_index: Option<&dyn CrossFileLookup>,
    scope: OverrideScope,
) -> ClassSet {
    // A target no cursor or declaration told about walks as a callable.
    let want = member_kind.unwrap_or(MemberKind::CALLABLE);
    match scope {
        OverrideScope::Hierarchy => origin.member_override_family(class, name, want, module_index),
        OverrideScope::Dispatch => origin.member_rename_chain(class, name, want, module_index).into_iter().collect(),
    }
}

/// Does `name` name a `#define` anywhere the origin can reach — its own macro
/// table or any cached def candidate? The macro-identity discriminator for the
/// canonical `FileScopeValue` lane: a function-like macro's occurrences appear
/// as Sub-shaped decls/calls (left unexpanded) AND re-minted Variable reads
/// (expanded-and-erased), and every spelling must mint the SAME target or gr
/// sweeps only its own lane. Perl analyses carry no `macro_defs`, and the Perl
/// hub's name-keyed cache holds no macro tables, so Perl cursors never enter.
pub(super) fn names_visible_macro(
    name: &str,
    origin: &FileAnalysis,
    idx: Option<&dyn CrossFileLookup>,
) -> bool {
    origin.names_macro_def(name, None)
        || idx.is_some_and(|i| {
            // Any name comes here, so a miss lands nothing: a Perl sub
            // named `ok` would otherwise land `ok.pm` and its tree.
            i.def_candidates(name, Acquire::Held)
                .iter()
                .any(|c| c.analysis.names_macro_def(name, None))
        })
}

/// Namespace-aware package agreement. Exact equality is the total rule (Perl
/// packages are absolute). `relative` — true only for closure-carrying (pack)
/// analyses — adds C++'s relative-lookup semantics: a call's qualifier and a
/// def's namespace both carry only their innermost segment, so tails compare;
/// and a side with NO attribution (the macro-guarded-namespace-open gap, or a
/// plain unqualified call) matches rather than silently dropping the site —
/// references bias to recall under partial attribution, and the `def_paths`
/// closure gate has already pinned file connectivity.
pub(super) fn pkg_agrees(
    names: &crate::model::file_analysis::NameSpellings,
    relative: bool,
    a: Option<&str>,
    b: Option<&str>,
) -> bool {
    if a == b {
        return true;
    }
    if !relative {
        return false;
    }
    match (a, b) {
        (Some(x), Some(y)) => {
            crate::model::file_analysis::split_qualified(x, names).1
                == crate::model::file_analysis::split_qualified(y, names).1
        }
        _ => true,
    }
}

/// The visibility identity (`TargetRef::def_paths`) of a pack-language target
/// keyed on `name` (a class for member/enum-constant targets, the bare value
/// name for `FileScopeValue`): every def candidate closure-connected to the
/// ORIGIN — the origin file itself when it defines the name, candidates the
/// origin's closure reaches (forward: the included header), and candidates
/// whose own closure reaches back to the origin (reverse: the `.c` TU defining
/// the function whose extern decl the origin header carries — a definition
/// legitimately lives outside every consumer's closure). Empty when the lookup
/// carries no scope (Perl, or an unscoped caller): no gate, exactly the
/// pre-existing behavior.
pub(super) fn pack_def_paths(
    name: &str,
    origin_defines: bool,
    idx: Option<&dyn CrossFileLookup>,
) -> Arc<Vec<String>> {
    let Some(idx) = idx else { return Arc::default() };
    let Some((self_path, visible)) = idx.include_scope() else {
        return Arc::default();
    };
    let self_str = self_path.to_string_lossy().into_owned();
    let mut out: Vec<String> = Vec::new();
    if origin_defines {
        out.push(self_str.clone());
    }
    let mut macro_out_of_sight = false;
    for c in idx.def_candidates(name, Acquire::Land) {
        let p = c.path.to_string_lossy().into_owned();
        let connected = visible.contains(&p) || c.analysis.pack.include_closure.contains(&self_str);
        // A `#define` of the name anywhere joins unconditionally — config
        // variants of one conceptual macro live in disjoint headers (win32.h
        // vs the unix header) and the forward lane's never-prune rule keeps
        // them one identity. Non-macro values (globals, statics) stay
        // closure-strict: two unrelated `static int counter` TUs are two
        // targets.
        if c.analysis.names_macro_def(name, None) {
            macro_out_of_sight |= !connected;
            out.push(p);
        } else if connected {
            out.push(p);
        }
    }
    // Only out-of-closure defines joined: the origin's closure gate would
    // then refuse the origin's OWN uses — the very sites the identity was
    // minted from (highlights would see them, references not).
    if macro_out_of_sight && !out.iter().any(|p| *p == self_str || visible.contains(p)) {
        out.push(self_str);
    }
    out.sort();
    out.dedup();
    Arc::new(out)
}

/// `pack_def_paths` unioned over a Method target's class set (`class` +
/// `method_classes` — typedef aliases like perl5's `OP` ↔ `struct op` each
/// have their own defining header). A member's visibility IS its class's:
/// a file sees `op_type` iff it sees `struct op`'s definition.
pub(super) fn pack_class_def_paths(
    target: &TargetRef,
    origin: &FileAnalysis,
    idx: Option<&dyn CrossFileLookup>,
) -> Arc<Vec<String>> {
    let TargetKind::Method { class } = &target.kind else {
        return Arc::default();
    };
    let Some(idx) = idx.filter(|i| i.include_scope().is_some()) else {
        return Arc::default();
    };
    let classes = std::iter::once(class.clone()).collect::<ClassSet>().union(&target.method_classes);
    super::refs::class_def_paths(idx, &classes, || {
        let origin_declares = |c: &str| origin.symbols().types_named(c).any(|s| matches!(s.kind, SymKind::Class));
        let mut out: Vec<String> = classes.iter().flat_map(|c| pack_def_paths(c, origin_declares(c), Some(idx)).to_vec()).collect();
        out.sort();
        out.dedup();
        out
    })
}

/// A dispatch name that is actually spelled by *another* identifier, so the
/// token at `span` is not the literal name and rename must not rewrite it
/// (references still resolve through the fold). A variable fold
/// (`$obj->on($evt)`, `$self->$m()` — a `Variable`/`ContainerAccess` ref covers
/// the span, or sits inside it: `on("copy_$type")`) always counts. A const fold (`$obj->on(EVT)` — a `FunctionCall`
/// ref to the constant covers it) counts only when `include_calls` — for a
/// `Sub`/`Method` target a coinciding `FunctionCall` is the callable's OWN call
/// site (which MUST rename), not a fold; only handlers fold through a call.
/// A literal name (`on('connect')`) sits at its string-content span, uncovered.
///
/// The covering ref must spell a DIFFERENT identifier (`$m`, `EVT`) than the
/// target: a bare enum/global read is itself a `Variable` ref whose token IS
/// the literal name — that's the collected use, not a fold, and it must stay
/// rewritable. (Perl variable names carry their sigil, so they can never
/// coincide with a callable name.)
pub(super) fn span_is_folded_name(
    analysis: &FileAnalysis,
    span: Span,
    include_calls: bool,
    literal_name: &str,
) -> bool {
    analysis.refs().inside(span).any(|r| {
        (matches!(r.kind, RefKind::Variable | RefKind::ContainerAccess)
            || (include_calls
                && r.span == span
                && matches!(r.kind, RefKind::FunctionCall | RefKind::ImportedName | RefKind::Bareword)))
            && r.target_name != literal_name
    })
}

/// Whether `analysis` declares `target`.
fn declares(target: &TargetRef, analysis: &FileAnalysis, module_index: Option<&dyn CrossFileLookup>) -> bool {
    match super::sites::Lane::of(target) {
        Some(lane) => super::sites::declares(target, lane, analysis, module_index),
        None => {
            let mut sites = Vec::new();
            collect_direct(&FileKey::Path(CanonicalPath::default()), analysis, target, module_index, &mut sites);
            sites.iter().any(|l| l.access == AccessKind::Declaration)
        }
    }
}

/// Does any WORKSPACE-tier index copy satisfy `pred`? Copies may be
/// symbol-evicted (an empty vec is "on disk", not "declares nothing"): the
/// resident scan covers whole copies, evicted ones are checked through the
/// row-store candidates for `keys` (a couple of rehydrations, never a
/// whole-tree decode).
fn editable_copy_satisfies(
    module_index: Option<&dyn CrossFileLookup>,
    keys: &[String],
    pred: &dyn Fn(&FileAnalysis) -> bool,
) -> bool {
    let Some(idx) = module_index else { return false };
    let mut found = false;
    idx.for_each_workspace_file(&mut |cached| {
        if !found && !cached.analysis.symbols_are_evicted() {
            found = pred(&cached.analysis);
        }
    });
    if found {
        return true;
    }
    for path in idx.ref_candidate_paths(keys) {
        if super::refs::index_role(idx, &path) != RoleMask::WORKSPACE {
            continue;
        }
        let Some(cm) = idx.cached_by_path(&path) else { continue };
        if !cm.analysis.symbols_are_evicted() {
            continue; // the resident scan already judged it
        }
        if pred(&idx.whole_present(&cm)) {
            return true;
        }
    }
    false
}

/// Pick the role mask for a *references* query: scope to editable space
/// (OPEN + WORKSPACE) when the target is declared in a file we can edit,
/// else widen to VISIBLE so refs into a dependency-defined symbol still
/// surface. "Find references" on a project symbol must not scan CPAN —
/// see the file-store ADR's RoleMask discipline.
pub fn references_mask_for(
    files: &OpenDocs,
    module_index: Option<&dyn CrossFileLookup>,
    target: &TargetRef,
) -> RoleMask {
    let mut found_in_editable = false;
    files.for_each_open(|_url, doc| {
        if declares(target, &doc.analysis, module_index) {
            found_in_editable = true;
        }
    });
    if !found_in_editable {
        found_in_editable = editable_copy_satisfies(
            module_index,
            &target.retrieval_keys(&target.names),
            &|fa: &FileAnalysis| declares(target, fa, module_index),
        );
    }
    // A class-keyed Method target whose decl we can't see in editable
    // space (cross-file synthesized accessor, parent in @INC) still wins
    // EDITABLE if the *class* is a workspace package — the callers we
    // care about are project files.
    if !found_in_editable {
        if let TargetKind::Method { class } = &target.kind {
            found_in_editable = editable_copy_satisfies(
                module_index,
                &[crate::model::file_analysis::name_match_key(class, &target.names)],
                &|fa: &FileAnalysis| {
                    fa.symbols().types_named(class).next().is_some()
                },
            );
        }
    }
    if found_in_editable {
        RoleMask::EDITABLE
    } else {
        RoleMask::VISIBLE
    }
}

/// Collect the rename/reference locations for an `our` package global in one
/// file: the `our` decl, every qualified `$Pkg::var` access (its span is
/// already the bare tail), and the file's unqualified reads that resolve to the
/// decl. Decl + unqualified spans carry the sigil, so they're narrowed past it
/// — the qualifier/sigil survives, only the name token is rewritten.
pub(super) fn collect_package_var(
    key: &FileKey,
    analysis: &FileAnalysis,
    package: &str,
    name: &str,
    out: &mut Vec<RefLocation>,
) {
    use crate::model::file_analysis::{RefKind, SymbolDetail};
    // Rewrite only the trailing name token, anchored at the span *end* so the
    // sigil and any `Pkg::` qualifier survive — regardless of whether the ref
    // span is the whole `$Pkg::name` (container/element/slice reads span
    // sigil+qualifier+name) or already the bare tail (scalar reads, which the
    // builder pre-narrows). Byte math: sigils are 1 byte, columns are bytes.
    let sigil_len = name.chars().next().map_or(0, char::len_utf8);
    let base_len = name.len() - sigil_len;
    let tail = |s: Span| Span {
        start: tree_sitter::Point::new(s.end.row, s.end.column.saturating_sub(base_len)),
        end: s.end,
    };
    let is_our_decl = |id: crate::model::file_analysis::SymbolId| {
        let s = analysis.symbol(id);
        matches!(&s.detail, SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_global())
            && s.package.as_deref() == Some(package)
            && s.name == name
    };
    for sym in analysis.symbols().named_in(name, Some(package)) {
        if matches!(&sym.detail, SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_global()) {
            out.push(RefLocation::at(key.clone(), tail(sym.selection_span), AccessKind::Declaration));
        }
    }
    for r in analysis.refs_named(name) {
        if !matches!(r.kind, RefKind::Variable | RefKind::ContainerAccess) {
            continue;
        }
        if let Some((qpkg, qname)) = r.qualified_var_target(analysis.names()) {
            // Qualified `$Pkg::var` (the sigil is canonicalized to the declared
            // one, so `@arr` element reads `$Pkg::arr[0]` still match `@arr`).
            if qpkg == package && qname == name {
                // A symbolic ref folded through a variable (`${$n}`) sits on
                // the `$n` token, which rename must not rewrite; a
                // single-literal fold's rewrite lands on that literal
                // (rule #9), as for a const-folded method call.
                let folded = span_is_folded_name(analysis, r.span, false, &r.target_name);
                out.push(RefLocation::at(key.clone(), if folded { r.span } else { tail(r.span) }, r.access).with_rewrite(SiteRewrite::literal_if(!folded)));
                if let Some(src) = r.folded_from {
                    out.push(RefLocation::at(key.clone(), src, r.access));
                }
            }
        } else if r.target_name == name && r.resolved_symbol().is_some_and(is_our_decl) {
            // Unqualified — only this package's `our` var (resolved in-file).
            out.push(RefLocation::at(key.clone(), tail(r.span), r.access));
        }
    }
}

/// The per-query half of the visibility gate: each def_path's global path
/// id, resolved ONCE — the per-candidate test is then lock-free binary
/// search (`contains_id`). `None` = that def_path is in no closure at all.
pub(super) fn def_path_ids(target: &TargetRef) -> Vec<Option<u32>> {
    target
        .def_paths
        .iter()
        .map(|d| crate::model::file_analysis::path_intern::lookup_id(d))
        .collect()
}

pub(super) fn file_sees_target_ids(
    target: &TargetRef,
    ids: &[Option<u32>],
    analysis: &FileAnalysis,
    file_str: &str,
) -> bool {
    target.def_paths.is_empty()
        || target.def_paths.iter().zip(ids).any(|(d, id)| {
            d == file_str || id.is_some_and(|id| analysis.pack.include_closure.contains_id(id))
        })
}

/// The sites in one file of the two targets only a cursor asks for: a
/// package global, whose spans need sigil handling, and a handler, whose
/// identity is a `HandlerKey` and no class or package. Every other kind is
/// read through `sites`, whoever asks.
pub(super) fn collect_direct(
    key: &FileKey,
    analysis: &FileAnalysis,
    target: &TargetRef,
    module_index: Option<&dyn CrossFileLookup>,
    out: &mut Vec<RefLocation>,
) {
    let (owner, name, qualifier) = match &target.kind {
        TargetKind::PackageVar { package } => return collect_package_var(key, analysis, package, &target.name, out),
        TargetKind::Handler { owner, name, qualifier } => (owner, name, qualifier),
        _ => return,
    };
    // The sites of one file share most of what types their receivers.
    let _pass = analysis.query_pass(module_index);
    let wanted = HandlerKey { owner, name, qualifier: qualifier.as_deref() };
    // A handler's name can be folded from a variable or a constant
    // (`$obj->on($evt)`, `on(EVT)`): a reference, but no literal name token.
    let mut at = |span: Span, access: AccessKind, skip: bool| {
        let literal = !skip && !span_is_folded_name(analysis, span, true, &target.name);
        out.push(RefLocation::at(key.clone(), span, access).with_rewrite(SiteRewrite::literal_if(literal)));
    };
    for sym in analysis.symbols().named(&target.name) {
        if analysis.handler_answers(sym, HandlerKey { owner, name, qualifier: qualifier.as_deref() }, module_index) {
            at(sym.selection_span, AccessKind::Declaration, false);
        }
    }
    for r in analysis.refs_named(&target.name) {
        if r.target_name == target.name && matches!(r.kind, RefKind::DispatchCall { .. }) && r.handler_key() == Some(wanted) {
            at(r.span, r.access, r.spells_no_name());
            if let Some(literal) = r.folded_from {
                at(literal, r.access, false);
            }
        }
    }
    // Gated candidates (which ride the cache ungated, even in non-open
    // files) resolve their receiver's isa-check NOW against the index;
    // `applicable_dispatches` skips the sites the emit hook materialized
    // above. See `docs/adr/receiver-gated-dispatch.md`.
    for applied in analysis.applicable_dispatches(module_index) {
        if applied.key() == wanted {
            at(applied.span, AccessKind::Read, false);
        }
    }
}
