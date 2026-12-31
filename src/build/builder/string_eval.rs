//! What the code in a string `eval` imports and declares.
//!
//! `eval "use Storable qw(freeze); 1"` runs the `use` in the package around
//! it, so the string is parsed as Perl and its imports join the file's. A sub
//! it declares outlives it too, but no symbol stands for one: a rename must
//! not rewrite the string. A pragma or a lexical ends with the eval.

use super::*;
use crate::model::conventions::PERL_SEP;
use crate::model::file_analysis::{ComputedSub, NamedBy, Piece, StringPattern};

/// Stands for a part of the string the source does not fix.
const UNKNOWN_PART: &str = "__unknown_part__";

/// How many spellings of one string are read, and how long each may be. A
/// string that imports is a line or two.
const SPELLINGS: usize = 64;
const SPELLING_BYTES: usize = 16 * 1024;

impl<'a> Builder<'a> {
    pub(super) fn record_string_eval_declarations(&mut self, eval: Node<'a>) {
        let Some(operand) = crate::cst::NodeExt::elements(&eval).next().filter(|o| !o.is(Kind::Block)) else { return };
        let span = node_to_span(eval);
        for spelling in self.string_patterns(operand).iter().take(SPELLINGS) {
            let code = code_of(spelling, operand.is(Kind::InterpolatedStringLiteral));
            if code.len() > SPELLING_BYTES || !["use", "import", "sub"].iter().any(|word| code.contains(word)) {
                continue;
            }
            let found = declared_in(&code);
            for (package, module, words) in found.imports {
                self.push_import_row(&module, package, words.iter().map(String::as_str), span);
            }
            for (package, name) in found.subs {
                let written_in = self.import_scope_at(eval.start_position()).package().to_string();
                let full = match &package {
                    Some(package) if name.around_last(PERL_SEP).is_none() => {
                        let mut full = pattern_of(package);
                        full.push(Piece::Text(PERL_SEP.to_string()));
                        full.then(&name)
                    }
                    _ => name,
                };
                self.computed_subs.push(ComputedSub::new(&full, written_in, NamedBy::Eval, span));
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
            Piece::Gap | Piece::Here => code.push_str(UNKNOWN_PART),
        }
    }
    code
}

/// `text` of `code_of`, with the parts the source does not fix as gaps.
fn pattern_of(text: &str) -> StringPattern {
    let mut out = StringPattern::default();
    for (i, part) in text.split(UNKNOWN_PART).enumerate() {
        if i > 0 {
            out.push(Piece::Gap);
        }
        out.push(Piece::Text(part.to_string()));
    }
    out
}

/// What outlives the eval of some code, each with the package the code names
/// for itself.
#[derive(Default)]
struct Declared {
    /// Each `use` and `->import`: the module, and what it asks for (nothing
    /// where that can't be read).
    imports: Vec<(Option<String>, String, Vec<String>)>,
    subs: Vec<(Option<String>, StringPattern)>,
}

fn declared_in(code: &str) -> Declared {
    let src = code.as_bytes();
    let mut out = Declared::default();
    let Some(tree) = create_parser().parse(code, None) else { return out };
    let text = |n: Node| n.utf8_text(src).unwrap_or_default().to_string();
    let mut package = None;
    let mut todo = vec![tree.root_node()];
    while let Some(node) = todo.pop() {
        let (module, list) = match node.kind_of() {
            Kind::PackageStatement => {
                package = node.field(Field::Name).map(text);
                (None, None)
            }
            Kind::SubroutineDeclarationStatement => {
                if let Some(name) = node.field(Field::Name).filter(|_| node.field(Field::Lexical).is_none()) {
                    out.subs.push((package.clone(), pattern_of(&text(name))));
                }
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
            out.imports.push((package.clone(), module, words.into_iter().filter(|_| read).map(|(word, _)| word.into()).collect()));
        }
        let inner: Vec<_> = crate::cst::NodeExt::elements(&node).collect();
        todo.extend(inner.into_iter().rev());
    }
    out
}
