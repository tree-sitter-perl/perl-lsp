//! A language's documentation of its own syntax: which token names which
//! documented construct, and where that construct is documented. Hover
//! explains a keyword (`if`, `__FILE__`, `class`) through it.
//!
//! Both halves are documents the language registers
//! (`LanguageDriver::syntax_docs`): a query whose `@doc.<topic>` captures
//! mark the tokens, and a data document mapping each topic to the page and
//! heading of the section that documents it. The reader of those pages is
//! the language's (`SyntaxDocs::section`). So a language gets keyword hover
//! by writing captures and rows, with no Rust that knows its node kinds.
//!
//! The query runs at cursor time, over the token under the cursor only
//! (`QueryCursor::set_byte_range` under the token's grandparent): nothing
//! is recorded at build time, since hover is the only reader.

use std::collections::HashMap;
use tree_sitter::{Language, Node, Point, Query, QueryCursor, StreamingIterator, Tree};

/// What a language registers for keyword hover.
#[derive(Clone, Copy)]
pub struct SyntaxDocs {
    /// The query document: `@doc.<topic>` on each token hover explains.
    pub query: &'static str,
    /// The data document: a JSON object, `{"<topic>": ["<page>", "<heading>"]}`.
    pub topics: &'static str,
    /// The section `heading` of `page`, rendered as hover markdown; `None`
    /// where the language's docs do not hold it.
    pub section: fn(page: &str, heading: &str) -> Option<String>,
}

/// The documented construct under the cursor: the answer the cursor tier
/// gives and hover renders.
#[derive(Clone, Copy)]
pub struct SyntaxDocAt {
    pub page: &'static str,
    pub heading: &'static str,
    section: fn(&str, &str) -> Option<String>,
}

impl SyntaxDocAt {
    /// The section's hover markdown.
    pub fn markdown(&self) -> Option<String> {
        (self.section)(self.page, self.heading)
    }
}

impl std::fmt::Debug for SyntaxDocAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} \"{}\"", self.page, self.heading)
    }
}

impl PartialEq for SyntaxDocAt {
    fn eq(&self, other: &Self) -> bool {
        (self.page, self.heading) == (other.page, other.heading)
    }
}

/// A compiled `SyntaxDocs`: its query, and each capture's page and heading.
struct Compiled {
    query: Query,
    /// Indexed by capture id.
    sections: Vec<(&'static str, &'static str)>,
}

/// The capture prefix every capture of the query carries.
const DOC_PREFIX: &str = "doc.";

/// Compile `docs` against `language`: every capture is a `@doc.<topic>`
/// whose topic has a row, every row is captured, and every predicate is
/// one the runner evaluates, or the compile fails.
fn compile(language: &Language, docs: &SyntaxDocs) -> Result<Compiled, String> {
    let rows: HashMap<String, (String, String)> =
        serde_json::from_str(docs.topics).map_err(|e| format!("topics: {e}"))?;
    let query = Query::new(language, docs.query).map_err(|e| format!("query: {e}"))?;
    crate::build::query_predicates::check_source(docs.query).map_err(|e| format!("query: {e}"))?;
    crate::build::query_predicates::check(&query, language, &[]).map_err(|e| format!("query: {e}"))?;
    let mut sections = Vec::new();
    for name in query.capture_names() {
        let topic = name.strip_prefix(DOC_PREFIX).ok_or_else(|| format!("query: @{name} is not a @{DOC_PREFIX}<topic>"))?;
        let (page, heading) = rows.get(topic).ok_or_else(|| format!("query: @{name} names no topic of the topics document"))?;
        // Leaked once per language, for the process: answers borrow them.
        sections.push((&*page.clone().leak(), &*heading.clone().leak()));
    }
    if let Some(unused) = rows.keys().find(|t| !query.capture_names().iter().any(|n| n.strip_prefix(DOC_PREFIX) == Some(t))) {
        return Err(format!("topics: `{unused}` is captured nowhere in the query"));
    }
    Ok(Compiled { query, sections })
}

/// `docs` compiled once per process, keyed by its two documents.
fn compiled(language: &Language, docs: &SyntaxDocs) -> Result<&'static Compiled, String> {
    use std::sync::{Mutex, OnceLock};
    type Cell = OnceLock<Result<Compiled, String>>;
    static CACHE: OnceLock<Mutex<HashMap<(usize, usize), &'static Cell>>> = OnceLock::new();
    let key = (docs.query.as_ptr() as usize, docs.topics.as_ptr() as usize);
    let cell: &'static Cell = CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .entry(key)
        .or_insert_with(|| Box::leak(Box::new(OnceLock::new())));
    cell.get_or_init(|| compile(language, docs)).as_ref().map_err(String::clone)
}

/// The documented construct whose `@doc` capture holds `point`, the
/// narrowest where several do. `None` when the document does not compile.
pub fn syntax_doc_at(docs: &SyntaxDocs, tree: &Tree, source: &[u8], point: Point) -> Option<SyntaxDocAt> {
    let compiled = compiled(&tree.language(), docs).ok()?;
    let token = tree.root_node().descendant_for_point_range(point, point)?;
    // A pattern is rooted at most two levels above the token it captures.
    let under: Node = token.parent().and_then(|p| p.parent()).unwrap_or_else(|| tree.root_node());
    let mut cursor = QueryCursor::new();
    cursor.set_byte_range(token.start_byte()..token.end_byte().max(token.start_byte() + 1));
    let mut matches = cursor.matches(&compiled.query, under, source);
    let mut best: Option<(Node, usize)> = None;
    let syntax = std::cell::OnceCell::new();
    while let Some(m) = matches.next() {
        let forest = || syntax.get_or_init(|| crate::cst::SyntaxForest::new(tree.root_node()));
        if !crate::build::query_predicates::admits(&compiled.query, m, forest) {
            continue;
        }
        for c in m.captures {
            let n = c.node;
            if n.start_position() > point || point >= n.end_position() {
                continue;
            }
            if best.is_none_or(|(b, _)| n.byte_range().len() < b.byte_range().len()) {
                best = Some((n, c.index as usize));
            }
        }
    }
    let (page, heading) = compiled.sections[best?.1];
    Some(SyntaxDocAt { page, heading, section: docs.section })
}

/// Every page and heading `docs` maps a topic to, through its compile.
#[cfg(test)]
pub fn sections(language: &Language, docs: &SyntaxDocs) -> Result<Vec<(&'static str, &'static str)>, String> {
    let mut all = compiled(language, docs)?.sections.clone();
    all.sort();
    all.dedup();
    Ok(all)
}

#[cfg(test)]
#[path = "syntax_docs_tests.rs"]
mod tests;
