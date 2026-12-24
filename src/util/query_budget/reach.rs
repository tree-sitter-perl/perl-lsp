//! What an answer's cold walk reaches: the frames beneath it, each once.
//!
//! An answer a query makes over the one the last query made reaches all that
//! one did and its own frame. So the sets are trees that share what they have
//! in common, and joining two costs what tells them apart: held or read as
//! lists, a chain of N queries' answers would be N² runs.

use super::{add, Cost, OriginLog};
use std::cmp::Ordering;
use std::sync::Arc;

/// A frame of one query, as the run of ticks it was open for: every frame
/// that closed in it is reachable from it. Two frames of a query are apart or
/// one holds the other.
#[derive(Clone)]
pub(super) struct Span {
    pub(super) log: Arc<OriginLog>,
    pub(super) lo: u64,
    pub(super) hi: u64,
}

impl Span {
    /// Every tick of a query.
    fn all(log: &Arc<OriginLog>) -> Span {
        Span { log: Arc::clone(log), lo: 0, hi: u64::MAX }
    }

    fn holds(&self, other: &Span) -> bool {
        self.log.id == other.log.id && self.lo <= other.lo && other.hi <= self.hi
    }

    /// Where it stands beside one that neither holds it nor is held.
    fn beside(&self, other: &Span) -> Ordering {
        (self.log.id, self.lo).cmp(&(other.log.id, other.lo))
    }

    /// How high it stands in a tree: spread from what it is, so the same
    /// frames make the same tree however they were joined.
    fn rank(&self) -> (u64, u64, u64) {
        let mut z = self.log.id.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ self.lo;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31), self.log.id, self.lo)
    }
}

/// Frames no one of which holds another, by query and then by tick.
#[derive(Clone, Default)]
pub(super) struct Reach(Option<Arc<Knot>>);

struct Knot {
    span: Span,
    left: Reach,
    right: Reach,
    /// What the frames here and below spent.
    total: Cost,
}

/// A set by where it stands to one frame.
struct Cut {
    left: Reach,
    /// What the frame holds.
    inside: Reach,
    /// The one that holds the frame.
    cover: Option<Span>,
    right: Reach,
}

impl From<Span> for Reach {
    fn from(span: Span) -> Reach {
        knot(span, Reach::default(), Reach::default())
    }
}

fn knot(span: Span, left: Reach, right: Reach) -> Reach {
    let total = add(span.log.sum(span.lo, span.hi), add(left.total(), right.total()));
    Reach(Some(Arc::new(Knot { span, left, right, total })))
}

/// Two sets, all of `left` before all of `right`.
fn merge(left: Reach, right: Reach) -> Reach {
    let (Some(l), Some(r)) = (&left.0, &right.0) else { return if left.0.is_some() { left } else { right } };
    if l.span.rank() > r.span.rank() {
        left.with(l.left.clone(), merge(l.right.clone(), right))
    } else {
        right.with(merge(left, r.left.clone()), r.right.clone())
    }
}

impl Reach {
    pub(super) fn total(&self) -> Cost {
        self.0.as_ref().map_or_else(Cost::default, |k| k.total)
    }

    fn same(&self, other: &Reach) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// This tree's top over these two: the tree itself where they are its own.
    fn with(&self, left: Reach, right: Reach) -> Reach {
        let k = self.0.as_ref().expect("a tree with a top");
        if k.left.same(&left) && k.right.same(&right) {
            return self.clone();
        }
        knot(k.span.clone(), left, right)
    }

    fn cut(&self, at: &Span) -> Cut {
        let Some(k) = &self.0 else { return Cut { left: Reach::default(), inside: Reach::default(), cover: None, right: Reach::default() } };
        if k.span.holds(at) {
            return Cut { left: k.left.clone(), inside: Reach::default(), cover: Some(k.span.clone()), right: k.right.clone() };
        }
        if at.holds(&k.span) {
            let (l, r) = (k.left.cut(at), k.right.cut(at));
            return Cut { left: l.left, inside: self.with(l.inside, r.inside), cover: None, right: r.right };
        }
        match k.span.beside(at) {
            Ordering::Less => {
                let r = k.right.cut(at);
                Cut { left: self.with(k.left.clone(), r.left), ..r }
            }
            _ => {
                let l = k.left.cut(at);
                Cut { right: self.with(l.right, k.right.clone()), ..l }
            }
        }
    }

    pub(super) fn union(&self, other: &Reach) -> Reach {
        if self.same(other) {
            return self.clone();
        }
        let (Some(a), Some(b)) = (&self.0, &other.0) else { return if self.0.is_some() { self.clone() } else { other.clone() } };
        let (high, k, low) = if a.span.rank() >= b.span.rank() { (self, a, other) } else { (other, b, self) };
        let under = low.cut(&k.span);
        match under.cover.filter(|c| !k.span.holds(c)) {
            Some(wider) => {
                let over = high.cut(&wider);
                merge(merge(over.left.union(&under.left), wider.into()), over.right.union(&under.right))
            }
            None => high.with(k.left.union(&under.left), k.right.union(&under.right)),
        }
    }

    /// What the frames of `log`'s query in it spent.
    pub(super) fn total_of(&self, log: &Arc<OriginLog>) -> Cost {
        self.cut(&Span::all(log)).inside.total()
    }

    /// Every run of ticks of this that `seen` does not hold.
    pub(super) fn each_past(&self, seen: &Reach, f: &mut impl FnMut(&OriginLog, u64, u64)) {
        if self.same(seen) {
            return;
        }
        let Some(k) = &self.0 else { return };
        let at = seen.cut(&k.span);
        if at.cover.is_none() {
            let mut from = k.span.lo;
            at.inside.each(&mut |s| {
                if from < s.lo {
                    f(&k.span.log, from, s.lo - 1);
                }
                from = s.hi.saturating_add(1);
            });
            if from <= k.span.hi {
                f(&k.span.log, from, k.span.hi);
            }
        }
        // What stands beside the top may lie in a frame that holds the top.
        let (left, right) = match at.cover {
            Some(c) => (at.left.union(&c.clone().into()), at.right.union(&c.into())),
            None => (at.left, at.right),
        };
        k.left.each_past(&left, f);
        k.right.each_past(&right, f);
    }

    fn each(&self, f: &mut impl FnMut(&Span)) {
        if let Some(k) = &self.0 {
            k.left.each(f);
            f(&k.span);
            k.right.each(f);
        }
    }

    /// The bytes of the trees `first` has not seen.
    pub(super) fn heap_bytes(&self, first: &mut impl FnMut(usize) -> bool) -> usize {
        match &self.0 {
            Some(k) if first(Arc::as_ptr(k) as usize) => std::mem::size_of::<Knot>() + k.left.heap_bytes(first) + k.right.heap_bytes(first),
            _ => 0,
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        let mut n = 0;
        self.each(&mut |_| n += 1);
        n
    }
}
