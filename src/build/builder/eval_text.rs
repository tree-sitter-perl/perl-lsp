//! Where a file runs text as code, and what the text can reach: the grammar
//! parses it, and the variables are read off the tree.

use std::collections::HashSet;

use super::{Kind, NodeExt};
use crate::cst::{Field, SyntaxForest};

/// What a text run as code can do to the variables around it.
pub(super) struct TextReach {
    /// The variables it names (`$x`, `@x`, `%x`, as declared).
    pub(super) names: HashSet<String>,
    /// Those of them it may write or hand on: named anywhere but where only
    /// their value is read, by the text's own answer among other things.
    /// What a replacement gives is a string, so it hands nothing on there.
    pub(super) written_for_its_string: HashSet<String>,
    /// It calls code of its own.
    pub(super) calls: bool,
}

/// What `text`, run as Perl, can reach.
/// `None` where it may reach a name it does not spell: it runs text of its
/// own (`runs_text`), or holds text no tree says anything of.
/// `patterns_run_text`: `LexicalHint::PatternsRunText` is on where it runs.
///
/// A name in a nested scope counts, whether or not the text declares it. A
/// symbolic reference (`${"x"}`) reaches package variables only, so it names
/// no lexical.
pub(super) fn reach_of(text: String, mut patterns_run_text: bool) -> Option<TextReach> {
    let mut reach = TextReach { names: HashSet::new(), written_for_its_string: HashSet::new(), calls: false };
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
        let plain = crate::cst::Climbed::default();
        // What a pragma of its own turns on is for a plugin to say, and none
        // reads the text.
        super::pipeline::survey(root, |n| patterns_run_text |= n.is(Kind::UseStatement));
        super::pipeline::survey(root, |n| {
            // The lines a format fills in are code no tree says anything of.
            unseen |= n.is(Kind::FormatContent) || runs_text(&syntax, n, src, || patterns_run_text);
            reach.calls |= crate::cst::do_file_path(n).is_some();
            reach.calls |= crate::cst::ARGUMENT_TAKERS.iter().any(|k| n.is(*k))
                && !crate::cst::callee_word(n, src).is_some_and(crate::model::builtins::is_builtin);
            if let Some(name) = crate::cst::variable_named(&syntax, n, src) {
                if !only_read(&syntax, n, src, &plain) {
                    reach.written_for_its_string.insert(name.clone());
                }
                reach.names.insert(name);
            }
            // An `s///e` replacement is code the grammar reads as a string.
            if let Some(code) = crate::cst::eval_replacement(n, src) {
                pending.extend(code.text(src).map(str::to_string));
            }
        });
        if unseen {
            return None;
        }
    }
    Some(reach)
}

/// Whether the variable at `n` is named only for a value the expression
/// around it computes a plain value from (`$h{$1} || ''`, `lc $x`), or that
/// is the text's own answer: nothing is stored through it or keeps it.
/// `plain` keeps what the text's operators answered.
fn only_read<'t>(syn: &SyntaxForest<'t>, n: tree_sitter::Node<'t>, src: &[u8], plain: &crate::cst::Climbed<bool>) -> bool {
    let mut at = n;
    while let Some(access) = crate::cst::subscript_of(syn, at) {
        at = access;
    }
    if crate::cst::is_written_through(syn, at, src) {
        return false;
    }
    let Some(at) = syn.lift(at) else { return true };
    let chooses = |k: Kind| {
        matches!(k, Kind::BinaryExpression | Kind::LowprecLogicalExpression | Kind::ConditionalExpression | Kind::ParenthesizedExpression)
    };
    plain.from(at, |p| !chooses(p.kind_of()), |n, above| {
        let Some(p) = n.up().map(|p| p.ts()) else { return true };
        match p.kind_of() {
            Kind::ExpressionStatement | Kind::SourceFile => true,
            // One of its operands is its value.
            k if chooses(k) => above.unwrap_or(true),
            Kind::UnaryExpression | Kind::RelationalExpression | Kind::EqualityExpression | Kind::StringContent => true,
            // A subscript (the container's own access was climbed above).
            Kind::HashElementExpression | Kind::ArrayElementExpression => true,
            Kind::Func1opCallExpression => {
                crate::cst::callee_word(p, src).is_some_and(|w| {
                    crate::model::builtins::is_builtin(w)
                        && !crate::model::builtins::assigns_argument(Some(w), 0)
                        && !crate::model::builtins::takes_its_container(w, 0)
                        && crate::model::builtins::list_end_edit(w).is_none()
                        && crate::model::builtins::takes_list_end(w).is_none()
                })
            }
            _ => false,
        }
    })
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
        // `do FILE` runs a file, which sees none of this one's lexicals.
        Kind::EvalExpression => crate::cst::do_file_path(n).is_none() && !n.elements().next().is_some_and(|o| o.is(Kind::Block)),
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
