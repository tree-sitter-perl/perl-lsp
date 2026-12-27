//! Quick fixes that write an ignore comment and take a spent one away
//! (`docs/adr/ignore-comments.md`).

use super::*;
use crate::build::ignore_comments::{line_above, MARKER};
use crate::build::language_driver::LanguageRegistry;
use crate::model::checks::Check;
use crate::model::file_analysis::{IgnoreComment, IgnoredName};

/// An open file as the editor has it.
pub struct OpenText<'a> {
    pub uri: &'a Url,
    pub text: &'a str,
    pub tree: &'a Tree,
    /// Driver id.
    pub language: &'a str,
    pub analysis: &'a FileAnalysis,
}

/// Every finding can be ignored where it is; an ignore that hides nothing
/// can be removed. An editor sends other servers' diagnostics too, which no
/// ignore of ours can hide.
pub fn ignore_actions(diagnostics: &[Diagnostic], open: &OpenText) -> Vec<CodeActionOrCommand> {
    let one = |diag: &Diagnostic| {
        let name = finding_name(diag)?;
        let (title, edit) = match Check::named(name) {
            Some(Check::UnusedIgnore) => remove_ignore(open, diag)?,
            Some(Check::BadIgnore) => return None,
            _ => write_ignore(open, diag, name)?,
        };
        Some(CodeActionOrCommand::CodeAction(CodeAction {
            title,
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: Some(vec![diag.clone()]),
            edit: Some(WorkspaceEdit { changes: Some(HashMap::from([(open.uri.clone(), vec![edit])])), ..Default::default() }),
            ..Default::default()
        }))
    };
    diagnostics.iter().filter_map(one).collect()
}

fn write_ignore(open: &OpenText, diag: &Diagnostic, name: &str) -> Option<(String, TextEdit)> {
    let document = LanguageRegistry::compiled().for_id(open.language)?.comments_document();
    let line = line_above(open.tree.root_node(), open.text.as_bytes(), document, position_to_point(diag.range.start))?;
    let at = Position { line: line.row as u32, character: 0 };
    Some((
        format!("Ignore `{name}` here"),
        TextEdit { range: Range { start: at, end: at }, new_text: format!("{}{} {MARKER} ignore({name})\n", line.indent, line.opener) },
    ))
}

fn remove_ignore(open: &OpenText, diag: &Diagnostic) -> Option<(String, TextEdit)> {
    let at = position_to_point(diag.range.start);
    let written = &open.analysis.ignores;
    let (ignore, n) = written.iter().find_map(|i| Some((i, i.names.iter().position(|n| n.span.start == at)?)))?;
    // A pack file's analysis trails its text while the user types.
    let name = &ignore.names[n];
    let there = open.text.lines().nth(name.span.start.row)?.get(name.span.start.column..name.span.end.column)?;
    if there != name.name {
        return None;
    }
    let span = match &ignore.names[..] {
        [_] => whole_ignore(open.text, ignore, written.iter().filter(|i| i.comment == ignore.comment).count() == 1),
        names => name_and_comma(names, n),
    };
    let title = format!("Remove the ignore for `{}`", name.name);
    Some((title, TextEdit { range: span_to_range(span), new_text: String::new() }))
}

/// One name of several, with the comma that parts it from its neighbour.
fn name_and_comma(names: &[IgnoredName], n: usize) -> Span {
    match names.get(n + 1) {
        Some(next) => Span { start: names[n].span.start, end: next.span.start },
        None => Span { start: names[n - 1].span.end, end: names[n].span.end },
    }
}

/// The ignore with its reason: the comment, and its line where it has one to
/// itself. In a comment that says something else first, only the ignore, as
/// what follows it may be that other text's.
fn whole_ignore(text: &str, ignore: &IgnoreComment, alone: bool) -> Span {
    let line = |row: usize| text.lines().nth(row).unwrap_or("");
    let before = |p: Point| line(p.row).get(..p.column).unwrap_or("");
    let trimmed = |p: Point| Point::new(p.row, before(p).trim_end().len());
    let comment = ignore.comment;
    let opens_with_it = comment.start.row == ignore.span.start.row
        && before(ignore.span.start).get(comment.start.column..).is_some_and(|t| !t.contains(char::is_alphanumeric));
    if !(alone && opens_with_it) {
        return Span { start: trimmed(ignore.span.start), end: ignore.span.end };
    }
    // Some grammars end a comment after its newline.
    let end = match comment.end {
        Point { column: 0, row } if row > comment.start.row => Point::new(row - 1, line(row - 1).len()),
        end => end,
    };
    let has_its_lines = before(comment.start).trim().is_empty() && line(end.row).get(end.column..).is_none_or(|t| t.trim().is_empty());
    if has_its_lines {
        Span { start: Point::new(comment.start.row, 0), end: Point::new(end.row + 1, 0) }
    } else {
        Span { start: trimmed(comment.start), end }
    }
}
