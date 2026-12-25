//! Lists that grow by one at each step and are kept at every step: held by
//! copy, N steps would hold N² entries.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// A list of places by its length and a 128-bit digest of them, in order. A
/// place read once per key keeps a fold per key, and each lays every write
/// that may land on any key: held as lists, N keys read past N calls would
/// hold N² places.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Listed {
    pub len: usize,
    digest: [u64; 2],
}

impl Listed {
    pub fn push(&mut self, at: usize) {
        self.len += 1;
        for (d, salt) in self.digest.iter_mut().zip([0x9e37_79b9_7f4a_7c15, 0xd1b5_4a32_d192_ed03]) {
            // splitmix64's finish, over what stands and the next place.
            let mut z = (*d ^ at as u64).wrapping_add(salt);
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            *d = z ^ (z >> 31);
        }
    }
}

impl FromIterator<usize> for Listed {
    fn from_iter<I: IntoIterator<Item = usize>>(places: I) -> Self {
        let mut out = Listed::default();
        places.into_iter().for_each(|at| out.push(at));
        out
    }
}

/// Calls waited on (`EdgeReads::nth_wait`), in order. One more call is one
/// more link on the list it follows, which every value held under it goes on
/// sharing; two lists are told apart by their digests.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(from = "Vec<u32>", into = "Vec<u32>")]
pub struct Calls(Option<Arc<Link>>);

struct Link {
    before: Calls,
    call: u32,
    told: Listed,
}

impl Calls {
    pub fn push(&mut self, call: u32) {
        let mut told = self.told();
        told.push(call as usize);
        *self = Calls(Some(Arc::new(Link { before: std::mem::take(self), call, told })));
    }

    fn told(&self) -> Listed {
        self.0.as_ref().map_or_else(Listed::default, |l| l.told)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// The call, where it is one.
    pub fn only(&self) -> Option<u32> {
        self.last().filter(|(before, _)| before.is_empty()).map(|(_, c)| c)
    }

    /// These and those of `more` past them: the longer list goes on being
    /// shared.
    pub fn and(self, more: &Calls) -> Calls {
        let (mut all, other) = if self.told().len < more.told().len { (more.clone(), self) } else { (self, more.clone()) };
        Vec::from(other).into_iter().for_each(|c| all.push(c));
        all
    }

    /// The last call and those before it.
    pub fn last(&self) -> Option<(&Calls, u32)> {
        self.0.as_ref().map(|l| (&l.before, l.call))
    }
}

impl FromIterator<u32> for Calls {
    fn from_iter<I: IntoIterator<Item = u32>>(calls: I) -> Self {
        let mut out = Calls::default();
        calls.into_iter().for_each(|c| out.push(c));
        out
    }
}

impl From<Vec<u32>> for Calls {
    fn from(calls: Vec<u32>) -> Self {
        calls.into_iter().collect()
    }
}

impl From<Calls> for Vec<u32> {
    fn from(calls: Calls) -> Self {
        let mut out: Vec<u32> = std::iter::successors(calls.last(), |(before, _)| before.last()).map(|(_, c)| c).collect();
        out.reverse();
        out
    }
}

impl PartialEq for Calls {
    fn eq(&self, other: &Self) -> bool {
        self.told() == other.told()
    }
}

impl Eq for Calls {}

impl std::hash::Hash for Calls {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.told().hash(h);
    }
}

impl std::fmt::Debug for Calls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Vec::from(self.clone()).fmt(f)
    }
}

/// A list is as long as the file's calls: its links go one after another,
/// not each inside the last.
impl Drop for Calls {
    fn drop(&mut self) {
        let mut next = self.0.take();
        while let Some(mut link) = next.and_then(Arc::into_inner) {
            next = link.before.0.take();
        }
    }
}
