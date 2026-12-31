//! Sentinel reparse for member-access cursor context — the pack-language
//! member-completion seam (`docs/adr/cursor-context-completion.md`).
//!
//! A member of the reparse family (`cpp_reparse.rs`, `reparse.rs`): a
//! **source edit + reparse + span remap**. The others fix a parse
//! corrupted by a *declaration* (a macro, a prototype). This one fixes a
//! parse corrupted by *incompleteness*: at the instant a user triggers
//! completion the buffer reads `box.` / `box->` / `obj.` — a member access
//! with no member, so tree-sitter produces an ERROR and the receiver is no
//! longer reachable through the typed `field_expression` / `attribute`
//! shape the rest of the engine speaks.
//!
//! The fix is the same shape as expansion: splice a placeholder identifier
//! (`__CURSOR__`) at the cursor so the access becomes syntactically
//! complete, reparse, locate the placeholder, and take its member node's
//! receiver. This module does only step (a) — detect member access +
//! identify the receiver; the backend feeds the receiver span to
//! `expr_type_whole` + `complete_members_for_class` for (b)/(c).
//!
//! Coordinate remap is trivial here, and that is the whole appeal: the
//! splice lands AT the cursor, strictly AFTER the receiver, so every
//! receiver byte offset is identical in patched and original source — the
//! one anchor the other reparse siblings must carry, this one gets free.
//! Which node is a member access, its receiver and its operator, is the
//! pack document's answer (`CursorDocument`), read over the reparse.

use crate::model::witnesses::ArgCount;
use crate::build::query_extract::{CursorDocument, MemberSite};
use crate::model::file_analysis::{
    expected_member_op, object_of, CrossFileLookup, FileAnalysis, InferredType, MemberKind, MemberMode, MemberOp, MemberReach,
    SignatureInfo, Span,
};
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

/// The placeholder spliced at the cursor to complete a dangling member
/// access. Chosen to be a legal identifier in every C-family / Python
/// grammar and vanishingly unlikely to collide with real source.
pub const SENTINEL: &str = "__CURSOR__";

/// Byte offset of a `Point` in `src` (Point.column is a byte offset
/// within its row). The inverse of `byte_to_point`.
pub fn point_to_byte(src: &str, point: Point) -> usize {
    let (mut row, mut col) = (0usize, 0usize);
    for (i, ch) in src.char_indices() {
        if row == point.row && col == point.column {
            return i;
        }
        if ch == '\n' {
            row += 1;
            col = 0;
        } else {
            col += ch.len_utf8();
        }
    }
    src.len()
}

/// The receiver of a dangling member access, recovered by sentinel
/// re-parse. Test-only probe surface: production consumes
/// `member_completion_ctx`; these wrappers exercise the shared
/// sentinel mechanics (the document's member site / `cursor_in_skip`)
/// with a directly assertable result.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub struct Receiver {
    /// Receiver source text (`box`, `obj`, `a.b`, `make()` ...).
    pub text: String,
    /// Receiver span in ORIGINAL (unpatched) byte coordinates. Equal to
    /// the patched coordinates because the splice is at/after `end`.
    pub start: usize,
    pub end: usize,
    /// The access operator the sentinel completed: `->` (true) vs `.`.
    pub arrow: bool,
}

/// Splice the sentinel at `cursor` (a byte offset into `src`) and return
/// the patched buffer. The cursor is expected to sit just after a `.` /
/// `->` (possibly with trailing whitespace / a partial member already
/// typed — the caller strips that; here we patch exactly at `cursor`).
#[cfg(test)]
pub fn patch(src: &str, cursor: usize) -> String {
    let mut out = String::with_capacity(src.len() + SENTINEL.len());
    out.push_str(&src[..cursor]);
    out.push_str(SENTINEL);
    out.push_str(&src[cursor..]);
    out
}

/// True when `cursor` lands inside a string/char/comment in the ORIGINAL
/// parse — splicing there would be a no-op at best, corruption at worst.
fn cursor_in_skip(orig: &Tree, src: &str, cursor: usize, cfg: &crate::build::query_extract::LangPack) -> bool {
    // Probe one byte back: at `box.` the cursor is past the `.`, but a
    // cursor that is literally inside `"foo`| sits within the string.
    let probe = cursor.saturating_sub(1).min(src.len().saturating_sub(1));
    let Some(node) = orig
        .root_node()
        .descendant_for_byte_range(probe, probe)
    else {
        return false;
    };
    let mut n = Some(node);
    while let Some(x) = n {
        if cfg.skip_kinds.contains(&x.kind()) {
            return true;
        }
        n = x.parent();
    }
    false
}

/// Patch a sentinel at `cursor`, re-parse, and return the receiver of the
/// member access the sentinel completed. `None` when the cursor is not at a
/// member access (or sits in a string/comment).
///
/// `parser` must already be set to the target language; `cfg` selects
/// the per-language node vocabulary.
#[cfg(test)]
pub fn receiver_at(
    parser: &mut Parser,
    cfg: &crate::build::query_extract::LangPack,
    src: &str,
    cursor: usize,
) -> Option<Receiver> {
    let orig = parser.parse(src, None)?;
    if cursor_in_skip(&orig, src, cursor, cfg) {
        return None;
    }
    let patched = patch(src, cursor);
    let tree = parser.parse(&patched, None)?;
    receiver_of(&tree, cfg, &patched, cursor)
}

/// Find the freshly-spliced sentinel identifier node. It begins exactly
/// at `cursor` and its text is `SENTINEL`. We descend to the smallest
/// node covering the sentinel byte range and accept it (or its first
/// matching ancestor) whose text equals the sentinel.
fn find_sentinel<'a>(root: Node<'a>, patched: &str, cursor: usize) -> Option<Node<'a>> {
    let end = cursor + SENTINEL.len();
    let mut node = root.descendant_for_byte_range(cursor, end)?;
    // Descend to the leaf token carrying the sentinel. Completing IN PLACE of
    // an existing `->member` (`o->|op_type`, the common "edit a member" case)
    // patches to `o->__CURSOR__op_type`, so the sentinel is MERGED into the
    // identifier — accept the leaf that CONTAINS it, not only an exact
    // `__CURSOR__` token (which only happens at a bare trailing `->`).
    while node.child_count() > 0 {
        let mut cur = node.walk();
        let child = node
            .children(&mut cur)
            .find(|c| c.start_byte() <= cursor && c.end_byte() >= end);
        match child {
            Some(c) => node = c,
            None => return None,
        }
    }
    node.utf8_text(patched.as_bytes())
        .ok()
        .filter(|t| t.contains(SENTINEL))
        .map(|_| node)
}

/// The receiver of the member access whose name the sentinel completed,
/// in original coordinates: it lies entirely before `cursor`, so patched
/// and original offsets coincide.
#[cfg(test)]
fn receiver_of(tree: &Tree, cfg: &crate::build::query_extract::LangPack, patched: &str, cursor: usize) -> Option<Receiver> {
    let doc = CursorDocument::new(tree, patched.as_bytes(), cfg)?;
    let site = doc.member_named_at(cursor)?;
    let receiver = site.recv;
    // Defensive: the receiver must end at or before the splice site.
    if receiver.end_byte() > cursor {
        return None;
    }
    Some(Receiver {
        text: receiver.utf8_text(patched.as_bytes()).ok()?.to_string(),
        start: receiver.start_byte(),
        end: receiver.end_byte(),
        arrow: doc.facts(&site).op == Some(MemberOp::Arrow),
    })
}

/// The buffer with the sentinel spliced in at `cursor`, re-parsed from the
/// cached `written` tree. The splice is a pure insertion, so the edit is
/// exact and only the region around the cursor re-parses. One per
/// completion request: every arm that reads the finished buffer (member,
/// identity, domain comparison) reads this one.
pub struct SentinelParse<'w> {
    pub written: &'w Tree,
    pub src: &'w str,
    pub cursor: usize,
    pub patched: String,
    pub tree: Tree,
    /// Whether `patched` closes a bracket the written buffer left open
    /// after the sentinel (`sentinel_parse`'s retry was kept).
    pub closed_open: bool,
    /// The analysis of `patched`, made the first time an arm needs what
    /// the written buffer failed to state, and never twice per request.
    finished: std::cell::OnceCell<FileAnalysis>,
}

impl SentinelParse<'_> {
    /// The finished buffer's analysis through `completed` (the language's
    /// own analysis of a buffer), shared by every arm of this request.
    pub fn finished(&self, completed: &dyn Fn(&str) -> FileAnalysis) -> &FileAnalysis {
        self.finished.get_or_init(|| {
            crate::util::ghost_stats::count("cursor.finished_analysis");
            completed(&self.patched)
        })
    }

    /// Whether the document's analysis cannot have stated the site at
    /// `start..end`: the written buffer failed to parse it, or the analysis
    /// is of the text before the last edit.
    fn unread(&self, start: usize, end: usize, doc: Option<&DocCursor>) -> bool {
        doc.is_some_and(|d| d.analysis_behind) || parsed_as_error(self.written, start, end)
    }

    /// The text up to byte `end` and the text from the cursor on: what an
    /// answer about a site ending at `end` was read from.
    fn around(&self, end: usize) -> (&str, &str) {
        (&self.src[..end], &self.src[self.cursor.min(self.src.len())..])
    }
}

/// The sentinel parse at `cursor`, or `None` where no arm may splice: the
/// cursor sits in a string, char or comment of the written parse.
///
/// A construct the user is still typing has no closer yet (`f(a, ti|`), so
/// the sentinel can land in an ERROR with no call around it, or in a list
/// that swallowed the code after it. Then the parse is retried once with
/// the closer of the innermost open bracket before the cursor that nothing
/// closes, and the retry is kept only when that bracket and the spliced
/// closer are children of one node that parsed. The pairs are the
/// document's (`query_extract::Recovery`), and the check never asks which
/// arm will read the tree. Outer brackets belong to the constructs around
/// the cursor, and the code after the cursor may close them.
///
/// A statement still being typed has no end either, and a grammar may read
/// the line below as the rest of it (php: `$this->|` above `$x = 1;` is
/// `$this->$x`), which leaves the sentinel an ERROR. With no bracket to
/// close, the retry ends the statement there, and is kept when the sentinel
/// is no longer thrown out. Where closing the bracket leaves its list right
/// in an ERROR, the statement is ended there too. Never more than three
/// parses per request.
pub fn sentinel_parse<'w>(
    parser: &mut Parser,
    cfg: &crate::build::query_extract::LangPack,
    src: &'w str,
    written: &'w Tree,
    cursor: usize,
) -> Option<SentinelParse<'w>> {
    if cursor_in_skip(written, src, cursor, cfg) {
        return None;
    }
    let (patched, tree) = reparse_with(parser, src, written, cursor, SENTINEL)?;
    let plain = SentinelParse { written, src, cursor, patched, tree, closed_open: false, finished: Default::default() };
    if !plain.tree.root_node().has_error() {
        return Some(plain);
    }
    let Some(rec) = crate::build::query_extract::recovery(&written.language(), cfg).filter(|r| !r.is_empty()) else {
        return Some(plain);
    };
    let Some(open) = unclosed_open(&plain.tree, cursor, rec) else {
        let Some(end) = rec.end().filter(|_| thrown_out(&plain.tree, cursor)) else { return Some(plain) };
        crate::util::ghost_stats::count("cursor.recovery.retry");
        return match reparse_with(parser, src, written, cursor, &format!("{SENTINEL}{end}")) {
            Some((patched, tree)) if !thrown_out(&tree, cursor) => {
                Some(SentinelParse { written, src, cursor, patched, tree, closed_open: false, finished: Default::default() })
            }
            _ => {
                crate::util::ghost_stats::count("cursor.recovery.rejected");
                Some(plain)
            }
        };
    };
    let Some((close, close_text)) = rec.closer_of(open.kind) else { return Some(plain) };
    // The space keeps a closer from fusing with the sentinel into one word.
    let insert = format!("{SENTINEL} {close_text}");
    crate::util::ghost_stats::count("cursor.recovery.retry");
    let Some((patched, tree)) = reparse_with(parser, src, written, cursor, &insert) else { return Some(plain) };
    let at = cursor + SENTINEL.len() + 1;
    let closed = |patched, tree| SentinelParse { written, src, cursor, patched, tree, closed_open: true, finished: Default::default() };
    match pair_held(&tree, open.at, open.kind, at, close) {
        Some(Held::Whole) => return Some(closed(patched, tree)),
        Some(Held::Loose) => {
            // The statement has no end either, and the line below broke it.
            let ended = rec.end().and_then(|end| {
                crate::util::ghost_stats::count("cursor.recovery.retry");
                let (patched, tree) = reparse_with(parser, src, written, cursor, &format!("{insert}{end}"))?;
                (pair_held(&tree, open.at, open.kind, at, close) == Some(Held::Whole)).then_some((patched, tree))
            });
            let (patched, tree) = ended.unwrap_or((patched, tree));
            return Some(closed(patched, tree));
        }
        None => {}
    }
    crate::util::ghost_stats::count("cursor.recovery.rejected");
    Some(plain)
}

/// Reparse `src` with `insert` spliced at `cursor`, reusing `old`: the
/// splice is a pure insertion on one row, so the edit is exact and only the
/// damaged region reparses. Every byte before `cursor` keeps its offset.
pub(crate) fn reparse_with(parser: &mut Parser, src: &str, old: &Tree, cursor: usize, insert: &str) -> Option<(String, Tree)> {
    let mut patched = String::with_capacity(src.len() + insert.len());
    patched.push_str(&src[..cursor]);
    patched.push_str(insert);
    patched.push_str(&src[cursor..]);
    let mut edited = old.clone();
    let pos = byte_to_point(src, cursor);
    edited.edit(&InputEdit {
        start_byte: cursor,
        old_end_byte: cursor,
        new_end_byte: cursor + insert.len(),
        start_position: pos,
        old_end_position: pos,
        new_end_position: Point::new(pos.row, pos.column + insert.len()),
    });
    let tree = parser.parse(&patched, Some(&edited))?;
    Some((patched, tree))
}

/// An open bracket token: where it starts and its kind.
#[derive(Clone, Copy)]
struct OpenToken {
    at: usize,
    kind: u16,
}

/// The innermost declared open bracket before `cursor` that the plain
/// sentinel parse leaves without a real closer, or `None` when the
/// innermost one is closed (the cursor is inside a construct that parsed,
/// whatever the rest of the file did).
///
/// One descent from the root to the sentinel, then each node on that path
/// read from the inside out: its children before the cursor, right to
/// left, popping a bracket per closer. A child that parsed whole is
/// balanced by the grammar and skipped; one holding an error is read too,
/// since an ERROR keeps the tokens it could not place.
fn unclosed_open(tree: &Tree, cursor: usize, rec: &crate::build::query_extract::Recovery) -> Option<OpenToken> {
    let path = path_to(tree.root_node(), cursor, cursor + SENTINEL.len());
    let mut pending = 0usize;
    for (depth, anc) in path.iter().enumerate().rev() {
        let mut w = anc.walk();
        let mut todo: Vec<Node> = anc.children(&mut w).filter(|c| c.end_byte() <= cursor).collect();
        while let Some(n) = todo.pop() {
            if n.child_count() > 0 {
                if n.has_error() {
                    let mut w = n.walk();
                    todo.extend(n.children(&mut w));
                }
                continue;
            }
            if n.is_named() || n.is_missing() {
                continue;
            }
            let kind = n.kind_id();
            if rec.is_close(kind) {
                pending += 1;
            } else if rec.is_open(kind) {
                if pending > 0 {
                    pending -= 1;
                    continue;
                }
                let open = OpenToken { at: n.start_byte(), kind };
                // Its closer, if the plain parse gave it one, is a sibling
                // after the cursor that the grammar did not invent; a
                // bracket an ERROR holds has none.
                let holder = holder_of(&path[..=depth], n.start_byte());
                let (close, _) = rec.closer_of(kind)?;
                let closed = holder.is_some_and(|h| {
                    let mut w = h.walk();
                    let found = !h.is_error()
                        && h.children(&mut w).any(|c| c.start_byte() >= cursor && !c.is_missing() && c.kind_id() == close);
                    found
                });
                return (!closed).then_some(open);
            }
        }
    }
    None
}

/// Whether the parser had no place for the sentinel: its token sits right
/// in an ERROR.
fn thrown_out(tree: &Tree, cursor: usize) -> bool {
    path_to(tree.root_node(), cursor, cursor + SENTINEL.len()).iter().rev().nth(1).is_some_and(|n| n.is_error())
}

/// The nodes from `root` down to the smallest one covering `start..end`.
fn path_to(root: Node<'_>, start: usize, end: usize) -> Vec<Node<'_>> {
    let mut path = vec![root];
    loop {
        let node = *path.last().expect("the path starts at the root");
        let mut w = node.walk();
        let next = node.children(&mut w).find(|c| c.start_byte() <= start && c.end_byte() >= end);
        match next {
            Some(c) => path.push(c),
            None => return path,
        }
    }
}

/// The node that holds the leaf starting at `at` as a direct child: the
/// deepest one on the descent from `path`'s innermost node toward `at`.
fn holder_of<'t>(path: &[Node<'t>], at: usize) -> Option<Node<'t>> {
    let mut node = *path.last()?;
    loop {
        let mut w = node.walk();
        let child = node.children(&mut w).find(|c| c.start_byte() <= at && at < c.end_byte().max(c.start_byte() + 1))?;
        if child.child_count() == 0 {
            return (child.start_byte() == at).then_some(node);
        }
        node = child;
    }
}

/// How the brackets a retry paired are held.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    /// By a list its own construct holds.
    Whole,
    /// By a list right in an ERROR: the construct it belongs to was lost
    /// (php's `$x = new Cart(1, |` above another statement).
    Loose,
}

/// The retry did what it meant to: the open bracket at `open_at` and the
/// closer spliced at `close_at` are children of one node that parsed, the
/// closer real, not one the grammar invented. Nodes above the holder may
/// be ERRORs (`f(a, g(|` closes `g`'s call inside a statement that stays
/// broken). A descent from the root toward the pair, so no step climbs.
fn pair_held(tree: &Tree, open_at: usize, open: u16, close_at: usize, close: u16) -> Option<Held> {
    let mut node = tree.root_node();
    let mut loose = false;
    loop {
        let mut w = node.walk();
        let kids: Vec<Node> = node.children(&mut w).collect();
        let leaf = |at: usize, kind: u16| {
            kids.iter().any(|c| c.child_count() == 0 && c.start_byte() == at && c.kind_id() == kind && !c.is_missing())
        };
        if leaf(open_at, open) && leaf(close_at, close) {
            // An ERROR around the holder is the rest of the statement, still
            // half-typed; only the holder itself must have parsed.
            return (!node.is_error()).then_some(if loose { Held::Loose } else { Held::Whole });
        }
        loose = node.is_error();
        node = kids.into_iter().find(|c| c.start_byte() <= open_at && c.end_byte() > close_at)?;
    }
}

/// The identity being typed at the cursor, where the document spells one a
/// dependency map places: `use Vendor\Pa|`, `new \Vend|`, `import os.pa|`.
/// The sentinel completes the token, so the half-typed spelling parses into
/// the capture it will be (`CursorDocument::identity_prefix_at`).
pub fn identity_prefix(sp: &SentinelParse<'_>, cfg: &crate::build::query_extract::LangPack) -> Option<String> {
    crate::build::query_extract::CursorDocument::new(&sp.tree, sp.patched.as_bytes(), cfg)?.identity_prefix_at(sp.cursor, cfg)
}

/// A name being typed that another file may declare.
#[derive(Debug, Clone, PartialEq)]
pub struct NameSite {
    /// What is written of it up to the cursor, qualifier and all.
    pub written: String,
    /// The tables its place looks it up in.
    pub tables: &'static [crate::model::file_analysis::NameTable],
    /// Where an import of it would go.
    pub import: Option<crate::build::import_site::ImportSite>,
}

/// The name typed at the cursor, in a language that says how to import one
/// (`LangPack::imports_source`). It is read in the finished buffer; where
/// the import goes lies before the cursor, so it is the same in the written
/// one.
pub fn name_site(sp: &SentinelParse<'_>, cfg: &crate::build::query_extract::LangPack) -> Option<NameSite> {
    if cfg.imports_source.is_empty() {
        return None;
    }
    use crate::build::import_site::{import_site, unfinished_name};
    let root = sp.tree.root_node();
    let (written, tables) = crate::build::query_extract::CursorDocument::new(&sp.tree, sp.patched.as_bytes(), cfg)?
        .name_at(sp.cursor)
        .or_else(|| unfinished_name(root, &sp.patched, cfg.imports_source, sp.cursor))?;
    let import = import_site(root, &sp.patched, cfg.imports_source, sp.cursor);
    Some(NameSite { written, tables, import })
}

/// The call argument being written at the cursor as a bare word, where a
/// label may go (`CursorDocument::label_site_at`): `f(ti|`, `f(a: 1, |`.
pub fn label_site(
    sp: &SentinelParse<'_>,
    cfg: &crate::build::query_extract::LangPack,
) -> Option<crate::build::query_extract::LabelSite> {
    let bytes = sp.src.as_bytes();
    let mut word_start = sp.cursor.min(bytes.len());
    while word_start > 0 && (bytes[word_start - 1].is_ascii_alphanumeric() || bytes[word_start - 1] == b'_') {
        word_start -= 1;
    }
    crate::build::query_extract::CursorDocument::new(&sp.tree, sp.patched.as_bytes(), cfg)?
        .label_site_at(sp.cursor, word_start)
}

/// The labels a call may still pass where the cursor writes one of its
/// arguments as a bare word (`label_site`), `None` where it writes no
/// argument. Empty when the callee takes no label or none resolves.
///
/// The callee is read through the one call → callee binding every
/// named-argument consumer shares (`FileAnalysis::callee_at`), on the
/// written buffer's analysis. A call the user has not closed (`f(a, |`)
/// often leaves no call there, or one that swallowed the rest of the file
/// and the declaration with it; then, where the written buffer failed to
/// close or parse the call, the finished buffer's analysis answers: the
/// same document over the same callee bytes. The labels are resolved against
/// the analysis that named the callee, since its symbol lives there.
pub fn call_labels(
    sp: &SentinelParse<'_>,
    cfg: &crate::build::query_extract::LangPack,
    analysis: &FileAnalysis,
    module_index: Option<&dyn CrossFileLookup>,
    completed: &dyn Fn(&str) -> FileAnalysis,
    doc: Option<&DocCursor>,
) -> Option<Vec<crate::model::file_analysis::CompletionCandidate>> {
    let site = label_site(sp, cfg)?;
    let _session = crate::model::witnesses::ResolutionSession::enter(module_index);
    // An answer is one that found the callee's declaration, or labels
    // without one: a call by name alone may be the written buffer's
    // misreading, the declaration swallowed by the unclosed call.
    let on = |fa: &FileAnalysis| {
        let callee = fa.callee_at(site.callee.start, module_index)?;
        let labels = callee.labels(fa, module_index);
        (callee.at.is_some() || !labels.is_empty()).then_some((callee, labels))
    };
    let answer = on_callee(sp, site.callee, analysis, completed, doc, |h| &h.callee, &on);
    Some(
        answer
            .map(|(callee, labels)| FileAnalysis::complete_call_labels(&callee, &labels, &site.used, &site.written))
            .unwrap_or_default(),
    )
}

/// What `on` reads of the callee at `callee`: off the document's analysis,
/// else, where the written buffer failed to state the call, off the finished
/// buffer's, whose answer is held for the next keystroke.
fn on_callee<T: Clone>(
    sp: &SentinelParse<'_>,
    callee: Span,
    analysis: &FileAnalysis,
    completed: &dyn Fn(&str) -> FileAnalysis,
    doc: Option<&DocCursor>,
    held: fn(&HeldAnswers) -> &HeldAnswer<Option<T>>,
    on: &dyn Fn(&FileAnalysis) -> Option<T>,
) -> Option<T> {
    on(analysis).or_else(|| {
        if !sp.closed_open && !sp.unread(point_to_byte(sp.src, callee.start), sp.cursor, doc) {
            return None;
        }
        let (head, tail) = sp.around(point_to_byte(sp.src, callee.end));
        let before = doc.and_then(|d| Some((held(&d.held).get(head, tail)?, d.analysis_behind)));
        if let Some((answer, _)) = before.filter(|(answer, behind)| answer.is_some() || *behind) {
            crate::util::ghost_stats::count("cursor.held_callee.hit");
            return answer;
        }
        let answer = on(sp.finished(completed));
        if let Some(d) = doc.filter(|d| answer.is_some() || d.analysis_behind) {
            held(&d.held).hold(head, tail, &answer);
        }
        answer
    })
}

/// The call a cursor writes an argument of, and what each callable it may
/// run takes.
pub struct CallAt {
    pub callee: Span,
    pub argument: crate::build::query_extract::ArgumentAt,
    pub signatures: Vec<SignatureInfo>,
}

/// The call around the cursor. The finished buffer states it, as it closes
/// what the user has not; where the sentinel broke the arguments (`f(1|)`)
/// or may not be spliced (`f("a|")`), the written buffer does.
pub fn call_at(
    parser: &mut Parser,
    cfg: &crate::build::query_extract::LangPack,
    src: &str,
    written: &Tree,
    cursor: usize,
    analysis: &FileAnalysis,
    module_index: Option<&dyn CrossFileLookup>,
    completed: &dyn Fn(&str) -> FileAnalysis,
    doc: Option<&DocCursor>,
) -> Option<CallAt> {
    let sp = sentinel_parse(parser, cfg, src, written, cursor);
    let finished = sp.as_ref().and_then(|sp| CursorDocument::new(&sp.tree, sp.patched.as_bytes(), cfg));
    let as_written = CursorDocument::new(written, src.as_bytes(), cfg)?;
    let read = |d: &CursorDocument, whole: bool| {
        let site = d.call_around(cursor).filter(|s| s.parsed() || !whole)?;
        Some((site.callee_span(), site.callee_bytes(), d.argument_at(&site, cursor)))
    };
    let (callee, name, argument) = finished
        .as_ref()
        .and_then(|d| read(d, true))
        .or_else(|| read(&as_written, true))
        .or_else(|| finished.as_ref().and_then(|d| read(d, false)))?;
    let name = src.get(name)?;
    let _session = crate::model::witnesses::ResolutionSession::enter(module_index);
    let on = |fa: &FileAnalysis| Some(fa.signatures_at(callee.start, name, module_index)).filter(|s| !s.is_empty());
    let signatures = match &sp {
        Some(sp) => on_callee(sp, callee, analysis, completed, doc, |h| &h.signatures, &on),
        None => on(analysis),
    };
    Some(CallAt { callee, argument, signatures: signatures? })
}

/// What a cursor question asks an open document besides its text, tree and
/// analysis.
#[derive(Clone, Default)]
pub struct DocCursor {
    /// The analysis is of the text before the last edit: a language that
    /// debounces its rebuild has the new text and tree first.
    pub analysis_behind: bool,
    held: std::sync::Arc<HeldAnswers>,
}

/// The answers an open document last took from a finished buffer, held
/// across keystrokes as the document holds its stable outline: analyzing the
/// finished buffer costs a whole-file analysis, and typing the member or the
/// argument changes neither what the receiver is nor what the callee names.
/// A question nothing answers (`None`) is held only while the analysis is
/// behind, so it costs one analysis and not one per keystroke until the
/// rebuild lands.
#[derive(Default)]
struct HeldAnswers {
    /// The callee of an unclosed call, with its labels. Only the argument
    /// being typed moves, which `complete_call_labels` re-reads each time
    /// (the labels already used, the one being written).
    callee: HeldAnswer<Option<(crate::model::file_analysis::Callee, Vec<String>)>>,
    /// The callee of an unclosed call, with what it takes.
    signatures: HeldAnswer<Option<Vec<SignatureInfo>>>,
    /// The member access whose receiver the analysis was behind on. Only the
    /// receiver's type is read back: the rest follows the member being typed.
    member: HeldAnswer<MemberCompletionCtx>,
}

/// One answer and the text it was read from (`SentinelParse::around`): it
/// holds while both are as they were. An answer of the document's own
/// analysis is never held; it is cheap and always tried first, so the index
/// landing still answers through it.
struct HeldAnswer<T>(std::sync::Mutex<Option<(String, String, T)>>);

impl<T> Default for HeldAnswer<T> {
    fn default() -> Self {
        HeldAnswer(Default::default())
    }
}

impl<T: Clone> HeldAnswer<T> {
    fn get(&self, head: &str, tail: &str) -> Option<T> {
        let held = self.0.lock().ok()?;
        held.as_ref().filter(|(h, t, _)| h == head && t == tail).map(|(_, _, answer)| answer.clone())
    }

    fn hold(&self, head: &str, tail: &str, answer: &T) {
        if let Ok(mut held) = self.0.lock() {
            *held = Some((head.to_owned(), tail.to_owned(), answer.clone()));
        }
    }
}

/// The completion context at a dangling member access: the receiver's type
/// (for listing members) plus, when the typed operator disagrees with the
/// receiver's pointer depth, the single-level `.`↔`->` fix to swap it. One
/// reparse serves both — completion pays it once per keystroke.
///
/// `op_fix = Some((span, text))` means "replace the operator token at `span`
/// with `text`". `None` when the operator is already correct, the receiver
/// isn't a simple variable, or the depth is DEEP (`Box**` → `(*pp)->`, an
/// expression wrap we don't auto-apply — members still complete, show-only).
#[derive(Clone)]
pub struct MemberCompletionCtx {
    pub receiver_type: Option<InferredType>,
    pub op_fix: Option<(Span, String)>,
    /// The operator actually typed (`.` vs `->`), regardless of whether
    /// `op_fix` corrects it. `Slot::Member.op`'s pack-side answer
    /// (`docs/adr/cursor-slots.md`).
    pub op: crate::model::file_analysis::MemberOp,
    /// What the operator reaches, which completion offers (`None`: every
    /// namespace).
    pub offers: Option<MemberReach>,
    /// Words the operator may be followed by that name no member.
    pub words: Vec<String>,
    /// What an accepted item replaces: the member as written, from its
    /// start (a typed sigil included) to the cursor.
    pub replace: Span,
}

///
/// The receiver types on `analysis`, the document's own. Where that leaves
/// it untyped and never read the access (`Foo::` at the end of a block is an
/// ERROR, so no pattern stated what `Foo` is; `$this->` typed a moment ago
/// is not in an analysis the edit left behind), it types on `completed`'s
/// analysis of the buffer the sentinel finished: the same document over the
/// same receiver bytes. A site the analysis did read was matched there
/// already, so the finished buffer can say nothing more about it and is
/// never analyzed.
pub fn member_completion_ctx(
    sp: &SentinelParse<'_>,
    cfg: &crate::build::query_extract::LangPack,
    analysis: &FileAnalysis,
    module_index: Option<&dyn CrossFileLookup>,
    completed: &dyn Fn(&str) -> FileAnalysis,
    open: Option<&DocCursor>,
) -> Option<MemberCompletionCtx> {
    let SentinelParse { src, cursor, ref patched, ref tree, .. } = *sp;
    let doc = CursorDocument::new(tree, patched.as_bytes(), cfg)?;
    let site = doc.member_named_at(cursor)?;
    // Downstream projects `class_name()` without an index, so the
    // exact-spelling-vs-primary dispatch call (a spec class exists for
    // `formatter<int>`) is made HERE, while the index is in hand.
    let site_end = site.op.map_or(site.recv.end_byte(), |op| op.end_byte());
    let mut receiver_type = resolve_node_type(site.recv, &doc, cfg, &patched, analysis, module_index);
    let finished = receiver_type.is_none() && sp.unread(site.recv.start_byte(), site_end, open);
    let (head, tail) = sp.around(site_end);
    let held = open.filter(|d| finished && d.analysis_behind).map(|d| &d.held.member);
    let before = held.and_then(|h| h.get(head, tail));
    let hold = held.filter(|_| before.is_none());
    if let Some(before) = before {
        receiver_type = before.receiver_type;
    } else if finished {
        receiver_type = resolve_node_type(site.recv, &doc, cfg, &patched, sp.finished(completed), module_index);
    }
    let receiver_type = receiver_type.map(|t| analysis.named_by_dispatch(t, module_index));
    let facts = doc.facts(&site);
    let op_fix = site.op.and_then(|op| operator_fix(op, site.recv, facts.op?, &patched, analysis, cfg));
    // The written member starts before the cursor, where the two buffers agree.
    let replace = Span {
        start: facts.spelled.map_or(site.name.start_position(), |s| s.start),
        end: byte_to_point(src, cursor),
    };
    let ctx = MemberCompletionCtx {
        receiver_type,
        op_fix,
        op: facts.op.unwrap_or(MemberOp::Dot),
        offers: facts.offers,
        words: facts.words,
        replace,
    };
    if let Some(h) = hold {
        h.hold(head, tail, &ctx);
    }
    Some(ctx)
}

/// Whether the bytes `start..end` of `written` sit in, or overlap, a span
/// the parser could not read (an ERROR node): the parser's own verdict on
/// the site, whatever kinds surround it. One descent from the root toward
/// the site, so no step climbs.
fn parsed_as_error(written: &Tree, start: usize, end: usize) -> bool {
    let mut node = written.root_node();
    loop {
        if node.is_error() {
            return true;
        }
        let mut cur = node.walk();
        let mut covering = None;
        for c in node.children(&mut cur).filter(|c| c.start_byte() < end && c.end_byte() > start) {
            if c.is_error() {
                return true;
            }
            if c.start_byte() <= start && c.end_byte() >= end {
                covering = Some(c);
            }
        }
        match covering {
            Some(c) => node = c,
            None => return false,
        }
    }
}

/// The domain-comparison completion context: the cursor sits after an
/// equality operator (`o->op_type == |`) whose OTHER operand is a
/// domain-typed field. Returns the field's DOMAIN as `ClassName(enum)` so
/// completion ranks that enum's members first (`docs/adr/cursor-slots.md`
/// — `Slot::expected_type`'s reserved comparison semantics). `None` when
/// the cursor isn't at such a comparison, the field operand doesn't
/// resolve, or the field carries no recovered domain.
///
/// Shares the member probe's splice/reparse: the sentinel completes the
/// dangling value operand, so the comparison becomes syntactically whole
/// and the field slot (which lies entirely before the cursor) types
/// exactly as it does in finished source.
pub fn domain_compare_ctx(
    sp: &SentinelParse<'_>,
    cfg: &crate::build::query_extract::LangPack,
    analysis: &FileAnalysis,
    module_index: Option<&dyn CrossFileLookup>,
) -> Option<InferredType> {
    if cfg.domain_compare_kinds.is_empty() || cfg.domain_compare_ops.is_empty() {
        return None;
    }
    let SentinelParse { cursor, ref patched, ref tree, .. } = *sp;
    let node = find_sentinel(tree.root_node(), patched, cursor)?;
    let cmp = climb_to_domain_compare(node, cfg, &patched)?;
    let doc = CursorDocument::new(&tree, patched.as_bytes(), cfg)?;
    let slot = domain_slot_operand(cmp, &doc, cursor)?;
    // The field slot is `recv OP field` — recover the receiver's class and
    // the field name, then ask usage what enum this field is used AS.
    let base_ty = resolve_node_type(slot.recv, &doc, cfg, &patched, analysis, module_index)?;
    let field_name = slot.name.utf8_text(patched.as_bytes()).ok()?;
    let dom = base_ty.class_names().find_map(|class| analysis.field_domain(class, field_name, module_index))?;
    Some(object_of(dom.domain))
}

/// Climb from the sentinel to the enclosing equality comparison — a
/// `domain_compare_kinds` node whose operator is one of the pack's
/// `domain_compare_ops`. The operator gate keeps `<`/`+`/arithmetic
/// binaries from opening the slot.
fn climb_to_domain_compare<'a>(
    node: Node<'a>,
    cfg: &crate::build::query_extract::LangPack,
    patched: &str,
) -> Option<Node<'a>> {
    let mut n = node;
    for _ in 0..6 {
        let parent = n.parent()?;
        if cfg.domain_compare_kinds.contains(&parent.kind())
            && comparison_uses_domain_op(parent, cfg, patched)
        {
            return Some(parent);
        }
        n = parent;
    }
    None
}

/// True when the comparison's operator token is a domain-comparison
/// operator. The operator is an anonymous child between the operands.
fn comparison_uses_domain_op(
    cmp: Node,
    cfg: &crate::build::query_extract::LangPack,
    patched: &str,
) -> bool {
    (0..cmp.child_count()).filter_map(|i| cmp.child(i)).any(|ch| {
        !ch.is_named()
            && ch
                .utf8_text(patched.as_bytes())
                .map(|t| cfg.domain_compare_ops.contains(&t))
                .unwrap_or(false)
    })
}

/// The comparison operand that is a member access (`o->op_type`) — the
/// domain-typed field slot, as opposed to the value operand holding the
/// spliced sentinel. The cursor-containment guard is belt-and-suspenders:
/// the value operand parses as a bare identifier, never a member access.
fn domain_slot_operand<'t>(
    cmp: Node<'t>,
    doc: &CursorDocument<'t, '_>,
    cursor: usize,
) -> Option<MemberSite<'t>> {
    (0..cmp.named_child_count())
        .filter_map(|i| cmp.named_child(i as u32))
        .filter(|n| !(n.start_byte() <= cursor && cursor < n.end_byte()))
        .find_map(|n| doc.member_at(n).filter(|s| s.mode == MemberMode::Value))
}

/// The operator correction for a member access whose receiver is a simple
/// variable. Drives entirely off the receiver's `deref_stack` (rule #10):
/// the depth picks the expected operator, and we offer the swap only when
/// it differs from what was typed AND a single token expresses it.
fn operator_fix(
    op: Node,
    receiver: Node,
    typed: MemberOp,
    patched: &str,
    analysis: &FileAnalysis,
    cfg: &crate::build::query_extract::LangPack,
) -> Option<(Span, String)> {
    if !cfg.simple_var_kinds.contains(&receiver.kind()) {
        return None; // only simple-variable receivers carry a resolvable stack
    }
    let name = receiver.utf8_text(patched.as_bytes()).ok()?;
    let stack = analysis.var_deref_stack_at(name, receiver.start_position())?;
    let expected = expected_member_op(stack)?; // None = DEEP → show-only
    if typed == expected {
        return None; // already correct
    }
    let span = Span { start: op.start_position(), end: op.end_position() };
    Some((span, expected.as_str().to_string()))
}

/// Type a receiver node. A member access the document states (a read or a
/// call) is its member on its receiver — recurse the receiver, look the
/// member up on its class; anything else (an identifier, a plain call)
/// resolves by its exact span through the bag (`expr_type_whole`).
fn resolve_node_type<'t>(
    node: Node<'t>,
    doc: &CursorDocument<'t, '_>,
    cfg: &crate::build::query_extract::LangPack,
    src: &str,
    analysis: &FileAnalysis,
    module_index: Option<&dyn CrossFileLookup>,
) -> Option<InferredType> {
    // `recv.field` / `recv.method(...)` — the member's value on the receiver.
    // A read asks the namespaces its site searches (`field_value_type`); a
    // call, or a read no stored member answers (python's `@property`), takes
    // the kind-less ladder (`member_value_type`: receiver-threaded method
    // return, then the field's declared type). The receiver's full value
    // threads through so a param-shaped return (`T get()`) substitutes the
    // instance's args.
    if let Some(site) = doc.member_at(node) {
        let base_ty = resolve_node_type(site.recv, doc, cfg, src, analysis, module_index)?;
        let name = site.name.utf8_text(src.as_bytes()).ok()?;
        let read = (site.mode == MemberMode::Value)
            .then(|| {
                let want = MemberKind { mode: MemberMode::Value, spaces: doc.facts(&site).spaces };
                analysis.field_value_type(&base_ty, name, module_index, want)
            })
            .flatten();
        return read.or_else(|| analysis.member_value_type(&base_ty, name, module_index, ArgCount::NoCall));
    }
    // Transparent wrappers — `(expr)`, `*p`, `&obj` — denote the same class
    // as their operand (pointer-/reference-ness dropped). Peel and recurse so
    // `(*p).m` / `(&o)->m` reach the members `p->m` does.
    if cfg.recv_peel.contains(&node.kind()) {
        return resolve_node_type(node.named_child(0)?, doc, cfg, src, analysis, module_index);
    }
    // Implicit-`this` member receiver: a bare identifier (`iter_->`, `mem_->`,
    // `options_.`) with NO local declaration IS `this->name` where the
    // document says the body elides the receiver. Resolve it on the
    // enclosing class — `member_value_type` runs the SAME dispatch ladder +
    // cross-file field lookup member access uses, so a field declared in the
    // class's header (an out-of-line method body reads it cross-file) resolves
    // exactly like a same-file one. Taken AHEAD of the span/bag path on
    // purpose: a member reassignment (`prog_ = f(...*2/3)`) leaves phantom
    // "local" flow witnesses on the name (here typing it `Numeric` off a buried
    // literal) that would otherwise shadow the true member type. A genuine
    // local/param keeps its flow-narrowed value (it has a Variable symbol, so
    // this branch is skipped). A body whose language spells the receiver
    // (Python, R) has no eliding scope, so no class answers.
    if cfg.simple_var_kinds.contains(&node.kind()) {
        if let Ok(name) = node.utf8_text(src.as_bytes()) {
            if !analysis.has_local_variable_at(name, node.start_position()) {
                if let Some(t) =
                    analysis.implicit_receiver_class_at(node.start_position()).and_then(|class| {
                        analysis.member_value_type(
                            &object_of(class),
                            name,
                            module_index,
                            ArgCount::NoCall)
                    })
                {
                    return Some(t);
                }
            }
        }
    }
    let span = Span { start: node.start_position(), end: node.end_position() };
    analysis.expr_type_whole(span, module_index)
}

pub(crate) fn byte_to_point(src: &str, byte: usize) -> Point {
    let mut row = 0;
    let mut col = 0;
    for (i, ch) in src.char_indices() {
        if i >= byte {
            break;
        }
        if ch == '\n' {
            row += 1;
            col = 0;
        } else {
            col += ch.len_utf8();
        }
    }
    Point::new(row, col)
}

#[cfg(test)]
#[path = "cursor_sentinel_tests.rs"]
mod tests;
