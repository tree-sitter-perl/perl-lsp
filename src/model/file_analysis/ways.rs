//! The ways out of the file's constructs as one place reads them
//! (`docs/adr/cfg-tier.md` §Ways out). Most of a long chain (`elsif`,
//! `A && B && …`) never touches a given place, so the place holds one value
//! on every way out there: they are one arm of its join, however many. What
//! that arm needs of them, that control comes out by some one, does not
//! depend on the place, and is laid once for the file ([`WayPart`]).

use super::control::{Gate, JoinArm, Ways};
use super::{Binding, PathStep, Place, Ref, RefKind, Slot, Slots, Span, SymbolId};
use crate::model::conventions;
use crate::model::witnesses::{ProjectionStep, Witness, WitnessAttachment, WitnessPayload};
use std::collections::{HashMap, HashSet};
use tree_sitter::Point;

/// What may change what a place holds, or what a test says of it, by where
/// it sits. Between two neighbours the place reads the same at every point.
#[derive(Debug, Clone, Default)]
pub struct Touches<'a> {
    shared: Vec<&'a [Point]>,
    own: Vec<Point>,
}

impl<'a> Touches<'a> {
    /// Over lists sorted already, which many places share.
    pub fn over(shared: impl IntoIterator<Item = &'a [Point]>, own: impl IntoIterator<Item = Point>) -> Self {
        let mut own: Vec<Point> = own.into_iter().collect();
        own.sort_unstable();
        own.dedup();
        Touches { shared: shared.into_iter().filter(|s| !s.is_empty()).collect(), own }
    }

    fn lists(&self) -> impl Iterator<Item = &[Point]> {
        self.shared.iter().copied().chain([&self.own[..]])
    }

    /// The first in `from..=to`.
    pub fn first_in(&self, from: Point, to: Point) -> Option<Point> {
        self.lists().filter_map(|l| l.get(l.partition_point(|&p| p < from)).copied()).min().filter(|&p| p <= to)
    }

    /// The last in `from..=to`.
    pub fn last_in(&self, from: Point, to: Point) -> Option<Point> {
        self.lists().filter_map(|l| l[..l.partition_point(|&p| p <= to)].last().copied()).max().filter(|&p| from <= p)
    }

    /// The last before `at`.
    pub fn last_before(&self, at: Point) -> Option<Point> {
        self.lists().filter_map(|l| l[..l.partition_point(|&p| p < at)].last().copied()).max()
    }
}

/// Where the file says something of each of its places, whoever says it: what
/// [`Touches`] are found by.
#[derive(Debug, Default)]
pub struct Mentions {
    bound: HashMap<SymbolId, Said>,
    /// Names nothing bound here, and every name, less sigils and qualifiers.
    unbound: HashMap<String, Said>,
    named: HashMap<String, Said>,
    facts: HashMap<Binding, Said>,
}

/// Where something is said of one variable. Saying something of one named
/// part (`$h->{a}`) says nothing of another (`$h->{b}`), so a test of a
/// hundred keys is one mention of each.
#[derive(Debug, Default)]
struct Said {
    every: Vec<Point>,
    /// Of the variable whole, or of a part no name tells from the others;
    /// and the first use of any part, which says what holds them all.
    whole: Vec<Point>,
    parts: HashMap<Part, Vec<Point>>,
}

/// A part of a variable by its first step's name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Part {
    Key(String),
    Member(String),
}

impl Part {
    fn of(path: &[PathStep]) -> Option<Part> {
        match path.iter().find(|s| !matches!(s, PathStep::Deref))? {
            PathStep::Hash(Slots::One(Slot::Const(k))) => Some(Part::Key(k.clone())),
            PathStep::Member(m) => Some(Part::Member(m.clone())),
            PathStep::Deref | PathStep::Hash(_) | PathStep::Array(_) => None,
        }
    }
}

impl Said {
    fn add(&mut self, part: Option<&Part>, over: Span) {
        let ends = [over.start, over.end];
        self.every.extend(ends);
        match part {
            None => self.whole.extend(ends),
            Some(p) => match self.parts.get_mut(p) {
                Some(at) => at.extend(ends),
                None => drop(self.parts.insert(p.clone(), ends.to_vec())),
            },
        }
    }

    fn seal(&mut self) {
        self.whole.extend(self.parts.values().flatten().min().copied());
        for at in [&mut self.every, &mut self.whole].into_iter().chain(self.parts.values_mut()) {
            at.sort_unstable();
            at.dedup();
        }
    }

    fn of(&self, part: Option<&Part>) -> [&[Point]; 2] {
        match part {
            None => [&self.every, &[]],
            Some(p) => [&self.whole, self.parts.get(p).map_or(&[], Vec::as_slice)],
        }
    }
}

impl Mentions {
    /// `keyed` names the key each read of a variable's slot goes on to, by
    /// where the variable stands, for a builder that has them in hand.
    pub fn new<'r>(
        refs: impl Iterator<Item = &'r Ref> + Clone,
        facts: impl Iterator<Item = &'r Witness> + Clone,
        keyed: impl IntoIterator<Item = (Point, String)>,
    ) -> Self {
        // The part each read of a variable goes on to, by where it starts.
        let mut reads: HashMap<Point, Part> = keyed.into_iter().map(|(at, key)| (at, Part::Key(key))).collect();
        for r in refs.clone() {
            if let RefKind::FieldAccess { invocant: conventions::Invocant::Name(_), invocant_span: Some(of), .. } = &r.kind {
                reads.insert(of.start, Part::Member(r.target_name.clone()));
            }
        }
        // A pack reads a part off the expression that reads the variable, whose
        // name may stand inside it (php's `x` in `$x`): by where that
        // expression ends, where it starts and the part.
        let variables: HashSet<Span> = facts
            .clone()
            .filter_map(|w| match (&w.attachment, &w.payload) {
                (WitnessAttachment::Expr(e), WitnessPayload::Edge(WitnessAttachment::Place(p))) if p.is_variable() => Some(*e),
                _ => None,
            })
            .collect();
        let mut within: HashMap<Point, (Point, Part)> = HashMap::new();
        for w in facts.clone() {
            let WitnessPayload::Projected { base, step } = &w.payload else { continue };
            let part = match step {
                ProjectionStep::HashKey(k) => Part::Key(k.clone()),
                ProjectionStep::ValueHop { member, .. } => Part::Member(member.clone()),
                _ => continue,
            };
            if let WitnessAttachment::Expr(of) = base {
                if variables.contains(of) {
                    within.insert(of.end, (of.start, part));
                }
                continue;
            }
            let of_variable = match base {
                WitnessAttachment::Variable { .. } => true,
                WitnessAttachment::Place(p) => p.is_variable(),
                _ => false,
            };
            if of_variable && matches!(w.attachment, WitnessAttachment::Expr(_)) {
                reads.insert(w.span.start, part);
            }
        }
        let part_at = |over: Span| reads.get(&over.start).or_else(|| within.get(&over.end).filter(|(start, _)| *start <= over.start).map(|(_, part)| part));
        let mut m = Mentions::default();
        for r in refs {
            let part = part_at(r.span);
            let name = conventions::last_word(&r.target_name);
            match r.resolved_symbol() {
                Some(sym) => m.bound.entry(sym).or_default().add(part, r.span),
                None => m.unbound.entry(name.to_string()).or_default().add(part, r.span),
            }
            m.named.entry(name.to_string()).or_default().add(part, r.span);
        }
        for w in facts {
            let mut on = &w.attachment;
            while let WitnessAttachment::Uses(of) = on {
                on = of;
            }
            let read = part_at(w.span);
            match on {
                WitnessAttachment::Place(p) | WitnessAttachment::PlaceWrites(p) => {
                    let part = if p.is_variable() { read.cloned() } else { Part::of(&p.path) };
                    m.facts.entry(p.root.clone()).or_default().add(part.as_ref(), w.span);
                }
                WitnessAttachment::Variable { name, .. } => {
                    let name = conventions::last_word(name);
                    m.unbound.entry(name.to_string()).or_default().add(read, w.span);
                    m.named.entry(name.to_string()).or_default().add(read, w.span);
                }
                _ => {}
            }
        }
        m.bound.values_mut().chain(m.unbound.values_mut()).chain(m.named.values_mut()).chain(m.facts.values_mut()).for_each(Said::seal);
        m
    }

    /// What touches `place`, whose root is spelled `root` where it is a
    /// lexical, with `own` more.
    pub fn of(&self, place: &Place, root: Option<&str>, own: impl IntoIterator<Item = Point>) -> Touches<'_> {
        let part = Part::of(&place.path);
        let part = part.as_ref();
        let named = |name: &str| self.named.get(conventions::last_word(name));
        let mut said: Vec<[&[Point]; 2]> = Vec::new();
        said.extend(self.facts.get(&place.root).map(|s| s.of(part)));
        match &place.root {
            Binding::Lexical(sym) => {
                said.extend(self.bound.get(sym).map(|s| s.of(part)));
                said.extend(root.and_then(|n| self.unbound.get(conventions::last_word(n))).map(|s| s.of(part)));
            }
            Binding::Package(_, name) => said.extend(named(name).map(|s| s.of(part))),
            Binding::Receiver(sym) => said.extend(self.bound.get(sym).map(|s| s.of(part))),
            Binding::Arguments(_) => said.extend(named("_").map(|s| s.of(part))),
        }
        for step in &place.path {
            if let PathStep::Member(name) = step {
                said.extend(named(name).map(|s| s.of(None)));
            }
        }
        Touches::over(said.into_iter().flatten(), own)
    }
}

/// Some of the ways out by a node of [`WayTree`], as control comes out by
/// any one of them or by none. Named by the node's place in the file's tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum WayPart {
    /// By any of the node's own ways `from..to`, itself a power of two of
    /// them starting at a multiple of it.
    Own { node: u32, from: u32, to: u32 },
    /// By any way at all.
    Any { node: u32 },
    /// By a way that leaves one of the `2^log` nodes around this one, not
    /// through it: those spelled after it, or before it. As far as the
    /// outermost of them.
    Beside { node: u32, log: u8, after: bool },
    /// From this node out of the `2^log` nodes around it: past every call on
    /// the way.
    Out { node: u32, log: u8 },
    /// Past every call an arm makes, by the arm's place in the plan.
    Past { arm: u32 },
}

/// Whether control comes out by something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
enum Comes {
    #[default]
    Never,
    /// Only past a call that may not come back.
    Gated,
    Yes,
}

struct Item {
    arm: JoinArm,
    child: Option<usize>,
}

struct Node {
    start: Point,
    end: Point,
    items: Vec<Item>,
    /// How many of the items before each come out, and how many do past no
    /// gate.
    some: Vec<u32>,
    free: Vec<u32>,
    /// The node that names it and its place among that one's items.
    parent: Option<(usize, usize)>,
    /// Where the nodes inside it end.
    last: usize,
    depth: u32,
    /// How many of the steps from the root to it no run may cross
    /// ([`Found::stops`]).
    stops: u32,
    comes: Comes,
}

/// A node as the plan finds it.
pub(super) struct Found {
    pub ways: Ways,
    pub start: Point,
    pub end: Point,
    /// Its ways out, for a place nothing touches.
    pub arms: Vec<JoinArm>,
    /// Whether what one of its ways out reads may differ from the next
    /// though neither touches the place: its parts do not run in text order.
    pub uneven: bool,
}

/// Every construct's ways out and every test's, each inside the ways that
/// name it, in text order.
pub(super) struct WayTree {
    nodes: Vec<Node>,
    index: HashMap<Ways, usize>,
    /// Per power of two: the node that many steps out, and what is beside
    /// the way there.
    up: Vec<Vec<Step>>,
    used: std::cell::RefCell<Used>,
}

#[derive(Clone, Copy)]
struct Step {
    to: Option<usize>,
    gated: bool,
    before: Comes,
    after: Comes,
}

#[derive(Default)]
struct Used {
    seen: std::collections::HashSet<WayPart>,
    left: Vec<WayPart>,
}

/// The ways out of a construct as a place takes them ([`WayTree::through`]).
pub(super) enum Through {
    /// Nothing on them touches the place.
    Run(Vec<JoinArm>),
    /// The ones asked for list their own.
    Own,
    /// Every way before the named node and after it as runs, and the node's
    /// own ways past the gates between. `namer` is the one that names it,
    /// where that is not the one asked for.
    Inner { runs: Vec<JoinArm>, ways: Ways, namer: Option<Ways>, at: Point, gates: Vec<Gate> },
}

impl WayTree {
    pub fn new(found: Vec<Found>) -> Self {
        let n = found.len();
        let by: HashMap<Ways, usize> = found.iter().enumerate().map(|(i, f)| (f.ways, i)).collect();
        // Who names each first, where it lies inside the namer.
        let mut parent: Vec<Option<usize>> = vec![None; n];
        let mut inside: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, f) in found.iter().enumerate() {
            for w in f.arms.iter().filter_map(|a| a.from) {
                let Some(&c) = by.get(&w) else { continue };
                let g = &found[c];
                let smaller = f.start <= g.start && g.end <= f.end && (f.start, f.end) != (g.start, g.end)
                    || matches!((f.ways, w), (Ways::Past(a), Ways::Unrun(b)) if a == b);
                if parent[c].is_none() && c != i && smaller {
                    parent[c] = Some(i);
                    inside[i].push(c);
                }
            }
        }
        for c in &mut inside {
            c.sort_by_key(|&c| (found[c].start, std::cmp::Reverse(found[c].end)));
        }
        // Outer before inner, so the starts under one root only grow.
        let mut order = Vec::with_capacity(n);
        let mut left: Vec<usize> = (0..n).rev().filter(|&i| parent[i].is_none()).collect();
        while let Some(i) = left.pop() {
            order.push(i);
            left.extend(inside[i].iter().rev());
        }
        let mut place = vec![usize::MAX; n];
        for (at, &i) in order.iter().enumerate() {
            place[i] = at;
        }
        let mut found: Vec<Option<Found>> = found.into_iter().map(Some).collect();
        let mut index = HashMap::with_capacity(n);
        let mut nodes: Vec<Node> = Vec::with_capacity(n);
        let (mut ways, mut uneven) = (Vec::with_capacity(n), Vec::with_capacity(n));
        for (at, &i) in order.iter().enumerate() {
            let f = found[i].take().expect("each once");
            index.insert(f.ways, at);
            let mut items: Vec<Item> =
                f.arms.into_iter().map(|arm| Item { child: arm.from.and_then(|w| by.get(&w)).map(|&c| place[c]), arm }).collect();
            items.sort_by_key(|i| (i.arm.at, i.arm.arm.map(|s| (s.start, s.end))));
            ways.push(f.ways);
            uneven.push(f.uneven);
            nodes.push(Node { start: f.start, end: f.end, items, some: Vec::new(), free: Vec::new(), parent: None, last: at + 1, depth: 0, stops: 0, comes: Comes::Never });
        }
        for (at, &i) in order.iter().enumerate() {
            let Some(p) = parent[i].map(|p| place[p]) else { continue };
            let item = nodes[p].items.iter().position(|it| it.child == Some(at)).expect("the parent names it");
            // What a test left the place is not what entered it, so ways
            // past a test and ways its arms take are no one run.
            let test = matches!((ways[p], ways[at]), (Ways::Past(_), Ways::Unrun(_)));
            nodes[at].parent = Some((p, item));
            nodes[at].depth = nodes[p].depth + 1;
            nodes[at].stops = nodes[p].stops + (uneven[p] || test) as u32;
        }
        for at in (0..nodes.len()).rev() {
            if let Some((p, _)) = nodes[at].parent {
                nodes[p].last = nodes[p].last.max(nodes[at].last);
            }
        }
        let mut tree = WayTree { nodes, index, up: Vec::new(), used: Default::default() };
        tree.decide();
        tree.climb();
        tree
    }

    /// Whether control comes out by each node, inner ones first.
    fn decide(&mut self) {
        let mut order: Vec<usize> = (0..self.nodes.len()).collect();
        order.sort_by_key(|&i| {
            let n = &self.nodes[i];
            (std::cmp::Reverse(n.start), n.end, std::cmp::Reverse(n.depth))
        });
        let mut done = vec![false; self.nodes.len()];
        for i in order {
            let (mut some, mut free) = (vec![0], vec![0]);
            for it in &self.nodes[i].items {
                // Two on one macro's token may each name the other.
                let inner = it.child.map_or(Comes::Yes, |c| if done[c] { self.nodes[c].comes } else { Comes::Yes });
                let comes = if it.arm.gates.is_empty() { inner } else { inner.min(Comes::Gated) };
                some.push(some.last().unwrap_or(&0) + (comes != Comes::Never) as u32);
                free.push(free.last().unwrap_or(&0) + (comes == Comes::Yes) as u32);
            }
            let n = &mut self.nodes[i];
            (n.some, n.free) = (some, free);
            let all = n.items.len();
            self.nodes[i].comes = self.own(i, 0, all);
            done[i] = true;
        }
    }

    fn climb(&mut self) {
        let first: Vec<Step> = self
            .nodes
            .iter()
            .map(|n| match n.parent {
                Some((p, i)) => Step {
                    to: Some(p),
                    gated: !self.nodes[p].items[i].arm.gates.is_empty(),
                    before: self.own(p, 0, i),
                    after: self.own(p, i + 1, self.nodes[p].items.len()),
                },
                None => Step { to: None, gated: false, before: Comes::Never, after: Comes::Never },
            })
            .collect();
        let deepest = self.nodes.iter().map(|n| n.depth).max().unwrap_or(0);
        self.up.push(first);
        while 1 << self.up.len() <= deepest {
            let below = self.up.last().expect("one is there");
            let next = below
                .iter()
                .map(|low| {
                    let Some(high) = low.to.map(|t| below[t]).filter(|h| h.to.is_some()) else {
                        return Step { to: None, gated: false, before: Comes::Never, after: Comes::Never };
                    };
                    let past = |c: Comes| if high.gated { c.min(Comes::Gated) } else { c };
                    Step { to: high.to, gated: low.gated || high.gated, before: past(low.before).max(high.before), after: past(low.after).max(high.after) }
                })
                .collect();
            self.up.push(next);
        }
    }

    /// Whether control comes out by any of node `n`'s own ways `from..to`.
    fn own(&self, n: usize, from: usize, to: usize) -> Comes {
        let n = &self.nodes[n];
        match (n.free[to] - n.free[from], n.some[to] - n.some[from]) {
            (0, 0) => Comes::Never,
            (0, _) => Comes::Gated,
            _ => Comes::Yes,
        }
    }

    /// The ways `ways` names, for a place `touches` says what touches: as
    /// one value where nothing does, else down to the innermost ways out
    /// that hold everything that does.
    pub fn through(&self, ways: Ways, touches: &Touches<'_>) -> Through {
        let Some(&n) = self.index.get(&ways) else { return Through::Own };
        let node = &self.nodes[n];
        let (Some(first), Some(last)) = (touches.first_in(node.start, node.end), touches.last_in(node.start, node.end)) else {
            return Through::Run(self.run(n, 0, node.items.len()));
        };
        let holds = |k: usize| self.nodes[k].end >= last;
        let begun = n + self.nodes[n..node.last].partition_point(|k| k.start <= first);
        let mut at = begun - 1;
        if at != n && !holds(at) {
            for up in self.up.iter().rev() {
                if let Some(t) = up[at].to.filter(|&t| t > n && !holds(t)) {
                    at = t;
                }
            }
            at = self.nodes[at].parent.map_or(n, |(p, _)| p);
        }
        if at <= n {
            return Through::Own;
        }
        // Not past a step no run may cross: the outermost one stops it.
        if self.nodes[at].stops > node.stops {
            for up in self.up.iter().rev() {
                if let Some(t) = up[at].to.filter(|&t| t > n && self.nodes[t].stops > node.stops) {
                    at = t;
                }
            }
            at = self.nodes[at].parent.map_or(n, |(p, _)| p);
        }
        if at <= n {
            return Through::Own;
        }
        self.inner(n, at)
    }

    fn inner(&self, n: usize, to: usize) -> Through {
        // The steps from `to` out to `n`, as the powers of two they are.
        let mut steps: Vec<(usize, usize)> = Vec::new();
        let (mut at, mut left) = (to, self.nodes[to].depth - self.nodes[n].depth);
        while left > 0 {
            let log = left.ilog2() as usize;
            steps.push((at, log));
            at = self.up[log][at].to.expect("as deep as it says");
            left -= 1 << log;
        }
        let out = |from: usize| -> Vec<Gate> { steps[from..].iter().flat_map(|&(at, log)| self.out(at, log)).collect() };
        let mut runs = Vec::new();
        for after in [false, true] {
            let mut ways: Vec<Vec<Gate>> = Vec::new();
            for (i, &(at, log)) in steps.iter().enumerate() {
                let step = self.up[log][at];
                let gates = match if after { step.after } else { step.before } {
                    Comes::Never => continue,
                    Comes::Yes => Vec::new(),
                    Comes::Gated => vec![self.part(WayPart::Beside { node: at as u32, log: log as u8, after })],
                };
                ways.push(gates.into_iter().chain(out(i + 1)).collect());
            }
            // Read where the first way out before it is, or the last after.
            let end = if after { self.last_way(n) } else { self.first_way(n) };
            runs.extend(one_of(ways, end));
        }
        let (p, i) = self.nodes[to].parent.expect("inside another");
        let named = |(p, i): (usize, usize)| self.nodes[p].items[i].arm.from.expect("named by it");
        let namer = self.nodes[p].parent.filter(|_| p != n).map(named);
        Through::Inner { runs, ways: named((p, i)), namer, at: self.nodes[p].items[i].arm.at, gates: out(0) }
    }

    fn first_way(&self, mut n: usize) -> Point {
        loop {
            match self.nodes[n].items.first() {
                Some(Item { child: Some(c), arm }) if arm.at >= self.nodes[*c].start && *c > n => n = *c,
                Some(it) => return it.arm.at,
                None => return self.nodes[n].start,
            }
        }
    }

    fn last_way(&self, n: usize) -> Point {
        self.nodes[n].items.last().map_or(self.nodes[n].end, |it| it.arm.at)
    }

    /// Node `n`'s own ways `from..to`, which read one value, as one path.
    fn run(&self, n: usize, from: usize, to: usize) -> Vec<JoinArm> {
        let Some(first) = self.nodes[n].items[from..to].first() else { return Vec::new() };
        let at = match first.child {
            Some(c) if c > n => self.first_way(c),
            _ => first.arm.at,
        };
        one_of(self.any_own(n, from, to), at)
    }

    /// The ways of construct or test `ways` that end from `from` to `to`,
    /// where nothing touches the place.
    pub fn run_between(&self, ways: Ways, from: Point, to: Point) -> Option<Vec<JoinArm>> {
        let &n = self.index.get(&ways)?;
        let items = &self.nodes[n].items;
        Some(self.run(n, items.partition_point(|i| i.arm.at < from), items.partition_point(|i| i.arm.at <= to)))
    }

    /// What must come back for control to come out by one of node `n`'s
    /// ways `from..to`: every gate of any one of the lists.
    fn any_own(&self, n: usize, mut from: usize, to: usize) -> Vec<Vec<Gate>> {
        match self.own(n, from, to) {
            Comes::Never => return Vec::new(),
            Comes::Yes => return vec![Vec::new()],
            Comes::Gated => {}
        }
        let mut out = Vec::new();
        while from < to {
            let mut len = 1 << from.trailing_zeros().min(usize::BITS - 2);
            while from + len > to {
                len /= 2;
            }
            if self.own(n, from, from + len) != Comes::Never {
                out.push(match len {
                    1 => self.item(n, from),
                    _ => vec![self.part(WayPart::Own { node: n as u32, from: from as u32, to: (from + len) as u32 })],
                });
            }
            from += len;
        }
        out
    }

    /// What must come back on the `i`-th way of node `n`.
    fn item(&self, n: usize, i: usize) -> Vec<Gate> {
        let it = &self.nodes[n].items[i];
        let inner = it.child.filter(|&c| self.nodes[c].comes == Comes::Gated);
        it.arm.gates.iter().cloned().chain(inner.map(|c| self.part(WayPart::Any { node: c as u32 }))).collect()
    }

    /// What must come back from node `at` out of `2^log` nodes around it.
    fn out(&self, at: usize, log: usize) -> Vec<Gate> {
        match (self.up[log][at].gated, self.nodes[at].parent) {
            (false, _) | (_, None) => Vec::new(),
            (true, Some((p, i))) if log == 0 => self.nodes[p].items[i].arm.gates.clone(),
            (true, Some(_)) => vec![self.part(WayPart::Out { node: at as u32, log: log as u8 })],
        }
    }

    fn part(&self, part: WayPart) -> Gate {
        let mut used = self.used.borrow_mut();
        if used.seen.insert(part) {
            used.left.push(part);
        }
        Gate::Way(part)
    }

    /// Each part a path was gated by, with the ways control comes out by
    /// it: past every gate of any one of the lists.
    pub fn parts(&self) -> Vec<(WayPart, Vec<Vec<Gate>>)> {
        let mut out = Vec::new();
        loop {
            // What a part is made of may be parts nothing named yet.
            let Some(part) = self.used.borrow_mut().left.pop() else { return out };
            let ways = match part {
                WayPart::Past { .. } => unreachable!("the plan lays what an arm runs past"),
                WayPart::Own { node, from, to } => {
                    let half = from + (to - from) / 2;
                    [(from, half), (half, to)].iter().flat_map(|&(a, b)| self.any_own(node as usize, a as usize, b as usize)).collect()
                }
                WayPart::Any { node } => self.any_own(node as usize, 0, self.nodes[node as usize].items.len()),
                WayPart::Beside { node, log: 0, after } => {
                    let (p, i) = self.nodes[node as usize].parent.expect("something is beside it");
                    match after {
                        true => self.any_own(p, i + 1, self.nodes[p].items.len()),
                        false => self.any_own(p, 0, i),
                    }
                }
                WayPart::Beside { node, log, after } => {
                    let (low, log) = (node as usize, log as usize - 1);
                    let high = self.up[log][low].to.expect("as deep as it says");
                    let side = |at: usize| {
                        let step = self.up[log][at];
                        match if after { step.after } else { step.before } {
                            Comes::Never => None,
                            Comes::Yes => Some(Vec::new()),
                            Comes::Gated => Some(vec![self.part(WayPart::Beside { node: at as u32, log: log as u8, after })]),
                        }
                    };
                    let below = side(low).map(|g| g.into_iter().chain(self.out(high, log)).collect());
                    below.into_iter().chain(side(high)).collect()
                }
                WayPart::Out { node, log } => {
                    let (low, log) = (node as usize, log as usize - 1);
                    let high = self.up[log][low].to.expect("as deep as it says");
                    vec![self.out(low, log).into_iter().chain(self.out(high, log)).collect()]
                }
            };
            out.push((part, ways));
        }
    }
}

/// One value read at `at`, where control comes out past every gate of any
/// one of `ways`.
fn one_of(ways: Vec<Vec<Gate>>, at: Point) -> Vec<JoinArm> {
    let path = |gates| JoinArm { at, arm: None, untaken: None, from: None, gates, mute: false, jumps: None, carried: None };
    match ways.iter().any(Vec::is_empty) {
        true => vec![path(Vec::new())],
        false => ways.into_iter().map(path).collect(),
    }
}
