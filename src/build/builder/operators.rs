//! What an operator gives. A class may overload any of them
//! (`perldoc overload`), so what the operator itself makes is the whole
//! answer only over operands no object can be; over others it is a guess.

use super::*;
use crate::model::witnesses::{Composite, StatedType, WitnessAttachment, WitnessPayload};

impl<'a> Builder<'a> {
    /// What the operator at `node` gives, `plain` being what Perl's own
    /// makes: that where the text alone says that no operand is an object,
    /// and what the operands' values make of it elsewhere.
    pub(super) fn operator_value(&mut self, node: Node<'a>, plain: StatedType) -> WitnessPayload {
        let of = self.operands(node).unwrap_or_default();
        if of.iter().all(|o| self.is_plain(*o)) {
            return plain.into();
        }
        let of = of.into_iter().filter(|o| !self.is_plain(*o)).collect::<Vec<_>>();
        of.iter().for_each(|o| self.emit_expr_witness(*o));
        let of = of.into_iter().map(|o| WitnessAttachment::Expr(node_to_span(o))).collect();
        WitnessPayload::Composite(Box::new(Composite::Operator { makes: plain.into(), of }))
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
                .is_some_and(crate::model::conventions::is_overloaded_builtin)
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
