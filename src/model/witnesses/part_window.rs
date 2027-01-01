//! The facts a read of one part of a place takes (`reducers::Part`).
//!
//! A place's writes are steps, and so are the joins they land past the
//! constructs that hold them. A read of `$h{k}` takes the steps that touch
//! `k`: the writes to it or to a key nothing names, the writes of the whole
//! place, and the joins of the constructs one of those is in. It never walks
//! the others, so reading N keys past N writes costs N steps and not N².

use std::cmp::Reverse;
use std::collections::HashMap;

use tree_sitter::Point;

use super::reducers::{Part, ReadPoint};
use super::types::{JoinRole, KeyExtension, Lands, UseNeeds, Witness, WitnessAttachment, WitnessPayload};
use super::{reaches, SpanOrder, WitnessBag};
use crate::model::file_analysis::{Span, WriteKey};

/// A place's part writes by the keys and indexes they go down, each list by
/// the same order as `SpanOrder`'s.
///
/// An index names an element as a key does an entry, as long as nothing done
/// to the list moves its elements, and only for what hands the element on
/// (`registry::is_escape`): any other write by index can make the list
/// longer, and so says something of every element.
#[derive(Debug, Default, Clone)]
pub(super) struct PartOrder {
    /// By the keys above it (its node, by index) and its own name, an index
    /// as the key it is where a list is a map.
    below: HashMap<(usize, String), usize>,
    /// The first is the place itself.
    nodes: Vec<PartNode>,
    /// The writes that hand the value on and write nothing themselves
    /// (`registry::is_escape`), whatever they touch.
    pub(super) escapes: Vec<usize>,
}

#[derive(Debug, Default, Clone)]
struct PartNode {
    /// The writes that go down the keys to here and then somewhere no name
    /// says: each touches every part below.
    at: Vec<usize>,
    /// Those of `at` that say whether anything is here: the writes of this
    /// very part, and what takes it out of its container.
    here: Vec<usize>,
    /// Every write that goes down the keys to here.
    through: Vec<usize>,
    /// Whether some write through here lays a value, and does not just hand on
    /// what it finds.
    laid: bool,
    /// Whether some write names an element here, and whether one that lays a
    /// value does.
    indexed: bool,
    laid_by_index: bool,
    /// Whether some write here may leave an element at another index
    /// (`moves`).
    moved: bool,
}

/// What a key names below a node.
enum Named {
    /// What the writes through this node touch.
    Node(usize),
    /// An entry no write names.
    Unnamed,
    /// Nothing of its own: a read of it takes all that lies here.
    All,
}

/// Whether a write that goes on with `hops` at a list may leave an element
/// at another index.
fn moves(hops: &[WriteKey]) -> bool {
    match hops {
        [WriteKey::Index(_) | WriteKey::AnyIndex | WriteKey::AnyEntry | WriteKey::AnyKey | WriteKey::Hash(_), WriteKey::Remove] => true,
        [WriteKey::Shift | WriteKey::Prepend | WriteKey::Insert(_) | WriteKey::Reorder | WriteKey::Merge, ..] => true,
        // What takes the list whole may move them too, and opens each.
        [] | [WriteKey::Unknown | WriteKey::Opened, ..] => false,
        [WriteKey::Hash(_) | WriteKey::AnyKey | WriteKey::Index(_) | WriteKey::AnyIndex | WriteKey::AnyEntry | WriteKey::Default(_), ..] => false,
        [WriteKey::Append | WriteKey::Extend | WriteKey::Pop | WriteKey::Clear | WriteKey::Admits(_) | WriteKey::Remove, ..] => false,
    }
}

/// `key` as one no write names. Whether anything is there is asked of the
/// part above, whatever its writes name below it.
fn unnamed(key: &WriteKey) -> WriteKey {
    match key {
        WriteKey::Index(_) | WriteKey::AnyIndex => WriteKey::AnyIndex,
        WriteKey::Remove => WriteKey::Remove,
        _ => WriteKey::AnyKey,
    }
}

impl PartOrder {
    /// Hand `f` each list the write `w` belongs in.
    pub(super) fn file(&mut self, w: &Witness, mut f: impl FnMut(&mut Vec<usize>)) {
        let WitnessPayload::Extend(x) = &w.payload else { return };
        if self.nodes.is_empty() {
            self.nodes.push(PartNode::default());
        }
        let lays = !super::registry::is_escape(w);
        let mut n = 0;
        let mut rest = &x.hops[..];
        f(&mut self.nodes[n].through);
        loop {
            self.nodes[n].moved |= moves(rest);
            let (k, after) = match rest {
                [WriteKey::Hash(k), after @ ..] => (k.clone(), after),
                [WriteKey::Index(i), after @ ..] if *i >= 0 => {
                    self.nodes[n].indexed = true;
                    self.nodes[n].laid_by_index |= lays;
                    (i.to_string(), after)
                }
                _ => break,
            };
            let fresh = self.nodes.len();
            n = *self.below.entry((n, k)).or_insert(fresh);
            if n == fresh {
                self.nodes.push(PartNode::default());
            }
            f(&mut self.nodes[n].through);
            self.nodes[n].laid |= lays;
            rest = after;
        }
        // A use that makes a container where there is none touches none of
        // the parts the container has.
        if !matches!(rest, [WriteKey::Admits(_)]) {
            f(&mut self.nodes[n].at);
        }
        if matches!(rest, [] | [WriteKey::Remove]) {
            f(&mut self.nodes[n].here);
        }
        if !lays {
            f(&mut self.escapes);
        }
    }

    /// The same nodes of `all`, which files every write of the place, say how
    /// its lists are written: the writes filed here are only some of them.
    fn written_as(&mut self, all: &PartOrder) {
        let mut below: Vec<_> = self.below.iter().map(|((above, key), &n)| (n, *above, key)).collect();
        below.sort_unstable();
        // A node is made after the one above it.
        let mut there: Vec<Option<usize>> = vec![Some(0); self.nodes.len().min(1)];
        for (_, above, key) in below {
            there.push(there[above].and_then(|n| all.below.get(&(n, key.clone())).copied()));
        }
        for (node, there) in self.nodes.iter_mut().zip(there) {
            let Some(there) = there.and_then(|n| all.nodes.get(n)) else { continue };
            *node = PartNode { at: std::mem::take(&mut node.at), here: std::mem::take(&mut node.here), through: std::mem::take(&mut node.through), ..*there };
        }
    }

    pub(super) fn lists_mut(&mut self) -> impl Iterator<Item = &mut Vec<usize>> {
        self.nodes.iter_mut().flat_map(|n| [&mut n.at, &mut n.here, &mut n.through]).chain([&mut self.escapes])
    }

    /// What `key` names below `node` to the writes that lay a value (`laid`),
    /// or to those that hand on what is there.
    fn name(&self, node: usize, key: &WriteKey, laid: bool) -> Named {
        let of = |k: String| self.below.get(&(node, k)).map_or(Named::Unnamed, |&n| Named::Node(n));
        match key {
            WriteKey::Hash(k) => of(k.clone()),
            WriteKey::Index(i) => match &self.nodes[node] {
                list if *i < 0 || !list.indexed || list.moved || laid && list.laid_by_index => Named::All,
                _ => of(i.to_string()),
            },
            WriteKey::AnyIndex if laid && self.nodes[node].laid_by_index => Named::All,
            _ => Named::Unnamed,
        }
    }

    /// The nodes down `keys` that some write goes through, the place first,
    /// as far as a read down them leaves out some that lay a value.
    fn down(&self, keys: &[WriteKey]) -> Vec<usize> {
        let mut nodes = Vec::new();
        if self.nodes.is_empty() {
            return nodes;
        }
        nodes.push(0);
        for key in keys {
            let Named::Node(below) = self.name(nodes[nodes.len() - 1], key, true) else { break };
            nodes.push(below);
        }
        nodes
    }

    /// The writes that touch what lies down `keys`: those that lay a value
    /// there, or, `handed`, those that hand on what is.
    pub(super) fn touching(&self, keys: &[WriteKey], handed: bool) -> Vec<&Vec<usize>> {
        let mut lists = Vec::new();
        if self.nodes.is_empty() {
            return lists;
        }
        let mut n = 0;
        for key in keys {
            match self.name(n, key, !handed) {
                Named::Node(below) => {
                    lists.push(&self.nodes[n].at);
                    n = below;
                }
                Named::Unnamed => {
                    lists.push(if *key == WriteKey::Remove { &self.nodes[n].here } else { &self.nodes[n].at });
                    return lists;
                }
                Named::All => break,
            }
        }
        lists.push(&self.nodes[n].through);
        lists
    }

    /// The last of the writes through `node`, those at `among`, that touches
    /// nothing under `key`, by its place in the list.
    fn last_beside(&self, ws: &[Witness], node: usize, key: &WriteKey, among: std::ops::Range<usize>) -> Option<usize> {
        let through = &self.nodes[node].through[..among.end];
        let below = match self.name(node, key, true) {
            Named::Node(n) => Some(&self.nodes[n].through),
            Named::Unnamed | Named::All => None,
        };
        let touching = [Some(&self.nodes[node].at), below];
        let upto = |list: &[usize], i: usize| list.partition_point(|&j| (ws[j].span.start, j) < (ws[i].span.start, i));
        let last = *through.last()?;
        // Every write from here to the last touches it: the lists hold parts
        // of `through` in its order, so counting them says so.
        let all_touch = |i: usize| {
            let held: usize = touching.iter().flatten().map(|list| list.partition_point(|&j| (ws[j].span.start, j) <= (ws[last].span.start, last)) - upto(list, i)).sum();
            held == through.len() - upto(through, i)
        };
        let run = through.partition_point(|&i| !all_touch(i));
        (run > among.start).then(|| run - 1)
    }

    /// `keys` as the writes name them (`laid`: those that lay a value), and
    /// whether they end where all that lies there is read: past the first none
    /// does, every key reads alike.
    fn named(&self, keys: &[WriteKey], laid: bool) -> (Vec<WriteKey>, bool) {
        let mut n = 0;
        let mut named = Vec::new();
        for key in keys {
            match self.name(n, key, laid) {
                Named::Node(below) if !laid || self.nodes[below].laid => n = below,
                Named::All => return (named, true),
                Named::Node(_) | Named::Unnamed => {
                    named.push(unnamed(key));
                    return (named, false);
                }
            }
            named.push(key.clone());
        }
        (named, false)
    }

    /// The keys above the first index in `keys` that names an element of a
    /// list some write by index lays a value in; `None` where none does.
    fn laid_whole<'k>(&self, keys: &'k [WriteKey]) -> Option<&'k [WriteKey]> {
        let mut n = 0;
        for (at, key) in keys.iter().enumerate() {
            if matches!(key, WriteKey::Index(_) | WriteKey::AnyIndex) && self.nodes[n].laid_by_index {
                return Some(&keys[..at]);
            }
            let Named::Node(below) = self.name(n, key, false) else { return None };
            n = below;
        }
        None
    }

    /// `keys` down to the first whose earliest write is none `met` takes, that
    /// one named as one no write goes down; `None` where it takes each.
    fn named_by(&self, keys: &[WriteKey], met: &dyn Fn(usize) -> bool) -> Option<Vec<WriteKey>> {
        let mut n = 0;
        for (at, key) in keys.iter().enumerate() {
            let Named::Node(below) = self.name(n, key, false) else { return None };
            if !self.nodes[below].through.first().is_some_and(|&first| met(first)) {
                return Some(keys[..at].iter().cloned().chain([unnamed(key)]).collect());
            }
            n = below;
        }
        None
    }

    pub(super) fn heap_bytes(&self) -> usize {
        let held: usize = self.nodes.iter().map(|n| n.at.capacity() + n.here.capacity() + n.through.capacity()).sum();
        (held + self.escapes.capacity()) * std::mem::size_of::<usize>()
            + self.nodes.capacity() * std::mem::size_of::<PartNode>()
            + self.below.capacity() * (std::mem::size_of::<((usize, String), usize)>() + 1)
    }
}

/// A row of values that finds the last one at or past a bound without
/// walking the ones after it: the greatest of each block of 2, 4, 8, ….
#[derive(Debug, Clone)]
struct Greatest<T>(Vec<Vec<T>>);

impl<T> Default for Greatest<T> {
    fn default() -> Self {
        Greatest(Vec::new())
    }
}

impl<T: Ord + Copy> Greatest<T> {
    fn of(row: Vec<T>) -> Self {
        let mut levels = vec![row];
        while levels.last().is_some_and(|l| l.len() > 1) {
            let up = levels.last().expect("just checked").chunks(2).map(|c| *c.iter().max().expect("no empty chunk")).collect();
            levels.push(up);
        }
        Greatest(levels)
    }

    fn heap_bytes(&self) -> usize {
        self.0.iter().map(|l| l.capacity() * std::mem::size_of::<T>()).sum()
    }

    /// The greatest value in `lo..hi`.
    fn greatest(&self, mut lo: usize, mut hi: usize) -> Option<T> {
        let mut most = None;
        for level in &self.0 {
            if lo >= hi {
                break;
            }
            if !lo.is_multiple_of(2) {
                most = most.max(Some(level[lo]));
                lo += 1;
            }
            if !hi.is_multiple_of(2) {
                hi -= 1;
                most = most.max(Some(level[hi]));
            }
            (lo, hi) = (lo / 2, hi / 2);
        }
        most
    }

    /// The last index before `to` whose value is `least` or more.
    fn last_from(&self, to: usize, least: T) -> Option<usize> {
        let mut end = to.min(self.0.first()?.len());
        let mut level = 0;
        while end > 0 {
            let block = end - 1;
            if self.0[level][block] >= least {
                // It is in this block: down to the row, the right half first.
                let mut i = block;
                for below in self.0[..level].iter().rev() {
                    i = match below.get(2 * i + 1) {
                        Some(v) if *v >= least => 2 * i + 1,
                        _ => 2 * i,
                    };
                }
                return Some(i);
            }
            end = block;
            while end > 0 && end.is_multiple_of(2) && level + 1 < self.0.len() {
                end /= 2;
                level += 1;
            }
        }
        None
    }
}

/// Where the joins of a place land, and its other facts.
#[derive(Debug, Default, Clone)]
pub(super) struct Landed {
    /// Each join that lands as a write does, by site: its marker's bag index.
    marks: Vec<usize>,
    /// What each is over: the construct and everywhere its paths are read.
    starts: Greatest<Reverse<Point>>,
    ends: Greatest<Point>,
    /// Whether it is over anything past where it lands, as a loop's are.
    looped: Vec<bool>,
    /// Every other fact that starts a value of the whole place, by site: a
    /// write of it, and where a body that runs later starts.
    solid: Vec<usize>,
    /// How far each holds.
    solid_until: Greatest<Until>,
    /// The regions that are no write, by where they start.
    regions: Vec<usize>,
    region_ends: Greatest<Point>,
    /// By node of the place's `PartOrder`, how far each write through it is
    /// one every path to a read has made.
    settled: Vec<Greatest<Until>>,
}

/// How far on something holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Until {
    Never,
    /// To a point: up to it, or (`true`) at it too.
    To(Point, bool),
    Always,
}

impl Until {
    /// What holds at `p`, at the least.
    fn at(p: Point) -> Until {
        Until::To(p, true)
    }

    /// Up to a join at `p`, which a read standing there is past.
    fn before(p: Point) -> Until {
        Until::To(p, false)
    }

    fn of(w: &Witness) -> Until {
        if w.span.start == w.span.end { Until::Always } else { Until::at(w.span.end) }
    }
}

/// A construct's join: past it, or where a path into it or out of it starts.
/// The others say what a call or a body that runs later leaves.
fn is_construct_join(role: JoinRole) -> bool {
    matches!(role, JoinRole::After | JoinRole::ArmStart | JoinRole::Tested | JoinRole::Head | JoinRole::Exit)
}

impl Landed {
    pub(super) fn of(bag: &WitnessBag, order: &SpanOrder, writes: &SpanOrder) -> Self {
        let ws = &bag.witnesses;
        let mut landed = Landed::default();
        // A landing is a marker and an edge to its join, made at one site.
        // One may land over the region a guard holds in.
        let joins: HashMap<(Point, Point), Option<Span>> = order
            .windowed
            .iter()
            .chain(&order.guarded)
            .filter_map(|&i| match &ws[i].payload {
                WitnessPayload::Edge(j @ WitnessAttachment::Join { .. }) => bag.join_over(j).map(|over| ((ws[i].span.start, ws[i].span.end), over)),
                _ => None,
            })
            .collect();
        let mut over: Vec<Span> = Vec::new();
        for &i in &order.windowed {
            let w = &ws[i];
            let site = (w.span.start, w.span.end);
            match (&w.payload, joins.get(&site)) {
                (WitnessPayload::Reset, Some(of)) => {
                    landed.marks.push(i);
                    let of = of.unwrap_or(Span { start: w.span.start, end: w.span.start });
                    over.push(Span { start: of.start.min(w.span.start), end: of.end.max(w.span.start) });
                }
                (WitnessPayload::Edge(WitnessAttachment::Join { .. }), Some(_)) if order.landing_marker(ws, w.span).is_some() => {}
                (WitnessPayload::Reset | WitnessPayload::Unbind, _) => landed.solid.push(i),
                _ if w.span.start == w.span.end || order.landing_marker(ws, w.span).is_some() => landed.solid.push(i),
                _ => landed.regions.push(i),
            }
        }
        landed.looped = over.iter().zip(&landed.marks).map(|(of, &m)| of.end > ws[m].span.start).collect();
        // A write in a construct is made on every path only up to where the
        // construct's paths join.
        let joined = {
            let sites: Vec<Point> = writes.by_start.iter().map(|&i| ws[i].span.start).collect();
            let mut joined: HashMap<usize, Point> = HashMap::new();
            let (mut open, mut next) = (Vec::new(), 0);
            for (k, (&m, of)) in landed.marks.iter().zip(&over).enumerate() {
                let at = ws[m].span.start;
                while next < sites.len() && landed.goes_over(k, sites[next], at) {
                    open.push(next);
                    next += 1;
                }
                while let Some(k) = open.pop_if(|k| sites[*k] >= of.start) {
                    joined.insert(writes.by_start[k], at);
                }
            }
            joined
        };
        let settled = |&i: &usize| match &ws[i].payload {
            WitnessPayload::Extend(x) if x.weak => Until::Never,
            _ => joined.get(&i).map_or(Until::Always, |p| Until::before(*p)).min(Until::of(&ws[i])),
        };
        landed.settled = writes.parts.nodes.iter().map(|n| Greatest::of(n.through.iter().map(settled).collect())).collect();
        landed.starts = Greatest::of(over.iter().map(|s| Reverse(s.start)).collect());
        landed.ends = Greatest::of(over.iter().map(|s| s.end).collect());
        landed.solid_until = Greatest::of(landed.solid.iter().map(|&i| Until::of(&ws[i])).collect());
        landed.region_ends = Greatest::of(landed.regions.iter().map(|&i| ws[i].span.end).collect());
        landed
    }

    /// Whether a step at `step`, inside what the `k`th join is over, comes
    /// before the join, which lands at `at`: one where it lands is made past
    /// it, and only a loop comes back over that.
    fn goes_over(&self, k: usize, step: Point, at: Point) -> bool {
        step < at || step == at && self.looped[k]
    }

    /// The facts among `solid` from `from` on that hold at `read`, the last
    /// first.
    fn standing<'a>(&'a self, ws: &'a [Witness], from: Option<Point>, read: ReadPoint) -> impl Iterator<Item = usize> + 'a {
        let mut upto = self.solid.partition_point(|&i| ws[i].span.start <= read.at);
        std::iter::from_fn(move || {
            upto = self.solid_until.last_from(upto, Until::at(read.at))?;
            Some(self.solid[upto])
        })
        .take_while(move |&i| from.is_none_or(|from| from <= ws[i].span.start))
        .filter(move |&i| !read.skips_site(ws[i].span.start))
    }
}

/// The steps that may change one part of a place.
pub(super) struct Steps<'b> {
    ws: &'b [Witness],
    landed: &'b Landed,
    lists: Vec<&'b [usize]>,
}

impl Landed {
    /// Those that touch what lies down `keys`. A write below a part says the
    /// part is there, so a read that asks only that steps on it too.
    pub(super) fn steps<'b>(&'b self, bag: &'b WitnessBag, writes: &'b SpanOrder, keys: &[WriteKey]) -> Steps<'b> {
        let keys = keys.strip_suffix(&[WriteKey::Remove]).unwrap_or(keys);
        let lists = writes.parts.touching(keys, false).into_iter().map(Vec::as_slice).collect();
        Steps { ws: &bag.witnesses, landed: self, lists }
    }
}

impl Steps<'_> {
    /// Where the part last changed up to `at`: a step that touches it, or a
    /// join of paths one is on.
    pub(super) fn last_change(&self, at: Point) -> Option<Point> {
        let site = |i: usize| self.ws[i].span.start;
        let upto = |list: &[usize]| list.partition_point(|&i| site(i) <= at);
        let touched = self.lists.iter().filter_map(|list| list[..upto(list)].last()).map(|&i| site(i)).max();
        // One held to a body that ended changes nothing past it.
        let past = Until::at(Point { row: at.row, column: at.column + 1 });
        let whole = self.landed.solid_until.last_from(upto(&self.landed.solid), past).map(|k| site(self.landed.solid[k]));
        let step = touched.max(whole)?;
        let joined = self.landed.starts.last_from(upto(&self.landed.marks), Reverse(step)).map(|k| site(self.landed.marks[k]));
        Some(joined.map_or(step, |j| j.max(step)))
    }
}

impl SpanOrder {
    /// The marker `j` and the join it lands with.
    fn landing<'b>(&'b self, ws: &'b [Witness], j: usize) -> impl Iterator<Item = usize> + 'b {
        let site = ws[j].span.start;
        let from = self.by_start.partition_point(|&i| ws[i].span.start < site);
        self.by_start[from..].iter().copied().take_while(move |&i| ws[i].span.start == site).filter(move |&i| ws[i].span == ws[j].span)
    }

    /// The write marker made over exactly `span`.
    fn landing_marker(&self, ws: &[Witness], span: Span) -> Option<usize> {
        let from = self.resets.members.partition_point(|&i| ws[i].span.start < span.start);
        self.resets.members[from..].iter().copied().take_while(|&i| ws[i].span.start == span.start).find(|&i| ws[i].span == span)
    }
}

/// The arms of a join over writes (`JoinRole::joins_writes`) by what each
/// write touches.
#[derive(Debug, Default, Clone)]
pub(super) struct WriteArms {
    /// The part writes an arm stands past, by bag index.
    parts: PartOrder,
    /// The arm past each.
    arm: HashMap<usize, usize>,
    /// The arms that stand past no part write, by bag index.
    others: Vec<usize>,
}

impl WriteArms {
    /// Those a read down `keys` takes. What a write to another part leaves
    /// is what stood before it, which the arms before it say, so one arm
    /// stands for all the writes beside each level: that the container the
    /// level holds may have been made there.
    fn taken(&self, keys: &[WriteKey]) -> Vec<usize> {
        let mut writes: Vec<usize> = self.parts.touching(keys, false).into_iter().flatten().copied().collect();
        writes.sort_unstable();
        let levels = self.parts.down(keys);
        let beside = |&n: &usize| self.parts.nodes[n].through.iter().rev().copied().find(|w| writes.binary_search(w).is_err());
        let beside: Vec<usize> = levels.iter().take(keys.len()).filter_map(beside).collect();
        let mut arms: Vec<usize> = writes.iter().chain(&beside).map(|w| self.arm[w]).chain(self.others.iter().copied()).collect();
        arms.sort_unstable();
        arms.dedup();
        arms
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.parts.heap_bytes() + self.arm.capacity() * (std::mem::size_of::<(usize, usize)>() + 1) + self.others.capacity() * std::mem::size_of::<usize>()
    }
}

/// A write standing in for those that made one level of a part's container
/// (`WitnessBag::made_beside`).
pub(crate) struct Made {
    pub(super) witness: Witness,
    /// The write it stands for, by place in the bag, and the level it made.
    /// None for one that stands where the read does, which is that read's
    /// alone.
    pub(super) stands_for: Option<(usize, usize)>,
}

/// What a read of one part of a place takes (`WitnessBag::part_window`).
pub(super) struct PartFacts<'b> {
    /// The place's own facts that stand at the read.
    pub(super) standing: Vec<&'b Witness>,
    /// The part writes laid over them.
    pub(super) writes: Vec<&'b Witness>,
    /// For each level of the part, what the writes to its other parts leave
    /// of it: a container where there may have been none. One stands for
    /// them all.
    pub(super) makes: Vec<Made>,
    /// The latest join before the read, met or gone past.
    pub(super) past: Option<&'b Witness>,
}

impl WitnessBag {
    /// `part` as a question to `att` names it: one key for all those no
    /// write of the place names, and the whole where it holds no place's
    /// value or the place's writes are too few to be worth telling apart.
    pub(super) fn part_named(&self, att: &WitnessAttachment, part: &Part) -> Part {
        self.part_by(att, part, false)
    }

    /// `part` as the writes that lay a value on `att` name it: what the ones
    /// a read of it lays leave, whichever escapes it opens after.
    pub(super) fn part_laid(&self, att: &WitnessAttachment, part: &Part) -> Part {
        self.part_by(att, part, true)
    }

    /// `part` of the place `at` reads, a join, an expression that reads one or
    /// the place itself at `point`, as the writes a read there can meet name it. One later writes name is
    /// none to it, so the reads of N parts that go back past the first write
    /// to each are one question from there on, and not N.
    ///
    /// A join of writes by index is asked of the list it leaves: each such
    /// write is read by every element, so N elements asked one by one would go
    /// back through N joins each.
    pub(super) fn part_met(&self, at: &WitnessAttachment, part: &Part, point: Option<ReadPoint>) -> Part {
        let met = || {
            let Part::Under(keys) = part else { return None };
            let (place, above, end) = match at {
                WitnessAttachment::Join { place, .. } => (WitnessAttachment::Place(place.clone()), Vec::new(), self.join_over(at)??.end),
                WitnessAttachment::Place(_) => (at.clone(), Vec::new(), point?.at),
                WitnessAttachment::Expr(_) => self.read_by(at)?,
                _ => return None,
            };
            if let (WitnessAttachment::Join { .. }, Some(writes)) = (at, self.part_order(&place)) {
                if let Some(list) = writes.parts.laid_whole(keys) {
                    return Some(if list.is_empty() { Part::Whole } else { Part::Under(list.into()) });
                }
            }
            // A body that runs later may be written anywhere.
            if self.may_be(&place).next().is_some() {
                return None;
            }
            let (order, writes) = (self.temporal_order(&place)?, self.part_order(&place)?);
            let landed = order.landed.get_or_init(|| Landed::of(self, order, writes));
            // A loop hands on what is written after the read in it.
            let until = landed.over_until(&self.witnesses, None, end);
            let down: Vec<WriteKey> = above.iter().chain(keys.iter()).cloned().collect();
            let met = writes.parts.named_by(&down, &|first| self.witnesses[first].span.start <= until)?;
            // What `at` reads is not written itself: its keys all read alike.
            Some(match met.get(above.len()..).filter(|below| !below.is_empty()) {
                Some(below) => Part::Under(below.into()),
                None => Part::Under([unnamed(keys.first()?)].into()),
            })
        };
        met().unwrap_or_else(|| part.clone())
    }

    fn part_by(&self, att: &WitnessAttachment, part: &Part, laid: bool) -> Part {
        let Part::Under(keys) = part else { return part.clone() };
        let Some((place, mut down)) = self.part_of_place(att) else { return Part::Whole };
        let above = down.len();
        let Some(writes) = self.part_order(place) else {
            // Each value a call passes is its own, whoever writes the list.
            return match (above, keys.first()) {
                (0, Some(first)) if self.is_the_passed(place) => Part::Under([first.clone()].into()),
                _ => Part::Whole,
            };
        };
        down.extend(keys.iter().cloned());
        let (named, all) = writes.parts.named(&down, laid);
        match named.len() > above {
            true => Part::Under(named[above..].into()),
            false if all => Part::Whole,
            // Under a key no write names, every key reads alike.
            false => Part::Under(vec![WriteKey::AnyKey].into()),
        }
    }

    /// The place whose value `att` holds, or holds a part of, and the keys
    /// down to it.
    fn part_of_place<'b>(&'b self, att: &'b WitnessAttachment) -> Option<(&'b WitnessAttachment, Vec<WriteKey>)> {
        let (mut at, mut keys) = (att, Vec::new());
        while !matches!(at, WitnessAttachment::Place(_)) {
            at = self.iter_attachment(at).find_map(|w| match &w.payload {
                WitnessPayload::Edge(p @ WitnessAttachment::Place(_)) => Some(p),
                WitnessPayload::Projected { base, step } => {
                    keys.push(super::reducers::Part::key(step)?);
                    Some(base)
                }
                _ => None,
            })?;
        }
        keys.reverse();
        Some((at, keys))
    }

    /// The place the expression `at` hands on, the keys down it, and where it
    /// reads it. `None` where anything else says what `at` holds.
    fn read_by(&self, at: &WitnessAttachment) -> Option<(WitnessAttachment, Vec<WriteKey>, Point)> {
        let (mut at, mut keys, mut reads) = (at, Vec::new(), None);
        loop {
            match at {
                WitnessAttachment::Place(_) => break,
                WitnessAttachment::Expr(span) => reads = Some(span.start),
                _ => return None,
            }
            let mut says = self.iter_attachment(at);
            let (w, None) = (says.next()?, says.next()) else { return None };
            at = match &w.payload {
                WitnessPayload::Edge(on) => on,
                WitnessPayload::Projected { base, step } => {
                    keys.push(super::reducers::Part::key(step)?);
                    base
                }
                _ => return None,
            };
        }
        keys.reverse();
        Some((at.clone(), keys, reads?))
    }

    /// Whether `place` holds what the call passed, as far as the body has not
    /// shifted it off, and nothing else: the argument array of a callable that
    /// writes none of it, and takes it off the front on its one way through.
    pub(super) fn is_the_passed(&self, place: &WitnessAttachment) -> bool {
        use crate::model::file_analysis::Binding;
        let WitnessAttachment::Place(p) = place else { return false };
        let window = |w: &Witness| matches!(&w.payload, WitnessPayload::ReturnExpr(super::ReturnExpr::Passed { .. }));
        // What is said of it past its entry is a join, or a store.
        let as_entered = || self.iter_attachment(place).find(|w| window(w)).is_some_and(|entry| self.iter_attachment(place).all(|w| w.span.start <= entry.span.start));
        matches!(p.root, Binding::Arguments(_))
            && p.path.is_empty()
            && as_entered()
            && self.may_be(place).next().is_none()
            && self.iter_attachment(&WitnessAttachment::PlaceWrites(p.clone())).all(is_shift)
    }

    /// Which of the values the call passed `part` of `place` is, for a read of
    /// it at `read`: those shifted off by then stand before it. `None` where
    /// the place may hold any other value (`is_the_passed`).
    pub(super) fn passed_at(&self, place: &WitnessAttachment, part: &Part, read: Option<ReadPoint>) -> Option<usize> {
        let (WitnessAttachment::Place(p), Some(WriteKey::Index(at))) = (place, part.keys().first()) else { return None };
        let at = usize::try_from(*at).ok().filter(|_| self.is_the_passed(place))?;
        Some(at + self.shifted_off(p, read)?)
    }

    /// `part` of `place`, read at `read`, as a read at `before` names it: a
    /// value the call passed stands further back while fewer are shifted off.
    pub(super) fn part_before(&self, place: &WitnessAttachment, part: &Part, read: Option<ReadPoint>, before: Option<ReadPoint>) -> Part {
        let (WitnessAttachment::Place(p), Some(passed)) = (place, self.passed_at(place, part, read)) else { return part.clone() };
        let then = self.shifted_off(p, before).and_then(|off| i32::try_from(passed.checked_sub(off)?).ok());
        then.map_or(Part::Whole, |at| Part::Under([WriteKey::Index(at)].into()))
    }

    /// How many values are shifted off the argument array `place` where
    /// `read` reads it. `None` where that is no one point.
    fn shifted_off(&self, place: &crate::model::file_analysis::Place, read: Option<ReadPoint>) -> Option<usize> {
        let writes = WitnessAttachment::PlaceWrites(Box::new(place.clone()));
        match read {
            Some(read) => Some(self.iter_attachment(&writes).filter(|w| read.reaches(w.span.start)).count()),
            None => self.iter_attachment(&writes).next().is_none().then_some(0),
        }
    }

    pub(super) fn part_order(&self, place: &WitnessAttachment) -> Option<&SpanOrder> {
        let WitnessAttachment::Place(p) = place else { return None };
        self.spans.get(&WitnessAttachment::PlaceWrites(p.clone()))
    }

    /// The arms of `join`, one over writes, that a read of `part` takes, in
    /// bag order; `None` where it takes them all.
    pub(super) fn part_arms(&self, join: &WitnessAttachment, part: &Part) -> Option<Vec<&Witness>> {
        let Part::Under(keys) = part else { return None };
        let arms = self.write_arms.get_or_init(|| self.index.iter().filter_map(|(att, arms)| Some((att.clone(), self.arms_by_part(att, arms)?))).collect());
        Some(arms.get(join)?.taken(keys).into_iter().map(|i| &self.witnesses[i]).collect())
    }

    fn arms_by_part(&self, join: &WitnessAttachment, arms: &[usize]) -> Option<WriteArms> {
        let WitnessAttachment::Join { place, role, .. } = join else { return None };
        if !role.joins_writes() {
            return None;
        }
        let order = self.part_order(&WitnessAttachment::Place(place.clone()))?;
        let writes = &order.by_start;
        let mut by = WriteArms::default();
        for &a in arms {
            let at = self.witnesses[a].span.start;
            let from = writes.partition_point(|&i| self.witnesses[i].span.start < at);
            let past = writes[from..].iter().copied().take_while(|&i| self.witnesses[i].span.start == at);
            let reads_place = matches!(&self.witnesses[a].payload, WitnessPayload::Edge(WitnessAttachment::Place(p)) if p == place);
            let past: Vec<usize> = past.filter(|_| reads_place).collect();
            if past.is_empty() {
                by.others.push(a);
            }
            for i in past {
                by.parts.file(&self.witnesses[i], |list| list.push(i));
                by.arm.insert(i, a);
            }
        }
        by.parts.written_as(&order.parts);
        Some(by)
    }

    /// All a construct's `join` is over: every point one of its paths is read
    /// at, the constructs it names the ways out of, and the construct itself,
    /// except where the join is the way into one of its parts. `None` inside
    /// where it lists no path; `None` for a join that is no construct's.
    fn join_over(&self, join: &WitnessAttachment) -> Option<Option<Span>> {
        let WitnessAttachment::Join { of, role, .. } = join else { return None };
        let enters = matches!(role, JoinRole::ArmStart | JoinRole::Tested);
        is_construct_join(*role).then(|| {
            let paths = self.iter_attachment(join).flat_map(|w| {
                let named = match w.payload.arm_target() {
                    Some(WitnessAttachment::Join { of, role, .. }) if role.names_ways() => Some(*of),
                    _ => None,
                };
                named.into_iter().chain([Span { start: w.span.start, end: w.span.start }])
            });
            paths.chain((!enters).then_some(*of)).reduce(|over, s| Span { start: over.start.min(s.start), end: over.end.max(s.end) })
        })
    }

    /// The facts of `place` a read of `part` at `read` takes; `None` where
    /// the part is the whole, or the place has no order to find them by.
    pub(super) fn part_window(&self, place: &WitnessAttachment, part: &Part, read: ReadPoint) -> Option<PartFacts<'_>> {
        let Part::Under(keys) = part else { return None };
        let (order, writes) = (self.temporal_order(place)?, self.part_order(place)?);
        let ws = &self.witnesses;
        let site = |i: usize| ws[i].span.start;
        let landed = order.landed.get_or_init(|| Landed::of(self, order, writes));
        let visible = |i: usize| read.reaches(site(i)) && reaches(&ws[i], read.at);
        let written = landed.standing(ws, None, read).find(|&i| matches!(ws[i].payload, WitnessPayload::Reset | WitnessPayload::Unbind)).map(site);
        // The latest join over a step that touches the part. Any other
        // leaves the part as it was where its construct begins.
        let steps: Vec<&Vec<usize>> = writes.parts.touching(keys, false).into_iter().chain([&landed.solid]).collect();
        let next = |list: &&Vec<usize>| list.get(list.partition_point(|&i| site(i) <= read.at)).map(|&i| site(i));
        let last_visible = |mut upto: usize, step: Point, find: &dyn Fn(usize) -> Option<usize>| loop {
            match find(upto) {
                Some(k) if !visible(landed.marks[k]) || step == site(landed.marks[k]) && !landed.looped[k] => upto = k,
                k => break k,
            }
        };
        let passed = landed.marks.partition_point(|&i| site(i) <= read.at);
        // A loop's head is over the steps later in its body.
        let mut ahead = steps.iter().filter_map(next).min().and_then(|a| last_visible(passed, a, &|upto| landed.ends.last_from(upto, a)));
        let mut behind = None;
        // Each step met before one a join is over is laid by this read.
        let mut left: Vec<&[usize]> = steps.iter().map(|list| &list[..list.partition_point(|&i| site(i) <= read.at)]).collect();
        while let Some(list) = left.iter_mut().max_by_key(|list| list.last().map(|&i| site(i))).filter(|list| !list.is_empty()) {
            let last = list[list.len() - 1];
            let step = site(last);
            *list = &list[..list.len() - 1];
            if written.is_some_and(|w| step < w) || ahead.is_some_and(|k| step < site(landed.marks[k])) {
                break;
            }
            // One in an arm the read is not in comes to it round a loop
            // over both, as a step ahead does.
            if ahead.is_none() && !reaches(&ws[last], read.at) {
                let begun = landed.marks.partition_point(|&i| site(i) <= step);
                ahead = last_visible(begun, step, &|upto| landed.ends.last_from(upto, step));
            }
            behind = last_visible(passed, step, &|upto| landed.starts.last_from(upto, Reverse(step)).filter(|&k| step <= site(landed.marks[k])));
            if behind.is_some() {
                break;
            }
        }
        let past = landed.marks[..passed].iter().rev().copied().take_while(|&j| written.is_none_or(|w| w <= site(j))).find(|&j| visible(j));
        let join = ahead.max(behind).map(|k| landed.marks[k]);
        let from = join.map(site).max(written);
        let mut standing: Vec<usize> = landed.standing(ws, from, read).collect();
        if let Some(j) = join.filter(|&j| Some(site(j)) == from) {
            standing.extend(order.landing(ws, j));
        }
        // A marker before the one read from says something was bound there.
        standing.extend(order.resets.members.first().copied().filter(|&i| from.is_some_and(|from| site(i) < from) && visible(i)));
        let mut upto = landed.regions.partition_point(|&i| site(i) <= read.at);
        while let Some(k) = landed.region_ends.last_from(upto, read.at) {
            standing.push(landed.regions[k]);
            upto = k;
        }
        standing.extend(order.guards_at(ws, from, read));
        standing.extend(order.kept.iter().copied().filter(|&i| !read.skips_site(site(i)) && reaches(&ws[i], read.at)));
        standing.sort_unstable();
        standing.dedup();
        let mut met: Vec<usize> = writes.parts.touching(keys, false).into_iter().flat_map(|list| SpanOrder::made(ws, list, from, read)).collect();
        met.sort_unstable();
        // A join passed over may still hold what a later pass of its loop
        // writes.
        let to = landed.over_until(ws, from, read.at);
        let makes = (0..keys.len()).filter_map(|depth| self.made_beside(landed, writes, keys, depth, from, read, to, &met)).collect();
        let writes_at = |i: &usize| &ws[*i];
        Some(PartFacts {
            standing: standing.iter().map(writes_at).collect(),
            writes: self.met_in(place, met.iter().map(writes_at).collect(), Some(read)),
            makes,
            past: past.map(|j| &ws[j]),
        })
    }

    /// The write to a part beside the one `keys` go to at `depth` that says
    /// the container they share is there: one every path to `read` made
    /// since `from`, else one some path may have, up to `to`. None where a
    /// write the read lays anyway says so.
    #[allow(clippy::too_many_arguments)]
    fn made_beside(&self, landed: &Landed, writes: &SpanOrder, keys: &[WriteKey], depth: usize, from: Option<Point>, read: ReadPoint, to: Point, met: &[usize]) -> Option<Made> {
        let ws = &self.witnesses;
        let site = |i: usize| ws[i].span.start;
        let node = *writes.parts.down(&keys[..depth]).get(depth)?;
        // What hands an element on makes no list, and a read of one lays every
        // other write by index.
        if matches!(keys[depth], WriteKey::Index(_) | WriteKey::AnyIndex) {
            return None;
        }
        let through = &writes.parts.nodes[node].through;
        let first = from.map_or(0, |from| through.partition_point(|&i| site(i) < from));
        if keys[depth] == WriteKey::Remove {
            return self.made_below(landed, node, keys, through, first, &writes.parts.nodes[node].here, read, to);
        }
        let mut upto = through.partition_point(|&i| site(i) <= read.at);
        let sure = loop {
            match landed.settled[node].last_from(upto, Until::at(read.at)).filter(|k| *k >= first) {
                Some(k) if read.skips_site(site(through[k])) => upto = k,
                k => break k.map(|k| through[k]),
            }
        };
        let (i, weak) = match sure {
            Some(i) if met.binary_search(&i).is_ok() => return None,
            Some(i) => (i, false),
            None => {
                // One that touches the part is no write beside it: the join
                // says what it leaves.
                let mut last = through.partition_point(|&i| site(i) <= to);
                let i = loop {
                    last = writes.parts.last_beside(ws, node, &keys[depth], first.min(last)..last)?;
                    if !read.skips_site(site(through[last])) {
                        break through[last];
                    }
                };
                (i, true)
            }
        };
        let WitnessPayload::Extend(x) = &ws[i].payload else { return None };
        let form = x.how.form;
        let at = if weak { read.at } else { site(i) };
        let mut hops = x.hops[..=depth.min(x.hops.len() - 1)].to_vec();
        // One that goes further down the part says no more of this level
        // than that its container is there.
        if hops.get(depth) == Some(&keys[depth]) {
            hops[depth] = WriteKey::Admits(UseNeeds::KEYED);
        }
        // A read of a key no write names looks at no slot of a list: which
        // index was written tells it nothing, and says it anew at every write.
        if matches!(hops.get(depth), Some(WriteKey::Index(_) | WriteKey::AnyIndex)) {
            hops[depth] = WriteKey::Admits(UseNeeds::LISTED);
        }
        // A use that makes the container writes no key of it.
        let replaces = !matches!(hops.last(), Some(WriteKey::Admits(_)));
        let witness = Witness {
            payload: WitnessPayload::Extend(KeyExtension { hops, value: None, how: Lands { replaces, form }, weak, written_by: None }),
            span: Span { start: at, end: at },
            ..ws[i].clone()
        };
        Some(Made { witness, stands_for: (!weak).then_some((i, depth)) })
    }
}

impl WitnessBag {
    /// The last write below the part `keys` ask after, as a write of the part
    /// itself: whatever it puts there, the part is there. None where the part
    /// was written or taken out after it on every path.
    #[allow(clippy::too_many_arguments)]
    fn made_below(&self, landed: &Landed, node: usize, keys: &[WriteKey], through: &[usize], first: usize, here: &[usize], read: ReadPoint, to: Point) -> Option<Made> {
        let ws = &self.witnesses;
        let site = |i: usize| ws[i].span.start;
        let mut upto = through.partition_point(|&i| site(i) <= to);
        let k = loop {
            upto = upto.checked_sub(1).filter(|k| *k >= first)?;
            // The writes of the part itself are laid as they are, and each
            // after the last one below it answers without it.
            let i = through[upto];
            let own = here.binary_search_by_key(&(site(i), i), |&h| (site(h), h)).is_ok();
            let sure = || landed.settled[node].last_from(upto + 1, Until::at(read.at)) == Some(upto);
            match own {
                true if site(i) <= read.at && sure() => return None,
                false if !read.skips_site(site(i)) => break upto,
                _ => {}
            }
        };
        let i = through[k];
        let WitnessPayload::Extend(KeyExtension { how: Lands { form, .. }, .. }) = ws[i].payload else { return None };
        let sure = site(i) <= read.at && landed.settled[node].last_from(k + 1, Until::at(read.at)) == Some(k);
        let at = if sure { site(i) } else { read.at };
        let witness = Witness {
            payload: WitnessPayload::Extend(KeyExtension { hops: keys[..keys.len() - 1].to_vec(), value: None, how: Lands { replaces: true, form }, weak: !sure, written_by: None }),
            span: Span { start: at, end: at },
            ..ws[i].clone()
        };
        Some(Made { witness, stands_for: sure.then_some((i, keys.len() - 1)) })
    }
}

impl Landed {
    pub(super) fn heap_bytes(&self) -> usize {
        (self.marks.capacity() + self.solid.capacity() + self.regions.capacity()) * std::mem::size_of::<usize>()
            + self.looped.capacity()
            + self.starts.heap_bytes()
            + self.ends.heap_bytes()
            + self.solid_until.heap_bytes()
            + self.region_ends.heap_bytes()
            + self.settled.iter().map(Greatest::heap_bytes).sum::<usize>()
    }

    /// How far on what a join since `from` that lands before `at` is over
    /// goes.
    fn over_until(&self, ws: &[Witness], from: Option<Point>, at: Point) -> Point {
        let lo = from.map_or(0, |from| self.marks.partition_point(|&i| ws[i].span.start < from));
        let hi = self.marks.partition_point(|&i| ws[i].span.start <= at);
        self.ends.greatest(lo, hi).map_or(at, |end| end.max(at))
    }
}

/// Whether `w` takes the first value off a list and does nothing else.
fn is_shift(w: &Witness) -> bool {
    matches!(&w.payload, WitnessPayload::Extend(x) if x.value.is_none() && x.hops[..] == [WriteKey::Shift])
}
