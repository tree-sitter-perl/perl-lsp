//! Reads the path a file is run by (`require __DIR__ . '/x.php'`) into a
//! [`StringPattern`], as far as the source fixes it. What a node of the
//! path is, the language's document says (`queries/<lang>/paths.scm`), run
//! over that one expression.

use crate::build::query_run::{each_match, From};
use crate::model::file_analysis::StringPattern;
use std::collections::HashMap;
use std::sync::OnceLock;
use tree_sitter::{Language, Node, Query};

/// How deep a path is read. One nested further is a gap.
const DEPTH: usize = 64;

/// What the document says of a node, by its capture's name.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    /// Its text is the path's.
    Text,
    /// Its parts, one after another.
    Joined,
    /// The directory of the file it is written in.
    Here,
    /// The file it is written in.
    File,
    /// The directory above its one part.
    Above,
}

const ROLES: [(&str, Role); 5] =
    [("text", Role::Text), ("joined", Role::Joined), ("here", Role::Here), ("file", Role::File), ("above", Role::Above)];

#[derive(Default)]
struct Spelling<'t> {
    roles: HashMap<usize, Role>,
    parts: HashMap<usize, Vec<Node<'t>>>,
    /// An `@above`'s levels, by its node.
    levels: HashMap<usize, usize>,
}

/// The path `node` spells.
pub fn path_spelled(node: Node, source: &[u8], document: &'static str) -> StringPattern {
    let query = compiled(&node.language(), document);
    let mut spelling = Spelling::default();
    each_match(query, node, source, From::Tree, |m| {
        let mut whole = None;
        let mut part = None;
        let mut levels = None;
        for c in m.captures() {
            match query.capture_names()[c.index as usize] {
                "part" => part = Some(c.node),
                "levels" => levels = c.node.utf8_text(source).ok().and_then(|n| n.parse().ok()),
                name => {
                    if let Some((_, role)) = ROLES.iter().find(|(n, _)| *n == name) {
                        spelling.roles.insert(c.node.id(), *role);
                        whole = Some(c.node.id());
                    }
                }
            }
        }
        let Some(whole) = whole else { return };
        if let Some(part) = part {
            spelling.parts.entry(whole).or_default().push(part);
        }
        if let Some(levels) = levels {
            spelling.levels.insert(whole, levels);
        }
    });
    spelling.of(node, source, DEPTH)
}

impl Spelling<'_> {
    fn of(&self, node: Node, source: &[u8], depth: usize) -> StringPattern {
        let Some(depth) = depth.checked_sub(1) else { return StringPattern::gap() };
        let parts = || {
            let mut parts = self.parts.get(&node.id()).cloned().unwrap_or_default();
            parts.sort_by_key(|p| p.start_byte());
            parts.iter().fold(StringPattern::default(), |path, p| path.then(&self.of(*p, source, depth)))
        };
        match self.roles.get(&node.id()) {
            None => StringPattern::gap(),
            Some(Role::Text) => node.utf8_text(source).map_or_else(|_| StringPattern::gap(), StringPattern::text),
            Some(Role::Joined) => parts(),
            Some(Role::Here) => StringPattern::here(),
            // What the file is called nobody here says.
            Some(Role::File) => StringPattern::here().then(&StringPattern::text("/")).then(&StringPattern::gap()),
            Some(Role::Above) => {
                let levels = self.levels.get(&node.id()).copied().unwrap_or(1);
                parts().then(&StringPattern::text("/..".repeat(levels.min(DEPTH))))
            }
        }
    }
}

/// `document` compiled against `language`, once per process.
fn compiled(language: &Language, document: &'static str) -> &'static Query {
    static CACHE: OnceLock<std::sync::Mutex<HashMap<usize, &'static Query>>> = OnceLock::new();
    // A bundled document is checked by `bundled_path_documents_compile`.
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(document.as_ptr() as usize)
        .or_insert_with(|| Box::leak(Box::new(compile(language, document).unwrap_or_else(|e| panic!("paths.scm: {e}")))))
}

fn compile(language: &Language, document: &str) -> Result<Query, String> {
    let query = Query::new(language, document).map_err(|e| e.to_string())?;
    let known = |n: &&str| n.starts_with('_') || ["part", "levels"].contains(n) || ROLES.iter().any(|(r, _)| r == n);
    match query.capture_names().iter().find(|n| !known(n)) {
        Some(other) => Err(format!("@{other} is not a capture of this document")),
        None => Ok(query),
    }
}

#[cfg(test)]
#[path = "path_spelling_tests.rs"]
mod tests;
