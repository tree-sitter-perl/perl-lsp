//! Arity/return classification: which arity branch a `return` guards,
//! agreement folding across arms, and return-delegation chain helpers.

use super::*;
use crate::model::file_analysis::Lengths;

/// What `cond`, coming out as `holds`, says of how many values the lists it
/// counts hold: each array it tests, with the lengths left. What it says
/// whatever else it tests: of `A && B` that holds, and of `A || B` that does
/// not, each side; of the other outcome, nothing.
pub(super) fn length_tests<'t>(cond: Node<'t>, holds: bool, source: &[u8]) -> Vec<(Node<'t>, Lengths)> {
    let mut found = Vec::new();
    let mut stack = vec![(cond, holds)];
    while let Some((cond, holds)) = stack.pop() {
        match cond.kind_of() {
            Kind::UnaryExpression if raw_leading_op(cond, source) == "!" => stack.extend(cond.field(Field::Operand).map(|c| (c, !holds))),
            Kind::LogicalNotExpression => stack.extend(crate::cst::nth_element(cond, 0).map(|c| (c, !holds))),
            Kind::BinaryExpression | Kind::LowprecLogicalExpression => {
                let both = match raw_mid_op(cond, source).as_str() {
                    "&&" | "and" => holds,
                    "||" | "or" => !holds,
                    _ => false,
                };
                if both {
                    stack.extend([Field::Right, Field::Left].into_iter().filter_map(|f| Some((cond.field(f)?, holds))));
                }
            }
            Kind::EqualityExpression | Kind::RelationalExpression => found.extend(compared_length(cond, holds, source)),
            _ => {
                let lengths = if holds { Lengths::AtLeast(1) } else { Lengths::Exactly(0) };
                found.extend(counted_array(cond, source).map(|a| (a, lengths)));
            }
        }
    }
    found
}

/// `length_tests` for a comparison of an array's length with a number, on
/// either side of it.
fn compared_length<'t>(cond: Node<'t>, holds: bool, source: &[u8]) -> Option<(Node<'t>, Lengths)> {
    let (left, right) = (cond.field(Field::Left)?, cond.field(Field::Right)?);
    let op = raw_mid_op(cond, source);
    let (array, op, n) = match (counted_array(left, source), extract_numeric(right, source)) {
        (Some(a), Some(n)) => (a, op.as_str(), n),
        _ => {
            let mirrored = match op.as_str() {
                "<" => ">",
                ">" => "<",
                "<=" => ">=",
                ">=" => "<=",
                op => op,
            };
            (counted_array(right, source)?, mirrored, extract_numeric(left, source)?)
        }
    };
    let (from, upto) = (Lengths::AtLeast, Lengths::AtMost);
    Some((array, match (op, holds) {
        ("==", true) | ("!=", false) => Lengths::Exactly(n),
        ("==", false) | ("!=", true) => Lengths::Except(n),
        (">", true) | ("<=", false) => from(n.checked_add(1)?),
        (">=", true) | ("<", false) => from(n),
        ("<", true) | (">=", false) => upto(n.checked_sub(1)?),
        ("<=", true) | (">", false) => upto(n),
        _ => return None,
    }))
}

/// The array whose length `node` is where a number or a truth is read:
/// `@x`, `scalar(@x)`.
fn counted_array<'t>(node: Node<'t>, source: &[u8]) -> Option<Node<'t>> {
    let is_array = |n: Node<'t>| matches!(n.kind_of(), Kind::Array | Kind::ArrayDerefExpression);
    if is_array(node) {
        return Some(node);
    }
    crate::cst::callee_word(node, source).filter(|w| crate::model::builtins::gives_operand_as_one_value(w))?;
    match crate::cst::call_args(node)[..] {
        [a] if is_array(a) => Some(a),
        _ => None,
    }
}

/// The calls that pass a test of `@_` in `cond` coming out as `holds`, by
/// how many arguments they pass.
pub(super) fn arity_tested(cond: Node, holds: bool, source: &[u8]) -> Option<ArityBranch> {
    length_tests(cond, holds, source)
        .into_iter()
        .filter(|(a, _)| crate::cst::names_arg_array(*a, source))
        .find_map(|(_, lengths)| match lengths {
            Lengths::Exactly(0) => Some(ArityBranch::Zero),
            Lengths::Exactly(n) => Some(ArityBranch::Exact(n)),
            Lengths::AtMost(n) => Some(ArityBranch::AtMost(n)),
            Lengths::AtLeast(n) => Some(ArityBranch::AtLeast(n)),
            Lengths::Except(_) => None,
        })
}

/// Extract a small unsigned numeric literal from a `number` node.
fn extract_numeric(node: tree_sitter::Node, source: &[u8]) -> Option<u32> {
    if !node.is(Kind::Number) {
        return None;
    }
    node.utf8_text(source).ok()?.trim().parse::<u32>().ok()
}


/// Read the raw bytes between two sibling nodes to recover the
/// postfix keyword (`if` / `unless` / `while` / …). Used because
/// tree-sitter-perl shares one node kind for both `if` and `unless`.
pub(super) fn connector_keyword_between(
    left: tree_sitter::Node,
    right: tree_sitter::Node,
    source: &[u8],
) -> Option<String> {
    let start = left.end_byte();
    let end = right.start_byte();
    if end <= start {
        return None;
    }
    let between = std::str::from_utf8(&source[start..end]).ok()?.trim();
    for kw in ["unless", "if", "while", "until"] {
        if between == kw || between.starts_with(kw) && between.trim() == kw {
            return Some(kw.to_string());
        }
        if between.split_whitespace().next() == Some(kw) {
            return Some(kw.to_string());
        }
    }
    None
}

pub(super) fn raw_leading_op(node: tree_sitter::Node, source: &[u8]) -> String {
    // Operator is an anonymous child between start and the first named
    // child (operand). Read the bytes before the operand node as written:
    // a paren around the operand is not part of the operator.
    let Some(operand) = node.field_raw(Field::Operand) else {
        return String::new();
    };
    let start = node.start_byte();
    let end = operand.start_byte();
    std::str::from_utf8(&source[start..end])
        .unwrap_or("")
        .trim()
        .to_string()
}

pub(super) fn raw_mid_op(node: tree_sitter::Node, source: &[u8]) -> String {
    let Some(left) = node.field_raw(Field::Left) else {
        return String::new();
    };
    let Some(right) = node.field_raw(Field::Right) else {
        return String::new();
    };
    let start = left.end_byte();
    let end = right.start_byte();
    std::str::from_utf8(&source[start..end])
        .unwrap_or("")
        .trim()
        .to_string()
}


/// Strip a `Pkg::Sub::` prefix from a sub-name identifier, returning the bare
/// trailing component. `"Foo::Bar::baz"` → `"baz"`; `"baz"` → `"baz"`. Pure
/// string op — does not consult the symbol table or package state.
pub(super) fn bare_name(s: &str) -> &str {
    crate::model::file_analysis::split_qualified(s, &crate::model::conventions::PERL_SPELLINGS).1
}

/// The package a name spells itself (`Foo::Bar::baz` → `Foo::Bar`).
pub(super) fn qualifier_of(name: &str) -> Option<String> {
    crate::model::file_analysis::split_qualified(name, &crate::model::conventions::PERL_SPELLINGS).0.map(str::to_string)
}

/// Find the `varname` child of a variable node (`scalar`/`array`/`hash`/etc.).
/// The grammar aliases its `_var_indirob` into a `varname` node whose text
/// is the bare variable name — no sigil, no braces. For `${foo}` the outer
/// `scalar` text is `${foo}` but the `varname` child text is just `foo`;
/// for `$:whatever` it's whatever TSP decided is the name token.
///
/// For `${$hash{k}}` and other nontrivial derefs the varname child is a
/// `block` — callers that only want a simple identifier should check the
/// returned node's kind (`varname` text is only meaningful for the
/// identifier form).
pub(super) fn find_varname_child<'a>(node: Node<'a>) -> Option<Node<'a>> {
    crate::cst::varname_child(node)
}

/// Find a directly-contained `code_deref_expression` in `node` (the grammar
/// wraps it in a `function` node inside a call's `function` field).
pub(super) fn code_deref_in<'a>(node: Node<'a>) -> Option<Node<'a>> {
    if node.is(Kind::CodeDerefExpression) {
        return Some(node);
    }
    for i in 0..node.named_child_count() {
        let child = node.named_child(i)?;
        if child.is(Kind::CodeDerefExpression) {
            return Some(child);
        }
    }
    None
}

/// The deref operand inside `&{ EXPR }` — `code_deref_expression`'s child is a
/// `block` wrapping `expression_statement(EXPR)`. Returns the inner EXPR node
/// (typically a `scalar`) so callers can type/navigate the symbolic target.
pub(super) fn code_deref_operand<'a>(code_deref: Node<'a>) -> Option<Node<'a>> {
    let block = code_deref.named_child(0)?;
    if !block.is(Kind::Block) {
        // Defensive: future grammar may inline the expression.
        return Some(block);
    }
    let stmt = block.named_child(0)?;
    if stmt.is(Kind::ExpressionStatement) {
        stmt.named_child(0)
    } else {
        Some(stmt)
    }
}

/// Find the `data_section` node (the region after `__END__` / `__DATA__`)
/// among a `source_file`'s direct children, if any.
pub(super) fn find_data_section<'a>(root: Node<'a>) -> Option<Node<'a>> {
    for i in 0..root.child_count() {
        let child = root.child(i)?;
        if child.is(Kind::DataSection) {
            return Some(child);
        }
    }
    None
}

/// Collect `subroutine_declaration_statement` nodes from a re-parsed
/// data-section tree. Recurses through wrappers (a second `__END__` inside
/// the section parks its tail in a nested `data_section`, which we don't
/// descend — it isn't Perl). POD blocks parse as `pod` nodes and are
/// skipped by virtue of not being subroutine declarations.
pub(super) fn collect_data_section_subs<'a>(node: Node<'a>, out: &mut Vec<Node<'a>>) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind_of() {
            Kind::SubroutineDeclarationStatement => out.push(child),
            // Don't mine a nested data_section — its bytes are payload, not code.
            Kind::DataSection => {}
            _ => collect_data_section_subs(child, out),
        }
    }
}

/// Extract positional `ParamInfo`s from a re-parsed data-section sub. Reads
/// the sub's own `(...)` signature when present (Perl 5.20+ signatures); the
/// classic `my ($a, $b) = @_;` idiom is left to the empty-params default —
/// data-section subs only need navigability, not full type inference.
pub(super) fn extract_data_section_params(sub_node: Node, source: &[u8]) -> Vec<ParamInfo> {
    let mut params = Vec::new();
    let mut sig = None;
    for i in 0..sub_node.child_count() {
        if let Some(c) = sub_node.child(i) {
            if c.is(Kind::Signature) {
                sig = Some(c);
                break;
            }
        }
    }
    let Some(sig) = sig else { return params };
    for i in 0..sig.named_child_count() {
        let Some(p) = sig.named_child(i) else { continue };
        if matches!(p.kind_of(), Kind::Scalar | Kind::Array | Kind::Hash) {
            if let Ok(text) = p.utf8_text(source) {
                params.push(ParamInfo {
                    name: text.to_string(),
                    default: None,
                    pass: super::visit_decl::slurpy_pass(p),
                    key: None, invocant: crate::model::file_analysis::Invocant::No,
                    binding_site: None,
                });
            }
        }
    }
    params
}

