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

/// The regions by where they start, an outer one ahead of what it holds.
#[derive(Debug, Clone, Default)]
struct Nesting {
    order: Vec<u32>,
    /// Per place in `order`, the last region before it still open where it
    /// starts (its own place where there is none).
    outer: Vec<u32>,
}

impl Nesting {
    fn add<T: Region>(&mut self, items: &[T], i: u32) {
        let at = self.order.len() as u32;
        let start = items[i as usize].span().start;
        let open = at.checked_sub(1).and_then(|last| {
            self.around(last).find(|&p| items[self.order[p as usize] as usize].span().end >= start)
        });
        self.order.push(i);
        self.outer.push(open.unwrap_or(at));
    }

    /// The place `from` and those open around it, innermost first.
    fn around(&self, from: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors(Some(from), |&p| Some(self.outer[p as usize]).filter(|&o| o != p))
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
                nesting.add(&self.items, self.items.len() as u32 - 1)
            }
            _ => self.nesting = OnceLock::new(),
        }
    }

    /// Change one region. One that ends sooner nests as it did.
    pub fn edit<R>(&mut self, i: usize, change: impl FnOnce(&mut T) -> R) -> R {
        let was = self.items[i].span();
        let out = change(&mut self.items[i]);
        let now = self.items[i].span();
        let alone = |n: &Nesting| {
            let starts = |i: u32| self.items[i as usize].span().start;
            let from = n.order.partition_point(|&i| starts(i) < was.start);
            n.order.get(from + 1).is_none_or(|&i| starts(i) != was.start)
        };
        if now.start != was.start || now.end > was.end || !self.nesting.get().is_none_or(alone) {
            self.nesting = OnceLock::new();
        }
        out
    }

    /// `edit` over every region.
    pub fn edit_each(&mut self, change: impl FnMut(&mut T)) {
        self.nesting = OnceLock::new();
        self.items.iter_mut().for_each(change);
    }

    /// The regions `point` is in, innermost first: the latest to start,
    /// then the earliest to end, then the last added.
    pub fn around(&self, point: Point) -> impl Iterator<Item = &T> + '_ {
        let nesting = self.nesting.get_or_init(|| {
            let mut order: Vec<u32> = (0..self.items.len() as u32).collect();
            order.sort_by_key(|&i| {
                let span = self.items[i as usize].span();
                (span.start, std::cmp::Reverse(span.end))
            });
            let mut nesting = Nesting::default();
            for i in order {
                nesting.add(&self.items, i);
            }
            nesting
        });
        let after = nesting.order.partition_point(|&i| self.items[i as usize].span().start <= point);
        let last = (after as u32).checked_sub(1);
        last.into_iter()
            .flat_map(|last| nesting.around(last))
            .map(|p| &self.items[nesting.order[p as usize] as usize])
            .inspect(|_| crate::util::ghost_stats::count("rows.regions"))
            .filter(move |r| contains_point(&r.span(), point))
    }

    /// The innermost region `point` is in.
    pub fn at(&self, point: Point) -> Option<&T> {
        self.around(point).next()
    }

    pub fn heap_bytes(&self) -> usize {
        self.items.capacity() * std::mem::size_of::<T>()
            + self.nesting.get().map_or(0, |n| (n.order.capacity() + n.outer.capacity()) * std::mem::size_of::<u32>())
    }
}
