//! Which part of a value a walk for receivers is after, told through the
//! writes and reads it goes by.

use crate::model::file_analysis::WriteKey;
use crate::model::witnesses::ProjectionStep as P;
use crate::solver::value::lower::PartAt;

/// What of a value a walk for receivers takes: what stands at `path` below
/// it, alone or, `whole`, with every value that holds as well.
///
/// The place is kept as the solver's reads tell places apart. A list's second
/// value taken for its first (`my ($n, $by) = $x->scaled; $n->round`) gives
/// the call a class it is never made on, and the walk asks that class's
/// method and everything it calls in turn.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Reach {
    pub(super) path: std::sync::Arc<[PartAt]>,
    pub(super) whole: bool,
}

/// The most steps a walk for receivers tells apart: past that it takes all
/// that stands there. A loop that reads a part of itself (`$n = $n->{next}`)
/// adds a step each time round.
const MOST_STEPS: usize = 3;

/// The most places below a first step one equation is read at: past that a
/// read takes all that stands at its first step. A loop that goes into one of
/// N keys of what it holds comes to N^3 of them, where the calls of a file
/// write out a few. Taking more only has more classes asked: the solver reads
/// a case only where the receiver is of its class.
pub(super) const MOST_DEEP: usize = 32;

impl Reach {
    pub(super) fn itself() -> Self {
        Reach { path: [].into(), whole: false }
    }

    pub(super) fn parts() -> Self {
        Reach { path: [].into(), whole: true }
    }

    /// The value and nothing it holds.
    pub(super) fn is_itself(&self) -> bool {
        self.path.is_empty() && !self.whole
    }

    /// Whether more than one step is told apart.
    pub(super) fn is_deep(&self) -> bool {
        self.path.len() > 1
    }

    /// All that stands at the first step of this.
    pub(super) fn from_its_first_step(&self) -> Self {
        Reach { path: self.path[..1].into(), whole: true }
    }

    /// What of the container is taken where this is of its part at `step`.
    fn below(&self, step: PartAt) -> Self {
        let path: Vec<PartAt> = std::iter::once(step).chain(self.path.iter().cloned()).collect();
        match path.len() > MOST_STEPS {
            true => Reach { path: path[..MOST_STEPS].into(), whole: true },
            false => Reach { path: path.into(), whole: self.whole },
        }
    }

    /// The same in a list whose places have moved.
    fn moved(&self) -> Self {
        let path = self.path.iter().map(|s| if matches!(s, PartAt::At(_)) { PartAt::Any } else { s.clone() });
        Reach { path: path.collect(), whole: self.whole }
    }

    fn after(&self, steps: usize) -> Self {
        Reach { path: self.path[steps..].into(), whole: self.whole }
    }

    /// What of the value written at `hops` below a base is taken with this
    /// of the base; `None` where the two are apart.
    pub(super) fn of_written(&self, hops: &[WriteKey]) -> Option<Self> {
        for (i, hop) in hops.iter().enumerate() {
            match hop {
                // The value's own parts land where the container's are.
                WriteKey::Extend | WriteKey::Merge => return Some(self.after(i).moved()),
                WriteKey::Unknown | WriteKey::Opened | WriteKey::AnyEntry | WriteKey::AnyKey | WriteKey::AnyIndex | WriteKey::Index(_) | WriteKey::Append | WriteKey::Prepend | WriteKey::Insert(_) | WriteKey::Hash(_) | WriteKey::Default(_) => {}
                WriteKey::Shift | WriteKey::Pop | WriteKey::Clear | WriteKey::Reorder | WriteKey::Admits(_) | WriteKey::Remove => return Some(Reach::parts()),
            }
            match (self.path.get(i), hop) {
                // A write below what is taken is one of its parts.
                (None, _) => return self.whole.then(Reach::parts),
                (Some(PartAt::Key(at)), WriteKey::Hash(k) | WriteKey::Default(k)) if at != k => return None,
                (Some(_), WriteKey::Unknown | WriteKey::Opened) => return Some(Reach::parts()),
                _ => {}
            }
        }
        Some(self.after(hops.len()))
    }

    /// What of the base is taken with this of it once `hops` is written.
    pub(super) fn of_base(&self, hops: &[WriteKey]) -> Self {
        let moves = |h: &WriteKey| match h {
            WriteKey::Shift | WriteKey::Prepend | WriteKey::Insert(_) | WriteKey::Reorder | WriteKey::Remove | WriteKey::Unknown | WriteKey::Opened => true,
            WriteKey::Extend | WriteKey::Merge | WriteKey::AnyEntry | WriteKey::AnyKey | WriteKey::AnyIndex | WriteKey::Index(_) | WriteKey::Append | WriteKey::Hash(_) | WriteKey::Default(_) | WriteKey::Pop | WriteKey::Clear | WriteKey::Admits(_) => false,
        };
        match hops.iter().any(moves) {
            true => self.moved(),
            false => self.clone(),
        }
    }

    /// What of its base a read by `step` takes this from.
    pub(super) fn through(&self, step: &P) -> Vec<Self> {
        let one = |n: u32| if n == 0 { vec![self.below(PartAt::At(0)), self.clone()] } else { vec![self.below(PartAt::At(n))] };
        match step {
            P::HashKey(k) => vec![self.below(PartAt::Key(k.clone()))],
            P::ArrayIndex(i) => vec![self.below(u32::try_from(*i).map_or(PartAt::Any, PartAt::At))],
            P::Slot(n) => one(*n),
            P::Element => vec![self.below(PartAt::Any)],
            // A list of the base's values, or of the base where it is one.
            P::Values { .. } | P::Deref { .. } | P::Tail(_) if !self.path.is_empty() => {
                let first = match (&self.path[0], step) {
                    (PartAt::At(i), P::Tail(n)) => PartAt::At(i + n),
                    (first, _) => first.clone(),
                };
                let mut of = vec![self.after(1).below(first)];
                if !matches!(self.path[0], PartAt::Key(_)) {
                    of.push(self.after(1));
                }
                of
            }
            // Each entry before it is one value, so its place is its own.
            P::Entries { gives, .. } if matches!(self.path.first(), Some(PartAt::At(i)) if gives.iter().take(*i as usize + 1).filter(|g| g.is_one()).count() == *i as usize + 1) => vec![self.clone()],
            P::List(_) | P::Entries { .. } if !self.path.is_empty() => vec![Reach::parts()],
            step if step.reads_a_part() => vec![Reach::parts()],
            _ => vec![self.clone()],
        }
    }
}

#[cfg(test)]
#[path = "reach_tests.rs"]
mod tests;
