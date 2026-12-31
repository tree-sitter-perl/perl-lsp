//! Finds where a new import goes for code at the cursor, and writes it, and
//! reads the name a cursor is in the middle of. Which nodes an import may
//! follow, how one is spelled and what a half-typed name looks like the
//! language's document says (`queries/<lang>/imports.scm`).

use crate::build::query_run::{each_match, From};
use crate::model::file_analysis::NameTable;
use std::sync::OnceLock;
use tree_sitter::{Language, Node, Point, Query};

/// The place of a new import above the cursor.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportSite {
    /// Where its text is inserted: the end of what it follows.
    pub at: Point,
    before: &'static str,
    after: &'static str,
    forms: [String; 3],
}

impl ImportSite {
    /// The text that imports `identity` into `table`, inserted at `at`.
    pub fn import(&self, table: NameTable, identity: &str) -> String {
        let form = &self.forms[TABLES.iter().position(|(t, _)| *t == table).unwrap_or_default()];
        format!("{}{}{}", self.before, form.replace("{}", identity), self.after)
    }
}

/// The document's word for the form that imports into each table.
const TABLES: [(NameTable, &str); 3] =
    [(NameTable::Class, "class"), (NameTable::Function, "function"), (NameTable::Constant, "constant")];

/// Where an import that code at byte `cursor` reads goes. `None` where the
/// document names no place before it.
pub fn import_site(root: Node, source: &str, document: &'static str, cursor: usize) -> Option<ImportSite> {
    let query = compiled(&root.language(), document);
    let mut last: Option<(Node, bool)> = None;
    let mut comments = Vec::new();
    each_match(query, root, source.as_bytes(), From::Bytes(0..cursor), |m| {
        for c in m.captures() {
            let end = c.node.end_byte();
            let name = query.capture_names()[c.index as usize];
            if name == COMMENT {
                comments.push(c.node);
            } else if [LINE, HEAD].contains(&name) && end <= cursor && last.is_none_or(|(n, _)| n.end_byte() < end) {
                last = Some((c.node, name == LINE));
            }
        }
    });
    let (mut anchor, follows_import) = last?;
    // A comment on the anchor's own line stays there.
    let row = anchor.end_position().row;
    let beside = |c: &&Node| {
        c.start_position().row == row && c.end_position().row == row && anchor.end_byte() <= c.start_byte() && c.end_byte() <= cursor
    };
    if let Some(comment) = comments.iter().filter(beside).max_by_key(|c| c.end_byte()) {
        anchor = *comment;
    }
    let mut below = source.get(anchor.end_byte()..)?.split('\n').skip(1);
    let blank_below = below.next().is_none_or(|l| l.trim().is_empty());
    let (before, after) = match follows_import {
        true => ("\n", ""),
        false if blank_below => ("\n\n", ""),
        false => ("\n\n", "\n"),
    };
    Some(ImportSite { at: anchor.end_position(), before, after, forms: forms(query)? })
}

const LINE: &str = "line";
const HEAD: &str = "head";
const COMMENT: &str = "comment";
const WORD: &str = "word";
const CLASS: &str = "class";
const DECLARED: &str = "declared";

/// The tables a name still being typed at byte `at` may be looked up in, and
/// what is written of it. `None` where none is, or it is being declared.
pub fn unfinished_name(
    root: Node,
    source: &str,
    document: &'static str,
    at: usize,
) -> Option<(String, &'static [NameTable])> {
    let query = compiled(&root.language(), document);
    let mut word = None;
    let (mut class, mut declared) = (false, false);
    each_match(query, root, source.as_bytes(), From::Bytes(at..at + 1), |m| {
        for c in m.captures().iter().filter(|c| c.node.start_byte() <= at && at < c.node.end_byte()) {
            let name = query.capture_names()[c.index as usize];
            class |= name == CLASS;
            declared |= name == DECLARED;
            if [WORD, CLASS].contains(&name) {
                word = Some(c.node.start_byte());
            }
        }
    });
    let written = source.get(word.filter(|_| !declared)?..at)?.to_string();
    Some((written, if class { &NameTable::ALL[..1] } else { &NameTable::ALL }))
}

/// How the document writes an import into each table.
fn forms(query: &Query) -> Option<[String; 3]> {
    let form = |word: &str| {
        (0..query.pattern_count())
            .flat_map(|p| query.property_settings(p))
            .find(|s| *s.key == *word)
            .and_then(|s| s.value.as_deref())
            .map(str::to_string)
    };
    let [a, b, c] = TABLES.map(|(_, word)| form(word));
    Some([a?, b?, c?])
}

/// `document` compiled against `language`, once per process.
fn compiled(language: &Language, document: &'static str) -> &'static Query {
    static CACHE: OnceLock<std::sync::Mutex<std::collections::HashMap<usize, &'static Query>>> = OnceLock::new();
    // A bundled document is checked by `the_bundled_document_compiles`.
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(document.as_ptr() as usize)
        .or_insert_with(|| Box::leak(Box::new(compile(language, document).unwrap_or_else(|e| panic!("imports.scm: {e}")))))
}

fn compile(language: &Language, document: &str) -> Result<Query, String> {
    let query = Query::new(language, document).map_err(|e| e.to_string())?;
    if let Some(other) = query.capture_names().iter().find(|n| ![LINE, HEAD, COMMENT, WORD, CLASS, DECLARED].contains(n)) {
        return Err(format!("@{other} is not a capture of this document"));
    }
    match forms(&query) {
        Some(_) => Ok(query),
        None => Err("a table has no form to import into it".into()),
    }
}

#[cfg(test)]
#[path = "import_site_tests.rs"]
mod tests;
