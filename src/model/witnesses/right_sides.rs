//! The right sides one slot may hold, as one value
//! (`docs/adr/lazy-right-sides.md`): a set that every write shares with the
//! writes before it.

use super::{LazyRhs, WitnessAttachment};
use crate::solver::graph::Needs;
use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// The right sides a slot may hold, none of them typed yet. N writes that may
/// each land in one slot leave N sets, each one path longer than the last: a
/// step holds what it adds, never what stood before it.
///
/// A trie over the terms' digests, so one set of terms is one tree however it
/// was put together, and two sets that share terms share the trees of them.
#[derive(Clone)]
pub struct RightSides(Arc<Node>);

struct Node {
    /// The digest of the terms, opened marks and all: what the set is told
    /// apart by.
    sum: u128,
    /// The digest of where the terms stand, whoever's call they are read in
    /// (`RightSides::sites`).
    sites: u128,
    /// Whether every term is opened (`RightSides::opened`).
    opened: bool,
    /// The uses every term is past (`RightSides::admitted`).
    admits: std::collections::BTreeSet<Needs>,
    /// The term's digest, or the bits the terms beneath share.
    at: u128,
    side: Side,
}

enum Side {
    One(LazyRhs),
    /// The terms with the bit unset, and those with it set.
    Both(u32, RightSides, RightSides),
}

/// A set, taken apart: a term, or two smaller sets.
pub enum Parts<'a> {
    One(&'a LazyRhs),
    Both(&'a RightSides, &'a RightSides),
}

/// The half of a digest `write` makes. The hasher's keys are fixed, so a
/// digest is the same in every run.
fn half(write: impl FnOnce(&mut std::collections::hash_map::DefaultHasher)) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    write(&mut h);
    h.finish()
}

fn digest(hi: u64, lo: u64) -> u128 {
    u128::from(hi) << 64 | u128::from(lo)
}

impl From<LazyRhs> for RightSides {
    fn from(term: LazyRhs) -> Self {
        let hash = digest(half(|h| (&term, term.bag).hash(h)), half(|h| (1u8, &term, term.bag).hash(h)));
        let at = place(&term) | hash >> PLACE_BITS;
        RightSides::one(term, at)
    }
}

/// The bits of a term's digest its place takes.
const PLACE_BITS: u32 = 40;

/// Where in its file the term stands, as the leading bits of its digest, the
/// last first: the terms of a set part by their places before anything else. A
/// hash holds the file's path, so terms parted by it alone are read in another
/// order, at another cost, in every directory the file is copied to. The last
/// comes first because typing it types what it reads of the ones before it. A
/// row or a column past its bits wraps, which only parts the terms less well.
fn place(term: &LazyRhs) -> u128 {
    let at = match &term.expr {
        WitnessAttachment::Expr(span) => span.start,
        _ => term.point.map(|p| p.at).unwrap_or_default(),
    };
    u128::from(!(at.row as u32) & 0xff_ffff) << 104 | u128::from(!(at.column as u16)) << 88
}

impl RightSides {
    fn one(term: LazyRhs, at: u128) -> Self {
        let sum = digest(half(|h| (at, term.opened).hash(h)), half(|h| (term.opened, at).hash(h)));
        let site = (&term.expr, term.slot, term.point, &term.file, term.opened, &term.admits);
        let sites = digest(half(|h| site.hash(h)), half(|h| (1u8, site).hash(h)));
        RightSides(Arc::new(Node { sum, sites, opened: term.opened, admits: term.admits.clone(), at, side: Side::One(term) }))
    }

    fn both(bit: u32, low: RightSides, high: RightSides) -> Self {
        let sum = digest(half(|h| (low.0.sum, high.0.sum).hash(h)), half(|h| (high.0.sum, low.0.sum).hash(h)));
        let at = low.0.at & !below(bit);
        // A sum, so the same whichever way the terms part.
        let sites = low.0.sites.wrapping_add(high.0.sites);
        RightSides(Arc::new(Node { sum, sites, opened: low.0.opened && high.0.opened, admits: low.0.admits.intersection(&high.0.admits).copied().collect(), at, side: Side::Both(bit, low, high) }))
    }

    /// The places the terms stand, without the call each is read in: two sets
    /// of one slot under two calls of its sub agree on it.
    pub fn sites(&self) -> u128 {
        self.0.sites
    }

    pub fn parts(&self) -> Parts<'_> {
        match &self.0.side {
            Side::One(term) => Parts::One(term),
            Side::Both(_, low, high) => Parts::Both(low, high),
        }
    }

    /// The set of these terms and `other`'s. A term in both, opened in one,
    /// is opened: what an escape may have written is written.
    pub fn or(&self, other: &RightSides) -> RightSides {
        if self == other {
            return self.clone();
        }
        let split = |low: &RightSides, high: &RightSides| {
            let bit = 127 - (low.0.at ^ high.0.at).leading_zeros();
            match low.0.at >> bit & 1 {
                0 => RightSides::both(bit, low.clone(), high.clone()),
                _ => RightSides::both(bit, high.clone(), low.clone()),
            }
        };
        let beneath = |bit: u32, at: u128, inner: &RightSides| (at ^ inner.0.at) & !below(bit) == 0;
        match (&self.0.side, &other.0.side) {
            (Side::One(_), Side::One(_)) if self.0.at == other.0.at => if self.0.opened { self.clone() } else { other.clone() },
            (Side::Both(b, l, h), Side::Both(b2, l2, h2)) if b == b2 && self.0.at == other.0.at => RightSides::both(*b, l.or(l2), h.or(h2)),
            (Side::Both(b, l, h), _) if other.top_bit().is_none_or(|o| o < *b) && beneath(*b, self.0.at, other) => match other.0.at >> b & 1 {
                0 => self.with(*b, l.or(other), h.clone()),
                _ => self.with(*b, l.clone(), h.or(other)),
            },
            (_, Side::Both(b, ..)) if self.top_bit().is_none_or(|o| o < *b) && beneath(*b, other.0.at, self) => other.or(self),
            _ => split(self, other),
        }
    }

    /// `self` with other halves, the same tree where they are its own.
    fn with(&self, bit: u32, low: RightSides, high: RightSides) -> RightSides {
        match &self.0.side {
            Side::Both(_, l, h) if *l == low && *h == high => self.clone(),
            _ => RightSides::both(bit, low, high),
        }
    }

    fn top_bit(&self) -> Option<u32> {
        match self.0.side {
            Side::One(_) => None,
            Side::Both(bit, ..) => Some(bit),
        }
    }

    /// The set after the slot was handed to someone who may write to what it
    /// holds (`LazyRhs::opened`).
    pub fn opened(&self) -> RightSides {
        match &self.0.side {
            _ if self.0.opened => self.clone(),
            Side::One(term) => RightSides::one(LazyRhs { opened: true, ..term.clone() }, self.0.at),
            Side::Both(bit, low, high) => RightSides::both(*bit, low.opened(), high.opened()),
        }
    }

    /// The set after the slot was used as a reference that needs `needs`
    /// (`LazyRhs::admits`). A term past the use is another term: a path that
    /// skipped the use still holds the first, and both stand where they meet.
    pub fn admitted(&self, needs: Needs) -> RightSides {
        match &self.0.side {
            _ if self.0.admits.contains(&needs) => self.clone(),
            Side::One(term) => {
                let mut term = term.clone();
                term.admits.insert(needs);
                RightSides::from(term)
            }
            Side::Both(_, low, high) => low.admitted(needs).or(&high.admitted(needs)),
        }
    }
}

/// `bit` and the bits below it.
fn below(bit: u32) -> u128 {
    u128::MAX >> (127 - bit)
}

impl PartialEq for RightSides {
    fn eq(&self, other: &Self) -> bool {
        self.0.sum == other.0.sum
    }
}

impl Eq for RightSides {}

impl Hash for RightSides {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.0.sum.hash(h);
    }
}

impl PartialOrd for RightSides {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RightSides {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.at.cmp(&other.0.at).then_with(|| self.0.sum.cmp(&other.0.sum))
    }
}

impl std::fmt::Debug for RightSides {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.parts() {
            Parts::One(term) => term.fmt(f),
            Parts::Both(low, high) => f.debug_list().entry(low).entry(high).finish(),
        }
    }
}
