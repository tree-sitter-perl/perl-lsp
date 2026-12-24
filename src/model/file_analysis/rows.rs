//! Walking a whole table, counted. A symbol or ref table hands out its rows
//! only through [`Rows`], so a pass that walks a table once per item shows
//! as rows read growing with the square of the file, whoever wrote it. The
//! walk is spelled `every`, the one way to it, so each place that takes it is
//! listed; a reader that knows what it is looking for asks the table's index.

use super::*;
use crate::util::ghost_stats;

/// A table's row, and the counter that says how many of them were read.
pub trait Row {
    const READ: &'static str;
}

impl Row for Symbol {
    const READ: &'static str = "rows.symbols";
}

impl Row for Ref {
    const READ: &'static str = "rows.refs";
}

/// Counts `n` rows of `T` read by an index's answer.
pub(super) fn count_read<T: Row>(n: usize) {
    ghost_stats::count_by(T::READ, n as u64);
}

/// The rows one answer has read so far, counted once when it is done with:
/// a count per row costs more than the read.
pub(super) struct Reads {
    of: &'static str,
    n: usize,
}

impl Reads {
    pub(super) fn of(of: &'static str) -> Self {
        Reads { of, n: 0 }
    }

    pub(super) fn one(&mut self) {
        self.n += 1;
    }
}

/// A copy of an answer counts what it reads itself.
impl Clone for Reads {
    fn clone(&self) -> Self {
        Reads::of(self.of)
    }
}

impl Drop for Reads {
    fn drop(&mut self) {
        ghost_stats::count_by(self.of, self.n as u64);
    }
}

/// The rows of one table in order, counting each one read when the walk
/// ends.
pub struct Rows<'a, T: Row> {
    left: std::slice::Iter<'a, T>,
    len: usize,
}

impl<'a, T: Row> Rows<'a, T> {
    pub(super) fn of(rows: &'a [T]) -> Self {
        Rows { left: rows.iter(), len: rows.len() }
    }
}

/// A second walk of what is left, counted as its own.
impl<T: Row> Clone for Rows<'_, T> {
    fn clone(&self) -> Self {
        Rows { left: self.left.clone(), len: self.left.len() }
    }
}

impl<T: Row> Drop for Rows<'_, T> {
    fn drop(&mut self) {
        count_read::<T>(self.len - self.left.len());
    }
}

impl<'a, T: Row> Iterator for Rows<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        self.left.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.left.size_hint()
    }
}

impl<T: Row> DoubleEndedIterator for Rows<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.left.next_back()
    }
}

impl<T: Row> ExactSizeIterator for Rows<'_, T> {}

/// The rows an index names, counting each one read.
#[derive(Clone)]
pub struct Found<'a, T, I> {
    rows: &'a [T],
    ids: std::slice::Iter<'a, I>,
    at: fn(&I) -> usize,
    reads: Reads,
}

impl<'a, T: Row, I> Found<'a, T, I> {
    pub(super) fn of(rows: &'a [T], ids: &'a [I], at: fn(&I) -> usize) -> Self {
        Found { rows, ids: ids.iter(), at, reads: Reads::of(T::READ) }
    }

    fn row(&mut self, id: &I) -> &'a T {
        self.reads.one();
        &self.rows[(self.at)(id)]
    }
}

impl<'a, T: Row, I> Iterator for Found<'a, T, I> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        let id = self.ids.next()?;
        Some(self.row(id))
    }
}

impl<T: Row, I> DoubleEndedIterator for Found<'_, T, I> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let id = self.ids.next_back()?;
        Some(self.row(id))
    }
}

/// A table with no index of its own, being filled: the builder's refs.
#[derive(Debug)]
pub struct Table<T>(Vec<T>);

impl<T> Default for Table<T> {
    fn default() -> Self {
        Table(Vec::new())
    }
}

impl<T: Row> Table<T> {
    pub fn push(&mut self, row: T) {
        self.0.push(row);
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn every(&self) -> Rows<'_, T> {
        Rows::of(&self.0)
    }

    pub fn every_mut(&mut self) -> std::slice::IterMut<'_, T> {
        count_read::<T>(self.0.len());
        self.0.iter_mut()
    }

    pub fn into_vec(self) -> Vec<T> {
        self.0
    }
}

impl<T> std::ops::Index<usize> for Table<T> {
    type Output = T;

    fn index(&self, i: usize) -> &T {
        &self.0[i]
    }
}

impl<T> std::ops::IndexMut<usize> for Table<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.0[i]
    }
}
