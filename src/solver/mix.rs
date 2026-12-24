//! The slots of a join of many values while it is under way.
//!
//! The arms of n values meet two at a time (`Core::precise`), and every slot
//! two arms share is joined at each meeting. Those joins are of no use once
//! the last value is in: only the last one is a slot of the answer. So a
//! meeting names its two sides here and makes no cell, and the join walks
//! what each slot of the answer was made of once (`Core::joining`).

use super::graph::N;
use super::HashSet;

/// The first id that names a passing join: no store holds this many cells.
const FIRST: N = 1 << 31;

/// Whether `n` names a join under way rather than a cell.
pub(super) fn is_passing(n: N) -> bool {
    n >= FIRST
}

/// The members of a slot but the absence mark, as far as a meeting asks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sole {
    None,
    One(N),
    Many,
}

/// What a meeting asks of a slot's members.
#[derive(Clone, Copy)]
struct Held {
    hoped: bool,
    number: bool,
    /// A member that is neither the mark nor `Numeric`.
    other: bool,
    sole: Sole,
}

impl Held {
    fn with(self, o: Held) -> Held {
        let sole = match (self.sole, o.sole) {
            (Sole::None, x) | (x, Sole::None) => x,
            (Sole::One(a), Sole::One(b)) if a == b => Sole::One(a),
            _ => Sole::Many,
        };
        Held { hoped: self.hoped || o.hoped, number: self.number || o.number, other: self.other || o.other, sole }
    }
}

enum Of {
    Two(N, N),
    /// Its members but the absence mark.
    Proven(N),
}

pub(super) struct Passing {
    hope: N,
    number: Option<N>,
    joins: Vec<(Of, Held)>,
}

/// Says a join of many is under way: two arms join only where one is held,
/// and only [`Passing::begin`] makes one.
pub(super) struct Underway(());

impl Passing {
    pub(super) fn begin(hope: N, number: Option<N>) -> (Passing, Underway) {
        (Passing { hope, number, joins: Vec::new() }, Underway(()))
    }

    /// Whether no two slots have met.
    pub(super) fn is_empty(&self) -> bool {
        self.joins.is_empty()
    }

    fn name(&mut self, of: Of, held: Held) -> N {
        self.joins.push((of, held));
        FIRST + (self.joins.len() - 1) as N
    }

    fn at(&self, n: N) -> &(Of, Held) {
        &self.joins[(n - FIRST) as usize]
    }

    /// The join of two slots, each a cell or a passing join; `base` answers
    /// the members of a cell that is a join.
    pub(super) fn join<'b>(&mut self, a: N, b: N, base: impl Fn(N) -> Option<&'b [N]>) -> N {
        let held = |n: N| match is_passing(n) {
            true => self.at(n).1,
            false => {
                let own = [n];
                let of = base(n).unwrap_or(&own);
                let none = Held { hoped: false, number: false, other: false, sole: Sole::None };
                of.iter().fold(none, |h, &m| h.with(match m == self.hope {
                    true => Held { hoped: true, ..none },
                    false => Held { number: Some(m) == self.number, other: Some(m) != self.number, hoped: false, sole: Sole::One(m) },
                }))
            }
        };
        let held = held(a).with(held(b));
        self.name(Of::Two(a, b), held)
    }

    pub(super) fn is_hoped(&self, n: N) -> bool {
        self.at(n).1.hoped
    }

    pub(super) fn rest_takes(&self, n: N) -> (bool, bool) {
        let h = self.at(n).1;
        (h.number, h.other)
    }

    /// The passing join `n` without the absence mark; `None` where that
    /// leaves nothing.
    pub(super) fn without_hope(&mut self, n: N) -> Option<N> {
        let held = self.at(n).1;
        match held.sole {
            Sole::None => None,
            Sole::One(m) => Some(m),
            Sole::Many if held.hoped => Some(self.name(Of::Proven(n), Held { hoped: false, ..held })),
            Sole::Many => Some(n),
        }
    }

    /// The cells the passing join `n` was made of, each with whether it
    /// joins in without the absence mark; `None` for a cell. A walk over the
    /// meetings that made it.
    pub(super) fn met(&self, n: N) -> Option<Vec<(N, bool)>> {
        if !is_passing(n) {
            return None;
        }
        let mut out = Vec::new();
        let mut seen = HashSet::default();
        let mut todo = vec![(n, false)];
        while let Some((n, proven)) = todo.pop() {
            if !seen.insert((n, proven)) {
                continue;
            }
            match is_passing(n) {
                true => match self.at(n).0 {
                    Of::Two(a, b) => todo.extend([(a, proven), (b, proven)]),
                    Of::Proven(of) => todo.push((of, true)),
                },
                false => out.push((n, proven)),
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::graph::{NoRules, Slot, Store};
    use super::N;

    fn lists(s: &mut Store, of: &[(&[&str], u32)]) -> Vec<N> {
        of.iter()
            .map(|(classes, rest)| {
                let slots = classes.iter().map(|c| Slot { n: s.class(c) }).collect();
                s.seq(0, slots, *rest, 0)
            })
            .collect()
    }

    /// Cost: the join, and a cell for each of its two slots, for any number
    /// of lists. A cell for each prefix would be two more a list.
    #[test]
    fn a_join_of_n_lists_makes_a_cell_a_slot() {
        for n in [2, 8, 64] {
            let mut s = Store::new(&NoRules);
            let names: Vec<[String; 2]> = (0..n).map(|i| [format!("A{i}"), format!("B{i}")]).collect();
            let pairs: Vec<[&str; 2]> = names.iter().map(|[a, b]| [a.as_str(), b.as_str()]).collect();
            let of: Vec<(&[&str], u32)> = pairs.iter().map(|p| (&p[..], 0)).collect();
            let of = lists(&mut s, &of);
            s.settle();
            let before = s.len();
            s.join(&of);
            s.settle();
            assert_eq!(s.len() - before, 3, "{n} lists");
        }
    }

    /// Lists of different layouts, one of them open: the positions every one
    /// has stay, and the rest repeats, in whatever order they come.
    #[test]
    fn lists_of_different_lengths_join_beside_an_open_one() {
        let of: [(&[&str], u32); 3] = [(&["A"], 0), (&["B", "C"], 0), (&["D", "E"], 1)];
        for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            let mut s = Store::new(&NoRules);
            let ns = lists(&mut s, &order.map(|i| of[i]));
            let n = s.join(&ns);
            s.settle();
            let answer = s.finalize(&[n]).pop().flatten().expect("a list");
            assert_eq!(answer.to_string(), "[A|B|D, (C|E)*]", "{order:?}");
        }
    }
}
