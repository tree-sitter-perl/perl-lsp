//! Regions that nest, asked which one a point is in. The scopes and the
//! namespace sections of a file are held in one of these, so the answer is a
//! descent, never a scan of every region the file has.

use super::*;
use std::sync::OnceLock;

/// What occupies one region of a file.
pub trait Region {
    fn span(&self) -> Span;
}

impl Region for Scope {
    fn span(&self) -> Span {
        self.span
    }
}

impl Region for NamespaceRange {
    fn span(&self) -> Span {
        self.span
    }
}

impl Region for Span {
    fn span(&self) -> Span {
        *self
    }
}

impl Region for (Span, SymbolId) {
    fn span(&self) -> Span {
        self.0
    }
}

/// Regions in the order they were added, and how they nest. Stored as the
/// plain list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Nested<T> {
    items: Vec<T>,
    #[serde(skip)]
    nesting: OnceLock<Nesting>,
}

/// The regions of a list by where they start, an outer one ahead of what it
/// holds, with the latest end of each run of them, so the ones that hold a
/// point are found without passing those that ended before it.
#[derive(Debug, Clone, Default)]
pub(super) struct Nesting {
    order: Vec<u32>,
    /// A binary tree over `order`: its leaves, from `leaves()` on, are the
    /// regions in order, and each node above names the one of its two that
    /// ends later.
    latest: Vec<u32>,
}

const NO_REGION: u32 = u32::MAX;

impl Nesting {
    pub(super) fn of(len: usize, span: impl Fn(u32) -> Span) -> Self {
        let mut order: Vec<u32> = (0..len as u32).collect();
        order.sort_by_key(|&i| (span(i).start, std::cmp::Reverse(span(i).end)));
        let mut nesting = Nesting { order, latest: Vec::new() };
        nesting.plant(&span);
        nesting
    }

    fn leaves(&self) -> usize {
        self.latest.len() / 2
    }

    /// One leaf at least stays free, so the place after the last is one.
    fn plant(&mut self, span: &impl Fn(u32) -> Span) {
        let leaves = (self.order.len() + 1).next_power_of_two();
        self.latest = vec![NO_REGION; leaves * 2];
        self.latest[leaves..leaves + self.order.len()].copy_from_slice(&self.order);
        for node in (1..leaves).rev() {
            self.settle(node, span);
        }
    }

    fn settle(&mut self, node: usize, span: &impl Fn(u32) -> Span) {
        let (a, b) = (self.latest[node * 2], self.latest[node * 2 + 1]);
        let ends = |i: u32| (i != NO_REGION).then(|| span(i).end);
        self.latest[node] = if ends(b) >= ends(a) { b } else { a };
    }

    fn settle_above(&mut self, place: usize, span: &impl Fn(u32) -> Span) {
        let mut node = (self.leaves() + place) / 2;
        while node > 0 {
            self.settle(node, span);
            node /= 2;
        }
    }

    /// Add region `i`, which starts no sooner than any before it.
    fn add(&mut self, i: u32, span: impl Fn(u32) -> Span) {
        self.order.push(i);
        if self.order.len() >= self.leaves() {
            return self.plant(&span);
        }
        let place = self.order.len() - 1;
        let leaf = self.leaves() + place;
        self.latest[leaf] = i;
        self.settle_above(place, &span);
    }

    /// The last place before `place` whose region ends at `point` or after.
    fn before(&self, place: usize, point: Point, span: &impl Fn(u32) -> Span) -> Option<usize> {
        let reaches = |node: usize| {
            let i = self.latest[node];
            i != NO_REGION && span(i).end >= point
        };
        let leaves = self.leaves();
        let mut node = leaves + place;
        while node > 1 {
            if node % 2 == 1 && reaches(node - 1) {
                node -= 1;
                while node < leaves {
                    node = if reaches(node * 2 + 1) { node * 2 + 1 } else { node * 2 };
                }
                return Some(node - leaves);
            }
            node /= 2;
        }
        None
    }

    /// The regions `point` is in, innermost first: the latest to start, then
    /// the earliest to end, then the last of the list.
    pub(super) fn around<'a, S: Fn(u32) -> Span + 'a>(&'a self, point: Point, span: S) -> impl Iterator<Item = u32> + use<'a, S> {
        let mut place = self.order.partition_point(|&i| span(i).start <= point);
        std::iter::from_fn(move || {
            place = self.before(place, point, &span)?;
            Some(self.order[place])
        })
    }

    /// The regions that start from `from` to `to`, by where they start.
    pub(super) fn starting(&self, from: Point, to: Point, span: impl Fn(u32) -> Span) -> &[u32] {
        let lo = self.order.partition_point(|&i| span(i).start < from);
        let len = self.order[lo..].partition_point(|&i| span(i).start <= to);
        &self.order[lo..lo + len]
    }

    pub(super) fn heap_bytes(&self) -> usize {
        (self.order.capacity() + self.latest.capacity()) * std::mem::size_of::<u32>()
    }
}

impl<T> Default for Nested<T> {
    fn default() -> Self {
        Nested { items: Vec::new(), nesting: OnceLock::new() }
    }
}

impl<T> From<Vec<T>> for Nested<T> {
    fn from(items: Vec<T>) -> Self {
        Nested { items, nesting: OnceLock::new() }
    }
}

impl<T> std::ops::Deref for Nested<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items
    }
}

impl<'a, T> IntoIterator for &'a Nested<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl<T: Region> Nested<T> {
    pub fn push(&mut self, item: T) {
        let in_order = self.items.last().is_none_or(|last| {
            let (was, new) = (last.span(), item.span());
            (was.start, std::cmp::Reverse(was.end)) <= (new.start, std::cmp::Reverse(new.end))
        });
        self.items.push(item);
        match self.nesting.get_mut() {
            // Regions mostly come in source order, so a builder asking as
            // it adds never orders the list again.
            Some(nesting) if in_order && nesting.order.last().is_none_or(|&l| l as usize == self.items.len() - 2) => {
                nesting.add(self.items.len() as u32 - 1, |i| self.items[i as usize].span())
            }
            _ => self.nesting = OnceLock::new(),
        }
    }

    /// Change one region. One that ends sooner keeps its place.
    pub fn edit<R>(&mut self, i: usize, change: impl FnOnce(&mut T) -> R) -> R {
        let was = self.items[i].span();
        let out = change(&mut self.items[i]);
        let now = self.items[i].span();
        if now == was {
            return out;
        }
        let span = |i: u32| self.items[i as usize].span();
        let alone = |n: &&mut Nesting| now.start == was.start && n.starting(was.start, was.start, span).len() == 1;
        match self.nesting.get_mut().filter(alone) {
            Some(nesting) => {
                let place = nesting.order.partition_point(|&i| span(i).start < was.start);
                nesting.settle_above(place, &span);
            }
            None => self.nesting = OnceLock::new(),
        }
        out
    }

    /// `edit` over every region.
    pub fn edit_each(&mut self, change: impl FnMut(&mut T)) {
        self.nesting = OnceLock::new();
        self.items.iter_mut().for_each(change);
    }

    /// The regions `point` is in, innermost first (`Nesting::around`).
    pub fn around(&self, point: Point) -> impl Iterator<Item = &T> + '_ {
        let span = |i: u32| self.items[i as usize].span();
        let nesting = self.nesting.get_or_init(|| Nesting::of(self.items.len(), span));
        let mut reads = Reads::of("rows.regions");
        nesting.around(point, span).map(move |i| {
            reads.one();
            &self.items[i as usize]
        })
    }

    /// The regions all of `inner` is in, innermost first.
    pub fn holding(&self, inner: Span) -> impl Iterator<Item = &T> + '_ {
        self.around(inner.start).filter(move |r| r.span().end >= inner.end)
    }

    /// The innermost region `point` is in.
    pub fn at(&self, point: Point) -> Option<&T> {
        self.around(point).next()
    }

    pub fn heap_bytes(&self) -> usize {
        self.items.capacity() * std::mem::size_of::<T>()
            + self.nesting.get().map_or(0, Nesting::heap_bytes)
    }
}
