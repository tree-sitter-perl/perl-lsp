//! Runs a tree-sitter query over a tree. The only home of a
//! `QueryCursor` (`layering_tests::queries_run_in_one_place`).
//!
//! Tree-sitter keeps a match open until its last step is found, and reads
//! every open match at every node. `(binary_expression left: (_) "." right:
//! (_))` opens at each level of `$a . $b . $c …` and stays open while the
//! levels below it are read, so one run over a chain of N costs N². A run
//! here starts matches only `WINDOW` levels deep, then again from each node
//! at that depth: a run descends past its window only as far as a match
//! already open needs, so at most `WINDOW` levels are ever open and every
//! match still starts exactly once.

use std::ops::Range;
use tree_sitter::{Node, Query, QueryCursor, QueryMatch, StreamingIterator};

/// The levels one run starts matches at.
const WINDOW: u32 = 64;

/// Which nodes a match may start at.
pub enum From {
    /// The node itself.
    Node,
    /// The node or anything under it.
    Tree,
    /// The same, where the match touches these bytes.
    Bytes(Range<usize>),
}

/// A cursor, kept between runs so that a walk asking of many nodes makes
/// one.
#[derive(Default)]
pub struct Matcher(QueryCursor);

impl Matcher {
    /// Every match of `query` that starts at `root` as `from` says, each
    /// window's in tree-sitter's order and an outer window's ahead of the
    /// ones inside it. True when the cursor dropped a match at its limit.
    pub fn each<'t>(
        &mut self,
        query: &Query,
        root: Node<'t>,
        source: &[u8],
        from: From,
        mut f: impl FnMut(&QueryMatch<'_, 't>),
    ) -> bool {
        let bytes = match &from {
            From::Bytes(r) => r.clone(),
            From::Node | From::Tree => 0..usize::MAX,
        };
        self.0.set_byte_range(bytes.clone());
        self.0.set_max_start_depth(Some(if matches!(from, From::Node) { 0 } else { WINDOW - 1 }));
        let inner = if matches!(from, From::Node) { Vec::new() } else { window_roots(root, &bytes) };
        let mut exceeded = false;
        for at in std::iter::once(root).chain(inner) {
            let mut matches = self.0.matches(query, at, source);
            while let Some(m) = matches.next() {
                f(m);
            }
            exceeded |= self.0.did_exceed_match_limit();
        }
        exceeded
    }
}

/// [`Matcher::each`] for a query run once.
pub fn each_match<'t>(
    query: &Query,
    root: Node<'t>,
    source: &[u8],
    from: From,
    f: impl FnMut(&QueryMatch<'_, 't>),
) -> bool {
    Matcher::default().each(query, root, source, from, f)
}

/// The nodes under `root` that a window starts at, in preorder.
fn window_roots<'t>(root: Node<'t>, bytes: &Range<usize>) -> Vec<Node<'t>> {
    let mut roots = Vec::new();
    if root.descendant_count() <= WINDOW as usize {
        return roots;
    }
    let mut at = root.walk();
    // Counted here: `TreeCursor::depth` reads the whole way down to answer.
    let mut depth = 0;
    loop {
        let node = at.node();
        if depth > 0 && depth % WINDOW == 0 {
            roots.push(node);
        }
        let touches = node.start_byte() <= bytes.end && node.end_byte() >= bytes.start;
        if touches && at.goto_first_child() {
            depth += 1;
            continue;
        }
        while !at.goto_next_sibling() {
            if !at.goto_parent() {
                return roots;
            }
            depth -= 1;
        }
    }
}

#[cfg(test)]
#[path = "query_run_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "query_siblings_tests.rs"]
mod siblings_tests;
