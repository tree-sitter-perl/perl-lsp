//! SPIKE: prototype reparse without a span map. Insert the parens the
//! prototype implies, reparse, then `Tree::edit` the insertions back out so
//! the corrected tree reads in the ORIGINAL file's coordinates.

use std::collections::HashSet;
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

use crate::cst::perl::{Field, Kind};
use crate::cst::NodeExt;

/// What one pass over the first parse collects: the names declared unary
/// and every parenless call.
#[derive(Default)]
pub(crate) struct Survey<'t> {
    pub(crate) unary: HashSet<String>,
    pub(crate) calls: Vec<Node<'t>>,
    signatures: bool,
    type_library: bool,
}

/// SPIKE STAND-IN for plugin data (`type-tiny.rhai` would declare these as
/// `;$` per exporting module).
const TYPE_TINY_UNARY: &[&str] = &[
    "ArrayRef", "HashRef", "Maybe", "InstanceOf", "Map", "Tuple", "Dict", "Optional", "ConsumerOf", "HasMethods",
    "Enum", "StrMatch", "CodeRef", "ScalarRef", "Ref", "Overload", "Slurpy", "CycleTuple", "ClassName", "RoleName",
];

fn unary_shape(proto: &str) -> bool {
    matches!(proto.trim().trim_start_matches('(').trim_end_matches(')').trim(), "$" | ";$" | "_" | ";_")
}

impl<'t> Survey<'t> {
    pub(crate) fn visit(&mut self, n: Node<'t>, src: &[u8]) {
        match n.kind_of() {
            Kind::AmbiguousFunctionCallExpression => self.calls.push(n),
            Kind::Prototype => {
                let name = n.parent().and_then(|p| p.field(Field::Name)).and_then(|m| m.utf8_text(src).ok());
                if let (Some(name), Ok(text)) = (name, n.utf8_text(src)) {
                    if unary_shape(text) {
                        self.unary.insert(name.to_string());
                    }
                }
            }
            Kind::Attribute => {
                let name = n.field(Field::Name).and_then(|a| a.utf8_text(src).ok());
                let value = n.field(Field::Value).and_then(|a| a.utf8_text(src).ok());
                if let (Some("prototype"), Some(v)) = (name, value) {
                    let sub = n.parent().and_then(|l| l.parent()).and_then(|d| d.field(Field::Name));
                    if let (true, Some(Ok(sub))) = (unary_shape(v), sub.map(|s| s.utf8_text(src))) {
                        self.unary.insert(sub.to_string());
                    }
                }
            }
            Kind::UseStatement => {
                let text = n.utf8_text(src).unwrap_or("");
                // SPIKE: the real gates are the scope's feature bundle and
                // the import binding.
                self.signatures |= text.contains("signatures") || text.starts_with("use v5.3") || text.starts_with("use 5.03");
                self.type_library |= n.field(Field::Module).and_then(|m| m.utf8_text(src).ok()).is_some_and(|m| m.starts_with("Types::"));
            }
            _ => {}
        }
    }

    /// The parens the declared prototypes imply, as insertions.
    pub(crate) fn insertions(self, src: &[u8]) -> Insertions {
        self.plan(src).0
    }

    /// The insertions, and the statements they fall in (outermost only,
    /// ascending): the smallest nodes whose shape a pair can change.
    pub(crate) fn plan(mut self, src: &[u8]) -> (Insertions, Vec<std::ops::Range<usize>>) {
        if self.signatures {
            // `sub f($)` is a signature there, not a prototype.
            self.unary.clear();
        }
        if self.type_library {
            self.unary.extend(TYPE_TINY_UNARY.iter().map(|s| s.to_string()));
        }
        if self.unary.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let mut hosts: Vec<std::ops::Range<usize>> = Vec::new();
        let mut out: Insertions = Vec::new();
        for call in &self.calls {
            let Some(operand) = self.operand(*call, src) else { continue };
            let Some(callee) = call.field(Field::Function) else { continue };
            let end = self.effective_end(operand, src);
            // Nothing swallowed, nothing to state: `f $x;` is already right.
            if end == call.end_byte() {
                continue;
            }
            out.push((callee.end_byte(), "("));
            out.push((end, ")"));
            let mut host = *call;
            while let Some(p) = host.parent().filter(|_| !host.kind().ends_with("_statement")) {
                host = p;
            }
            hosts.push(host.byte_range());
        }
        hosts.sort_by_key(|h| (h.start, std::cmp::Reverse(h.end)));
        let mut outer: Vec<std::ops::Range<usize>> = Vec::new();
        for h in hosts {
            if outer.last().is_none_or(|o| h.start >= o.end) {
                outer.push(h);
            }
        }
        // Stable: at one offset a close comes before an open only when it
        // was planned first, which the pairs' nesting never needs reversed.
        out.sort_by_key(|(at, text)| (*at, *text == "("));
        (out, outer)
    }

    /// The one argument a unary callee takes: the first element, cut down
    /// its left side past every operator that binds looser than a named
    /// unary operator.
    fn operand(&self, call: Node<'t>, src: &[u8]) -> Option<Node<'t>> {
        let callee = call.field(Field::Function)?;
        if !self.unary.contains(callee.utf8_text(src).ok()?) {
            return None;
        }
        let args = call.field(Field::Arguments)?;
        let mut operand = if args.is(Kind::ListExpression) { crate::cst::nth_element(args, 0)? } else { args };
        loop {
            let looser = match operand.kind_of() {
                Kind::RelationalExpression | Kind::EqualityExpression => true,
                Kind::BinaryExpression => operand
                    .field(Field::Operator)
                    .and_then(|o| o.utf8_text(src).ok())
                    .is_some_and(|o| matches!(o, "|" | "&" | "^" | "&&" | "||" | "//" | ".." | "..." | "and" | "or" | "xor")),
                _ => false,
            };
            match (looser, operand.field(Field::Left)) {
                (true, Some(left)) => operand = left,
                _ => return Some(operand),
            }
        }
    }

    /// Where `node` ends once the unary calls on its right edge give back
    /// what they swallowed.
    fn effective_end(&self, node: Node<'t>, src: &[u8]) -> usize {
        if node.is(Kind::AmbiguousFunctionCallExpression) {
            if let Some(operand) = self.operand(node, src) {
                return self.effective_end(operand, src);
            }
        }
        let last = (0..node.named_child_count()).rev().filter_map(|i| node.named_child(i)).find(|c| !c.is_extra());
        match last {
            Some(last) if last.end_byte() == node.end_byte() => self.effective_end(last, src),
            _ => node.end_byte(),
        }
    }
}

/// Byte offsets (in the original text, ascending) and the text put there.
pub(crate) type Insertions = Vec<(usize, &'static str)>;

pub(crate) fn transformed(src: &str, ins: &Insertions) -> String {
    let mut out = String::with_capacity(src.len() + ins.len());
    let mut prev = 0;
    for (at, text) in ins {
        out.push_str(&src[prev..*at]);
        out.push_str(text);
        prev = *at;
    }
    out.push_str(&src[prev..]);
    out
}

fn point_at(src: &str, byte: usize) -> Point {
    let before = &src.as_bytes()[..byte];
    let row = before.iter().filter(|b| **b == b'\n').count();
    let column = byte - before.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    Point { row, column }
}

/// Parse `src` with `ins` applied, answered in `src`'s own coordinates.
/// `old`: the first parse, reused incrementally.
pub(crate) fn parse_with_insertions(parser: &mut Parser, src: &str, ins: &Insertions, old: Option<&Tree>) -> Option<Tree> {
    let text = transformed(src, ins);
    parse_transformed(parser, &text, ins, old)
}

/// One parse per host statement, each over the transformed text restricted
/// to that statement and edited back to the file's coordinates.
pub(crate) fn parse_hosts(
    parser: &mut Parser,
    src: &str,
    ins: &Insertions,
    hosts: &[std::ops::Range<usize>],
) -> Vec<(std::ops::Range<usize>, Tree)> {
    let text = transformed(src, ins);
    let shifted = |at: usize, inclusive: bool| {
        at + ins.iter().filter(|(i, _)| *i < at || (inclusive && *i == at)).map(|(_, s)| s.len()).sum::<usize>()
    };
    let mut out = Vec::new();
    for h in hosts {
        let (start, end) = (shifted(h.start, false), shifted(h.end, true));
        let range = tree_sitter::Range {
            start_byte: start,
            end_byte: end,
            start_point: point_at(&text, start),
            end_point: point_at(&text, end),
        };
        if parser.set_included_ranges(&[range]).is_err() {
            continue;
        }
        if let Some(tree) = parse_transformed(parser, &text, ins, None) {
            out.push((h.clone(), tree));
        }
    }
    let _ = parser.set_included_ranges(&[]);
    out
}

fn parse_transformed(parser: &mut Parser, text: &str, ins: &Insertions, old: Option<&Tree>) -> Option<Tree> {
    // Each insertion's start in the transformed text, with its point: one
    // pass over the text for all of them.
    let mut sites: Vec<(usize, usize, Point)> = Vec::with_capacity(ins.len());
    let (mut shift, mut cursor, mut row, mut line_start) = (0usize, 0usize, 0usize, 0usize);
    let bytes = text.as_bytes();
    for (at, s) in ins {
        let start = at + shift;
        for (i, b) in bytes[cursor..start].iter().enumerate() {
            if *b == b'\n' {
                row += 1;
                line_start = cursor + i + 1;
            }
        }
        cursor = start;
        sites.push((start, s.len(), Point { row, column: start - line_start }));
        shift += s.len();
    }
    let old = old.map(|t| {
        let mut t = t.clone();
        for (start, len, p) in &sites {
            t.edit(&InputEdit {
                start_byte: *start,
                old_end_byte: *start,
                new_end_byte: start + len,
                start_position: *p,
                old_end_position: *p,
                new_end_position: Point { row: p.row, column: p.column + len },
            });
        }
        t
    });
    let mut tree = parser.parse(text, old.as_ref())?;
    // Back: delete each insertion, last first, so earlier offsets hold.
    for (start, len, p) in sites.into_iter().rev() {
        tree.edit(&InputEdit {
            start_byte: start,
            old_end_byte: start + len,
            new_end_byte: start,
            start_position: p,
            old_end_position: Point { row: p.row, column: p.column + len },
            new_end_position: p,
        });
    }
    Some(tree)
}

#[cfg(test)]
#[path = "proto_spike_tests.rs"]
mod tests;
