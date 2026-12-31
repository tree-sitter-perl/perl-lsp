//! The cursor Slot taxonomy — one vocabulary for "what kind of hole is the
//! cursor in", per `docs/adr/cursor-slots.md`. Two detectors answer into
//! it: Perl's wraps `cursor_context`'s tree/text detectors; the pack
//! languages' wraps `cursor_sentinel`'s sentinel-reparse member access.
//! Neither detector's internals change here — this module only
//! re-expresses their existing outputs as `Slot` verdicts, so consumers
//! (completion, sig-help) switch on `Slot`, never on language.
//!
//! `detect_slot` answers the identity question (Member / Key / Identifier
//! / Import / ModulePath). It does NOT answer the arg-position question —
//! `detect_call_slot` does, orthogonally: a receiver's Member slot and an
//! enclosing call's ArgPosition can both hold at once (`foo($x->|)`), so
//! folding them into one mutually-exclusive detector would change which
//! candidates a nested-call cursor gets. Two questions, two entries, one
//! `Slot` vocabulary.

use tree_sitter::{Point, Tree};

use crate::lsp::cursor_context::{self, CursorContext};
use crate::model::file_analysis::{CrossFileLookup, FileAnalysis, InferredType, MemberOp, Span, WrittenReceiver};

/// A call/method context enclosing the cursor — Perl only; pack languages
/// have no call/arg-position slot today (no sig-help for them). Alias of
/// `cursor_context::CallContext`: already tree-free, so `Slot::ArgPosition`
/// carries it directly rather than re-shaping the same fields twice.
pub type CalleeCtx = cursor_context::CallContext;

/// The receiver of a `Slot::Member` — its resolved type, how it is written
/// (Perl's detector says; the pack sentinel resolves it itself, so this is
/// `None` there), and — pack
/// languages only — the single-token `.`/`->` operator-swap fix a
/// mismatched pointer depth wants. Perl's `->` is always correct, so
/// `op_fix` is always `None` there.
#[derive(Debug, Clone, PartialEq)]
pub struct ReceiverCtx {
    pub receiver_type: Option<InferredType>,
    pub written: Option<WrittenReceiver>,
    pub op_fix: Option<(Span, String)>,
    /// What the operator reaches (`None`: every namespace), and the words
    /// it may be followed by that name no member (php's `Foo::class`).
    /// Pack languages only.
    pub offers: Option<crate::model::file_analysis::MemberReach>,
    pub words: Vec<String>,
    /// What an accepted item replaces, where the detector knows better than
    /// the client's word (a typed sigil). Pack languages only.
    pub replace: Option<Span>,
}

/// The owner of a `Slot::Key` — `$h->{|`'s hash, resolved by type when
/// known, else by the owning sub when the hash is a bare literal passed
/// as a call argument (`foo($x, { | })`).
#[derive(Debug, Clone, PartialEq)]
pub struct OwnerCtx {
    pub owner_type: Option<InferredType>,
    pub var_text: String,
    pub source_sub: Option<String>,
    /// Whose keys the hash carries, when it is the value another key holds:
    /// then the whole answer.
    pub held: Option<crate::model::file_analysis::KeyOwners>,
    /// The hash as the source writes it: what the callers of the sub it is
    /// in are asked for.
    pub written: Option<crate::model::file_analysis::WrittenReceiver>,
}

/// What kind of hole the cursor sits in (`docs/adr/cursor-slots.md`). Each
/// variant declares its candidate question; the slot never enumerates
/// names itself.
#[derive(Debug)]
pub enum Slot {
    /// `obj.|` / `obj->|` / `$x->|` — members of the receiver. `op` is
    /// metadata (which operator was written) — no migrated consumer
    /// branches on it yet, same "seam, not yet consumed" status as
    /// `expected_type`.
    Member {
        receiver: ReceiverCtx,
        #[cfg_attr(not(test), expect(dead_code, reason = "no consumer branches on the operator yet"))]
        op: MemberOp,
        /// The member name typed so far (`$o->_bu|` → `_bu`).
        prefix: String,
    },
    /// `$h->{|` — keys of the owner.
    Key { owner: OwnerCtx },
    /// A bare identifier — the visible-universe projection
    /// (`CandidateSet::complete`). `prefix` is exactly what's been typed
    /// since the last non-identifier boundary.
    Identifier { prefix: String },
    /// `$|`, `$va|`, `@|`, `%h|` — a variable: the sigil written and the
    /// name typed after it (empty for a bare sigil). Perl's; a pack
    /// language has no sigil. The variable candidates' labels carry the
    /// sigil, so the list narrows by `sigil` + `prefix`. `declaring` when
    /// it is a new lexical's name (`my $|`), which no runtime variable is.
    /// `replaces` is a caret name's span (`${^MA|}`), which only the runtime's
    /// own caret variables fill.
    Variable { sigil: char, prefix: String, declaring: bool, replaces: Option<crate::model::file_analysis::Span> },
    /// `f(ti|` / `f(a: 1, |` — a bare word written as a call's argument,
    /// which may be a value OR the label of a named argument: the
    /// identifier universe plus the callee's named inputs. `prefix` is as
    /// in `Identifier`.
    /// `labels` are the callee's, resolved at detection: the callee may be
    /// known only to the analysis of the buffer the sentinel finished.
    Label { prefix: String, labels: Vec<crate::model::file_analysis::CompletionCandidate> },
    /// `use Foo qw(|` — the named module's import surface.
    Import { module: Option<String> },
    /// `use feature '|'` — a word of the runtime's own closed vocabulary,
    /// which the language's conventions list.
    RuntimeWord(cursor_context::RuntimeWordAt),
    /// `use parent '|'` — a class, in a slot the language declares to take one.
    Class(cursor_context::ClassAt),
    /// `next |` — the labels the jump reaches, the nearest first.
    Jump { labels: Vec<String> },
    /// `use |` (typing the module name) or `Foo::|` (a qualified-path
    /// drill; pack languages' `ns::|` detects here too) — loadable modules
    /// and/or the qualifier's members/sub-packages. The two behaviors this
    /// prefix-shaped slot folds together are told apart by the slot's
    /// `DetectorArm` (`UseModule` vs `QualifiedPath`), not a local field —
    /// the arm is the generic "which detector fired" fact every slot carries.
    /// `typed` is the word after a drill's qualifier (`Foo::Ba|` → `Ba`),
    /// which its labels start with; empty for a loadable name, whose whole
    /// spelling is `prefix`.
    ModulePath { prefix: String, typed: String },
    /// A type is expected here. No current detector populates this —
    /// reserved for pack languages' declaration positions.
    #[expect(dead_code, reason = "no detector finds one yet")]
    TypePosition { prefix: String },
    /// `f(a, |)` and `x == |` — sig-help AND type-constrained completion.
    /// `expected` carries a PRE-RESOLVED expected type when the detector
    /// already knew it (the pack domain-comparison slot resolves the
    /// field's DOMAIN eagerly); a Perl call-arg slot leaves it `None` and
    /// `expected_type` resolves the callee's param type lazily.
    ///
    /// Calling a comparison RHS an "ArgPosition" is a drop of a lie —
    /// there's no callee and no index — but both shapes ask the identical
    /// `expected_type` question of the identical consumer, and a dedicated
    /// `Slot::Comparison` variant would sprawl the closed vocabulary for
    /// one producer. Ratified as-is (docs/forks-resolved.md); split only if a
    /// comparison ever needs consumer behavior a call-arg doesn't share.
    ArgPosition {
        callee: Option<CalleeCtx>,
        index: usize,
        expected: Option<InferredType>,
    },
}

/// Which detector arm produced a `Slot` — the generic "which detector
/// fired" fact every detected slot carries. A slot shape that folds two
/// behaviors (today `ModulePath`: the `use`-module render vs the
/// qualified-path drill) is disambiguated by asking the arm, never a
/// per-variant bool. The arms mirror the detector's own cases: Perl's
/// `CursorContext` discriminants plus the pack sentinel's member /
/// qualifier / domain arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectorArm {
    Variable,
    Member,
    HashKey,
    ImportList,
    RuntimeWord,
    Class,
    Jump,
    /// `use Foo::|` / pack `use Vendor\Pa|` — typing a loadable module name.
    UseModule,
    /// `Foo::|` / pack `ns::|` — a qualified-path drill into an owner.
    QualifiedPath,
    DomainCompare,
    CallArg,
    /// A pack call's argument written as a bare word (`Slot::Label`).
    CallLabel,
    General,
}

/// A detected `Slot` paired with the `DetectorArm` that produced it. The
/// pairing is how the arm stays generic — carried by every slot the
/// detectors emit — rather than living as a bool on the one variant that
/// needed it first.
#[derive(Debug)]
pub struct DetectedSlot {
    pub slot: Slot,
    pub arm: DetectorArm,
    /// The name typed here, where another file may declare it. Pack
    /// languages only.
    pub names: Option<crate::build::cursor_sentinel::NameSite>,
}

impl Slot {

    /// The type expected at this slot, when derivable — the seam for
    /// type-constrained completion (`docs/adr/cursor-slots.md`). Two
    /// producers: an `ArgPosition` carrying a pre-resolved `expected`
    /// (the pack domain-comparison slot) returns it verbatim; a Perl
    /// call-arg slot asks each sub the call may dispatch to, wherever it is
    /// declared, for the type its parameter at `index` takes
    /// (`FileAnalysis::taken_type`, signature help's own answer). Every other
    /// slot answers `None`.
    pub fn expected_type(
        &self,
        analysis: &FileAnalysis,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        let Slot::ArgPosition { callee, expected, index } = self else { return None };
        // A detector that already knew the type (the pack domain-comparison
        // slot) carries it; otherwise resolve the local callee's param type.
        if let Some(t) = expected {
            return Some(t.clone());
        }
        let c = callee.as_ref()?;
        // What the slot takes whichever sub the call dispatches to: the join of
        // each one's param type.
        let types: Vec<_> = analysis
            .signatures_for_call(&c.name, c.is_method, c.receiver.as_ref(), point, module_index)
            .iter()
            .filter_map(|sig| {
                let i = crate::model::file_analysis::parameter_filled(&sig.params, &c.site.passed(&sig.params, *index))?;
                (!sig.params[i].is_invocant()).then(|| analysis.taken_type(sig, i, module_index)).flatten()
            })
            .collect();
        crate::model::file_analysis::join_all(&types, &analysis.type_order(module_index))
    }
}

/// The construct of the language's own syntax under the cursor (`if`,
/// `__FILE__`, `class`), as the language's syntax documents say it is
/// documented: what hover shows where no name answers. A language that
/// registers no such documents has none.
pub fn syntax_doc_at(
    tree: &Tree,
    source: &str,
    point: Point,
    language: &str,
) -> Option<crate::build::syntax_docs::SyntaxDocAt> {
    let docs = crate::build::language_driver::LanguageRegistry::compiled().for_id(language)?.syntax_docs()?;
    crate::build::syntax_docs::syntax_doc_at(docs, tree, source.as_bytes(), point)
}

/// The driver's own analysis of a buffer finished at the cursor. A keystroke
/// never waits for a cold include gather; the document's own rebuild makes
/// the same bargain (`spawn_debounced_rebuild`).
pub(crate) fn finished_buffer<'a>(
    driver: &'a dyn crate::build::language_driver::LanguageDriver,
    path: Option<&'a std::path::Path>,
) -> impl Fn(&str) -> FileAnalysis + 'a {
    move |patched| crate::build::cpp_reparse::gathering_cached_only(|| driver.analyze_with_path(patched, path))
}

/// The one identity-question entry (`docs/adr/cursor-slots.md`). Which
/// detector serves a language is the DRIVER's answer, not this function's:
/// `DriverCaps::cursor_context` means "my slots come from the live document
/// tree via `lsp/cursor_context`", and its absence means the sentinel-reparse
/// pack path. Asking the cap rather than comparing the id keeps a second
/// tree-native language from having to be named here to be served. Falls back
/// to a bare `Identifier` slot when the language isn't registered, or is a
/// pack language with no `LangPack`.
pub fn detect_slot(
    analysis: &FileAnalysis,
    tree: &Tree,
    source: &str,
    point: Point,
    language: &str,
    path: Option<&std::path::Path>,
    module_index: Option<&dyn CrossFileLookup>,
    doc: Option<&crate::build::cursor_sentinel::DocCursor>,
) -> DetectedSlot {
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    let cursor = crate::build::cursor_sentinel::point_to_byte(source, point);
    let bare_identifier = || DetectedSlot {
        slot: Slot::Identifier { prefix: identifier_prefix(source, cursor).to_string() },
        arm: DetectorArm::General,
        names: None,
    };
    let Some(driver) = reg.for_id(language) else {
        return bare_identifier();
    };
    if driver.caps().cursor_context {
        return detect_slot_tree_native(analysis, driver, tree, source, point, module_index);
    }
    let Some(lang_pack) = driver.lang_pack() else {
        return bare_identifier();
    };
    let mut parser = driver.make_parser();
    let completed = finished_buffer(driver, path);
    // One sentinel reparse serves every arm that reads the finished buffer.
    let sp = crate::build::cursor_sentinel::sentinel_parse(&mut parser, &lang_pack, source, tree, cursor);
    if let Some(ctx) = sp.as_ref().and_then(|sp| {
        crate::build::cursor_sentinel::member_completion_ctx(sp, &lang_pack, analysis, module_index, &completed, doc)
    }) {
        return DetectedSlot {
            slot: Slot::Member {
                receiver: ReceiverCtx {
                    receiver_type: ctx.receiver_type,
                    written: None,
                    op_fix: ctx.op_fix,
                    offers: ctx.offers,
                    words: ctx.words,
                    replace: Some(ctx.replace),
                },
                op: ctx.op,
                prefix: identifier_prefix(source, cursor).to_string(),
            },
            arm: DetectorArm::Member,
            names: None,
        };
    }
    // `fmtx::|` / `fmtx::f|` — a `::`-qualified path names its OWNER
    // explicitly. Same qualifier detection owner-anchored goto-def resolves
    // through (`resolve::qualifier_at_point`), so the completion filter and
    // gd anchor on the identical owner. The qualifier is a hard filter by
    // meaning; ahead of the domain-compare slot, which only re-ranks the
    // global pool.
    if let Some(owner) = crate::index::resolve::qualifier_at_point(source, point) {
        return DetectedSlot {
            slot: Slot::ModulePath { prefix: owner.to_string(), typed: identifier_prefix(source, cursor).to_string() },
            arm: DetectorArm::QualifiedPath,
            names: None,
        };
    }
    // `use Vendor\Pa|` / `new \Vend|` / `import os.pa|` — an identity spelled
    // whole (an import, or a reference written absolute) names a module the
    // dependency map may place unparsed, so it completes from the listing.
    if let Some(prefix) = sp.as_ref().and_then(|sp| crate::build::cursor_sentinel::identity_prefix(sp, &lang_pack)) {
        return DetectedSlot { slot: Slot::ModulePath { prefix, typed: String::new() }, arm: DetectorArm::UseModule, names: None };
    }
    let names = sp.as_ref().and_then(|sp| crate::build::cursor_sentinel::name_site(sp, &lang_pack));
    // `f(ti|` — a bare word in a call's arguments may be a label; the
    // identifier universe still answers, the callee's named inputs join it.
    if let Some(labels) = sp
        .as_ref()
        .and_then(|sp| crate::build::cursor_sentinel::call_labels(sp, &lang_pack, analysis, module_index, &completed, doc))
    {
        return DetectedSlot {
            slot: Slot::Label { prefix: identifier_prefix(source, cursor).to_string(), labels },
            arm: DetectorArm::CallLabel,
            names,
        };
    }
    // `field == |` — the equality's field operand carries an enum DOMAIN.
    // The slot hands that expected type to completion so the domain's
    // members rank first (`docs/adr/cursor-slots.md`). No callee: this is
    // a comparison, not a call, but it wants the same `expected_type` seam.
    if let Some(expected) = sp
        .as_ref()
        .and_then(|sp| crate::build::cursor_sentinel::domain_compare_ctx(sp, &lang_pack, analysis, module_index))
    {
        return DetectedSlot {
            slot: Slot::ArgPosition { callee: None, index: 0, expected: Some(expected) },
            arm: DetectorArm::DomainCompare,
            names,
        };
    }
    DetectedSlot { names, ..bare_identifier() }
}

/// The `cursor_context` arm: slots read off the LIVE document tree, with the
/// text-scan detector as the incomplete-source fallback. Serves any driver
/// whose `DriverCaps::cursor_context` is set — Perl today, by cap and not by
/// name.
fn detect_slot_tree_native(
    analysis: &FileAnalysis,
    driver: &dyn crate::build::language_driver::LanguageDriver,
    tree: &Tree,
    source: &str,
    point: Point,
    module_index: Option<&dyn CrossFileLookup>,
) -> DetectedSlot {
    let bytes = source.as_bytes();
    let position = driver.cursor_positions().and_then(|doc| {
        crate::build::cursor_positions::cursor_position(doc, &mut driver.make_parser(), source, tree, point)
    });
    let conventions = crate::model::conventions::conventions_of(&analysis.language);
    let exports_nothing =
        |module: &str| module_index.is_some_and(|index| crate::model::file_analysis::exports_nothing(module, index));
    let classes = crate::build::plugin::plugin_registry(driver.id());
    let classes = classes.class_table();
    let takes_a_class = |called: &_, place: &_| analysis.takes_a_class(classes, called, place, point, module_index);
    let ctx = position
        .and_then(|position| cursor_context::context_of_position(position, conventions, classes, takes_a_class))
        // The list of a module nobody has a name for completes as any code.
        .filter(|ctx| !matches!(ctx, CursorContext::UseStatement { module_name: Some(m), .. } if exports_nothing(m)))
        .or_else(|| cursor_context::detect_cursor_context_tree_with_index(tree, bytes, point, analysis, module_index))
        .unwrap_or_else(|| cursor_context::detect_cursor_context(source, point, Some(analysis), module_index));
    let typed = identifier_prefix(source, crate::build::cursor_sentinel::point_to_byte(source, point));
    slot_from_cursor_context(ctx, typed)
}

fn slot_from_cursor_context(ctx: CursorContext, typed: &str) -> DetectedSlot {
    let (slot, arm) = match ctx {
        CursorContext::Variable { sigil, prefix, declaring, replaces } => {
            (Slot::Variable { sigil, prefix, declaring, replaces }, DetectorArm::Variable)
        }
        CursorContext::Method { invocant_type, receiver } => (
            Slot::Member {
                receiver: ReceiverCtx {
                    receiver_type: invocant_type,
                    written: Some(receiver),
                    op_fix: None,
                    offers: None,
                    words: Vec::new(),
                    replace: None,
                },
                op: MemberOp::Arrow, // Perl method dispatch is always `->`
                prefix: typed.to_string(),
            },
            DetectorArm::Member,
        ),
        CursorContext::HashKey { owner_type, var_text, source_sub, held, written } => (
            Slot::Key { owner: OwnerCtx { owner_type, var_text, source_sub, held, written } },
            DetectorArm::HashKey,
        ),
        CursorContext::UseStatement { module_prefix, in_import_list, module_name } => {
            if in_import_list {
                (Slot::Import { module: module_name }, DetectorArm::ImportList)
            } else {
                (Slot::ModulePath { prefix: module_prefix, typed: String::new() }, DetectorArm::UseModule)
            }
        }
        CursorContext::RuntimeWord(at) => (Slot::RuntimeWord(at), DetectorArm::RuntimeWord),
        CursorContext::Class(at) => (Slot::Class(at), DetectorArm::Class),
        CursorContext::Jump { labels } => (Slot::Jump { labels }, DetectorArm::Jump),
        CursorContext::QualifiedPath { package } => {
            (Slot::ModulePath { prefix: package, typed: typed.to_string() }, DetectorArm::QualifiedPath)
        }
        CursorContext::General => (Slot::Identifier { prefix: typed.to_string() }, DetectorArm::General),
    };
    DetectedSlot { slot, arm, names: None }
}

/// The enclosing call's arg-position slot, when the cursor sits inside
/// one. Orthogonal to `detect_slot` (see the module doc) — sig-help's
/// entire question is this slot; wraps `cursor_context::find_call_context`
/// unchanged.
pub fn detect_call_slot(tree: &Tree, source: &[u8], point: Point) -> Option<DetectedSlot> {
    let call_ctx = cursor_context::find_call_context(tree, source, point)?;
    let index = call_ctx.active_param;
    Some(DetectedSlot {
        slot: Slot::ArgPosition { callee: Some(call_ctx), index, expected: None },
        arm: DetectorArm::CallArg,
        names: None,
    })
}

/// The identifier chars immediately before the byte cursor — the typed
/// prefix bare-identifier / cross-file gathering filters on server-side.
/// Moved here from `backend.rs` so both `detect_slot`'s pack fallback and
/// the macro/closure completion sources share one implementation.
pub(crate) fn identifier_prefix(source: &str, cursor: usize) -> &str {
    let bytes = source.as_bytes();
    let cursor = cursor.min(bytes.len());
    let mut start = cursor;
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        start -= 1;
    }
    &source[start..cursor]
}

#[cfg(test)]
#[path = "cursor_slot_tests.rs"]
mod tests;
