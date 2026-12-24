//! Where a file runs text as code, and what the text can reach: the grammar
//! parses it, and the variables are read off the tree.

use std::collections::HashSet;

use super::{Kind, NodeExt};
use crate::cst::{Field, SyntaxForest};

/// The variables `text`, run as Perl, names (`$x`, `@x`, `%x`, as declared).
/// `None` where it may reach a name it does not spell: it runs text of its
/// own (`runs_text`), or holds text no tree says anything of.
/// `patterns_run_text`: `LexicalHint::PatternsRunText` is on where it runs.
///
/// A name in a nested scope counts, whether or not the text declares it. A
/// symbolic reference (`${"x"}`) reaches package variables only, so it names
/// no lexical.
pub(super) fn variables_named(text: String, mut patterns_run_text: bool) -> Option<HashSet<String>> {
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
        // What a pragma of its own turns on is for a plugin to say, and none
        // reads the text.
        super::pipeline::survey(root, |n| patterns_run_text |= n.is(Kind::UseStatement));
        super::pipeline::survey(root, |n| {
            // The lines a format fills in are code no tree says anything of.
            unseen |= n.is(Kind::FormatContent) || runs_text(&syntax, n, src, || patterns_run_text);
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

/// Whether `n` runs text as code where it stands. A `format`'s lines run at
/// its `write`, and only leave a string in the variables they cut (`^<<<`).
/// The one answer for a file's own nodes and for those
/// of a text it runs.
pub(super) fn runs_text<'t>(
    syn: &SyntaxForest<'t>,
    n: tree_sitter::Node<'t>,
    src: &[u8],
    patterns_run_text: impl FnOnce() -> bool,
) -> bool {
    match n.kind_of() {
        Kind::EvalExpression => !n.elements().next().is_some_and(|o| o.is(Kind::Block)),
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
            n.field_text(Field::Function, src).is_some_and(crate::model::builtins::runs_its_text)
        }
        // A bare `evalbytes;` runs `$_`.
        Kind::Bareword => {
            n.text(src).is_some_and(crate::model::builtins::runs_its_text) && !crate::cst::is_name_slot(syn, n)
        }
        // `/ee` runs what the replacement gives.
        Kind::SubstitutionRegexp => n.field_text(Field::Modifiers, src).is_some_and(|m| m.matches('e').count() > 1),
        // A pattern's `(?{ … })` is code, and one may come out of a variable
        // where a pragma lets it.
        Kind::RegexpContent => {
            n.text(src).is_some_and(crate::model::conventions::pattern_holds_code)
                || n.elements().next().is_some() && patterns_run_text()
        }
        _ => false,
    }
}
