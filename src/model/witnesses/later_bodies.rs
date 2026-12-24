//! Which `MayBe`s a read of a place joins in.
//!
//! Every read past a body that runs later joins what the body may leave the
//! place holding. A body that writes parts of the place leaves what the
//! place held where the body was made, its parts open, so its answer already
//! holds what every body made before it leaves. A read names the last of
//! those and none before it; it never goes back over them all.

use tree_sitter::Point;

use super::part_window::Landed;
use super::reducers::{Part, ReadPoint};
use super::types::{JoinRole, Witness, WitnessAttachment, WitnessPayload};
use super::{SpanOrder, WitnessBag};

/// A place's `MayBe`s, by site.
#[derive(Debug, Default, Clone)]
pub(super) struct LaterBodies {
    /// Those that leave nothing but the place as the body found it, opened.
    opens: Vec<Body>,
    /// Those that leave a value of their own, beside that or alone.
    writes: Vec<Body>,
}

#[derive(Debug, Clone)]
struct Body {
    /// By bag index.
    may_be: usize,
    /// Where reads start to join it.
    site: Point,
    /// Where the place is read as the body found it.
    made: Option<Point>,
    /// The nearest of `opens` that holds this body, by place there.
    around: Option<usize>,
}

impl LaterBodies {
    fn of(bag: &WitnessBag, place: &WitnessAttachment) -> Self {
        let mut bodies = LaterBodies::default();
        for (i, w) in bag.iter_attachment_indexed(place) {
            let WitnessPayload::MayBe(join) = &w.payload else { continue };
            let found = |w: &&Witness| matches!(&w.payload, WitnessPayload::Edge(p) if p == place);
            let made = match join {
                WitnessAttachment::Join { role: JoinRole::WritesOpen, .. } => bag.iter_attachment(join).find(found).map(|w| w.span.start),
                _ => None,
            };
            let only = made.is_some() && bag.witness_count(join) == 1;
            let list = if only { &mut bodies.opens } else { &mut bodies.writes };
            list.push(Body { may_be: i, site: w.span.start, made, around: None });
        }
        for list in [&mut bodies.opens, &mut bodies.writes] {
            list.sort_by_key(|b| (b.site, b.may_be));
        }
        // Bodies nest, and one ends before the one it is in.
        let mut last: Vec<usize> = Vec::new();
        for i in 0..bodies.opens.len() {
            let made = bodies.opens[i].made;
            while let Some(k) = last.pop_if(|k| bodies.opens[*k].made > made) {
                bodies.opens[k].around = Some(i);
            }
            last.push(i);
        }
        bodies
    }

    pub(super) fn heap_bytes(&self) -> usize {
        (self.opens.capacity() + self.writes.capacity()) * std::mem::size_of::<Body>()
    }
}

/// Those of `bodies` that end before `read`.
fn ended(bodies: &[Body], read: ReadPoint) -> &[Body] {
    &bodies[..bodies.partition_point(|b| b.site <= read.at)]
}

impl WitnessBag {
    /// The `MayBe`s on `place` a read of `part` at `read` joins in.
    pub(super) fn may_be_at(&self, place: &WitnessAttachment, part: &Part, read: Option<ReadPoint>) -> Vec<&Witness> {
        let (Some(read), Some(order)) = (read, self.temporal_order(place)) else {
            return self.may_be(place).filter(|w| read.is_none_or(|r| r.reaches(w.span.start))).collect();
        };
        let bodies = order.later_bodies.get_or_init(|| LaterBodies::of(self, place));
        let taken = match part {
            Part::Under(keys) => match self.part_order(place) {
                Some(writes) => {
                    let landed = order.landed.get_or_init(|| Landed::of(self, order, writes));
                    bodies.under(landed.steps(self, writes, keys), read)
                }
                None => bodies.whole(read),
            },
            _ => bodies.whole(read),
        };
        taken.into_iter().map(|i| &self.witnesses[i]).collect()
    }
}

impl LaterBodies {
    /// Back from the read, up to where the last body that says what the
    /// place held was made.
    fn whole(&self, read: ReadPoint) -> Vec<usize> {
        let (mut opens, mut writes) = (ended(&self.opens, read), ended(&self.writes, read));
        let mut said: Option<Point> = None;
        let mut taken = Vec::new();
        loop {
            let opening = match (opens.last(), writes.last()) {
                (Some(o), Some(w)) => o.site >= w.site,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            let list = if opening { &mut opens } else { &mut writes };
            let (b, before) = list.split_last().expect("just seen");
            *list = before;
            if said.is_some_and(|made| b.site <= made) {
                break;
            }
            // Bodies made at one point (a table of callbacks) found the same.
            if !read.skips_site(b.site) && !(opening && said == b.made) {
                taken.push(b.may_be);
                said = said.max(b.made);
            }
        }
        taken.sort_unstable();
        taken
    }

    /// A read of a part passes over the bodies past the first since the part
    /// last changed: what the part holds where they were made is what it
    /// holds there, which that one opens.
    fn under(&self, steps: super::part_window::Steps<'_>, read: ReadPoint) -> Vec<usize> {
        let writes = ended(&self.writes, read);
        let mut taken: Vec<usize> = writes.iter().filter(|b| !read.skips_site(b.site)).map(|b| b.may_be).collect();
        let mut opens = ended(&self.opens, read);
        while let Some(last) = opens.last() {
            let wrote = writes[..writes.partition_point(|b| b.site <= last.site)].last().map(|b| b.site);
            let changed = steps.last_change(last.site).max(wrote);
            let first = opens.partition_point(|b| Some(b.site) < changed);
            if let Some(b) = opens[first..].iter().position(|b| !read.skips_site(b.site)).map(|k| first + k) {
                taken.push(opens[b].may_be);
                // The part may have changed inside one that goes on past it.
                let around = std::iter::successors(opens[b].around, |&k| self.opens[k].around);
                taken.extend(around.take_while(|&k| k < opens.len()).filter(|&k| self.opens[k].made < changed && !read.skips_site(self.opens[k].site)).map(|k| self.opens[k].may_be));
            }
            opens = &opens[..first];
        }
        taken.sort_unstable();
        taken.dedup();
        taken
    }
}
