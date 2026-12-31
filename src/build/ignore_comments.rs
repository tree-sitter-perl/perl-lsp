//! Reads `perl-lsp: ignore(check-name) reason` comments: what each names, and
//! which text it is written on (`docs/adr/ignore-comments.md`).
//!
//! One reader for every language. What it needs of a grammar is the
//! language's `comments.scm`:
//!
//!   @comment     a comment
//!   @body        what holds statements: a block, a class's members
//!   @value       a `@body` that is part of an expression after all
//!   @statement   a statement where it stands outside a body, as after a
//!                `case X:`; a body's own children need no capture
//!   @preamble    what may stand above the first statement
//!
//! and `(#set! line_comment "...")`, what starts a comment that runs to the
//! end of its line.
//!
//! The rest is read off the tree the same way everywhere: a node with commas
//! between its children is a list, and what stands between two commas is an
//! item.

use crate::build::query_run::{each_match, From};
use crate::cst::node_to_span;
use crate::model::file_analysis::{IgnoreComment, IgnoreCover, IgnoredName, Span};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Mutex, OnceLock};
use tree_sitter::{Language, Node, Point, Query};

pub const MARKER: &str = "perl-lsp:";

/// A file's ignores, in source order. A file that never says `perl-lsp:`
/// runs no query.
pub fn ignore_comments(root: Node, source: &[u8], document: &'static str) -> Vec<IgnoreComment> {
    if !holds(source, MARKER.as_bytes()) {
        return Vec::new();
    }
    let roles = Roles::read(root, source, document);
    let first_statement = first_statement(root, &roles);
    let mut out = Vec::new();
    // The statement several comments sit in is cut into its spans once.
    let mut cut: HashMap<usize, Vec<Span>> = HashMap::new();
    each_comment(root, &roles, |comment, path, siblings, at| {
        let Ok(text) = comment.utf8_text(source) else { return };
        let mut spans = None;
        for d in directives(text) {
            let place = |r: &Range<usize>| Span { start: point_in(comment, text, r.start), end: point_in(comment, text, r.end) };
            let covers = match d.form {
                Form::File if first_statement.is_none_or(|s| comment.start_byte() < s) => IgnoreCover::File,
                Form::File => IgnoreCover::FileTooLate,
                Form::Here => IgnoreCover::Spans(
                    spans.get_or_insert_with(|| Site { roles: &roles, source, path, siblings, at }.covered(&mut cut)).clone(),
                ),
            };
            out.push(IgnoreComment {
                span: place(&d.at),
                comment: node_to_span(comment),
                names: d.names.iter().map(|(name, r)| IgnoredName { name: name.clone(), span: place(r) }).collect(),
                covers,
            });
        }
    });
    out
}

fn holds(source: &[u8], word: &[u8]) -> bool {
    source.windows(word.len()).any(|w| w == word)
}

// ---- the comment's text ----

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Form {
    Here,
    File,
}

#[derive(Debug, PartialEq, Eq)]
struct Directive {
    form: Form,
    at: Range<usize>,
    names: Vec<(String, Range<usize>)>,
}

/// The ignores a comment's text writes. `perl-lsp:` before any other word is
/// prose; an ignore without a closed list of names has none.
fn directives(text: &str) -> Vec<Directive> {
    let mut out = Vec::new();
    for (start, _) in text.match_indices(MARKER) {
        let after = start + MARKER.len();
        let word = after + (text[after..].len() - text[after..].trim_start_matches([' ', '\t']).len());
        let len = text[word..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')).unwrap_or(text.len() - word);
        let form = match &text[word..word + len] {
            "ignore" => Form::Here,
            "ignore-file" => Form::File,
            _ => continue,
        };
        let open = word + len;
        let list = text[open..].strip_prefix('(').and_then(|rest| rest.find([')', '\n']).filter(|&e| rest[e..].starts_with(')')));
        let Some(list) = list else {
            out.push(Directive { form, at: start..open, names: Vec::new() });
            continue;
        };
        let mut names = Vec::new();
        let mut from = open + 1;
        for part in text[from..from + list].split(',') {
            let name = part.trim();
            if !name.is_empty() {
                let begin = from + (part.len() - part.trim_start().len());
                names.push((name.to_string(), begin..begin + name.len()));
            }
            from += part.len() + 1;
        }
        out.push(Directive { form, at: start..open + list + 2, names });
    }
    out
}

/// Where byte `at` of `comment`'s text is in the file.
fn point_in(comment: Node, text: &str, at: usize) -> Point {
    let start = comment.start_position();
    match text[..at].rfind('\n') {
        Some(nl) => Point::new(start.row + text[..at].matches('\n').count(), at - nl - 1),
        None => Point::new(start.row, start.column + at),
    }
}

// ---- the grammar's part ----

/// What the language's document says of each node, by node id.
#[derive(Default)]
struct Roles {
    comments: HashSet<usize>,
    bodies: HashSet<usize>,
    statements: HashSet<usize>,
    preamble: HashSet<usize>,
}

impl Roles {
    fn read(root: Node, source: &[u8], document: &'static str) -> Self {
        let query = compiled(&root.language(), document);
        let mut roles = Roles::default();
        let mut values = HashSet::new();
        each_match(query, root, source, From::Tree, |m| {
            for c in m.captures() {
                let into = match query.capture_names()[c.index as usize] {
                    "comment" => &mut roles.comments,
                    "body" => &mut roles.bodies,
                    "value" => &mut values,
                    "statement" => &mut roles.statements,
                    "preamble" => &mut roles.preamble,
                    other => unreachable!("`compile` admits no @{other}"),
                };
                into.insert(c.node.id());
            }
        });
        roles.bodies.retain(|n| !values.contains(n));
        roles.bodies.insert(root.id());
        roles
    }

    fn is_body(&self, n: Node) -> bool {
        self.bodies.contains(&n.id())
    }

    fn is_statement(&self, n: Node, parent: Node) -> bool {
        n.is_named() && !self.skipped(n) && !self.is_body(n) && (self.is_body(parent) || self.statements.contains(&n.id()))
    }

    /// A comment, POD, a here-document's text: it stands between nodes and is
    /// none of them.
    fn skipped(&self, n: Node) -> bool {
        n.is_extra() || self.comments.contains(&n.id())
    }
}

/// `document` compiled against `language`, once per process.
fn compiled(language: &Language, document: &'static str) -> &'static Query {
    static CACHE: OnceLock<Mutex<HashMap<usize, &'static OnceLock<Query>>>> = OnceLock::new();
    let cell: &'static OnceLock<Query> = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(document.as_ptr() as usize)
        .or_insert_with(|| Box::leak(Box::new(OnceLock::new())));
    // A bundled document is checked by `bundled_comment_documents_compile`.
    cell.get_or_init(|| compile(language, document).unwrap_or_else(|e| panic!("comments.scm: {e}")))
}

fn compile(language: &Language, document: &str) -> Result<Query, String> {
    let query = Query::new(language, document).map_err(|e| e.to_string())?;
    match query.capture_names().iter().find(|n| !["comment", "body", "value", "statement", "preamble"].contains(n)) {
        Some(other) => Err(format!("@{other} is not a capture of this document")),
        None if opener(&query).is_none() => Err("no (#set! line_comment ...)".into()),
        None => Ok(query),
    }
}

// ---- the text a comment is written on ----

fn first_statement(root: Node, roles: &Roles) -> Option<usize> {
    let mut walk = root.walk();
    let first = root.children(&mut walk).find(|c| !roles.skipped(*c) && !roles.preamble.contains(&c.id()));
    first.map(|n| n.start_byte())
}

/// Calls `f` with each comment, in source order: the nodes around it from the
/// root down, its parent's children, and which of them it is. One walk lists
/// each parent's children once, however many of them are comments.
fn each_comment<'t>(root: Node<'t>, roles: &Roles, mut f: impl FnMut(Node<'t>, &[Node<'t>], &[Node<'t>], usize)) {
    let mut path: Vec<Node<'t>> = Vec::new();
    let mut levels: Vec<(Vec<Node<'t>>, usize)> = vec![(vec![root], 0)];
    while let Some((nodes, next)) = levels.last_mut() {
        let Some(&n) = nodes.get(*next) else {
            levels.pop();
            path.pop();
            continue;
        };
        *next += 1;
        if roles.comments.contains(&n.id()) {
            f(n, &path, nodes, *next - 1);
        } else if n.child_count() > 0 {
            path.push(n);
            let mut walk = n.walk();
            let children: Vec<Node<'t>> = n.children(&mut walk).collect();
            levels.push((children, 0));
        }
    }
}

/// One comment's place in the tree.
struct Site<'a, 't> {
    roles: &'a Roles,
    source: &'a [u8],
    /// The nodes around the comment, the root first and its parent last.
    path: &'a [Node<'t>],
    /// The parent's children, the comment among them.
    siblings: &'a [Node<'t>],
    at: usize,
}

impl<'t> Site<'_, 't> {
    fn covered(&self, cut: &mut HashMap<usize, Vec<Span>>) -> Vec<Span> {
        if self.starts_its_line() {
            self.below(cut)
        } else {
            self.beside(cut)
        }
    }

    fn starts_its_line(&self) -> bool {
        let start = self.siblings[self.at].start_byte();
        self.source[..start].iter().rev().take_while(|b| **b != b'\n').all(u8::is_ascii_whitespace)
    }

    fn enclosing(&self) -> Node<'t> {
        self.path[self.path.len() - 1]
    }

    fn is_token(&self, n: Node, text: &[&str]) -> bool {
        !n.is_named() && n.utf8_text(self.source).is_ok_and(|t| text.contains(&t))
    }

    /// A comment with its line to itself: what comes next.
    fn below(&self, cut: &mut HashMap<usize, Vec<Span>>) -> Vec<Span> {
        let parent = self.enclosing();
        let after = &self.siblings[self.at + 1..];
        let Some(next) = after.iter().position(|n| !self.roles.skipped(*n)) else {
            return self.below_the_parent(cut);
        };
        let (after, next) = (&after[next..], after[next]);
        if !next.is_named() {
            // Before an operator, an arrow or an `else`: the rest of what
            // that belongs to. Before a closer, nothing.
            let rest: Vec<Node> = if self.is_token(next, &[")", "]", "}", ";"]) { Vec::new() } else { after.to_vec() };
            return self.outside_bodies(&rest);
        }
        if self.roles.is_statement(next, parent) {
            return self.statement(next, cut);
        }
        if self.roles.is_body(next) {
            // Python hangs a body's first comment ahead of the body.
            return match self.children(next).into_iter().find(|c| c.is_named() && !self.roles.skipped(*c)) {
                Some(first) => self.statement(first, cut),
                None => Vec::new(),
            };
        }
        if self.is_list(self.siblings) {
            return self.outside_bodies(self.item_from(after));
        }
        match self.open_list(next) {
            Some(items) => self.outside_bodies(self.item_from(&items)),
            None => self.outside_bodies(&[next]),
        }
    }

    /// Nothing follows the comment in its parent. A grammar without closing
    /// braces ends a block there although the comment lines up with what
    /// comes after it.
    fn below_the_parent(&self, cut: &mut HashMap<usize, Vec<Span>>) -> Vec<Span> {
        let column = self.siblings[self.at].start_position().column;
        for pair in self.path.windows(2).rev() {
            let (outer, inner) = (pair[0], pair[1]);
            let next = self.children(outer).into_iter().find(|c| c.start_byte() >= inner.end_byte() && c.id() != inner.id() && !self.roles.skipped(*c));
            if let Some(next) = next {
                let meant = next.start_position().column == column && self.roles.is_statement(next, outer);
                return if meant { self.statement(next, cut) } else { Vec::new() };
            }
        }
        Vec::new()
    }

    /// A comment after code on its line: the item it follows, else the
    /// statement it follows or sits in.
    fn beside(&self, cut: &mut HashMap<usize, Vec<Span>>) -> Vec<Span> {
        let (parent, row) = (self.enclosing(), self.siblings[self.at].start_position().row);
        let mut before: Vec<Node> = self.siblings[..self.at].iter().copied().filter(|n| !self.roles.skipped(*n)).collect();
        if before.last().is_some_and(|n| n.end_position().row == row) {
            while before.last().is_some_and(|n| self.is_token(*n, &[";", ","])) {
                before.pop();
            }
            if let Some(&last) = before.last().filter(|n| n.is_named()) {
                if self.roles.is_statement(last, parent) {
                    return self.statement(last, cut);
                }
                if !self.roles.is_body(parent) && self.is_list(self.siblings) {
                    return self.outside_bodies(self.item_to(&before));
                }
                if let Some(mut items) = self.open_list(last) {
                    while items.last().is_some_and(|n| self.roles.skipped(*n) || self.is_token(*n, &[","])) {
                        items.pop();
                    }
                    return self.outside_bodies(self.item_to(&items));
                }
            }
        }
        for pair in self.path.windows(2).rev() {
            if self.roles.is_statement(pair[1], pair[0]) {
                return self.statement(pair[1], cut);
            }
        }
        Vec::new()
    }

    fn children(&self, n: Node<'t>) -> Vec<Node<'t>> {
        let mut walk = n.walk();
        n.children(&mut walk).collect()
    }

    fn is_list(&self, children: &[Node]) -> bool {
        children.iter().any(|c| self.is_token(*c, &[","]))
    }

    /// The children of a list with no brackets of its own, whose first and
    /// last items a comment outside it may stand by.
    fn open_list(&self, n: Node<'t>) -> Option<Vec<Node<'t>>> {
        let children = self.children(n);
        (self.is_list(&children) && children[0].is_named()).then_some(children)
    }

    fn item_from<'n>(&self, nodes: &'n [Node<'t>]) -> &'n [Node<'t>] {
        let end = nodes.iter().position(|n| self.is_token(*n, &[",", ")", "]", "}"])).unwrap_or(nodes.len());
        &nodes[..end]
    }

    fn item_to<'n>(&self, nodes: &'n [Node<'t>]) -> &'n [Node<'t>] {
        let start = nodes.iter().rposition(|n| self.is_token(*n, &[",", "(", "[", "{"])).map_or(0, |c| c + 1);
        &nodes[start..]
    }

    fn statement(&self, n: Node<'t>, cut: &mut HashMap<usize, Vec<Span>>) -> Vec<Span> {
        cut.entry(n.id()).or_insert_with(|| self.outside_bodies(&[n])).clone()
    }

    /// The text of `nodes`, side by side in one parent, without what is a
    /// statement of its own inside them: a body of several lines, or an
    /// unbraced one on a later line.
    fn outside_bodies(&self, nodes: &[Node<'t>]) -> Vec<Span> {
        let is_code = |n: &Node| !self.roles.skipped(*n);
        let (Some(first), Some(last)) = (nodes.iter().position(is_code), nodes.iter().rposition(is_code)) else { return Vec::new() };
        let nodes = &nodes[first..=last];
        let (first, last) = (nodes[0], nodes[nodes.len() - 1]);
        let mut out = Vec::new();
        let mut from = first.start_position();
        let mut stack: Vec<(Node<'t>, usize)> = nodes.iter().rev().map(|n| (*n, n.start_position().row)).collect();
        let whole: HashSet<usize> = nodes.iter().map(|n| n.id()).collect();
        while let Some((n, row)) = stack.pop() {
            let (start, end) = (n.start_position(), n.end_position());
            if !whole.contains(&n.id()) {
                let body = self.roles.is_body(n);
                if body && start.row == end.row {
                    continue;
                }
                if body || (self.roles.statements.contains(&n.id()) && start.row > row) {
                    out.push(Span { start: from, end: start });
                    from = end;
                    continue;
                }
            }
            stack.extend(self.children(n).into_iter().rev().map(|c| (c, row)));
        }
        out.push(Span { start: from, end: last.end_position() });
        out.retain(|s| s.start < s.end);
        out
    }
}

// ---- where a new one goes ----

/// Where an ignore for a finding is written: a line of its own.
#[derive(Debug, PartialEq, Eq)]
pub struct IgnoreLine {
    /// The line it is put above.
    pub row: usize,
    pub indent: String,
    /// What starts a comment that runs to the end of its line.
    pub opener: String,
}

/// The line above the statement that `at` is reported in, over any comment
/// already there: another tool's may speak of "the next line". `None` where
/// no statement around `at` starts its line, as in a template's `<?= f() ?>`.
pub fn line_above(root: Node, source: &[u8], document: &'static str, at: Point) -> Option<IgnoreLine> {
    let roles = Roles::read(root, source, document);
    let lines: Vec<&[u8]> = source.split(|b| *b == b'\n').collect();
    let indent = |n: Node| {
        let p = n.start_position();
        let before = lines.get(p.row)?.get(..p.column)?;
        before.iter().all(u8::is_ascii_whitespace).then(|| String::from_utf8_lossy(before).into_owned())
    };
    let (mut around, mut siblings) = (root, Vec::new());
    let mut found = None;
    loop {
        let mut walk = around.walk();
        siblings.clear();
        siblings.extend(around.children(&mut walk));
        let Some(&next) = siblings.iter().find(|n| n.start_position() <= at && at < n.end_position()) else { break };
        if roles.is_statement(next, around) {
            if let Some(indent) = indent(next) {
                found = Some((next, siblings.clone(), indent));
            }
        }
        around = next;
    }
    let (statement, siblings, indent_of): (Node, Vec<Node>, String) = found?;
    // Around a body, the statement's own ignore would leave `at` out.
    let site = Site { roles: &roles, source, path: &[], siblings: &siblings, at: 0 };
    if !site.outside_bodies(&[statement]).iter().any(|s| s.start <= at && at < s.end) {
        return None;
    }
    let mut row = statement.start_position().row;
    let before = siblings.iter().take_while(|n| n.id() != statement.id()).collect::<Vec<_>>();
    for c in before.into_iter().rev() {
        let first = c.start_position().row;
        // A `#!` line and Python's encoding line are read only from the
        // file's first two lines.
        if !roles.comments.contains(&c.id()) || last_row(*c) + 1 != row || indent(*c).is_none() || first < 2 {
            break;
        }
        row = first;
    }
    Some(IgnoreLine { row, indent: indent_of, opener: opener(compiled(&root.language(), document))? })
}

/// The row a comment's text ends on, whether or not its node holds the
/// newline.
fn last_row(n: Node) -> usize {
    let end = n.end_position();
    if end.column == 0 && end.row > n.start_position().row { end.row - 1 } else { end.row }
}

/// The document's `(#set! line_comment "...")`.
fn opener(query: &Query) -> Option<String> {
    (0..query.pattern_count())
        .flat_map(|p| query.property_settings(p))
        .find(|s| &*s.key == "line_comment")
        .and_then(|s| s.value.as_deref().map(str::to_string))
}

#[cfg(test)]
#[path = "ignore_comments_tests.rs"]
mod tests;
