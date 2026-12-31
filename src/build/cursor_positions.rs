//! The positions only a word of the language's own fits: a pragma's import
//! list, a version, a jump's label, a documentation command. Completion asks
//! which one the cursor is in, and what an accepted word replaces there.
//!
//! The positions are a document the language registers, compiled once
//! (`LanguageDriver::cursor_positions`): a query whose captures name them.
//! Nothing here reads the line as text. A position being typed is rarely
//! finished (`use feature 'sig`, a lone `=`), so the query runs over the
//! buffer finished at the cursor: a placeholder goes in, then, where that
//! leaves a delimiter open before it, its closing one and the statement's
//! end. The splice is at the cursor, so everything before it keeps its place
//! (`cursor_sentinel::reparse_with`).
//!
//! One token holds several words the grammar gives no node of their own, the
//! text of a `qw`: there the word is cut out of the token at its blanks.

use tree_sitter::{Language, Node, Parser, Point, Query, Tree};

use crate::build::cursor_sentinel::{byte_to_point, point_to_byte, reparse_with};
use crate::cst::{is_callable_boundary, node_to_span, Field, Kind, KnownText, LiteralShape, NodeExt};
use crate::model::class_names::Called;
use crate::model::file_analysis::{ArgPlace, Span};

/// What stands in for the word being typed: one letter, since `$^W` takes no
/// more, and an upper-case one, which starts no operator.
const WORD: &str = "W";
/// The same inside a version, which a letter would end.
const DIGIT: &str = "0";

/// A capture of the document; its file says what each one marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Import,
    Module,
    Call,
    Item,
    Quoted,
    Words,
    Bare,
    Dash,
    Version,
    Number,
    Half,
    JumpAround,
    JumpBeside,
    Caret,
    /// Read by the document's own predicates only.
    Name,
    Doc,
    Open,
}

impl Mark {
    const ALL: &[(&str, Mark)] = &[
        ("import", Mark::Import),
        ("module", Mark::Module),
        ("call", Mark::Call),
        ("item", Mark::Item),
        ("quoted", Mark::Quoted),
        ("words", Mark::Words),
        ("bare", Mark::Bare),
        ("dash", Mark::Dash),
        ("version", Mark::Version),
        ("number", Mark::Number),
        ("half", Mark::Half),
        ("jump.around", Mark::JumpAround),
        ("jump.beside", Mark::JumpBeside),
        ("caret", Mark::Caret),
        ("name", Mark::Name),
        ("doc", Mark::Doc),
        ("open", Mark::Open),
    ];
}

/// What a language registers, compiled: its query, and what each capture
/// marks, by capture id.
pub struct CursorPositions {
    query: Query,
    marks: Vec<Mark>,
}

/// The position the cursor is in. Spans are the written buffer's.
#[derive(Debug, PartialEq)]
pub enum CursorPosition {
    /// The name of a module being loaded, `prefix` of it before the cursor.
    Module { prefix: String },
    /// A word of what `module` is asked for, `prefix` of it before the cursor,
    /// and the list's first word where that is an earlier one.
    Import { module: String, first: Option<String>, prefix: String, typed: Span, unquoted: bool },
    /// A quoted word a call is handed at `place`, `prefix` of it before the
    /// cursor. Whether the callee takes a word of its own there is asked with
    /// the file's analysis.
    Argument { called: Called, place: ArgPlace, prefix: String, typed: Span },
    /// A version of the language.
    Version { typed: Span },
    /// The label of a jump, and those it reaches, the nearest first.
    Jump { labels: Vec<String> },
    /// A variable with a caret name, `written` of it before the cursor.
    Caret { written: String, typed: Span },
    /// A command of the documentation.
    DocCommand { typed: Span },
}

impl CursorPositions {
    /// Compile the query document `query` against `language`. A capture
    /// outside the vocabulary, one never used, and a predicate the runner
    /// does not evaluate each fail the compile.
    pub fn compile(language: &Language, query: &str) -> Result<Self, String> {
        let compiled = Query::new(language, query).map_err(|e| format!("query: {e}"))?;
        crate::build::query_predicates::check_source(query).map_err(|e| format!("query: {e}"))?;
        crate::build::query_predicates::check(&compiled, language, &[]).map_err(|e| format!("query: {e}"))?;
        let marks = compiled
            .capture_names()
            .iter()
            .map(|name| {
                let known = Mark::ALL.iter().find(|(n, _)| n == name);
                known.map(|(_, mark)| *mark).ok_or_else(|| format!("query: @{name} marks no part of a position"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((unused, _)) = Mark::ALL.iter().find(|(_, mark)| !marks.contains(mark)) {
            return Err(format!("query: @{unused} is captured nowhere"));
        }
        Ok(Self { query: compiled, marks })
    }
}

/// The position at `point` of `src`, whose tree is `written`; `None` where
/// the language marks none. One reparse where the placeholder alone finishes
/// the buffer, two where something is still open, and up to three more behind
/// a version or half a separator.
pub fn cursor_position(
    doc: &CursorPositions,
    parser: &mut Parser,
    src: &str,
    written: &Tree,
    point: Point,
) -> Option<CursorPosition> {
    let line_start = point_to_byte(src, Point::new(point.row, 0));
    // A client may ask past the line's end.
    let line_length = src[line_start..].lines().next().map_or(0, str::len);
    let cursor = line_start + point.column.min(line_length);
    if !src.is_char_boundary(cursor) {
        return None;
    }
    let mut finish = |insert: &str| Finished::new(doc, parser, src, written, cursor, insert);

    let word = finish(WORD)?;
    // What a letter breaks off rather than goes on with.
    if word.breaks_a_number() {
        let version = finish(DIGIT)?.position();
        if version.is_some() {
            return version;
        }
    }
    if let Some(half) = word.half_a_separator() {
        let whole = format!("{half}{WORD}");
        let position = finish(&whole)?.closed(&whole, &mut finish);
        // The statement may run into the next line's.
        let position = position.or_else(|| finish(&format!("{whole};"))?.position());
        if position.is_some() {
            return position;
        }
    }
    word.closed(WORD, &mut finish)
}

/// The buffer finished with `inserted` bytes at `cursor`.
struct Finished<'a> {
    doc: &'a CursorPositions,
    src: &'a str,
    cursor: usize,
    inserted: usize,
    text: String,
    tree: Tree,
}

impl<'a> Finished<'a> {
    fn new(
        doc: &'a CursorPositions,
        parser: &mut Parser,
        src: &'a str,
        written: &Tree,
        cursor: usize,
        insert: &str,
    ) -> Option<Self> {
        let (text, tree) = reparse_with(parser, src, written, cursor, insert)?;
        Some(Self { doc, src, cursor, inserted: insert.len(), text, tree })
    }

    /// The position in this buffer, finished with `insert`, or in the one
    /// `finish` makes with what is still open closed too.
    fn closed(&self, insert: &str, finish: &mut impl FnMut(&str) -> Option<Self>) -> Option<CursorPosition> {
        let position = self.position();
        // An open quote leaves its first word looking like one written bare.
        if position.as_ref().is_some_and(|p| !matches!(p, CursorPosition::Import { unquoted: true, .. })) {
            return position;
        }
        let Some(close) = self.missing_close() else { return position };
        finish(&format!("{insert}{close};"))?.position().or(position)
    }

    /// Every node the document marks that touches `bytes`.
    fn marks(&self, bytes: std::ops::Range<usize>) -> Vec<(Mark, Node<'_>)> {
        let root = self.tree.root_node();
        let syntax = std::cell::OnceCell::new();
        let mut marks = Vec::new();
        let from = crate::build::query_run::From::Bytes(bytes);
        crate::build::query_run::each_match(&self.doc.query, root, self.text.as_bytes(), from, |m| {
            let forest = || syntax.get_or_init(|| crate::cst::SyntaxForest::new(root));
            if crate::build::query_predicates::admits(&self.doc.query, m, forest) {
                marks.extend(m.captures().iter().map(|c| (self.doc.marks[c.index as usize], c.node)));
            }
        });
        marks
    }

    /// Whether the placeholder stands right behind a version, or behind the
    /// dot that goes on with one.
    fn breaks_a_number(&self) -> bool {
        self.marks(self.cursor.saturating_sub(2)..self.cursor + 1)
            .iter()
            .any(|(mark, n)| *mark == Mark::Number && (n.end_byte()..=n.end_byte() + 1).contains(&self.cursor))
    }

    /// The token right before the cursor that is half of a separator, which
    /// the same again makes whole.
    fn half_a_separator(&self) -> Option<&str> {
        let marks = self.marks(self.cursor.saturating_sub(1)..self.cursor);
        let (_, half) = marks.iter().find(|(mark, n)| *mark == Mark::Half && n.end_byte() == self.cursor)?;
        Some(&self.text[half.byte_range()])
    }

    /// What closes the last delimiter left open before the cursor.
    fn missing_close(&self) -> Option<&str> {
        let root = self.tree.root_node();
        if !root.has_error() {
            return None;
        }
        // Whatever is open is open in the outermost statement around, or in
        // the one before, which the grammar may have ended at the delimiter.
        // A buffer read as one error may hold nothing past it.
        let last = || root.child(root.child_count().checked_sub(1)?);
        let around = root.first_child_for_byte(self.cursor).or_else(last)?;
        let from = around.prev_sibling().unwrap_or(around).start_byte();
        let (_, open) = self
            .marks(from..self.cursor)
            .into_iter()
            .filter(|(mark, n)| *mark == Mark::Open && n.end_byte() <= self.cursor)
            .max_by_key(|(_, n)| n.start_byte())?;
        Some(match &self.text[open.byte_range()] {
            "(" => ")",
            "[" => "]",
            "{" => "}",
            "<" => ">",
            same => same,
        })
    }

    fn position(&self) -> Option<CursorPosition> {
        let marks = self.marks(self.cursor.saturating_sub(1)..self.cursor + 1);
        marks.iter().find_map(|&(mark, node)| {
            // `$^W` is whole with its letter: the placeholder falls behind it.
            let end = if mark == Mark::Caret { self.cursor } else { self.cursor + 1 };
            if node.start_byte() > self.cursor || node.end_byte() < end {
                return None;
            }
            Some(match mark {
                Mark::Module => CursorPosition::Module { prefix: self.before(node) },
                // One that interpolates is no word.
                Mark::Quoted if node.named().next().is_none() => self.listed(node, &marks, self.written(node), false)?,
                Mark::Words => self.listed(node, &marks, self.word_in(node), false)?,
                Mark::Bare => {
                    let dash = marks.iter().find(|(m, dash)| *m == Mark::Dash && dash.end_byte() == node.start_byte());
                    let start = dash.map_or(node, |(_, dash)| *dash).start_byte();
                    self.listed(node, &marks, self.span(start, self.written_end(node)), true)?
                }
                Mark::Version => CursorPosition::Version { typed: self.written(node) },
                Mark::JumpAround | Mark::JumpBeside => {
                    let labels = self.labels(node, mark == Mark::JumpBeside);
                    (!labels.is_empty()).then_some(CursorPosition::Jump { labels })?
                }
                Mark::Caret if node.start_byte() < self.cursor => {
                    CursorPosition::Caret { written: self.before(node), typed: self.written(node) }
                }
                Mark::Doc => CursorPosition::DocCommand { typed: self.command_in(node)? },
                _ => return None,
            })
        })
    }

    /// `node`'s text before the cursor.
    fn before(&self, node: Node) -> String {
        self.src[node.start_byte()..self.cursor].to_string()
    }

    /// Where `node` stands in the written buffer.
    fn written(&self, node: Node) -> Span {
        self.span(node.start_byte(), self.written_end(node))
    }

    fn written_end(&self, node: Node) -> usize {
        node.end_byte().saturating_sub(self.inserted).max(self.cursor)
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span { start: byte_to_point(self.src, start), end: byte_to_point(self.src, end) }
    }

    /// The word around the cursor in `node`, a token that blanks part.
    fn word_in(&self, node: Node) -> Span {
        let before = &self.src[node.start_byte()..self.cursor];
        let after = &self.src[self.cursor..self.written_end(node)];
        let typed = before.split(char::is_whitespace).next_back().map_or(0, str::len);
        let rest = after.split(char::is_whitespace).next().map_or(0, str::len);
        self.span(self.cursor - typed, self.cursor + rest)
    }

    /// The command around the cursor in the block of documentation `node`.
    fn command_in(&self, node: Node) -> Option<Span> {
        let block = node.start_byte();
        let command = crate::build::pod::command_at(&self.text[node.byte_range()], self.cursor.checked_sub(block)?)?;
        Some(self.span(block + command.start, block + command.end - self.inserted))
    }

    /// The word at `typed`, in the token `word`, as one of an import list or,
    /// quoted, of a call's arguments; `None` where only code lies around it.
    fn listed(&self, word: Node, marks: &[(Mark, Node)], typed: Span, unquoted: bool) -> Option<CursorPosition> {
        let marked = |mark: Mark, node: Node| marks.iter().any(|(m, n)| *m == mark && n.id() == node.id());
        let mut item = word;
        // The outermost list around the word: the line below a missing `;`
        // goes on from it, and is none of it.
        let mut list = None;
        let mut in_a_reference = false;
        loop {
            let shape = crate::cst::literal_shape(item);
            in_a_reference |= shape == Some(LiteralShape::ArrayRef);
            if !marked(Mark::Item, item) {
                break;
            }
            list = shape.map(|_| item).or(list);
            item = item.parent()?;
        }
        let prefix = self.src[point_to_byte(self.src, typed.start)..self.cursor].to_string();
        if let Some(module) = marked(Mark::Import, item).then(|| item.field(Field::Module)) {
            return Some(CursorPosition::Import {
                module: self.text[module?.byte_range()].to_string(),
                first: list.and_then(|list| self.first_word(list)).filter(|(_, at)| at.start < typed.start).map(|(first, _)| first),
                prefix,
                typed,
                unquoted,
            });
        }
        let of_call = |call: &Node| call.field(Field::Arguments).is_some_and(|args| args.id() == item.id());
        let (_, call) = marks.iter().find(|(mark, call)| *mark == Mark::Call && of_call(call))?;
        if unquoted || in_a_reference {
            return None;
        }
        Some(CursorPosition::Argument { called: self.called(*call)?, place: self.place_in(item, word)?, prefix, typed })
    }

    /// What `call` calls.
    fn called(&self, call: Node) -> Option<Called> {
        let text = self.text.as_bytes();
        let Some(member) = crate::cst::MethodCall::cast(call) else {
            return Some(Called::Sub(crate::cst::callee_word(call, text)?.to_string()));
        };
        let name = member.method()?.utf8_text(text).ok()?.to_string();
        Some(Called::Method { name, receiver: crate::cst::written_receiver(member.invocant()?, text) })
    }

    /// Where the word around the cursor, in the token `word`, is among a
    /// call's `args`.
    fn place_in(&self, args: Node, word: Node) -> Option<ArgPlace> {
        let elements = crate::cst::list_elements_or_self(args);
        let nth = elements.iter().position(|el| el.byte_range().contains(&word.start_byte()))?;
        let place = crate::cst::value_places(&elements).swap_remove(nth);
        if !elements[nth].is(Kind::QuotedWordList) {
            return Some(place);
        }
        let words = self.text[word.byte_range()].split_whitespace();
        let before = self.text[word.start_byte()..=self.cursor].split_whitespace().count() - 1;
        Some(place.of_value(before as u32, words.count() as u32))
    }

    /// The first word of `list`.
    fn first_word(&self, list: Node) -> Option<(String, Span)> {
        let text = self.text.as_bytes();
        let mut bare = |item: Node| KnownText::word(item, text).map(|word| (word, node_to_span(item))).into_iter().collect();
        let (words, _) = crate::cst::string_list_with_residue(list, text, &mut bare);
        words.into_iter().next().map(|(word, at)| (word.into(), at))
    }

    /// The labels a jump at `node` reaches, the nearest first: those of the
    /// loops and blocks around it, or of any statement `beside` it or them.
    fn labels(&self, node: Node, beside: bool) -> Vec<String> {
        let label = |statement: Node| Some(self.text[statement.field(Field::Label)?.byte_range()].to_string());
        let mut labels = Vec::new();
        for around in std::iter::successors(Some(node), |n| n.parent()) {
            if is_callable_boundary(around.kind_of()) {
                break;
            }
            if beside {
                labels.extend(around.named().filter(|n| n.is(Kind::StatementLabel)).filter_map(label));
            } else if around.is(Kind::StatementLabel) && around.field(Field::Statement).is_some_and(is_a_loop) {
                labels.extend(label(around));
            }
        }
        labels
    }
}

/// Whether `next` can name `statement` by its label. A bare block is a loop
/// that runs once.
fn is_a_loop(statement: Node) -> bool {
    matches!(
        statement.kind_of(),
        Kind::ForStatement | Kind::CstyleForStatement | Kind::LoopStatement | Kind::BlockStatement
    )
}

#[cfg(test)]
#[path = "cursor_positions_tests.rs"]
mod tests;
