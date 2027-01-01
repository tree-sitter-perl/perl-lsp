//! What an operator gives. A class may overload any of them
//! (`perldoc overload`), so what the operator itself makes is the whole
//! answer only over operands no object can be; over others it is a guess.

use super::*;
use crate::model::witnesses::{Composite, StatedType, WitnessAttachment, WitnessPayload};

impl<'a> Builder<'a> {
    /// What `node` gives: `plain`, or what an operand's class answers where
    /// it overloads the operator `node` applies.
    // TODO(overloads-left-out): `"$a $b"` runs `.`, `<$it>` runs `<>`, `-e $p`
    // runs `-X`, and `@$x` runs `@{}`: each is typed as the operator's own.
    // Rule: the first three are this payload with the named key; a deref asks
    // the class for the container it hands back.
    // TODO(postfix-old-value): `$n++` is typed as what it leaves in `$n`,
    // where Perl gives what `$n` held. Rule: the write holds the operator's
    // value and the expression the old one.
    pub(super) fn operator_payload(&mut self, node: Node<'a>, plain: StatedType) -> WitnessPayload {
        use crate::model::conventions;
        // `=~` and `!~` run their pattern; no class overloads them.
        if crate::cst::pattern_op(node, self.source).is_some() {
            return plain.into();
        }
        let op = self.get_operator_text(node);
        let (op, sides) = match node.kind_of() {
            Kind::PostincExpression | Kind::PreincExpression => (op, [node.field(Field::Operand), None]),
            Kind::UnaryExpression => (op.map(|op| if op == "-" { conventions::NEGATION.into() } else { op }), [node.field(Field::Operand), None]),
            Kind::LogicalNotExpression => (Some("!".into()), [node.field(Field::Operand), None]),
            Kind::BinaryExpression | Kind::EqualityExpression | Kind::RelationalExpression | Kind::AssignmentExpression => {
                (op, [node.field(Field::Left), node.field(Field::Right)])
            }
            Kind::Func1opCallExpression | Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
                let mut args = self.extract_call_args(node).into_iter();
                let name = crate::cst::callee_word(node, self.source).and_then(conventions::overloaded_builtin);
                (name.map(str::to_string), [args.next(), args.next()])
            }
            _ => return plain.into(),
        };
        let Some(op) = op else { return plain.into() };
        if sides.iter().flatten().all(|side| self.is_plain(*side)) {
            return plain.into();
        }
        let [left, right] = sides.map(|side| {
            let side = side?;
            self.emit_expr_witness(side);
            Some(WitnessAttachment::Expr(node_to_span(side)))
        });
        WitnessPayload::Composite(Box::new(Composite::operator(&op, left, right, plain)))
    }

    /// The operands of the overloadable operator `node` is.
    fn operands(&self, node: Node<'a>) -> Option<Vec<Node<'a>>> {
        let sides = |fields: &[Field]| Some(fields.iter().filter_map(|f| node.field(*f)).collect());
        match node.kind_of() {
            // No class overloads `=~`.
            Kind::BinaryExpression if crate::cst::pattern_op(node, self.source).is_some() => None,
            Kind::BinaryExpression | Kind::EqualityExpression | Kind::RelationalExpression | Kind::AssignmentExpression => {
                sides(&[Field::Left, Field::Right])
            }
            Kind::PostincExpression | Kind::PreincExpression | Kind::LogicalNotExpression | Kind::UnaryExpression => sides(&[Field::Operand]),
            _ => crate::cst::callee_word(node, self.source)
                .is_some_and(|name| crate::model::conventions::overloaded_builtin(name).is_some())
                .then(|| self.extract_call_args(node)),
        }
    }

    /// Whether the text of `node` alone says that no value of it is an
    /// object: a literal, a count, what a builtin makes, a variable the
    /// runtime sets, and an operator over those.
    fn is_plain(&self, node: Node<'a>) -> bool {
        // Kept for each operator met, and walked without recursion: a chain
        // of N strings joined by `.` asks at each of its N operators.
        let mut asked = vec![node];
        while let Some(&n) = asked.last() {
            if self.plain_already(n).is_none() {
                let of = self.operands(n).unwrap_or_default();
                let known: Vec<Option<bool>> = of.iter().map(|o| self.plain_already(*o)).collect();
                let refuted = of.is_empty() || known.contains(&Some(false));
                if let Some(next) = known.iter().position(Option::is_none).filter(|_| !refuted) {
                    asked.push(of[next]);
                    continue;
                }
                self.keep_plain(n, !refuted);
            }
            asked.pop();
        }
        self.plain_already(node) == Some(true)
    }

    /// Whether `node` is plain where that needs no operand: what is no
    /// operator, and an operator answered before.
    fn plain_already(&self, node: Node<'a>) -> Option<bool> {
        if self.operands(node).is_some() {
            let Some(at) = self.syntax.lift(node) else { return Some(false) };
            return self.plain_operators.borrow().get(&at.id()).copied();
        }
        // A builtin with a return of its own makes it: it hands on no object.
        let gives = |word: &str| self.runs_builtin(word, node) && crate::model::builtins::builtin_returns(crate::model::conventions::core_function(word)).is_some();
        Some(match node.kind_of() {
            Kind::Number | Kind::StringLiteral | Kind::InterpolatedStringLiteral => true,
            Kind::Array | Kind::Hash | Kind::Arraylen | Kind::ArrayDerefExpression | Kind::HashDerefExpression | Kind::ArraylenDerefExpression => true,
            Kind::BinaryExpression | Kind::MatchRegexp | Kind::SubstitutionRegexp | Kind::TransliterationExpression => {
                crate::cst::pattern_op(node, self.source).is_some()
            }
            Kind::Scalar => crate::cst::canonical_var_name(node, self.source).is_some_and(|v| crate::model::builtins::variable_holds(&v).is_some()),
            Kind::Func0opCallExpression => node.child(0).and_then(|w| w.utf8_text(self.source).ok()).is_some_and(gives),
            _ => crate::cst::callee_word(node, self.source).is_some_and(gives),
        })
    }

    fn keep_plain(&self, node: Node<'a>, plain: bool) {
        if let Some(at) = self.syntax.lift(node) {
            self.plain_operators.borrow_mut().insert(at.id(), plain);
        }
    }
}
