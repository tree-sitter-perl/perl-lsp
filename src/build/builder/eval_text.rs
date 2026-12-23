//! What the text of a string eval can reach: the grammar parses it, and the
//! variables are read off the tree.

use std::collections::HashSet;

use super::{Kind, NodeExt};
use crate::cst::{Field, SyntaxForest};

/// The variables `text`, run as Perl, names (`$x`, `@x`, `%x`, as declared).
/// `None` where it may reach a name it does not spell: it runs text of its
/// own (`eval $s`, `s/…/…/ee`, a code block in a pattern), or the grammar
/// cannot read all of it.
///
/// A name in a nested scope counts, whether or not the text declares it. A
/// symbolic reference (`${"x"}`) reaches package variables only, so it names
/// no lexical.
pub(super) fn variables_named(text: String) -> Option<HashSet<String>> {
    let mut names = HashSet::new();
    let mut pending = vec![text];
    while let Some(mut text) = pending.pop() {
        // As perl does before it compiles the text: a token that ends the
        // text (`\${^LAST_FH}`) ends at a line end.
        text.push_str("\n;");
        let tree = super::with_fragment_parser(|p| p.parse(&text, None))?;
        let (root, src) = (tree.root_node(), text.as_bytes());
        if root.has_error() {
            return None;
        }
        let syntax = SyntaxForest::new(root);
        let mut unseen = false;
        super::pipeline::survey(root, |n| {
            unseen |= runs_text(n, src);
            names.extend(crate::cst::variable_named(&syntax, n, src));
            // An `s///e` replacement is code the grammar reads as a string.
            if let Some(code) = crate::cst::eval_replacement(n, src) {
                pending.extend(code.text(src).map(str::to_string));
            }
        });
        if unseen {
            return None;
        }
    }
    Some(names)
}

/// Whether `n` runs text as code where it stands.
fn runs_text(n: tree_sitter::Node, src: &[u8]) -> bool {
    match n.kind_of() {
        Kind::EvalExpression => !n.elements().next().is_some_and(|o| o.is(Kind::Block)),
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
            n.field_text(Field::Function, src).is_some_and(crate::model::builtins::runs_its_text)
        }
        // `/ee` runs what the replacement gives.
        Kind::SubstitutionRegexp => n.field_text(Field::Modifiers, src).is_some_and(|m| m.matches('e').count() > 1),
        // The grammar reads a pattern's `(?{ … })` as pattern text.
        Kind::RegexpContent => n.text(src).is_some_and(|t| t.contains("(?{") || t.contains("(??{")),
        _ => false,
    }
}
