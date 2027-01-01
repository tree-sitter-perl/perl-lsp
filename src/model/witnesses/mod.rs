//! Witness bag + reducers — the type-inference engine.
//!
//! A **witness** is typed evidence about a specific code location
//! (variable, expression, symbol, hash key...), tagged with its source
//! (which builder pass / plugin emitted it). A bag of witnesses is
//! folded into concrete answers by **reducers** — pure projections that
//! claim the witnesses they care about.

use std::collections::{HashMap, HashSet};
use serde::{Deserialize, Serialize};

use crate::model::file_analysis::NamespaceId;
use crate::model::file_analysis::{
    PluginCode,
    HashKeyOwner, InferredType, ParametricType, Scope, ScopeId, Span, SymbolId,
};

use tree_sitter::Point;

pub mod tags;

mod types;
pub use types::*;
mod stated;
pub use stated::*;
mod later_bodies;
mod part_window;
mod reducers;
pub use reducers::*;
mod called;
pub(crate) use called::Called;
pub(crate) mod registry;
pub use registry::*;
mod mutation_extension;
pub(crate) mod lazy;
mod right_sides;
pub use lazy::LazyRhs;
pub use right_sides::{Parts, RightSides};
pub mod solver;
pub(crate) use mutation_extension::*;
mod query;
pub use query::*;
mod session;
pub use session::*;
mod keys;
pub use keys::*;
mod index_reads;

mod comes_back;
#[cfg(test)]
mod comes_back_tests;
#[cfg(test)]
mod exact_text_tests;
#[cfg(test)]
mod held_method_tests;
#[cfg(test)]
mod other_args_tests;
#[cfg(test)]
mod element_reads_tests;
#[cfg(test)]
mod slot_writes_tests;
#[cfg(test)]
mod object_insides_tests;
#[cfg(test)]
mod constructed_tests;
#[cfg(test)]
mod supplied_receiver_tests;
pub use index_reads::{EdgeReads, IndexReads, Wait};
pub(crate) mod read_audit;

// ---- Witness bag ----

/// A member of an object: the namespace its name lives in, and the name.
pub(super) type HandedMember = (NamespaceId, String);

/// How far `WitnessBag::leads` follows a value.
#[derive(Clone, Copy, PartialEq)]
enum Trace {
    /// Through the names it goes by.
    Same,
    /// And into what it is read off or built of.
    Parts,
}

/// Where the members this file writes are written.
#[derive(Debug, Clone, Default)]
struct SlotOrigins {
    /// By callable: what it fills with something it was handed.
    handed: HashMap<crate::model::file_analysis::SymbolId, Vec<HandedMember>>,
    /// The names code replaces on an object made elsewhere.
    replaced: HashSet<String>,
    /// Each value blessed that its body was handed, or a call gave it.
    taken: HashSet<WitnessAttachment>,
    /// By callable: the other slots it writes on an object it made.
    written: HashMap<crate::model::file_analysis::SymbolId, Vec<HandedMember>>,
    /// The slots whose class declares a setter.
    settable: Vec<WitnessAttachment>,
    /// The writes to an object that `handed`, `replaced` and `written` do not
    /// tell of: what they store, or whether they leave anything, is not said.
    touched: Vec<Touched>,
}

/// A write to an object that may leave a slot other than it was made: taken
/// out (`delete $s->{k}`), emptied (`%$s = ()`), stored under a key nobody
/// names (`$s->{$k} = …`), or through another name of the slot.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Touched {
    /// The slot it writes; `None` where it may be any.
    pub(crate) slot: Option<String>,
    /// The call handed the slot, where the write is only made if what it
    /// runs writes its arguments (`KeyExtension::written_by`).
    pub(crate) by: Option<WitnessAttachment>,
}

impl Touched {
    /// The slot a write on an object goes to, `None` for one that goes below
    /// a slot, or that hands the object on (`docs/adr/object-insides.md`
    /// §Not covered).
    fn of(x: &KeyExtension) -> Option<Touched> {
        use crate::model::file_analysis::WriteKey as K;
        let slot = match &x.hops[..] {
            [K::Hash(name)] | [K::Hash(name), K::Remove] | [K::Default(name)] => Some(name.clone()),
            [K::AnyKey | K::AnyEntry | K::Clear | K::Merge] | [K::AnyKey | K::AnyEntry, K::Remove] => None,
            _ => return None,
        };
        Some(Touched { slot, by: x.written_by.as_deref().cloned() })
    }
}

/// Whether a slot's witness is what the calls of its setter pass: an edge to
/// what is stored under a callable's name.
fn stored_by_calls(payload: &WitnessPayload) -> bool {
    matches!(payload, WitnessPayload::Edge(WitnessAttachment::Member { space: NamespaceId::CALLABLES, aspect: MemberAspect::Holds, .. }))
}

/// One question asked of many values (`WitnessBag::leads`), each walked
/// once.
struct Trail<'h> {
    trace: Trace,
    /// The witness that answers yes.
    hit: &'h dyn Fn(&WitnessPayload) -> bool,
    yes: HashSet<WitnessAttachment>,
    /// The values that lead to none, and every one passed on the way.
    no: HashSet<WitnessAttachment>,
}

impl<'h> Trail<'h> {
    fn new(trace: Trace, hit: &'h dyn Fn(&WitnessPayload) -> bool) -> Self {
        Trail { trace, hit, yes: HashSet::new(), no: HashSet::new() }
    }
}

/// Attachment-indexed bag. Kept separate from the raw witness vec so
/// callers can iterate all witnesses for one attachment without scanning.
///
/// `index` is `serde(skip)` (cheap to recompute, redundant on disk). The
/// custom `Deserialize` impl below rebuilds it — without that, every
/// consumer that loads a `FileAnalysis` from bincode (SQLite cache,
/// dump-package, cross-file enrichment) would have reducers claim empty
/// witness slices and the bag would silently return `None`.
#[derive(Debug, Default, Clone, Serialize)]
pub struct WitnessBag {
    witnesses: Vec<Witness>,
    /// The source its facts were read from, which its values' file-local
    /// names are named in (`Local`). `None` for a bag read from none.
    source: Option<SourceMark>,
    /// The code `WitnessPayload::Code` names the texts of.
    code: PluginCode,
    #[serde(skip)]
    index: BagMap<WitnessAttachment, Vec<usize>>,
    /// Every scope a variable name has witnesses on: the one variable's
    /// facts, wherever its writes were made.
    #[serde(skip)]
    var_scopes: HashMap<String, Vec<crate::model::file_analysis::ScopeId>>,
    /// Each temporal attachment's witnesses in source order, so a read at a
    /// point finds the writes in force there without walking the rest
    /// (`live_at`). Only for an attachment of `SPAN_ORDER_MIN` witnesses or
    /// more: below that the whole read is as cheap as the window, and the
    /// order would be memory every small variable pays.
    #[serde(skip)]
    spans: BagMap<WitnessAttachment, SpanOrder>,
    /// Each attachment's witnesses of the rare payload kinds that every read
    /// of it asks for (`Lane`), so a read finds them without walking the rest
    /// and a bag with none of a kind costs one probe of an empty map.
    #[serde(skip)]
    lanes: [BagMap<WitnessAttachment, Vec<usize>>; Lane::COUNT],
    /// Each attachment's uses (`Uses`), one entry per kind, so a read finds
    /// the kinds whose region holds it without walking every use.
    #[serde(skip)]
    uses: BagMap<WitnessAttachment, Vec<UseKind>>,
    /// The arms of the joins over writes, by the parts the writes touch,
    /// made when a read of one part first crosses such a join.
    #[serde(skip)]
    write_arms: std::sync::OnceLock<BagMap<WitnessAttachment, part_window::WriteArms>>,
    /// The named ways out (`JoinRole::names_ways`) that hold a path which
    /// speaks for nothing, or name one that does (`silencing_gates`).
    #[serde(skip)]
    silencing: std::sync::OnceLock<HashSet<WitnessAttachment>>,
    /// The reads of each part of a variable, by the part's place
    /// (`read_of_part`).
    #[serde(skip)]
    reads_of_parts: std::sync::OnceLock<BagMap<WitnessAttachment, Vec<crate::model::file_analysis::Span>>>,
    /// The callables whose bodies write a member's stored value, by the
    /// member's name, made when a question asked from a call first meets one
    /// (`writes_member`).
    #[serde(skip)]
    member_writers: std::sync::OnceLock<HashMap<String, HashSet<crate::model::file_analysis::SymbolId>>>,
    /// The names every callable of comes back from.
    #[serde(skip)]
    come_back: comes_back::Kept,
    /// Which members a constructor fills for good (`handed_members`).
    #[serde(skip)]
    slot_origins: std::sync::OnceLock<SlotOrigins>,
    /// Names this bag's content (`BagId`): every mutation draws a fresh one.
    #[serde(skip)]
    id: BagId,
    /// While the fold tracks it, the sum of every witness's hash: kept as
    /// witnesses come and go, so the fixed-point check reads it in O(1).
    #[serde(skip)]
    content: Option<u64>,
}

/// Which bag: the only way a key or a value a chase builds names one. A
/// copy is the same bag wherever it lives, and a changed bag is another.
///
/// An address names a bag worse twice over: two copies of one are two
/// addresses, and a freed copy's address goes to the next one, so what a
/// run shares, and the order it takes values in, would turn on where the
/// allocator put them. A name drawn per copy has the first fault too: a
/// dependency is dropped once it is on disk and read back when asked, on
/// another thread's clock, and a chase that met both copies would walk the
/// file twice and close its loops a level later.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BagId {
    /// A bag nobody has named: no two can be told apart, so nothing is
    /// shared over one.
    #[default]
    Unnamed,
    /// The empty bag a file's stored rows are answered over
    /// (`WitnessBag::of_rows`), by the file: what a row asks speaks in the ids
    /// of its own file, so two files' rows never ask one question though
    /// neither bag holds a witness.
    Row(u64),
    /// A settled bag, by its file, what it holds and what the file declares
    /// beside it (`WitnessBag::settle`), since an answer reads both:
    /// the same in every copy, every run and every process.
    Settled(u64),
    /// A bag written since, by a number no other has. Files are read in
    /// parallel, so which is lower is a race.
    Written(u64),
}

impl BagId {
    fn written() -> Self {
        BagId::Written(next_generation())
    }
}

/// The map the bag's indexes are keyed in. A read hashes a whole attachment
/// several times, and under std's SipHash that was 15% of one; this hasher
/// is seeded per process, so the keys a source file chooses cannot aim at a
/// bucket. Point lookups only: what walks the bag's attachments walks them
/// in bag order (`attachments`), never in this map's.
pub(crate) type BagMap<K, V> = HashMap<K, V, ahash::RandomState>;

/// A payload kind every read of an attachment asks for and few attachments
/// hold: each has its own index on the bag (`WitnessBag::lane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lane {
    /// A place's `MayBe`s, which every read past their site joins in.
    MayBe,
    /// `Bound`s, which the registry's cap step (`cap_by_bound`) reads.
    Bound,
    /// `BrandOverlay` / `MarksFrom`, which every answer is overlaid with.
    Brand,
    /// A part write that grows what it lands on (an `Extend` that does not
    /// only escape): whether a place's writes may grow its value.
    Grows,
}

impl Lane {
    const COUNT: usize = 4;

    fn of(payload: &WitnessPayload) -> Option<Lane> {
        match payload {
            WitnessPayload::MayBe(_) => Some(Lane::MayBe),
            WitnessPayload::Bound { .. } => Some(Lane::Bound),
            // A witness under a question rides its arm's lane.
            WitnessPayload::Where { then, .. } => Lane::of(then),
            WitnessPayload::BrandOverlay { .. } | WitnessPayload::MarksFrom { .. } => Some(Lane::Brand),
            WitnessPayload::Extend(x) if !x.escapes() => Some(Lane::Grows),
            _ => None,
        }
    }
}

/// No window holds a `MayBe`: a closure a place is handed to leaves one, and
/// a read asks the lane for those that count where it stands
/// (`WitnessBag::may_be_at`), so a window that listed them would be as long
/// as the place has closures.
fn read_by_its_lane(w: &Witness) -> bool {
    matches!(w.payload, WitnessPayload::MayBe(_))
}

pub(crate) use crate::solver::FixedState;

pub(crate) type QueryMap<K, V> = HashMap<K, V, FixedState>;
pub(crate) type QuerySet<K> = HashSet<K, FixedState>;

/// One process-wide counter for every generation stamp, so two stamped
/// stores never share a value unless their content is the same.
pub(crate) fn next_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// One witness's hash, over its serialized form (the payload types carry
/// no `Hash`).
fn witness_hash(w: &Witness) -> u64 {
    wire_hash(w)
}

/// A stable hash of a value's wire form.
pub(crate) fn wire_hash(w: &(impl Serialize + ?Sized)) -> u64 {
    use std::hash::Hasher;
    struct HashWriter(std::collections::hash_map::DefaultHasher);
    impl std::io::Write for HashWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.write(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut h = HashWriter(std::collections::hash_map::DefaultHasher::new());
    let _ = bincode::serialize_into(&mut h, w);
    h.0.finish()
}

/// Does `w` hold at `point` of its attachment's lifetime? A zero-width
/// fact is a point fact that stands from its site on; a region (a fact made
/// in a nested block) holds only inside its span.
pub(crate) fn reaches(w: &Witness, point: Point) -> bool {
    w.span.start == w.span.end || (w.span.start <= point && point <= w.span.end)
}

/// Is `w` an arm spelled before the test that runs it (`$x = 1 if $c`)?
fn runs_after_its_test(w: &Witness) -> bool {
    matches!(&w.payload, WitnessPayload::Edge(WitnessAttachment::Join { role: types::JoinRole::Tested, .. })) && w.span.start != w.span.end
}

/// The members of `list`, one ordered by start, that start at `site`.
fn starting<'a>(ws: &'a [Witness], list: &'a [usize], site: Point) -> impl Iterator<Item = usize> + 'a {
    let from = list.partition_point(|&i| ws[i].span.start < site);
    list[from..].iter().copied().take_while(move |&i| ws[i].span.start == site)
}

const SPAN_ORDER_MIN: usize = 16;

/// One kind of use on a place: its regions by start, and the furthest any
/// of the first k reaches, so whether one holds at a point is a binary
/// search. A use spanning nothing holds nowhere and is not kept.
/// The part of a variable `w` says its expression reads.
fn part_read_by(w: &Witness) -> Option<&WitnessAttachment> {
    match &w.payload {
        WitnessPayload::Edge(place @ WitnessAttachment::Place(p)) if !p.is_variable() => Some(place),
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct UseKind {
    needs: Use,
    regions: Vec<(Point, Point)>,
    reach: Vec<Point>,
}

impl UseKind {
    fn note(uses: &mut BagMap<WitnessAttachment, Vec<UseKind>>, w: &Witness) {
        let WitnessPayload::Used { needs, .. } = &w.payload else { return };
        if w.span.start == w.span.end {
            return;
        }
        let kinds = uses.entry(w.attachment.clone()).or_default();
        let kind = match kinds.iter().position(|k| k.needs == *needs) {
            Some(k) => &mut kinds[k],
            None => {
                kinds.push(UseKind { needs: *needs, regions: Vec::new(), reach: Vec::new() });
                kinds.last_mut().expect("just pushed")
            }
        };
        // Uses mostly land in source order, so the insert is at the end.
        let at = kind.regions.partition_point(|r| r.0 <= w.span.start);
        kind.regions.insert(at, (w.span.start, w.span.end));
        kind.reach.truncate(at);
        let mut far = at.checked_sub(1).map(|k| kind.reach[k]);
        for r in &kind.regions[at..] {
            let f = far.map_or(r.1, |f| f.max(r.1));
            kind.reach.push(f);
            far = Some(f);
        }
    }

    fn holds(&self, at: Point) -> bool {
        let k = self.regions.partition_point(|r| r.0 <= at);
        k > 0 && self.reach[k - 1] >= at
    }

    fn heap_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + (self.regions.capacity() * 2 + self.reach.capacity()) * std::mem::size_of::<Point>()
    }
}

/// One ordered attachment's witnesses by source position, for
/// `WitnessBag::live_at` and the floor reads. Bag indices throughout.
#[derive(Debug, Default, Clone)]
struct SpanOrder {
    /// Every witness by `(span.start, bag index)`.
    by_start: Vec<usize>,
    /// The write markers (`Reset`, `Unbind`) by the same order.
    markers: Vec<usize>,
    /// The windowed witnesses that span more than a point, by where they
    /// end, each end's by the same order: a floor leaves one of an end
    /// standing behind it (`WitnessBag::floor_window`).
    ending: std::collections::BTreeMap<Point, Vec<usize>>,
    /// Windowed witnesses by `(span.start, bag index)`.
    windowed: Vec<usize>,
    /// The write markers, by the same order. A write made in a block nested
    /// in the variable's own is a region to the block's end, so which marker
    /// a read meets is the latest that still holds there.
    resets: Reaching,
    /// The arms spelled before the test that runs them, by the same order
    /// (`WitnessBag::part_writes`).
    tested: Reaching,
    /// The guards' proofs, by the same order. A guard that answers all it read
    /// of its subject speaks for those holding where it read, so a read takes
    /// the latest and leaves the ones behind it (`LiveWindow::is_dead`).
    proofs: Reaching,
    /// The windowed witnesses that share their region with a proof, by the
    /// same order: they are not in `windowed`, and a read at a point takes
    /// them from `guards_at`.
    guarded: Vec<usize>,
    /// The part writes of a part-write bucket, by what they touch.
    parts: part_window::PartOrder,
    /// The joins landing on a place, made when a read of one part asks.
    landed: std::sync::OnceLock<part_window::Landed>,
    /// The bodies that may write a place later, made when a read asks.
    later_bodies: std::sync::OnceLock<later_bodies::LaterBodies>,
    /// Witnesses whose payload is not windowed: always read.
    kept: Vec<usize>,
    /// Point facts, which every read holds wherever it is asked.
    zero_width: usize,
    /// A delta the extension lowering reads whole: the order can't reason
    /// about it.
    opaque: bool,
}

/// Where a read at `point` stands in an attachment's writes: the latest
/// write marker that holds there, and an earlier one that does too, which
/// says something was bound before it. Every windowed witness before the
/// latest marker is retired there; one marker before it is all a read needs
/// to know that.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LiveFloor {
    /// Where the latest marker holding at the read stands.
    pub latest: Point,
    /// An earlier marker holding at the read (bag index).
    pub before: usize,
    /// Where the read stands.
    pub read: ReadPoint,
}

impl LiveFloor {
    /// Is the witness at bag index `idx` retired for the read, whatever is
    /// laid over the place's value between the latest write and the read?
    /// A windowed fact before the latest write, unless it is the earlier
    /// marker or a region that closes between the write and the read: past
    /// the write, every value read is read from the write on, and a region
    /// closing there is where the value moved (`SpanIndex::boundary`). One
    /// still open at the read says nothing the write did not end. A windowed
    /// fact made past the read, or by a statement the read runs before, is
    /// not there yet.
    pub(crate) fn retires(&self, idx: usize, w: &Witness) -> bool {
        read_by_its_lane(w)
            || (idx != self.before
                && w.payload.is_windowed()
                && (!self.read.reaches(w.span.start)
                    || (w.span.start < self.latest && !self.closes_past(w))))
    }

    /// Whether `w` is a region that ends from the latest write to the read.
    fn closes_past(&self, w: &Witness) -> bool {
        w.span.start != w.span.end && (self.latest..=self.read.at).contains(&w.span.end)
    }
}

impl SpanOrder {
    /// Count the witness at `idx` in, at the end of its lists.
    fn note(&mut self, w: &Witness, idx: usize) {
        self.by_start.push(idx);
        if w.span.start == w.span.end {
            self.zero_width += 1;
        }
        if read_by_its_lane(w) {
            return;
        }
        if matches!(w.payload, WitnessPayload::Reset | WitnessPayload::Unbind) {
            self.markers.push(idx);
        }
        if w.span.start < w.span.end && w.payload.is_windowed() {
            self.ending.entry(w.span.end).or_default().push(idx);
        }
        if matches!(w.payload, WitnessPayload::Extend(_)) {
            self.opaque = true;
        }
        if matches!(w.payload, WitnessPayload::Reset) {
            self.resets.members.push(idx);
        }
        if runs_after_its_test(w) {
            self.tested.members.push(idx);
        }
        self.parts.file(w, |list| list.push(idx));
        if matches!(w.payload, WitnessPayload::Proof(_)) {
            self.proofs.members.push(idx);
        } else if w.payload.is_windowed() {
            self.windowed.push(idx);
        } else {
            self.kept.push(idx);
        }
    }

    /// `note` for the witness just pushed at `idx`, moved back to its place:
    /// witnesses mostly land in source order, so the move is short.
    fn file(&mut self, ws: &[Witness], idx: usize) {
        self.note(&ws[idx], idx);
        self.landed = Default::default();
        self.later_bodies = Default::default();
        let at = ws[idx].span.start;
        let settle = |v: &mut Vec<usize>| {
            if v.last() != Some(&idx) {
                return;
            }
            let mut i = v.len() - 1;
            while i > 0 && ws[v[i - 1]].span.start > at {
                v.swap(i - 1, i);
                i -= 1;
            }
        };
        for v in [&mut self.by_start, &mut self.markers, &mut self.windowed] {
            settle(v);
        }
        if let Some(v) = self.ending.get_mut(&ws[idx].span.end) {
            settle(v);
        }
        self.parts.file(&ws[idx], settle);
        for held in [&mut self.resets, &mut self.tested, &mut self.proofs] {
            if held.members.last() == Some(&idx) {
                settle(&mut held.members);
                let k = held.members.iter().rposition(|&i| i == idx).expect("`note` filed it");
                held.relink_from(ws, k);
            }
        }
        self.pair_with_proof(ws, ws[idx].span);
    }

    /// Hold the windowed witnesses over `region` as a guard's, where a proof
    /// holds over it too.
    fn pair_with_proof(&mut self, ws: &[Witness], region: Span) {
        if !starting(ws, &self.proofs.members, region.start).any(|i| ws[i].span == region) {
            return;
        }
        let from = self.windowed.partition_point(|&i| ws[i].span.start < region.start);
        let to = self.windowed.partition_point(|&i| ws[i].span.start <= region.start);
        let guarded = |i: &mut usize| ws[*i].span == region && !matches!(ws[*i].payload, WitnessPayload::Reset | WitnessPayload::Unbind);
        for i in self.windowed.extract_if(from..to, guarded) {
            let at = self.guarded.partition_point(|&g| (ws[g].span.start, g) < (region.start, i));
            self.guarded.insert(at, i);
        }
    }

    /// The order over `members`, an attachment's witnesses in bag order.
    fn of(ws: &[Witness], members: &[usize]) -> Self {
        let mut order = SpanOrder::default();
        for &i in members {
            order.note(&ws[i], i);
        }
        for v in [&mut order.by_start, &mut order.markers, &mut order.windowed].into_iter().chain(order.ending.values_mut()) {
            v.sort_by_key(|&i| (ws[i].span.start, i));
        }
        for v in order.parts.lists_mut() {
            v.sort_by_key(|&i| (ws[i].span.start, i));
        }
        for held in [&mut order.resets, &mut order.tested, &mut order.proofs] {
            held.members.sort_by_key(|&i| (ws[i].span.start, i));
            held.relink_from(ws, 0);
        }
        let proven: HashSet<Span> = order.proofs.members.iter().map(|&i| ws[i].span).collect();
        let marker = |i: usize| matches!(ws[i].payload, WitnessPayload::Reset | WitnessPayload::Unbind);
        (order.guarded, order.windowed) = std::mem::take(&mut order.windowed).into_iter().partition(|&i| proven.contains(&ws[i].span) && !marker(i));
        order
    }

    /// The latest write marker holding at `read`, and an earlier one that
    /// holds there too. `None` when no earlier one does: then nothing before
    /// the latest is retired. A marker in the statement `read` skips was
    /// never run, so it holds nothing there.
    fn floor(&self, ws: &[Witness], read: ReadPoint) -> Option<LiveFloor> {
        let latest = ws[self.resets.latest_reaching(ws, read)?].span.start;
        // The earliest marker, as a point fact, holds wherever it is read;
        // past a region that ended, the latest earlier one still holding.
        let before = match self.resets.members.first() {
            Some(&i) if ws[i].span.start < latest && reaches(&ws[i], read.at) && !read.skips_site(ws[i].span.start) => i,
            _ => self.resets.latest_reaching_before(ws, latest, read)?,
        };
        Some(LiveFloor { latest, before, read })
    }

    /// The members of `list` (one of the order's, by start) made at `lo` or
    /// after it that reach `read`: what a skipped statement made is passed
    /// over whole, however much it is.
    fn made(ws: &[Witness], list: &[usize], lo: Option<Point>, read: ReadPoint) -> impl Iterator<Item = usize> {
        let start = |i: usize| ws[i].span.start;
        let from = lo.map_or(0, |lo| list.partition_point(|&i| start(i) < lo));
        let to = list.partition_point(|&i| start(i) <= read.at).max(from);
        let (skipped, resumed) = match read.skips {
            Some(s) => (
                list.partition_point(|&i| start(i) < s.start).clamp(from, to),
                list.partition_point(|&i| start(i) < s.start || read.skips_site(start(i))).clamp(from, to),
            ),
            None => (to, to),
        };
        list[from..skipped].iter().chain(&list[resumed..to]).copied().collect::<Vec<_>>().into_iter()
    }

    /// The guards holding at `read`, the last first, back to the one another
    /// read its subject under: each one's proof, and what it proved where no
    /// write since (`from` on) took that away. What a guard proved is in no
    /// other list, so every read of an order's windowed facts asks here too.
    fn guards_at(&self, ws: &[Witness], from: Option<Point>, read: ReadPoint) -> Vec<usize> {
        let mut picked = Vec::new();
        let mut restated: Option<Point> = None;
        let mut proof = self.proofs.latest_reaching(ws, read);
        while let Some(site) = proof.map(|i| ws[i].span.start).filter(|&site| restated.is_none_or(|from| from < site)) {
            picked.extend(starting(ws, &self.proofs.members, site).filter(|&i| reaches(&ws[i], read.at)));
            for i in starting(ws, &self.guarded, site).filter(|&i| reaches(&ws[i], read.at)) {
                let narrows = starting(ws, &self.proofs.members, site).any(|p| ws[p].span == ws[i].span && matches!(ws[p].payload, WitnessPayload::Proof(types::Proves::Narrows)));
                restated = restated.max(ws[i].restates_from().filter(|_| narrows));
                picked.extend(from.is_none_or(|from| from <= site).then_some(i));
            }
            proof = self.proofs.latest_reaching_before(ws, site, read);
        }
        picked
    }

    fn live_at<'b>(&self, ws: &'b [Witness], read: ReadPoint) -> Option<Vec<&'b Witness>> {
        if self.opaque {
            return None;
        }
        let floor = self.floor(ws, read);
        let mut picked: Vec<usize> = Self::made(ws, &self.windowed, floor.map(|f| f.latest), read).collect();
        picked.extend(floor.map(|f| f.before));
        picked.extend(self.guards_at(ws, floor.map(|f| f.latest), read));
        picked.extend(self.kept.iter().copied().filter(|&i| !read.skips_site(ws[i].span.start)));
        picked.retain(|&i| reaches(&ws[i], read.at));
        // The full read may hold a sole witness, which only the caller can
        // count, unless two point facts reach every read: a skipped one, and
        // a region that ended before the read, reach none.
        if picked.len() < 2 && (self.zero_width < 2 || read.skips.is_some()) {
            return None;
        }
        picked.sort_unstable();
        Some(picked.into_iter().map(|i| &ws[i]).collect())
    }

    fn heap_bytes(&self) -> usize {
        let made = self.landed.get().map_or(0, part_window::Landed::heap_bytes) + self.later_bodies.get().map_or(0, later_bodies::LaterBodies::heap_bytes);
        let chained: usize = [&self.resets, &self.tested, &self.proofs].iter().map(|r| r.members.capacity() + r.up.capacity()).sum();
        (self.by_start.capacity() + self.markers.capacity() + self.ending.values().map(Vec::capacity).sum::<usize>() + self.windowed.capacity() + self.guarded.capacity() + self.kept.capacity() + chained) * std::mem::size_of::<usize>() + self.parts.heap_bytes() + made
    }
}

/// Witnesses of one kind on an attachment, each a point fact or a region,
/// ordered so a read finds the latest that still holds where it is asked.
#[derive(Debug, Clone, Default)]
struct Reaching {
    /// Bag indices by `(span.start, bag index)`.
    members: Vec<usize>,
    /// For each member, the nearest earlier one that reaches further, or
    /// `usize::MAX`: the only members a backward scan for "the latest that
    /// still holds" needs to visit. Regions end with their block, so the
    /// chain is as long as the blocks are deep.
    up: Vec<usize>,
}

impl Reaching {
    /// How far a member holds: a point fact holds from its site on.
    fn reach(w: &Witness) -> Point {
        if w.span.start == w.span.end {
            Point { row: usize::MAX, column: usize::MAX }
        } else {
            w.span.end
        }
    }

    /// Recompute `up` from member `from` on; the ones before keep theirs.
    fn relink_from(&mut self, ws: &[Witness], from: usize) {
        self.up.truncate(from);
        for k in from..self.members.len() {
            let reach = Self::reach(&ws[self.members[k]]);
            let mut j = k.checked_sub(1).unwrap_or(usize::MAX);
            while j != usize::MAX && Self::reach(&ws[self.members[j]]) <= reach {
                j = self.up[j];
            }
            self.up.push(j);
        }
    }

    /// The latest member at or before `point` that still holds there
    /// (`reaches`), outside the statement `point` skips.
    fn latest_reaching(&self, ws: &[Witness], point: ReadPoint) -> Option<usize> {
        self.latest_unskipped(ws, self.members.partition_point(|&i| ws[i].span.start <= point.at), point)
    }

    /// The latest member before `site` that holds at `point`, outside the
    /// statement `point` skips.
    fn latest_reaching_before(&self, ws: &[Witness], site: Point, point: ReadPoint) -> Option<usize> {
        self.latest_unskipped(ws, self.members.partition_point(|&i| ws[i].span.start < site), point)
    }

    /// The latest of the members before `upto` holding at `point`. The ones
    /// a skipped statement made stand together, so where one of them is the
    /// latest the scan goes on from the statement's start.
    fn latest_unskipped(&self, ws: &[Witness], upto: usize, point: ReadPoint) -> Option<usize> {
        let found = self.scan_back(ws, upto, point.at)?;
        match point.skips.filter(|_| point.skips_site(ws[found].span.start)) {
            Some(s) => self.scan_back(ws, self.members.partition_point(|&i| ws[i].span.start < s.start), point.at),
            None => Some(found),
        }
    }

    /// The members a nest of regions around `site` is among, innermost
    /// first: as many as the nest is deep, past the ones that ended there.
    fn around<'b>(&'b self, ws: &'b [Witness], site: Point) -> impl Iterator<Item = &'b Witness> + 'b {
        let last = self.members.partition_point(|&i| ws[i].span.start <= site).checked_sub(1);
        std::iter::successors(last, |&k| Some(self.up[k]).filter(|&u| u != usize::MAX)).map(|k| &ws[self.members[k]])
    }

    /// Scanning back from the member before `upto`, each member it passes
    /// ends before `point`, and so does every member between it and its
    /// `up`.
    fn scan_back(&self, ws: &[Witness], upto: usize, point: Point) -> Option<usize> {
        let mut k = upto.checked_sub(1)?;
        loop {
            let i = self.members[k];
            if reaches(&ws[i], point) {
                return Some(i);
            }
            k = self.up[k];
            if k == usize::MAX {
                return None;
            }
        }
    }
}

impl<'de> Deserialize<'de> for WitnessBag {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Helper mirrors the on-disk shape (just the witness vec; `index`
        // is recomputed). The derived impl would expect both fields.
        #[derive(Deserialize)]
        struct WitnessBagOnDisk {
            witnesses: Vec<Witness>,
            source: Option<SourceMark>,
            code: PluginCode,
        }
        let mut on_disk = WitnessBagOnDisk::deserialize(deserializer)?;
        on_disk.code.after_deserialize();
        let mut bag = WitnessBag {
            witnesses: on_disk.witnesses,
            source: on_disk.source,
            code: on_disk.code,
            index: Default::default(),
            var_scopes: Default::default(),
            spans: Default::default(),
            write_arms: Default::default(),
            silencing: Default::default(),
            reads_of_parts: Default::default(),
            member_writers: Default::default(),
            come_back: Default::default(),
            slot_origins: Default::default(),
            lanes: Default::default(),
            uses: Default::default(),
            id: BagId::default(),
            content: None,
        };
        bag.rebuild_index();
        Ok(bag)
    }
}

/// Where the body a code value runs is (`WitnessBag::called`).
pub(crate) enum CalledAt {
    /// This bag answers for it, under this attachment.
    Here(WitnessAttachment),
    /// In the file of this source, which wrote it.
    In(SourceMark),
}

impl WitnessBag {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every way out of `sub` as written, those that run only under a count
    /// among them.
    pub fn return_arms(&self, sub: crate::model::file_analysis::SymbolId) -> Vec<&Witness> {
        let mut out = Vec::new();
        let mut sets = vec![WitnessAttachment::SymbolReturnArm(sub)];
        while let Some(set) = sets.pop() {
            for w in self.iter_attachment(&set) {
                match w.payload.written() {
                    WitnessPayload::Edge(under @ WitnessAttachment::ReturnArmsUnder { .. }) => sets.push(under.clone()),
                    _ => out.push(w),
                }
            }
        }
        out
    }

    /// The empty bag of the file whose text is `source`.
    pub fn of_source(source: &[u8]) -> Self {
        WitnessBag { source: Some(SourceMark::of(source)), ..Default::default() }
    }

    /// `name`, one of this file's own, as a value holds it.
    pub fn local<T>(&self, name: T) -> Option<Local<T>> {
        debug_assert!(self.source.is_some(), "a value names a part of a file read from no source");
        self.source.map(|file| Local::new(file, name))
    }

    /// What `held` names, where this is the file that wrote it.
    pub fn here<T>(&self, held: Local<T>) -> Option<T> {
        held.within(self.source?)
    }

    /// The return edge a value holding this file's sub `sub` carries.
    pub fn held_sub(&self, sub: crate::model::file_analysis::SymbolId) -> Option<WitnessAttachment> {
        self.local(sub).map(WitnessAttachment::HeldSub)
    }

    /// Where to ask what calling a code value returns, given its return
    /// edge.
    pub(crate) fn called(&self, edge: &WitnessAttachment) -> CalledAt {
        match edge {
            WitnessAttachment::HeldSub(held) => match self.here(*held) {
                Some(sub) => CalledAt::Here(WitnessAttachment::Symbol(sub)),
                None => CalledAt::In(held.file()),
            },
            edge => CalledAt::Here(edge.clone()),
        }
    }

    /// The source this bag's facts were read from.
    pub fn source(&self) -> Option<SourceMark> {
        self.source
    }

    /// The bag taken out, leaving an empty one of the same source: the file
    /// is still found by the values it wrote.
    pub fn take_facts(&mut self) -> WitnessBag {
        let empty = WitnessBag { source: self.source, ..Default::default() };
        std::mem::replace(self, empty)
    }

    /// This bag, its witnesses naming the texts of `code`.
    pub(crate) fn with_code(self, code: PluginCode) -> Self {
        WitnessBag { code, ..self }
    }

    pub fn code(&self) -> &PluginCode {
        &self.code
    }

    /// Rough resident-byte estimate `(witness_vec, rebuilt_index)` for the
    /// memory-composition probe (`docs/adr/memory-slice-2-lru.md`). Flat
    /// `size_of` of each element's inline footprint plus the `Vec`/`HashMap`
    /// backing-store capacity; deep `String`s inside attachments/payloads are
    /// NOT drilled (a modest undercount, called out in the ADR methodology).
    /// Not on any query path — a diagnostic only.
    pub fn heap_bytes_estimate(&self) -> (usize, usize) {
        let vec_bytes = self.witnesses.capacity() * std::mem::size_of::<Witness>();
        let idx_entry = std::mem::size_of::<(WitnessAttachment, Vec<usize>)>() + 1;
        let mut idx_bytes = self.index.capacity() * idx_entry;
        for v in self.index.values() {
            idx_bytes += v.capacity() * std::mem::size_of::<usize>();
        }
        let span_entry = std::mem::size_of::<(WitnessAttachment, SpanOrder)>() + 1;
        idx_bytes += self.spans.capacity() * span_entry;
        for o in self.spans.values() {
            idx_bytes += o.heap_bytes();
        }
        for arms in self.write_arms.get().into_iter().flat_map(|m| m.values()) {
            idx_bytes += std::mem::size_of::<(WitnessAttachment, part_window::WriteArms)>() + arms.heap_bytes();
        }
        idx_bytes += self.silencing.get().map_or(0, |s| s.capacity() * (std::mem::size_of::<WitnessAttachment>() + 1));
        for reads in self.reads_of_parts.get().into_iter().flat_map(|m| m.values()) {
            idx_bytes += std::mem::size_of::<(WitnessAttachment, Vec<crate::model::file_analysis::Span>)>() + std::mem::size_of_val(&reads[..]);
        }
        idx_bytes += self.come_back.heap_bytes();
        for (name, bodies) in self.member_writers.get().into_iter().flatten() {
            idx_bytes += std::mem::size_of_val(&(name, bodies)) + name.capacity() + bodies.capacity() * (std::mem::size_of::<crate::model::file_analysis::SymbolId>() + 1);
        }
        if let Some(of) = self.slot_origins.get() {
            idx_bytes += of.handed.values().map(|members| std::mem::size_of_val(members) + members.iter().map(|m| std::mem::size_of_val(m) + m.1.capacity()).sum::<usize>()).sum::<usize>();
            idx_bytes += of.replaced.iter().map(|n| std::mem::size_of_val(n) + n.capacity()).sum::<usize>();
            idx_bytes += of.taken.capacity() * std::mem::size_of::<WitnessAttachment>();
        }
        idx_bytes += self.uses.capacity() * std::mem::size_of::<(WitnessAttachment, Vec<UseKind>)>();
        for kinds in self.uses.values() {
            idx_bytes += kinds.iter().map(UseKind::heap_bytes).sum::<usize>();
        }
        for lane in &self.lanes {
            idx_bytes += lane.capacity() * idx_entry;
            for v in lane.values() {
                idx_bytes += v.capacity() * std::mem::size_of::<usize>();
            }
        }
        (vec_bytes + self.code.heap_bytes(), idx_bytes)
    }

    /// Name the bag by its file and content, now that whoever was writing it
    /// is done. `sealed` is the stamp of the file as built
    /// (`FileAnalysis::equations_stamp`), and
    /// `enriched_from` how many witnesses that covers when enrichment has
    /// run over the copy: an enriched copy reads other files too, so it is
    /// never the bag it was made from, added to or not. An evicted bag is
    /// not the one it once was either, or it would pass for the whole copy
    /// beside it.
    pub(crate) fn settle(&mut self, file: Option<&std::path::Path>, sealed: u64, enriched_from: Option<usize>) {
        use std::hash::{Hash, Hasher};
        let added = enriched_from.map(|n| self.witnesses.iter().skip(n).map(witness_hash).collect::<Vec<_>>());
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (file, sealed, added, self.witnesses.is_empty()).hash(&mut h);
        self.id = BagId::Settled(h.finish());
        self.code.settle_beside(self.id);
    }

    /// Name the bag of code that stands in the file of `about`: what it
    /// answers reads that file, so it is another bag beside each.
    pub(crate) fn settle_beside(&mut self, about: BagId) {
        use std::hash::{Hash, Hasher};
        self.id = match about {
            BagId::Unnamed => BagId::Unnamed,
            named => {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                ("beside", named).hash(&mut h);
                BagId::Settled(h.finish())
            }
        };
    }

    /// The empty bag every stored row of `file` is answered over: one, so a
    /// row whose answer asks a row of the same file again is met by the cycle
    /// guard, which is keyed by bag.
    pub(crate) fn of_rows(file: &std::path::Path, stamp: u64) -> Self {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (file, stamp).hash(&mut h);
        WitnessBag { id: BagId::Row(h.finish()), ..Default::default() }
    }

    /// Start keeping a fingerprint of the bag's content: equal fingerprints
    /// mean the same witnesses (as a multiset). The fold's fixed-point check
    /// reads it, since a clear-and-emit pass can replace a witness with a
    /// different one and leave the length where it was.
    pub fn track_content(&mut self) {
        self.content = Some(self.witnesses.iter().fold(0u64, |acc, w| acc.wrapping_add(witness_hash(w))));
    }

    /// The fingerprint `track_content` keeps; computed on the spot when the
    /// bag isn't tracking.
    pub fn content_fingerprint(&self) -> u64 {
        let whole = || self.witnesses.iter().fold(0u64, |acc, w| acc.wrapping_add(witness_hash(w)));
        debug_assert!(self.content.is_none_or(|c| c == whole()), "content fingerprint fell out of step");
        self.content.unwrap_or_else(whole)
    }

    /// `Vec::retain` that keeps the content fingerprint in step.
    fn retain_witnesses(&mut self, keep: impl Fn(&Witness) -> bool) {
        let mut gone = 0u64;
        let tracking = self.content.is_some();
        self.witnesses.retain(|w| {
            let k = keep(w);
            if !k && tracking {
                gone = gone.wrapping_add(witness_hash(w));
            }
            k
        });
        if let Some(c) = &mut self.content {
            *c = c.wrapping_sub(gone);
        }
    }

    /// The bag's witnesses in order, as one number: two witnesses that
    /// answer by which came last make another bag the other way round.
    pub(crate) fn sealed_fingerprint(&self) -> u64 {
        use std::hash::Hasher;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.witnesses.iter().for_each(|w| h.write_u64(witness_hash(w)));
        h.finish()
    }

    pub fn id(&self) -> BagId {
        self.id
    }

    /// Each part of a variable `reads` reads holds what its place holds there,
    /// as a read of a whole variable does: what a test proved, a use showed or
    /// a join left. Said after the container's own part, so that part stands
    /// where the place answers nothing.
    pub fn read_parts_as_places(&mut self, reads: Vec<(Span, crate::model::file_analysis::Place)>) {
        for (span, place) in reads {
            let payload = WitnessPayload::Edge(WitnessAttachment::Place(Box::new(place)));
            self.push(Witness { attachment: WitnessAttachment::Expr(span), source: WitnessSource::Builder("part_read".into()), payload, span });
        }
    }

    pub fn push(&mut self, w: Witness) -> usize {
        debug_assert!(
            !matches!(&w.payload, WitnessPayload::InferredType(t) if t.handed_on().is_never()),
            "`Never` is a projection of the effect lane and is never stored: {w:?}"
        );
        self.id = BagId::written();
        self.write_arms = Default::default();
        self.silencing = Default::default();
        self.reads_of_parts = Default::default();
        self.member_writers = Default::default();
        self.come_back = Default::default();
        self.slot_origins = Default::default();
        let idx = self.witnesses.len();
        let slot = self.index.entry(w.attachment.clone()).or_default();
        if slot.is_empty() {
            if let WitnessAttachment::Variable { name, scope } = &w.attachment {
                self.var_scopes.entry(name.clone()).or_default().push(*scope);
            }
        }
        slot.push(idx);
        let ordered = (w.attachment.is_ordered() && (slot.len() >= SPAN_ORDER_MIN || self.spans.contains_key(&w.attachment))).then(|| w.attachment.clone());
        if let Some(lane) = Lane::of(&w.payload) {
            self.lanes[lane as usize].entry(w.attachment.clone()).or_default().push(idx);
        }
        UseKind::note(&mut self.uses, &w);
        if let Some(c) = &mut self.content {
            *c = c.wrapping_add(witness_hash(&w));
        }
        self.witnesses.push(w);
        if let Some(att) = ordered {
            match self.spans.get_mut(&att) {
                Some(order) => order.file(&self.witnesses, idx),
                None => {
                    let order = SpanOrder::of(&self.witnesses, &self.index[&att]);
                    self.spans.insert(att.clone(), order);
                }
            }
            self.order_the_place(&att);
        }
        idx
    }

    /// Where `writes_at` holds a place's part writes, in order now: the
    /// place's own facts are ordered beside them, however few, since a read
    /// of one part finds its facts by both.
    fn order_the_place(&mut self, writes_at: &WitnessAttachment) {
        let WitnessAttachment::PlaceWrites(p) = writes_at else { return };
        let place = WitnessAttachment::Place(p.clone());
        match self.spans.get_mut(&place) {
            Some(order) => order.landed = Default::default(),
            None => {
                let Some(members) = self.index.get(&place) else { return };
                let order = SpanOrder::of(&self.witnesses, members);
                self.spans.insert(place, order);
            }
        }
    }

    /// A name for each of `raw` that every copy of the bag gives it: where it
    /// stands, or, for one of `made`, the write and level it stands for.
    /// `None` for one no other read has.
    pub(crate) fn places_of(&self, raw: &[&Witness], made: &[part_window::Made]) -> Vec<Option<usize>> {
        let held = self.witnesses.as_ptr_range();
        raw.iter()
            .map(|w| {
                let p: *const Witness = *w;
                match held.contains(&p) {
                    true => Some((p as usize - held.start as usize) / std::mem::size_of::<Witness>()),
                    false => made.iter().find(|m| std::ptr::from_ref(&m.witness) == p).and_then(|m| m.stands_for).map(|(i, depth)| self.witnesses.len() * (depth + 1) + i),
                }
            })
            .collect()
    }

    pub fn all(&self) -> &[Witness] {
        &self.witnesses
    }

    /// Every attachment the bag holds witnesses for: the index IS the set of
    /// keys the bag could answer.
    ///
    /// In bag order (each attachment at its first witness), not the index's:
    /// the bake asks them under one memo, and the order a memo fills in
    /// reaches what it charges and, for some answers, their exits
    /// (`docs/adr/answer-memo.md`), so it must not move with the hasher's
    /// seed.
    pub fn attachments(&self) -> impl Iterator<Item = &WitnessAttachment> {
        self.witnesses
            .iter()
            .enumerate()
            .filter(|(i, w)| self.index.get(&w.attachment).and_then(|m| m.first()) == Some(i))
            .map(|(_, w)| &w.attachment)
    }

    pub fn for_attachment(&self, att: &WitnessAttachment) -> Vec<&Witness> {
        self.index
            .get(att)
            .map(|ixs| ixs.iter().map(|&i| &self.witnesses[i]).collect())
            .unwrap_or_default()
    }

    /// [`iter_attachment`](Self::iter_attachment) with each witness's push index.
    pub fn iter_attachment_indexed<'b>(&'b self, att: &WitnessAttachment) -> impl Iterator<Item = (usize, &'b Witness)> + 'b {
        self.index.get(att).into_iter().flatten().map(|&i| (i, &self.witnesses[i]))
    }

    /// The `MayBe` witnesses on `att`.
    pub fn may_be<'b>(&'b self, att: &WitnessAttachment) -> impl Iterator<Item = &'b Witness> + 'b {
        self.lane(Lane::MayBe, att)
    }

    /// The `BrandOverlay` and `MarksFrom` witnesses on `att`, in push order.
    pub fn brands_of<'b>(&'b self, att: &WitnessAttachment) -> impl Iterator<Item = &'b Witness> + 'b {
        self.lane(Lane::Brand, att)
    }

    /// `att`'s witnesses of one `Lane`, in push order.
    fn lane<'b>(&'b self, lane: Lane, att: &WitnessAttachment) -> impl Iterator<Item = &'b Witness> + 'b {
        let map = &self.lanes[lane as usize];
        let ixs = if map.is_empty() { None } else { map.get(att) };
        ixs.into_iter().flatten().map(|&i| &self.witnesses[i])
    }

    /// The scopes `name` has witnesses on.
    pub fn variable_scopes(&self, name: &str) -> &[crate::model::file_analysis::ScopeId] {
        self.var_scopes.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    /// [`for_attachment`](Self::for_attachment) without the allocation, for
    /// a per-hop check that usually finds nothing.
    pub fn iter_attachment<'b>(&'b self, att: &WitnessAttachment) -> impl Iterator<Item = &'b Witness> + 'b {
        self.index.get(att).into_iter().flatten().map(|&i| &self.witnesses[i])
    }

    /// The witnesses on `att` whose region starts at `at`: whether a fact is
    /// already said there, without reading what is said everywhere else.
    pub fn starting_at<'b>(&'b self, att: &WitnessAttachment, at: Point) -> impl Iterator<Item = &'b Witness> + 'b {
        let ixs: &[usize] = match self.spans.get(att) {
            Some(order) => {
                let from = order.by_start.partition_point(|&i| self.witnesses[i].span.start < at);
                &order.by_start[from..]
            }
            None => self.index.get(att).map_or(&[], Vec::as_slice),
        };
        let ordered = self.spans.contains_key(att);
        let here = move |w: &&Witness| w.span.start == at;
        ixs.iter().map(|&i| &self.witnesses[i]).take_while(move |w| !ordered || here(w)).filter(here)
    }

    /// Whether the body of the callable `sid` writes what a member `name` of
    /// some class holds, by any object: `scopes` are the bag's file's.
    pub(super) fn writes_member(&self, scopes: &crate::model::file_analysis::Nested<crate::model::file_analysis::Scope>, sid: crate::model::file_analysis::SymbolId, name: &str) -> bool {
        let writers = self.member_writers.get_or_init(|| {
            let mut writers: HashMap<String, HashSet<_>> = HashMap::new();
            for w in &self.witnesses {
                let name = match &w.attachment {
                    WitnessAttachment::Member { name, aspect: MemberAspect::Holds, .. } | WitnessAttachment::SlotWrites { name, .. } => name,
                    _ => continue,
                };
                writers.entry(name.clone()).or_default().extend(scopes.around(w.span.start).filter_map(|s| s.owner));
            }
            writers
        });
        writers.get(name).is_some_and(|bodies| bodies.contains(&sid))
    }

    /// Where the variable `sid` first takes a value or has a part written:
    /// not where it is only declared, nor where two ways it was written meet,
    /// nor where it is handed to what may write to it (`[$x]`), which says no
    /// value.
    pub(super) fn first_filled(&self, sid: crate::model::file_analysis::SymbolId) -> Option<Span> {
        let place = Box::new(crate::model::file_analysis::Place::variable(crate::model::file_analysis::Binding::Lexical(sid)));
        let writes = WitnessAttachment::PlaceWrites(place.clone());
        let given = |w: &&Witness| matches!(&w.payload, WitnessPayload::Edge(from) if !matches!(from, WitnessAttachment::Join { .. }));
        let part = |w: &&Witness| matches!(&w.payload, WitnessPayload::Extend(x) if x.value.is_some());
        self.iter_attachment(&WitnessAttachment::Place(place)).filter(given).chain(self.iter_attachment(&writes).filter(part)).map(|w| w.span).min_by_key(|s| s.start)
    }

    /// The names every callable of comes back from, by what this file states
    /// and the names `index` knows to stay away. `symbols` are the bag's file's.
    pub(super) fn names_that_come_back(&self, symbols: &crate::model::file_analysis::SymbolTable, index: &IndexReads<'_>) -> std::sync::Arc<comes_back::Names> {
        self.come_back.read(self, symbols, index)
    }

    /// The members the body of `sid` fills with something it was handed, each
    /// once, that nothing here replaces once their object is made.
    pub(super) fn handed_members(&self, scopes: &crate::model::file_analysis::Nested<crate::model::file_analysis::Scope>, sid: crate::model::file_analysis::SymbolId) -> &[HandedMember] {
        self.slot_origins(scopes).handed.get(&sid).map_or(&[], Vec::as_slice)
    }

    /// Whether a method declared with `slot` stores in it.
    pub(super) fn has_setter(&self, slot: &WitnessAttachment) -> bool {
        self.iter_attachment(slot).any(|w| stored_by_calls(&w.payload))
    }

    /// Every slot of an object of `home` the file says something of beside
    /// what `sid`, which makes it, was handed: those `slot_said` can answer
    /// other than as brought.
    pub(super) fn slots_spoken_of(&self, scopes: &crate::model::file_analysis::Nested<crate::model::file_analysis::Scope>, sid: crate::model::file_analysis::SymbolId, home: &str, space: NamespaceId) -> std::collections::BTreeSet<String> {
        let of = self.slot_origins(scopes);
        let by_body = [&of.handed, &of.written].into_iter().filter_map(|m| m.get(&sid)).flatten().filter(|(s, _)| *s == space).map(|(_, n)| n);
        let settable = of.settable.iter().filter_map(|slot| match slot {
            WitnessAttachment::Member { name, .. } if *slot == WitnessAttachment::holds_of(home.to_string(), space, name.clone()) => Some(name),
            _ => None,
        });
        let touched = of.touched.iter().filter_map(|t| t.slot.as_ref());
        by_body.chain(&of.replaced).chain(settable).chain(touched).cloned().collect()
    }

    /// Whether code here replaces the member `name` of an object made
    /// elsewhere, by whichever name holds it: what a constructor put there
    /// does not stand.
    pub(super) fn replaced_later(&self, scopes: &crate::model::file_analysis::Nested<crate::model::file_analysis::Scope>, name: &str) -> bool {
        self.slot_origins(scopes).replaced.contains(name)
    }

    /// Whether what is blessed at `held` came to its body from outside: it was
    /// handed it, or a call gave it.
    pub(super) fn blesses_taken(&self, scopes: &crate::model::file_analysis::Nested<crate::model::file_analysis::Scope>, held: &WitnessAttachment) -> bool {
        self.slot_origins(scopes).taken.contains(held)
    }

    fn slot_origins(&self, scopes: &crate::model::file_analysis::Nested<crate::model::file_analysis::Scope>) -> &SlotOrigins {
        self.slot_origins.get_or_init(|| {
            let held: Vec<&WitnessAttachment> = self.witnesses.iter().filter_map(|w| if let WitnessPayload::Blessed { held, .. } = &w.payload { Some(held) } else { None }).collect();
            // every name a blessed value goes by
            let mut blessed = Trail::new(Trace::Same, &|_| false);
            held.iter().for_each(|held| _ = self.leads(held, &mut blessed));
            let mut made = Trail::new(Trace::Same, &|p| matches!(p, WitnessPayload::Blessed { .. }));
            let mut called = Trail::new(Trace::Same, &|p| matches!(p, WitnessPayload::Invoke { .. }));
            // Built out of it counts: `$x` past `my ($x) = @_`, `{ of => $x }`,
            // `$x->{k}`. What a call gives back is the call's, whatever it was
            // passed.
            let mut handed = Trail::new(Trace::Parts, &|p| matches!(p, WitnessPayload::ReturnExpr(ReturnExpr::Passed { .. }) | WitnessPayload::Parameter(_)));
            let mut of = SlotOrigins::default();
            of.taken = held.into_iter().filter(|held| self.leads(held, &mut handed) || self.leads(held, &mut called)).cloned().collect();
            for w in &self.witnesses {
                let (space, name, on, value) = match (&w.attachment, &w.payload) {
                    // a call is no write: whether its callee is a setter is another question
                    (WitnessAttachment::SlotWrites { space: NamespaceId::CALLABLES, .. }, _) => continue,
                    (WitnessAttachment::SlotWrites { space, name }, WitnessPayload::SlotWrite { receiver, value }) => (*space, name, Some(receiver), value),
                    (_, WitnessPayload::Starts { .. }) => continue,
                    // nor is an accessor that may be called (`has_setter`)
                    (slot, payload) if stored_by_calls(payload) => {
                        of.settable.push(slot.clone());
                        continue;
                    }
                    (WitnessAttachment::Member { name, aspect: MemberAspect::Holds, .. }, _) => {
                        of.replaced.insert(name.clone());
                        continue;
                    }
                    _ => continue,
                };
                if !on.is_some_and(|on| !self.leads(on, &mut handed) && (blessed.no.contains(on) || self.leads(on, &mut made))) {
                    // A write into what the slot holds leaves it held.
                    if matches!(value, SlotValue::Holds(_)) {
                        of.replaced.insert(name.clone());
                    }
                } else {
                    let members = match value {
                        SlotValue::Holds(v) if self.leads(v, &mut handed) => &mut of.handed,
                        _ => &mut of.written,
                    };
                    for body in scopes.around(w.span.start).filter_map(|s| s.owner) {
                        let members = members.entry(body).or_default();
                        if !members.iter().any(|(s, n)| (*s, n) == (space, name)) {
                            members.push((space, name.clone()));
                        }
                    }
                }
            }
            of.touched = self.touched_slots(&blessed.no);
            for members in of.handed.values_mut() {
                members.retain(|(_, name)| !of.replaced.contains(name));
            }
            of
        })
    }

    /// Every write in the file to what may be an object, told by the place it
    /// goes through: one of `blessed`, or a reference that came from outside
    /// the body. A hash filled from a list (`my %h = @_`) is none, nor is one
    /// the file makes and never blesses.
    fn touched_slots(&self, blessed: &HashSet<WitnessAttachment>) -> Vec<Touched> {
        use crate::model::file_analysis::{Binding, WriteKey};
        let told: HashSet<(&str, &WitnessAttachment)> = self
            .witnesses
            .iter()
            .filter_map(|w| match (&w.attachment, &w.payload) {
                (WitnessAttachment::SlotWrites { name, .. }, WitnessPayload::SlotWrite { value: SlotValue::Holds(v), .. }) => Some((name.as_str(), v)),
                _ => None,
            })
            .collect();
        let writes = || {
            self.witnesses.iter().filter_map(|w| match (&w.attachment, &w.payload) {
                (WitnessAttachment::PlaceWrites(p), WitnessPayload::Extend(x)) => Some((p, x)),
                _ => None,
            })
        };
        let mut brought = Trail::new(Trace::Same, &|p| match p {
            WitnessPayload::Blessed { .. } | WitnessPayload::Invoke { .. } | WitnessPayload::Parameter(_) | WitnessPayload::OverInvocant(_) => true,
            WitnessPayload::Projected { step, .. } => {
                use ProjectionStep as S;
                !matches!(step, S::Tail(_) | S::Entries { .. } | S::List(_) | S::Splice | S::Values { .. })
            }
            _ => false,
        });
        let mut touched = Vec::new();
        for (place, x) in writes() {
            // `$_[0]{k} = …`
            let first_passed = matches!(place.root, Binding::Arguments(_)) && matches!(x.hops[..], [WriteKey::Index(0), _, ..]);
            let t = match first_passed {
                true => Touched::of(&KeyExtension { hops: x.hops[1..].to_vec(), ..x.clone() }),
                false => Touched::of(x),
            };
            let Some(t) = t else { continue };
            if let (Some(name), Some(WrittenValue::Of(v))) = (&t.slot, &x.value) {
                if told.contains(&(name.as_str(), v)) {
                    continue;
                }
            }
            let at = WitnessAttachment::Place(place.clone());
            if (first_passed || blessed.contains(&at) || self.leads(&at, &mut brought)) && !touched.contains(&t) {
                touched.push(t);
            }
        }
        touched
    }

    /// The writes that may leave the slot `name` of an object of this file's
    /// making other than it was made (`Touched`); `None` for those that may
    /// be to any slot.
    pub(crate) fn touches<'b>(&'b self, scopes: &crate::model::file_analysis::Nested<crate::model::file_analysis::Scope>, name: Option<&'b str>) -> impl Iterator<Item = &'b Touched> + 'b {
        self.slot_origins(scopes).touched.iter().filter(move |t| t.slot.as_deref() == name)
    }

    /// Whether the value at `att` comes from a witness `on` asks for, through
    /// the names and values this body states it by.
    fn leads(&self, att: &WitnessAttachment, on: &mut Trail) -> bool {
        let mut passed = Vec::new();
        let led = self.leads_from(att, on, &mut passed);
        if led {
            // one passed on the way was not walked to its end
            passed.iter().for_each(|a| _ = on.no.remove(a));
        }
        led
    }

    fn leads_from(&self, att: &WitnessAttachment, on: &mut Trail, passed: &mut Vec<WitnessAttachment>) -> bool {
        if on.yes.contains(att) {
            return true;
        }
        if !on.no.insert(att.clone()) {
            return false;
        }
        passed.push(att.clone());
        let led = crate::util::stack::with_stack_headroom(|| self.iter_attachment(att).any(|w| self.payload_leads(&w.payload, on, passed)));
        if led {
            on.yes.insert(att.clone());
        }
        led
    }

    fn payload_leads(&self, payload: &WitnessPayload, on: &mut Trail, passed: &mut Vec<WitnessAttachment>) -> bool {
        if (on.hit)(payload) {
            return true;
        }
        let from: Vec<&WitnessAttachment> = match payload {
            WitnessPayload::Edge(a) | WitnessPayload::Starts { from: a, .. } | WitnessPayload::ScalarOf { of: a, .. } | WitnessPayload::MayBe(a) => vec![a],
            WitnessPayload::Gated { arm: Some(arm), .. } | WitnessPayload::KeyedArm { arm, .. } => return self.payload_leads(arm, on, passed),
            WitnessPayload::Where { then, otherwise, .. } => {
                return self.payload_leads(then, on, passed) || otherwise.as_ref().is_some_and(|o| self.payload_leads(o, on, passed));
            }
            _ if on.trace == Trace::Same => return false,
            WitnessPayload::Projected { base: a, .. } => vec![a],
            WitnessPayload::Tuple(entries) => entries.iter().map(|e| &e.value).collect(),
            WitnessPayload::Extend(x) => x.value.as_ref().map(WrittenValue::sources).unwrap_or_default(),
            WitnessPayload::Composite(c) => c.sources(),
            _ => return false,
        };
        from.into_iter().any(|a| self.leads_from(a, on, passed))
    }

    /// The gates of each path of `join`, its own or one of the ways out it
    /// names, that speaks for nothing once control comes back from them.
    pub(super) fn silencing_gates<'b>(&'b self, join: &'b WitnessAttachment) -> Vec<&'b [WitnessAttachment]> {
        let named = |w: &'b Witness| match w.payload.arm_target() {
            Some(to @ WitnessAttachment::Join { role, .. }) if role.names_ways() => Some(to),
            _ => None,
        };
        let holding = self.silencing.get_or_init(|| {
            let mut named_by: BagMap<&WitnessAttachment, Vec<&WitnessAttachment>> = Default::default();
            let mut left: Vec<&WitnessAttachment> = Vec::new();
            for w in self.witnesses.iter().filter(|w| matches!(&w.attachment, WitnessAttachment::Join { role, .. } if role.names_ways())) {
                if matches!(w.payload, WitnessPayload::Gated { arm: None, .. }) {
                    left.push(&w.attachment);
                }
                if let Some(to) = named(w) {
                    named_by.entry(to).or_default().push(&w.attachment);
                }
            }
            let mut holding = std::collections::HashSet::new();
            while let Some(att) = left.pop() {
                if holding.insert(att.clone()) {
                    left.extend(named_by.get(att).into_iter().flatten());
                }
            }
            holding
        });
        let (mut gates, mut left) = (Vec::new(), vec![join]);
        while let Some(at) = left.pop() {
            for w in self.iter_attachment(at) {
                if let WitnessPayload::Gated { gates: on, arm: None } = &w.payload {
                    gates.push(&on[..]);
                }
                left.extend(named(w).filter(|to| holding.contains(*to)));
            }
        }
        gates
    }

    /// How many witnesses `att` carries: a hop's work (`util::query_budget`).
    pub fn witness_count(&self, att: &WitnessAttachment) -> usize {
        self.index.get(att).map_or(0, |v| v.len())
    }

    /// The values written to `place` that a read at `read` sees, as the
    /// spans of the expressions written: the latest point write the read
    /// reaches, and the regions opened after it that hold the read. It is
    /// the selection the type fold makes among a place's writes
    /// (`FrameworkAwareTypeFold`), so a value's type and whose keys it
    /// carries read one flow.
    pub fn reaching_writes(&self, place: &WitnessAttachment, read: ReadPoint) -> Vec<Span> {
        let writes: Vec<(&Witness, Span)> = self
            .iter_attachment(place)
            .filter_map(|w| match &w.payload {
                WitnessPayload::Edge(WitnessAttachment::Expr(value)) => Some((w, *value)),
                _ => None,
            })
            .filter(|(w, _)| read.reaches(w.span.start) && reaches(w, read.at))
            .collect();
        let point = |w: &Witness| w.span.start == w.span.end;
        let latest = writes.iter().filter(|(w, _)| point(w)).map(|(w, _)| w.span.start).max();
        let mut out: Vec<Span> = writes
            .iter()
            .filter(|(w, _)| if point(w) { Some(w.span.start) == latest } else { latest.is_none_or(|l| l <= w.span.start) })
            .map(|(_, v)| *v)
            .collect();
        out.dedup();
        out
    }

    pub fn rebuild_index(&mut self) {
        // Every removal path rebuilds, so this is where they all mutate.
        self.id = BagId::written();
        let _t = crate::util::ghost_stats::ScopedNs::start("bag::rebuild_index");
        crate::util::ghost_stats::count_by("bag.rebuild_index_witnesses", self.witnesses.len() as u64);
        self.index.clear();
        self.var_scopes.clear();
        self.spans.clear();
        self.write_arms = Default::default();
        self.silencing = Default::default();
        self.reads_of_parts = Default::default();
        self.member_writers = Default::default();
        self.come_back = Default::default();
        self.slot_origins = Default::default();
        self.lanes.iter_mut().for_each(BagMap::clear);
        self.uses.clear();
        for (i, w) in self.witnesses.iter().enumerate() {
            if let Some(lane) = Lane::of(&w.payload) {
                self.lanes[lane as usize].entry(w.attachment.clone()).or_default().push(i);
            }
            UseKind::note(&mut self.uses, w);
            let slot = self.index.entry(w.attachment.clone()).or_default();
            if slot.is_empty() {
                if let WitnessAttachment::Variable { name, scope } = &w.attachment {
                    self.var_scopes.entry(name.clone()).or_default().push(*scope);
                }
            }
            slot.push(i);
        }
        for (att, members) in &self.index {
            if att.is_ordered() && members.len() >= SPAN_ORDER_MIN {
                self.spans.insert(att.clone(), SpanOrder::of(&self.witnesses, members));
            }
        }
        let written: Vec<WitnessAttachment> = self.spans.keys().filter(|att| matches!(att, WitnessAttachment::PlaceWrites(_))).cloned().collect();
        written.iter().for_each(|att| self.order_the_place(att));
    }

    /// The witnesses of temporal `att` that can bear on a read at `point`,
    /// in bag order, already narrowed to those reaching `point`
    /// (`reaches`, and not made by the statement it skips) — or `None` when the order can't prove the rest inert
    /// and the caller must read them all.
    ///
    /// A read at `point` sees the latest write at or before it that still
    /// holds there; a windowed
    /// payload (`WitnessPayload::is_windowed`) before that write is retired
    /// once an earlier write already answers "was anything bound before",
    /// and one after `point` is not there yet. Every other payload is kept
    /// wherever it sits. It answers only where the full read it stands for
    /// can't hold a sole witness. Of the guards whose regions hold there it
    /// leaves those a later one speaks for (`LiveWindow::is_dead`).
    pub(crate) fn live_at(&self, att: &WitnessAttachment, read: ReadPoint) -> Option<Vec<&Witness>> {
        self.temporal_order(att)?.live_at(&self.witnesses, read)
    }

    /// Where a read of `att` at `read` stands in its writes (`LiveFloor`),
    /// for a reader that lays other facts over the window `live_at` takes.
    /// `None` when the attachment has no order or nothing before its latest
    /// write is retired.
    pub(crate) fn live_floor(&self, att: &WitnessAttachment, read: ReadPoint) -> Option<LiveFloor> {
        self.temporal_order(att)?.floor(&self.witnesses, read)
    }

    /// The witnesses a read of temporal `att` keeps past its floor `f` (those
    /// `LiveFloor::retires` leaves standing), in bag order, read from the
    /// attachment's order: the ones placed from the floor to the read, the
    /// regions begun before the floor that end from it to the read, one for
    /// each end, the earlier marker, and every payload no window decides.
    /// Statements in one block all write to the block's end, and what counts
    /// of a region that ends is where it does.
    pub(crate) fn floor_window(&self, att: &WitnessAttachment, f: LiveFloor) -> Vec<&Witness> {
        let ws = &self.witnesses;
        let Some(order) = self.temporal_order(att) else {
            return self.iter_attachment_indexed(att).filter(|&(i, w)| !f.retires(i, w)).map(|(_, w)| w).collect();
        };
        let start = |i: usize| ws[i].span.start;
        let mut kept: Vec<usize> = SpanOrder::made(ws, &order.windowed, Some(f.latest), f.read).collect();
        kept.extend(SpanOrder::made(ws, &order.guarded, Some(f.latest), f.read));
        kept.extend(order.kept.iter().chain(&order.proofs.members).copied());
        let closed = f.latest <= f.read.at;
        kept.extend(closed.then(|| order.ending.range(f.latest..=f.read.at)).into_iter().flatten().filter_map(|(_, ends)| {
            ends.iter().copied().take_while(|&i| start(i) < f.latest).find(|&i| !f.read.skips_site(start(i)))
        }));
        kept.push(f.before);
        kept.sort_unstable();
        kept.dedup();
        if cfg!(any(test, debug_assertions)) {
            // The earlier marker stands for its end too: read where a block
            // ends, it may be a write of that block.
            let shut = |i: usize| (start(i) < f.latest && f.closes_past(&ws[i])).then(|| ws[i].span.end);
            let shut_at: HashSet<Point> = kept.iter().filter_map(|&i| shut(i)).collect();
            assert!(kept.iter().all(|&i| !f.retires(i, &ws[i])), "floor_window keeps a retired witness on {att:?}");
            assert!(
                self.iter_attachment_indexed(att).filter(|&(i, w)| !f.retires(i, w)).all(|(i, _)| shut(i).map_or(kept.contains(&i), |end| shut_at.contains(&end))),
                "floor_window misses a witness on {att:?}"
            );
        }
        kept.into_iter().map(|i| &ws[i]).collect()
    }

    /// `att`'s witnesses made at `lo` or after it that reach `read`, in bag
    /// order: a binary search over its order when it has one, else a scan of
    /// its few witnesses.
    fn made_from(&self, att: &WitnessAttachment, lo: Option<Point>, read: Option<ReadPoint>) -> Vec<&Witness> {
        let ws = &self.witnesses;
        let Some(read) = read else { return self.iter_attachment(att).collect() };
        let Some(order) = self.spans.get(att) else {
            return self.iter_attachment(att).filter(|w| lo.is_none_or(|lo| lo <= w.span.start) && read.reaches(w.span.start)).collect();
        };
        let mut placed: Vec<usize> = SpanOrder::made(ws, &order.by_start, lo, read).collect();
        placed.sort_unstable();
        placed.into_iter().map(|i| &ws[i]).collect()
    }

    /// The writes to parts of `place`, filed under `writes_at`, that a read
    /// at `point` meets, in bag order: from `from` on where the read stands
    /// on a whole write.
    pub(crate) fn part_writes(&self, place: &WitnessAttachment, writes_at: &WitnessAttachment, from: Option<Point>, point: Option<ReadPoint>) -> Vec<&Witness> {
        self.met_in(place, self.made_from(writes_at, from, point), point)
    }

    /// The writes that hand `place`'s value on (`registry::is_escape`), as
    /// `part_writes` takes them.
    pub(crate) fn escapes_of(&self, place: &WitnessAttachment, writes_at: &WitnessAttachment, part: &reducers::Part, from: Option<Point>, point: Option<ReadPoint>) -> Vec<&Witness> {
        let ws = &self.witnesses;
        let mut handed: Vec<&Witness> = match (self.spans.get(writes_at), point) {
            (Some(order), Some(p)) => {
                let lists = match part {
                    // Those that touch the part. A key no write names is
                    // touched by none that goes down another.
                    reducers::Part::Under(keys) => order.parts.touching(keys, true),
                    reducers::Part::Whole | reducers::Part::Identity | reducers::Part::Unblessed | reducers::Part::Written => vec![&order.parts.escapes],
                };
                let mut on: Vec<usize> = lists.into_iter().flat_map(|list| SpanOrder::made(ws, list, from, p)).collect();
                on.sort_unstable();
                on.into_iter().map(|i| &ws[i]).collect()
            }
            _ => self.made_from(writes_at, from, point).into_iter().filter(|w| !matches!(&w.payload, WitnessPayload::Extend(x) if part.untouched_by(&x.hops))).collect(),
        };
        handed.retain(|w| registry::is_escape(w));
        self.met_in(place, handed, point)
    }

    /// `writes`, less those a read at `point` meets elsewhere: an arm
    /// spelled before its test (`JoinRole::Tested`) runs after it, so a
    /// write in the arm is met inside the arm alone; what comes after the
    /// construct reads it through the arm's end. Position would hand it to
    /// the test, whose read the arm starts from.
    fn met_in<'b>(&'b self, place: &WitnessAttachment, mut writes: Vec<&'b Witness>, point: Option<ReadPoint>) -> Vec<&'b Witness> {
        let Some(p) = point.filter(|_| !writes.is_empty()) else { return writes };
        let holds = |arm: &Witness, site: Point| arm.span.start <= site && site <= arm.span.end && !reaches(arm, p.at);
        match self.temporal_order(place) {
            Some(order) => writes.retain(|w| !order.tested.around(&self.witnesses, w.span.start).any(|arm| holds(arm, w.span.start))),
            None => {
                let arms: Vec<&Witness> = self.iter_attachment(place).filter(|w| runs_after_its_test(w)).collect();
                writes.retain(|w| !arms.iter().any(|arm| holds(arm, w.span.start)));
            }
        }
        writes
    }

    /// Did the latest write before `point` leave `att` bound to nothing: is
    /// the latest marker (`Reset` or `Unbind`) it reaches an `Unbind`? Writes
    /// at one site stand in bag order, so of markers at one position the
    /// last pushed decides.
    pub(crate) fn unbound_at(&self, att: &WitnessAttachment, point: ReadPoint) -> bool {
        let ws = &self.witnesses;
        let scan = || {
            let mut latest: Option<(Point, bool)> = None;
            for w in self.iter_attachment(att).filter(|w| point.reaches(w.span.start)) {
                let unbinds = match w.payload {
                    WitnessPayload::Unbind => true,
                    WitnessPayload::Reset => false,
                    _ => continue,
                };
                if latest.is_none_or(|(at, _)| at <= w.span.start) {
                    latest = Some((w.span.start, unbinds));
                }
            }
            latest.is_some_and(|(_, u)| u)
        };
        let Some(order) = self.temporal_order(att) else { return scan() };
        let upto = order.markers.partition_point(|&i| ws[i].span.start <= point.at);
        let found = order.markers[..upto]
            .iter()
            .rev()
            .find(|&&i| point.reaches(ws[i].span.start))
            .is_some_and(|&i| matches!(ws[i].payload, WitnessPayload::Unbind));
        if cfg!(any(test, debug_assertions)) {
            assert_eq!(found, scan(), "unbound_at differs from the scan it stands for on {att:?}");
        }
        found
    }

    /// Whether any attachment in the bag holds a use.
    pub(crate) fn has_uses(&self) -> bool {
        !self.uses.is_empty()
    }

    /// Whether anything uses the place `uses` (a `Uses` attachment) is of.
    pub(crate) fn is_used(&self, uses: &WitnessAttachment) -> bool {
        self.uses.contains_key(uses)
    }

    /// The part of a variable a read at `read` is of (`read_parts_as_places`).
    pub(crate) fn part_read(&self, read: &WitnessAttachment) -> Option<&WitnessAttachment> {
        self.index.get(read)?.iter().rev().find_map(|&i| part_read_by(&self.witnesses[i]))
    }

    /// The read of the part of a variable at `place` that starts at `at`.
    pub(crate) fn read_of_part(&self, place: &WitnessAttachment, at: Point) -> Option<WitnessAttachment> {
        let reads = self.reads_of_parts.get_or_init(|| {
            let mut reads: BagMap<WitnessAttachment, Vec<crate::model::file_analysis::Span>> = Default::default();
            for w in &self.witnesses {
                if let (WitnessAttachment::Expr(read), Some(place)) = (&w.attachment, part_read_by(w)) {
                    reads.entry(place.clone()).or_default().push(*read);
                }
            }
            reads
        });
        reads.get(place)?.iter().find(|read| read.start == at).map(|read| WitnessAttachment::Expr(*read))
    }

    /// The kinds of use on `uses` (a `Uses` attachment) one of whose
    /// regions holds at `at`, each once, in the order each kind first
    /// appeared. A use is a meet with a constant, so one region of a kind
    /// says all its regions do (Lean, 2026-12-16).
    pub(crate) fn uses_holding(&self, uses: &WitnessAttachment, at: Point) -> Vec<Use> {
        if self.uses.is_empty() {
            return Vec::new();
        }
        self.uses.get(uses).map_or_else(Vec::new, |kinds| kinds.iter().filter(|k| k.holds(at)).map(|k| k.needs).collect())
    }

    /// Does any of `att`'s witnesses grow what it lands on (`Lane::Grows`)?
    pub(crate) fn grows(&self, att: &WitnessAttachment) -> bool {
        self.lane(Lane::Grows, att).next().is_some()
    }

    /// `att`'s order, when it is a temporal attachment that has one: the
    /// windowed readers' (a part-write bucket is ordered for `part_writes`
    /// only).
    fn temporal_order(&self, att: &WitnessAttachment) -> Option<&SpanOrder> {
        att.is_temporal().then(|| self.spans.get(att)).flatten()
    }

    /// Where the latest write marker on `att` that a read at `point` reaches
    /// stands; with no point, the latest anywhere. A binary search over the
    /// attachment's `SpanOrder` when it has one, else a scan of its few
    /// witnesses.
    pub(crate) fn latest_reset(&self, att: &WitnessAttachment, point: Option<ReadPoint>) -> Option<Point> {
        let Some(order) = self.temporal_order(att) else {
            return self
                .iter_attachment(att)
                .filter(|w| matches!(w.payload, WitnessPayload::Reset))
                .map(|w| w.span.start)
                .filter(|&s| point.is_none_or(|p| p.reaches(s)))
                .max();
        };
        let start = |i: usize| self.witnesses[i].span.start;
        let upto = match point {
            Some(p) => order.resets.members.partition_point(|&i| start(i) <= p.at),
            None => order.resets.members.len(),
        };
        order.resets.members[..upto].iter().rev().map(|&i| start(i)).find(|&s| point.is_none_or(|p| !p.skips_site(s)))
    }

    /// Rewrite every witness in place, keeping push order.
    pub fn rewrite(&mut self, mut f: impl FnMut(&mut Witness)) {
        self.witnesses.iter_mut().for_each(&mut f);
        if self.content.is_some() {
            self.track_content();
        }
        self.rebuild_index();
    }

    /// Confine the writes made inside a later-running body to it: each
    /// write marker and written value at `(attachment, site)` holds from
    /// the site to the body's end, and one the body ends on (`None`) holds
    /// nowhere in it and is dropped. Past the body the variable reads the
    /// write through the body's `MayBe` (`docs/adr/cfg-tier.md`
    /// §Later-running bodies).
    pub fn confine_writes(&mut self, sites: &std::collections::HashMap<(WitnessAttachment, Point), Option<Point>>) {
        if sites.is_empty() {
            return;
        }
        let end = |w: &Witness| {
            let write = w.span.start == w.span.end
                && matches!(w.payload, WitnessPayload::Reset | WitnessPayload::Edge(WitnessAttachment::Expr(_)));
            match write {
                true => sites.get(&(w.attachment.clone(), w.span.start)).copied(),
                false => None,
            }
        };
        self.retain_witnesses(|w| !matches!(end(w), Some(None)));
        for i in 0..self.witnesses.len() {
            if let Some(Some(e)) = end(&self.witnesses[i]) {
                self.witnesses[i].span.end = e;
            }
        }
        if self.content.is_some() {
            self.track_content();
        }
        self.rebuild_index();
    }

    /// Drop every witness past `baseline` and rebuild the index. Lets
    /// enrichment revert post-build additions before re-deriving them,
    /// keeping the bag idempotent across repeat enrichment calls.
    pub fn truncate(&mut self, baseline: usize) {
        if baseline >= self.witnesses.len() {
            return;
        }
        if let Some(c) = &mut self.content {
            let gone = self.witnesses[baseline..].iter().fold(0u64, |acc, w| acc.wrapping_add(witness_hash(w)));
            *c = c.wrapping_sub(gone);
        }
        self.witnesses.truncate(baseline);
        self.rebuild_index();
    }

    /// Does a declaration bound `att`? The inlay-hint suppression for
    /// languages with explicit types asks this: `int c` needs no `: int`
    /// hint, `auto x` does.
    pub fn has_declared_bound(&self, att: &WitnessAttachment) -> bool {
        self.bounds_of(att).any(|w| {
            matches!(&w.payload, WitnessPayload::Bound { evidence: crate::model::witnesses::Evidence::Declared(_), .. })
        })
    }

    /// Does any declaration bound anything in this bag?
    pub fn has_bounds(&self) -> bool {
        !self.lanes[Lane::Bound as usize].is_empty()
    }

    /// The `Bound` witnesses on `att`, in push order.
    pub fn bounds_of<'b>(&'b self, att: &WitnessAttachment) -> impl Iterator<Item = &'b Witness> + 'b {
        self.lane(Lane::Bound, att)
    }

    /// Drop every `Builder(tag)`-sourced witness and rebuild the index;
    /// returns the count removed. Re-emittable builder passes call this
    /// at the start of each fold iteration so the bag stays
    /// duplicate-free no matter how many times the fold runs.
    pub fn remove_by_source_tag(&mut self, tag: &str) -> usize {
        let _t = crate::util::ghost_stats::ScopedNs::start("bag::remove_tag");
        let before = self.witnesses.len();
        self.retain_witnesses(|w| match &w.source {
            WitnessSource::Builder(s) => s != tag,
            _ => true,
        });
        let removed = before - self.witnesses.len();
        if removed > 0 {
            self.rebuild_index();
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.witnesses.len()
    }

    pub fn is_empty(&self) -> bool {
        self.witnesses.is_empty()
    }
}

// ---------------------------------------------------------------
// Tests
// ---------------------------------------------------------------

#[cfg(test)]
#[path = "witnesses_tests.rs"]
mod tests;

#[cfg(test)]
mod live_window_tests;

#[cfg(test)]
mod join_tests;

#[cfg(test)]
mod part_window_tests;
#[cfg(test)]
mod effect_tests;
#[cfg(test)]
mod read_marks_tests;
#[cfg(test)]
mod budget_tests;
#[cfg(test)]
mod force_top_tests;
#[cfg(test)]
mod lazy_tests;
#[cfg(test)]
mod wrapped_method_tests;
#[cfg(test)]
#[path = "closures_across_files_tests.rs"]
mod closures_across_files_tests;
#[cfg(test)]
#[path = "spread_start_tests.rs"]
mod spread_start_tests;
