//! What a condition says of the values it tests (`docs/adr/return-expr.md`
//! §Tests): how many values an array holds, which text a string is.

use super::arity::{compared_length, counted_array, raw_leading_op, raw_mid_op};
use super::*;
use crate::model::file_analysis::{Lengths, ListForm, Texts};
use crate::model::witnesses::{Holds, ValueTest, Witness, WitnessAttachment, WitnessPayload, WitnessSource};

/// One thing an outcome of a condition says.
enum Said<'t> {
    /// Of the value this gives where the condition stands.
    Of(Node<'t>, Holds),
    /// This operator, coming out so, had one of its sides come out so, and
    /// either side says something.
    Either(Node<'t>, bool),
}

impl<'a> Builder<'a> {
    /// What `cond`, coming out as `holds`, says of the values it tests,
    /// whatever else it tests: of `A && B` that holds, and of `A || B` that
    /// does not, each side; of the other outcome, that one of them did, where
    /// each says something. A part of `cond` that `known` says was read
    /// already is left to it.
    fn said_by(&self, cond: Node<'a>, holds: bool, mut known: impl FnMut(Node<'a>, bool) -> bool) -> Vec<Said<'a>> {
        let mut found = Vec::new();
        let mut stack = vec![(cond, holds)];
        while let Some((cond, holds)) = stack.pop() {
            if known(cond, holds) {
                continue;
            }
            match cond.kind_of() {
                Kind::UnaryExpression if raw_leading_op(cond, self.source) == "!" => stack.extend(cond.field(Field::Operand).map(|c| (c, !holds))),
                Kind::LogicalNotExpression => stack.extend(crate::cst::nth_element(cond, 0).map(|c| (c, !holds))),
                Kind::BinaryExpression | Kind::LowprecLogicalExpression => {
                    let both = match raw_mid_op(cond, self.source).as_str() {
                        "&&" | "and" => holds,
                        "||" | "or" => !holds,
                        _ => continue,
                    };
                    let Some(sides) = sides_of(cond) else { continue };
                    if both {
                        stack.extend(sides.into_iter().rev().map(|side| (side, holds)));
                    } else if sides.into_iter().all(|side| self.says(side, holds)) {
                        found.push(Said::Either(cond, holds));
                    }
                }
                Kind::EqualityExpression | Kind::RelationalExpression => {
                    let length = compared_length(cond, holds, self.source).map(|(array, lengths)| (array, Holds::Length(lengths)));
                    found.extend(length.or_else(|| self.compared_text(cond, holds)).map(|(of, holds)| Said::Of(of, holds)));
                }
                _ => {
                    let lengths = if holds { Lengths::AtLeast(1) } else { Lengths::Exactly(0) };
                    found.extend(counted_array(cond, self.source).map(|a| Said::Of(a, Holds::Length(lengths))));
                }
            }
        }
        found
    }

    /// Whether `cond`, coming out as `holds`, says anything of a value.
    /// Kept per node: each operator of a chain asks it of the chain before.
    pub(super) fn says(&self, cond: Node<'a>, holds: bool) -> bool {
        let key = (cond.id(), holds);
        if let Some(known) = self.conds_say.borrow().get(&key) {
            return *known;
        }
        let says = crate::util::stack::with_stack_headroom(|| !self.said_by(cond, holds, |_, _| false).is_empty());
        self.conds_say.borrow_mut().insert(key, says);
        says
    }

    /// A string compared with a text the source fixes, on either side of it.
    fn compared_text(&self, cond: Node<'a>, holds: bool) -> Option<(Node<'a>, Holds)> {
        let equal = match raw_mid_op(cond, self.source).as_str() {
            "eq" => holds,
            "ne" => !holds,
            _ => return None,
        };
        let [left, right] = sides_of(cond)?;
        let text = |node: Node<'a>| crate::cst::KnownText::quoted(node, self.source);
        let (of, text) = match (text(left), text(right)) {
            (None, Some(t)) => (left, t),
            (Some(t), None) => (right, t),
            _ => return None,
        };
        Some((of, Holds::Text(Texts::compared(text.to_string(), equal))))
    }

    /// What `cond`, coming out as `holds`, says of the values it tests, each
    /// read where the condition stands.
    pub(super) fn value_tests(&mut self, cond: Node<'a>, holds: bool) -> Vec<ValueTest> {
        let said = self.said_by(cond, holds, |_, _| false);
        self.stated_tests(said)
    }

    fn stated_tests(&mut self, said: Vec<Said<'a>>) -> Vec<ValueTest> {
        said.into_iter()
            .map(|said| match said {
                Said::Of(value, holds) => {
                    self.emit_expr_witness(value);
                    (WitnessAttachment::Expr(node_to_span(value)), holds)
                }
                Said::Either(operator, holds) => {
                    let outcome = WitnessAttachment::Outcome { cond: node_to_span(operator), holds };
                    if self.bag.for_attachment(&outcome).is_empty() {
                        for side in sides_of(operator).into_iter().flatten() {
                            let tests = crate::util::stack::with_stack_headroom(|| self.value_tests(side, holds));
                            self.push_outcome(outcome.clone(), side, tests);
                        }
                    }
                    (outcome, IT_CAME_OUT)
                }
            })
            .collect()
    }

    /// One way `outcome` comes about: `by` coming out as `tests` say.
    fn push_outcome(&mut self, outcome: WitnessAttachment, by: Node<'a>, tests: Vec<ValueTest>) {
        self.push_witness(Witness {
            attachment: outcome,
            source: WitnessSource::Builder("outcome".into()),
            payload: WitnessPayload::from(StatedType::tuple_of(Vec::new(), ListForm::Values)).under(tests),
            span: node_to_span(by),
        });
    }

    /// `value_tests` of each of `conds`, both ways, where they say anything.
    /// A chain (`@a || @b || …`) is a condition per operator, each starting
    /// with the one before, so each states its own operands' tests and names
    /// that one ([`WitnessAttachment::Outcome`]): N operators are N tests.
    pub(super) fn tested_conds(&mut self, mut conds: Vec<Node<'a>>) -> Vec<(Span, bool, Vec<ValueTest>)> {
        // A condition inside another ends no later than it does.
        conds.sort_by_key(|c| (c.end_byte(), std::cmp::Reverse(c.start_byte())));
        let read: std::collections::HashMap<usize, usize> = conds.iter().enumerate().map(|(i, c)| (c.id(), i)).collect();
        // What each condition's outcomes say: by one test at most, the
        // condition itself where it says more.
        let mut said: Vec<[Vec<ValueTest>; 2]> = Vec::with_capacity(conds.len());
        let mut out = Vec::new();
        for (i, &cond) in conds.iter().enumerate() {
            let mut sides = [Vec::new(), Vec::new()];
            for holds in [false, true] {
                let mut inner = Vec::new();
                let own = self.said_by(cond, holds, |part, holds| {
                    let before = read.get(&part.id()).filter(|&&j| j < i);
                    inner.extend(before.map(|&j| (j, holds)));
                    before.is_some()
                });
                let mut tests: Vec<_> = inner.into_iter().flat_map(|(j, holds)| said[j][holds as usize].clone()).collect();
                tests.extend(self.stated_tests(own));
                if tests.is_empty() {
                    continue;
                }
                let span = node_to_span(cond);
                out.push((span, holds, tests.clone()));
                sides[holds as usize] = match tests.len() {
                    1 => tests,
                    _ => {
                        let outcome = WitnessAttachment::Outcome { cond: span, holds };
                        self.push_outcome(outcome.clone(), cond, tests);
                        vec![(outcome, IT_CAME_OUT)]
                    }
                };
            }
            said.push(sides);
        }
        out
    }
}

/// An [`WitnessAttachment::Outcome`] that may come about: it has a value.
const IT_CAME_OUT: Holds = Holds::Length(Lengths::AtLeast(0));

fn sides_of(operator: Node<'_>) -> Option<[Node<'_>; 2]> {
    Some([operator.field(Field::Left)?, operator.field(Field::Right)?])
}
