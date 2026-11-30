//! The reparse phase for Perl prototypes (`docs/adr/reparse-stratification.md`).
//!
//! A parenless call takes every element to its right unless its callee's
//! prototype says it is a named unary operator, and the grammar cannot see
//! a prototype. So the first parse reads `isa => ArrayRef[Str], default => 1`
//! as `ArrayRef([Str], default => 1)`. This plans the parentheses the
//! prototypes imply, parses the text with them in, and edits them back out
//! of the tree: every node of the corrected tree then sits at its position
//! in the file as written, and the parentheses are zero-width tokens. No
//! reader maps a span.

use std::collections::{HashMap, HashSet};
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

use crate::build::plugin::PluginRegistry;
use crate::cst::perl::{Field, Kind};
use crate::cst::NodeExt;
use crate::model::conventions::prototype_is_unary;

/// What the pre-walk pass collects for the plan: the prototypes the file
/// declares, the modules it uses, and its parenless calls.
#[derive(Default)]
pub(super) struct PrototypeSurvey<'t> {
    /// Each declared sub: whether its prototype is unary, by the attribute
    /// (`:prototype($)`) and by the parentheses after the name (`sub f($)`)
    /// where the grammar read them as a prototype. Whether `signatures` is
    /// on there is the grammar's call: the feature mostly arrives through a
    /// module that re-imports it, which no `use` line in the file names.
    declared: HashMap<&'t str, Declared>,
    modules: HashSet<&'t str>,
    calls: Vec<Node<'t>>,
}

#[derive(Default, Clone, Copy)]
struct Declared {
    attribute: Option<bool>,
    parens: Option<bool>,
}

/// Byte offsets in the file, ascending, and the text put at each.
pub(super) type Insertions = Vec<(usize, &'static str)>;

impl<'t> PrototypeSurvey<'t> {
    pub(super) fn visit(&mut self, n: Node<'t>, src: &'t [u8]) {
        match n.kind_of() {
            Kind::AmbiguousFunctionCallExpression => self.calls.push(n),
            Kind::SubroutineDeclarationStatement => {
                let Some(name) = n.field_text(Field::Name, src) else { return };
                let d = self.declared.entry(name).or_default();
                if let Some(text) = n.elements().find(|c| c.is(Kind::Prototype)).and_then(|p| p.text(src)) {
                    let slots = text.trim().trim_start_matches('(').trim_end_matches(')');
                    d.parens = Some(prototype_is_unary(slots));
                }
                for attr in n.field(Field::Attributes).into_iter().flat_map(|l| l.elements()) {
                    if attr.field_text(Field::Name, src) == Some("prototype") {
                        d.attribute = Some(attr.field_text(Field::Value, src).is_some_and(prototype_is_unary));
                    }
                }
            }
            Kind::UseStatement => {
                if let Some(module) = n.field_text(Field::Module, src) {
                    self.modules.insert(module);
                }
            }
            _ => {}
        }
    }

    /// The parentheses the prototypes in force imply; empty when no call
    /// reads differently with them.
    pub(super) fn plan(&self, src: &[u8], plugins: &PluginRegistry) -> Insertions {
        if self.calls.is_empty() {
            return Vec::new();
        }
        // TODO(cross-file-prototypes), owner: the whole-program epic. A unary
        // prototype another file's SOURCE declares (`sub isaFilename($)` in a
        // module this file uses) belongs in this set too: the sub's prototype
        // is a fact on its symbol, projected on the Surface, and a file that
        // uses the declaring module reads it here unless it declares the name
        // itself. That makes a file's parse a function of its dependencies'
        // facts, so the engine has to rebuild a consumer when the fact lands
        // or moves and stamp a stored analysis by the facts it was built with.
        // A module's generated subs, unless the file declares the name.
        let mut unary: HashSet<&str> = plugins
            .prototypes()
            .filter(|m| self.modules.contains(m.module.as_str()) && prototype_is_unary(&m.prototype))
            .flat_map(|m| m.names.iter().map(String::as_str))
            .filter(|name| !self.declared.contains_key(name))
            .collect();
        for (name, d) in &self.declared {
            if d.attribute.or(d.parens) == Some(true) {
                unary.insert(name);
            }
        }
        if unary.is_empty() {
            return Vec::new();
        }
        let mut out: Insertions = Vec::new();
        for call in &self.calls {
            let Some(operand) = operand(*call, src, &unary) else { continue };
            let Some(callee) = call.field(Field::Function) else { continue };
            let end = effective_end(operand, src, &unary);
            // Nothing swallowed: `f $x;` already reads as `f($x)`.
            if end == call.end_byte() {
                continue;
            }
            out.push((callee.end_byte(), "("));
            out.push((end, ")"));
        }
        // At one offset a close comes before an open.
        out.sort_by_key(|(at, text)| (*at, *text == "("));
        out
    }
}

/// The one argument a unary callee takes: the first element, cut down its
/// left side past every operator that binds looser than a named unary
/// operator (`f $x < 3` is `f($x) < 3`; `ArrayRef[Str] | Undef` is
/// `ArrayRef([Str]) | Undef`).
fn operand<'t>(call: Node<'t>, src: &[u8], unary: &HashSet<&str>) -> Option<Node<'t>> {
    let callee = call.field_text(Field::Function, src)?;
    if !unary.contains(callee) {
        return None;
    }
    let args = call.field(Field::Arguments)?;
    let mut operand = if args.is(Kind::ListExpression) { crate::cst::nth_element(args, 0)? } else { args };
    loop {
        let left = match operand.kind_of() {
            Kind::RelationalExpression | Kind::EqualityExpression | Kind::AssignmentExpression => {
                operand.field(Field::Left)
            }
            Kind::ConditionalExpression => operand.field(Field::Condition),
            Kind::BinaryExpression => operand
                .field_text(Field::Operator, src)
                .is_some_and(|o| matches!(o, "|" | "&" | "^" | "&&" | "||" | "//" | ".." | "..."))
                .then(|| operand.field(Field::Left))
                .flatten(),
            _ => None,
        };
        match left {
            Some(left) => operand = left,
            None => return Some(operand),
        }
    }
}

/// Where `node` ends once the unary calls on its right edge give back what
/// they swallowed.
fn effective_end(node: Node<'_>, src: &[u8], unary: &HashSet<&str>) -> usize {
    if node.is(Kind::AmbiguousFunctionCallExpression) {
        if let Some(operand) = operand(node, src, unary) {
            return effective_end(operand, src, unary);
        }
    }
    match node.elements().last() {
        Some(last) if last.end_byte() == node.end_byte() => effective_end(last, src, unary),
        _ => node.end_byte(),
    }
}

/// `src` parsed with `ins` in it, reusing `first`, and read in `src`'s own
/// coordinates. `None` when the text is not UTF-8 or the parser gives up.
pub(super) fn parse_with_insertions(parser: &mut Parser, src: &[u8], ins: &Insertions, first: &Tree) -> Option<Tree> {
    let src = std::str::from_utf8(src).ok()?;
    let mut text = String::with_capacity(src.len() + ins.len());
    // Each insertion's start in the transformed text, with its point: one
    // pass over the text for all of them.
    let mut sites: Vec<(usize, usize, Point)> = Vec::with_capacity(ins.len());
    let (mut prev, mut row, mut line_start) = (0usize, 0usize, 0usize);
    for (at, s) in ins {
        let base = text.len();
        let gap = &src[prev..*at];
        if let Some(i) = gap.rfind('\n') {
            row += gap.bytes().filter(|b| *b == b'\n').count();
            line_start = base + i + 1;
        }
        text.push_str(gap);
        let start = text.len();
        sites.push((start, s.len(), Point { row, column: start - line_start }));
        text.push_str(s);
        prev = *at;
    }
    text.push_str(&src[prev..]);

    let mut old = first.clone();
    for (start, len, p) in &sites {
        old.edit(&InputEdit {
            start_byte: *start,
            old_end_byte: *start,
            new_end_byte: start + len,
            start_position: *p,
            old_end_position: *p,
            new_end_position: Point { row: p.row, column: p.column + len },
        });
    }
    let mut tree = parser.parse(&text, Some(&old))?;
    // Last first, so the earlier offsets still hold.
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
#[path = "prototypes_tests.rs"]
mod tests;
