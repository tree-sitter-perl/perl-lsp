//! What a condition says of the values it tests (`docs/adr/return-expr.md`
//! §Tests): how many values an array holds, which text a string is.

use super::arity::{compared_length, counted_array, raw_leading_op, raw_mid_op};
use super::*;
use crate::model::file_analysis::{Lengths, ListForm, Place, RefTagFn, Texts};
use crate::model::witnesses::{Holds, ValueTest, Witness, WitnessAttachment, WitnessPayload, WitnessSource};

/// One thing an outcome of a condition says: of the value this gives where
/// the condition stands.
type Said<'t> = (Node<'t>, Holds);

/// The one string a condition tests: where it reads it first, which string
/// that is, and the texts the condition leaves it.
#[derive(Clone)]
pub(super) struct OneText<'t> {
    read: Node<'t>,
    of: (Option<RefTagFn>, Place),
    texts: Texts,
}

/// One way a condition comes out: the side that decides it, for each operator
/// in it that either side may decide, by the operator's node.
pub(super) type DecidedBy<'t> = Vec<(usize, Node<'t>)>;

/// The most ways one condition is told apart in: `&&` of two `||` is four.
const MOST_WAYS: usize = 4;

impl<'a> Builder<'a> {
    /// What `cond`, coming out as `holds` in the way `way`, says of the
    /// values it tests, whatever else it tests: of `A && B` that holds, and
    /// of `A || B` that does not, each side; of the other outcome, which
    /// either side may have decided, what both say of one string
    /// (`one_text`), or else what the side `way` names says. A part of
    /// `cond` that `known` says was read already is left to it.
    fn said_by(&self, cond: Node<'a>, holds: bool, way: &[(usize, Node<'a>)], mut known: impl FnMut(Node<'a>, bool) -> bool) -> Vec<Said<'a>> {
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
                    if let Some(one) = self.one_text(cond, holds) {
                        found.push((one.read, Holds::Text(one.texts)));
                        continue;
                    }
                    if both {
                        stack.extend(sides_of(cond).into_iter().flatten().rev().map(|side| (side, holds)));
                    } else if let Some(&(_, side)) = way.iter().find(|(operator, _)| *operator == cond.id()) {
                        stack.push((side, holds));
                    }
                }
                Kind::EqualityExpression | Kind::RelationalExpression => {
                    let length = compared_length(cond, holds, self.source).map(|(array, lengths)| (array, Holds::Length(lengths)));
                    found.extend(length.or_else(|| self.compared_text(cond, holds)));
                }
                _ if self.ref_tag_call(cond).is_some() => found.push((cond, Holds::Text(Texts::compared(String::new(), !holds)))),
                _ => {
                    let lengths = if holds { Lengths::AtLeast(1) } else { Lengths::Exactly(0) };
                    found.extend(counted_array(cond, self.source).map(|a| (a, Holds::Length(lengths))));
                }
            }
        }
        found
    }

    /// Whether `cond`, coming out as `holds`, says anything of a value.
    pub(super) fn says(&self, cond: Node<'a>, holds: bool) -> bool {
        !self.ways(cond, holds).is_empty()
    }

    /// The ways `cond` comes out as `holds`, told apart where either side of
    /// an operator may have decided it, each saying something of a value.
    /// None where one says nothing, or past [`MOST_WAYS`]: a reader every
    /// value may take one of has nothing to ask of the others.
    /// Kept per node: each operator of a chain asks it of the chain before.
    fn ways(&self, cond: Node<'a>, holds: bool) -> std::rc::Rc<[DecidedBy<'a>]> {
        let key = (cond.id(), holds);
        if let Some(known) = self.cond_ways.borrow().get(&key) {
            return known.clone();
        }
        let ways = crate::util::stack::with_stack_headroom(|| self.ways_uncached(cond, holds));
        self.cond_ways.borrow_mut().insert(key, ways.clone());
        ways
    }

    fn ways_uncached(&self, cond: Node<'a>, holds: bool) -> std::rc::Rc<[DecidedBy<'a>]> {
        let one = |says: bool| if says { std::rc::Rc::from(vec![Vec::new()]) } else { std::rc::Rc::from(Vec::new()) };
        match cond.kind_of() {
            Kind::UnaryExpression if raw_leading_op(cond, self.source) == "!" => cond.field(Field::Operand).map_or_else(|| one(false), |c| self.ways(c, !holds)),
            Kind::LogicalNotExpression => crate::cst::nth_element(cond, 0).map_or_else(|| one(false), |c| self.ways(c, !holds)),
            Kind::BinaryExpression | Kind::LowprecLogicalExpression => {
                let both = match raw_mid_op(cond, self.source).as_str() {
                    "&&" | "and" => holds,
                    "||" | "or" => !holds,
                    _ => return one(false),
                };
                if self.one_text(cond, holds).is_some() {
                    return one(true);
                }
                let Some([on_left, on_right]) = sides_of(cond) else { return one(false) };
                let (left, right) = (self.ways(on_left, holds), self.ways(on_right, holds));
                match (both, left.is_empty(), right.is_empty()) {
                    (true, true, _) => right,
                    (true, _, true) => left,
                    // Which of the right's ways it was is left unsaid.
                    (true, ..) if left.len() * right.len() > MOST_WAYS => left,
                    (true, ..) => left.iter().flat_map(|l| right.iter().map(move |r| [l.as_slice(), r].concat())).collect(),
                    (false, false, false) if left.len() + right.len() <= MOST_WAYS => {
                        let by = |ways: &[DecidedBy<'a>], side| ways.iter().map(|w| [w.as_slice(), &[(cond.id(), side)]].concat()).collect::<Vec<_>>();
                        [by(&left, on_left), by(&right, on_right)].concat().into()
                    }
                    (false, ..) => one(false),
                }
            }
            _ => one(!self.said_by(cond, holds, &[], |_, _| false).is_empty()),
        }
    }

    /// What `cond`, coming out as `holds`, says where all it tests is one
    /// string: `$m eq 'r' || $m eq 'R'` is one test of `$m`, with two texts.
    /// Kept per node: each operator of a chain asks it of the chain before.
    fn one_text(&self, cond: Node<'a>, holds: bool) -> Option<OneText<'a>> {
        let key = (cond.id(), holds);
        if let Some(known) = self.one_texts.borrow().get(&key) {
            return known.clone();
        }
        let one = crate::util::stack::with_stack_headroom(|| match cond.kind_of() {
            Kind::UnaryExpression if raw_leading_op(cond, self.source) == "!" => self.one_text(cond.field(Field::Operand)?, !holds),
            Kind::LogicalNotExpression => self.one_text(crate::cst::nth_element(cond, 0)?, !holds),
            Kind::BinaryExpression | Kind::LowprecLogicalExpression => {
                let both = match raw_mid_op(cond, self.source).as_str() {
                    "&&" | "and" => holds,
                    "||" | "or" => !holds,
                    _ => return None,
                };
                let [left, right] = sides_of(cond)?;
                let (left, right) = (self.one_text(left, holds)?, self.one_text(right, holds)?);
                if left.of != right.of {
                    return None;
                }
                let texts = if both { left.texts.and(right.texts) } else { left.texts.or(right.texts) }?;
                Some(OneText { texts, ..left })
            }
            Kind::EqualityExpression => match self.compared_text(cond, holds)? {
                (read, Holds::Text(texts)) => Some(OneText { read, of: self.string_read(read)?, texts }),
                _ => None,
            },
            _ if self.ref_tag_call(cond).is_some() => Some(OneText { read: cond, of: self.string_read(cond)?, texts: Texts::compared(String::new(), !holds) }),
            _ => None,
        });
        self.one_texts.borrow_mut().insert(key, one.clone());
        one
    }

    /// The scalar or element whose own text is all `cond` tests, and the texts
    /// it leaves it, coming out as `holds`.
    pub(super) fn tested_text(&self, cond: Node<'a>, holds: bool) -> Option<(Node<'a>, Texts)> {
        self.one_text(cond, holds).filter(|one| one.of.0.is_none()).map(|one| (one.read, one.texts))
    }

    /// Which string `node` reads, where another node may read the same one: a
    /// place, or what `ref` and its kind say of a place.
    fn string_read(&self, node: Node<'a>) -> Option<(Option<RefTagFn>, Place)> {
        match self.ref_tag_call(node) {
            Some((via, of)) => Some((Some(via), self.exact_place(of)?)),
            None => Some((None, self.exact_place(node)?)),
        }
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
    /// read where the condition stands: once for each way it does, and once
    /// with nothing where it says nothing.
    pub(super) fn value_tests(&mut self, cond: Node<'a>, holds: bool) -> Vec<Vec<ValueTest>> {
        let ways = self.ways(cond, holds);
        if ways.is_empty() {
            return vec![Vec::new()];
        }
        ways.iter()
            .map(|way| {
                let said = self.said_by(cond, holds, way, |_, _| false);
                self.stated_tests(said)
            })
            .collect()
    }

    fn stated_tests(&mut self, said: Vec<Said<'a>>) -> Vec<ValueTest> {
        said.into_iter()
            .map(|(value, holds)| {
                self.emit_expr_witness(value);
                (WitnessAttachment::Expr(node_to_span(value)), holds)
            })
            .collect()
    }

    /// What each of `conds` says whichever way it came out, both outcomes,
    /// where that is anything.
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
                let own = self.said_by(cond, holds, &[], |part, holds| {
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
                        self.push_witness(Witness {
                            attachment: outcome.clone(),
                            source: WitnessSource::Builder("outcome".into()),
                            payload: WitnessPayload::from(StatedType::tuple_of(Vec::new(), ListForm::Values)).under(tests),
                            span,
                        });
                        // One that may come about has a value.
                        vec![(outcome, Holds::Length(Lengths::AtLeast(0)))]
                    }
                };
            }
            said.push(sides);
        }
        out
    }
}

fn sides_of(operator: Node<'_>) -> Option<[Node<'_>; 2]> {
    Some([operator.field(Field::Left)?, operator.field(Field::Right)?])
}
