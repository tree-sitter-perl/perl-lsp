//! A language's documentation of its own syntax: which token names which
//! documented construct, and where that construct is documented. Hover
//! explains a keyword (`if`, `__FILE__`, `class`) through it.
//!
//! Both halves are documents the language registers, compiled once
//! (`LanguageDriver::syntax_docs`): a query whose `@doc.<topic>` captures
//! mark the tokens, and a data document mapping each topic to the page and
//! heading of the section that documents it. The reader of those pages is
//! the language's. So a language gets keyword hover by writing captures and
//! rows, with no Rust that knows its node kinds.
//!
//! The query runs at cursor time, over the token under the cursor only
//! (`QueryCursor::set_byte_range` under the token's grandparent): nothing
//! is recorded at build time, since hover is the only reader.

use std::collections::HashMap;
use tree_sitter::{Language, Node, Point, Query, QueryCursor, StreamingIterator, Tree};

/// What a language registers for keyword hover, compiled: its query, each
/// capture's page and heading, and the reader of its pages.
pub struct SyntaxDocs {
    query: Query,
    /// Indexed by capture id.
    sections: Vec<(&'static str, &'static str)>,
    section: fn(&str, &str) -> Option<String>,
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

/// The capture prefix every capture of the query carries.
const DOC_PREFIX: &str = "doc.";

impl SyntaxDocs {
    /// Compile against `language` the query document `query` (`@doc.<topic>`
    /// on each token hover explains) and the data document `topics` (a JSON
    /// object, `{"<topic>": ["<page>", "<heading>"]}`); `section` renders
    /// the section `heading` of `page` as hover markdown, `None` where the
    /// language's docs do not hold it. Every capture is a `@doc.<topic>`
    /// whose topic has a row, every row is captured, and every predicate is
    /// one the runner evaluates, or the compile fails.
    pub fn compile(
        language: &Language,
        query: &str,
        topics: &str,
        section: fn(page: &str, heading: &str) -> Option<String>,
    ) -> Result<Self, String> {
        let rows: HashMap<String, (String, String)> =
            serde_json::from_str(topics).map_err(|e| format!("topics: {e}"))?;
        let compiled = Query::new(language, query).map_err(|e| format!("query: {e}"))?;
        crate::build::query_predicates::check_source(query).map_err(|e| format!("query: {e}"))?;
        crate::build::query_predicates::check(&compiled, language, &[]).map_err(|e| format!("query: {e}"))?;
        let mut sections = Vec::new();
        for name in compiled.capture_names() {
            let topic = name.strip_prefix(DOC_PREFIX).ok_or_else(|| format!("query: @{name} is not a @{DOC_PREFIX}<topic>"))?;
            let (page, heading) = rows.get(topic).ok_or_else(|| format!("query: @{name} names no topic of the topics document"))?;
            // Leaked: a language compiles its documents once per process,
            // and answers borrow them.
            sections.push((&*page.clone().leak(), &*heading.clone().leak()));
        }
        if let Some(unused) = rows.keys().find(|t| !compiled.capture_names().iter().any(|n| n.strip_prefix(DOC_PREFIX) == Some(t))) {
            return Err(format!("topics: `{unused}` is captured nowhere in the query"));
        }
        Ok(Self { query: compiled, sections, section })
    }

    /// Every page and heading a topic maps to.
    #[cfg(test)]
    pub fn sections(&self) -> Vec<(&'static str, &'static str)> {
        let mut all = self.sections.clone();
        all.sort();
        all.dedup();
        all
    }
}

/// The documented construct whose `@doc` capture holds `point`, the
/// narrowest where several do.
pub fn syntax_doc_at(docs: &SyntaxDocs, tree: &Tree, source: &[u8], point: Point) -> Option<SyntaxDocAt> {
    let token = tree.root_node().descendant_for_point_range(point, point)?;
    // A pattern is rooted at most two levels above the token it captures.
    let under: Node = token.parent().and_then(|p| p.parent()).unwrap_or_else(|| tree.root_node());
    let mut cursor = QueryCursor::new();
    cursor.set_byte_range(token.start_byte()..token.end_byte().max(token.start_byte() + 1));
    let mut matches = cursor.matches(&docs.query, under, source);
    let mut best: Option<(Node, usize)> = None;
    let syntax = std::cell::OnceCell::new();
    while let Some(m) = matches.next() {
        let forest = || syntax.get_or_init(|| crate::cst::SyntaxForest::new(tree.root_node()));
        if !crate::build::query_predicates::admits(&docs.query, m, forest) {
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
    let (page, heading) = docs.sections[best?.1];
    Some(SyntaxDocAt { page, heading, section: docs.section })
}

#[cfg(test)]
#[path = "syntax_docs_tests.rs"]
mod tests;
