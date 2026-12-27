//! What the code in a string `eval` imports.
//!
//! `eval "use Storable qw(freeze); 1"` runs the `use` in the package around
//! it, so the string is parsed as Perl and its imports join the file's. Only
//! what outlives the eval is read: a pragma or a lexical ends with it.

use super::*;
use crate::model::file_analysis::{Piece, StringPattern};

/// Stands for a part of the string the source does not fix.
const UNKNOWN_PART: &str = "__unknown_part__";

/// How many spellings of one string are read, and how long each may be. A
/// string that imports is a line or two.
const SPELLINGS: usize = 64;
const SPELLING_BYTES: usize = 16 * 1024;

impl<'a> Builder<'a> {
    pub(super) fn record_string_eval_imports(&mut self, eval: Node<'a>) {
        let Some(operand) = crate::cst::NodeExt::elements(&eval).next().filter(|o| !o.is(Kind::Block)) else { return };
        let span = node_to_span(eval);
        for spelling in self.string_patterns(operand).iter().take(SPELLINGS) {
            let code = code_of(spelling, operand.is(Kind::InterpolatedStringLiteral));
            if code.len() > SPELLING_BYTES || !(code.contains("use") || code.contains("import")) {
                continue;
            }
            for (package, module, words) in imports_in(&code) {
                self.push_import_row(&module, package, words.iter().map(String::as_str), span);
            }
        }
    }
}

/// The code `spelling` holds. An interpolating string escapes what it wants
/// left alone (`\$x`).
fn code_of(spelling: &StringPattern, interpolates: bool) -> String {
    let mut code = String::new();
    for piece in spelling.pieces() {
        match piece {
            Piece::Text(text) if interpolates => {
                let mut chars = text.chars().peekable();
                while let Some(c) = chars.next() {
                    match chars.peek() {
                        Some(next) if c == '\\' && !next.is_alphanumeric() => code.extend(chars.next()),
                        _ => code.push(c),
                    }
                }
            }
            Piece::Text(text) => code.push_str(text),
            Piece::Gap => code.push_str(UNKNOWN_PART),
        }
    }
    code
}

/// Each `use` and `->import` in `code`: the package it names for itself, the
/// module, and what it asks for (nothing where that can't be read).
fn imports_in(code: &str) -> Vec<(Option<String>, String, Vec<String>)> {
    let src = code.as_bytes();
    let Some(tree) = create_parser().parse(code, None) else { return vec![] };
    let text = |n: Node| n.utf8_text(src).unwrap_or_default().to_string();
    let mut out = Vec::new();
    let mut package = None;
    let mut todo = vec![tree.root_node()];
    while let Some(node) = todo.pop() {
        let (module, list) = match node.kind_of() {
            Kind::PackageStatement => {
                package = node.field(Field::Name).map(text);
                (None, None)
            }
            Kind::UseStatement if !crate::cst::is_negated_use(node) => (node.field(Field::Module), crate::cst::argument_list(node)),
            Kind::MethodCallExpression if node.field(Field::Method).map(text).as_deref() == Some(crate::model::conventions::IMPORT_SUB) => {
                (node.field(Field::Invocant).filter(|i| matches!(i.kind_of(), Kind::Bareword | Kind::Package)), crate::cst::argument_list(node))
            }
            _ => (None, None),
        };
        if let Some(module) = module.map(text).filter(|m| !m.contains(UNKNOWN_PART)) {
            let (words, unread) = list.map_or((vec![], false), |list| {
                crate::cst::string_list_with_residue(list, src, &mut |n| match n.kind_of() {
                    Kind::Bareword => KnownText::word(n, src).map(|word| (word, node_to_span(n))).into_iter().collect(),
                    _ => vec![],
                })
            });
            let read = !unread && words.iter().all(|(word, _)| !word.contains(UNKNOWN_PART));
            out.push((package.clone(), module, words.into_iter().filter(|_| read).map(|(word, _)| word.into()).collect()));
        }
        let inner: Vec<_> = crate::cst::NodeExt::elements(&node).collect();
        todo.extend(inner.into_iter().rev());
    }
    out
}
