//! Type inference vocabulary: `TypeConstraint`, `InferredType`,
//! `ParametricType` + template matching, `TypeProvenance`, return-arm joins.

use super::*;
use crate::model::stack::with_stack_headroom;

// ---- Type constraints ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeConstraint {
    pub variable: String,
    pub scope: ScopeId,
    pub constraint_span: Span,
    pub inferred_type: InferredType,
}

/// A shared list of a shape's parts: [`SharedKeys`] for
/// [`InferredType::HashWithKeys`], [`SharedSeq`] for
/// [`InferredType::Sequence`]. Clone is a refcount.
///
/// The by-value spelling cost Znuny 33s and 7.3GB: rule #10's rich-type
/// returns are the right contract, but every consumer that queried a
/// variable typed by a 4.8k-key generated literal took delivery of the
/// whole key list — N sites x O(S), in three separate consumers. Sharing
/// deletes the product; what remains is O(S) once, linear in the input.
///
/// A shape held twice (`{ a => $x, b => $x }`) is ONE allocation referenced
/// twice, so a chain of such holds is a DAG linear in its source, and every
/// walker here is linear in the DAG, never in the tree it unfolds to:
/// equality, ordering, `Debug` and serde remember the allocations they have
/// been through (`shared_walk`), and a rewrite memoizes by allocation
/// (`InferredType::rewrite`). The wire form names an allocation the first
/// time it is written and refers to it after.
///
/// A chain of holds is as deep as its source is long, and every walker
/// passes through a list at each level: the ones written here (comparison,
/// `Debug`, serde, `Drop`) are where the derived walks re-enter, so each
/// grows the stack there (`with_stack_headroom`).
#[derive(Clone)]
pub struct Shared<T>(std::mem::ManuallyDrop<std::sync::Arc<SharedList<T>>>);

/// A shared list and what its walkers have learned of it once: whether it
/// nests shared lists, and whether any node below it is a pass's hold or a
/// method's invocant. A list is immutable once shared (`to_mut` copies or
/// forgets), so each fact is its whole subtree's, found at most once per
/// allocation instead of once per walk (a 4,000-key literal was walked
/// whole by every frame that returned it).
pub struct SharedList<T> {
    items: Vec<T>,
    facts: std::sync::atomic::AtomicU8,
    /// What is made once of this list ([`ListMemo`]), boxed so a list
    /// nothing asks it of spends one word on it.
    memo: std::sync::OnceLock<Box<ListMemo<T>>>,
}

/// Values made of a [`SharedList`] once, as each is a function of the
/// list and of what its maker asked the class order: a stored value is
/// opened, and a list's elements joined, by every read of it, and a copy per
/// read held one literal once per reader (a 4,300-key package hash whose
/// every key reads it took 8 GB). A kept value carries the order's answers
/// it was made from ([`OrderLog`]) and serves only an order that gives them
/// again, as the same allocation may be read under another order.
struct ListMemo<T> {
    /// The list as an escape leaves it ([`Shared::opened_once`]).
    opened: std::sync::OnceLock<Kept<Opened<T>>>,
    /// Any one of its items, joined ([`Shared::joined_once`]).
    joined: std::sync::OnceLock<Kept<Option<InferredType>>>,
}

/// A value made once, with the order's answers it was made from.
struct Kept<V> {
    value: V,
    answers: Vec<Asked>,
}

/// What [`Shared::opened_once`] made of a list: the layout it was opened
/// under, and the list it became (`None`: opening changed nothing).
struct Opened<T> {
    layout: u64,
    list: Option<Shared<T>>,
}

impl<T> SharedList<T> {
    fn fresh(items: Vec<T>) -> Self {
        SharedList { items, facts: std::sync::atomic::AtomicU8::new(0), memo: std::sync::OnceLock::new() }
    }

    fn memo(&self) -> &ListMemo<T> {
        self.memo.get_or_init(|| Box::new(ListMemo { opened: std::sync::OnceLock::new(), joined: std::sync::OnceLock::new() }))
    }
}

/// One question a [`TypeOrder`] was asked, with its answer.
#[derive(Clone, PartialEq)]
enum Asked {
    Isa(String, String, bool),
    Common(Vec<String>, Option<String>),
    Holds(Subsumption, bool),
    Closed(String, bool),
    Merges(bool),
}

impl Asked {
    fn holds_under(&self, order: &dyn TypeOrder) -> bool {
        match self {
            Asked::Isa(c, a, yes) => order.isa(c, a) == *yes,
            Asked::Common(cs, out) => order.common_class(&cs.iter().map(String::as_str).collect::<Vec<_>>()) == *out,
            Asked::Holds(rule, yes) => order.holds(*rule) == *yes,
            Asked::Closed(c, yes) => order.ancestry_closed(c) == *yes,
            Asked::Merges(yes) => order.merges_lists() == *yes,
        }
    }
}

/// More questions than this and a value is made afresh: replaying them
/// would cost about what making it does.
const KEPT_ANSWERS: usize = 16;

/// A class order that writes down what it is asked: a value made through
/// it is the same under every order that answers the same.
pub(crate) struct OrderLog<'a> {
    order: &'a dyn TypeOrder,
    asked: std::cell::RefCell<Vec<Asked>>,
}

impl<'a> OrderLog<'a> {
    pub(crate) fn new(order: &'a dyn TypeOrder) -> Self {
        OrderLog { order, asked: std::cell::RefCell::new(Vec::new()) }
    }

    fn note(&self, a: Asked) {
        let mut asked = self.asked.borrow_mut();
        if asked.len() <= KEPT_ANSWERS && !asked.contains(&a) {
            asked.push(a);
        }
    }

    /// The answers given, or `None` when too many were asked to keep.
    fn answers(self) -> Option<Vec<Asked>> {
        let asked = self.asked.into_inner();
        (asked.len() <= KEPT_ANSWERS).then_some(asked)
    }
}

impl TypeOrder for OrderLog<'_> {
    fn isa(&self, child: &str, ancestor: &str) -> bool {
        let yes = self.order.isa(child, ancestor);
        self.note(Asked::Isa(child.to_string(), ancestor.to_string(), yes));
        yes
    }

    fn common_class(&self, classes: &[&str]) -> Option<String> {
        let out = self.order.common_class(classes);
        self.note(Asked::Common(classes.iter().map(|c| c.to_string()).collect(), out.clone()));
        out
    }

    fn holds(&self, rule: Subsumption) -> bool {
        let yes = self.order.holds(rule);
        self.note(Asked::Holds(rule, yes));
        yes
    }

    fn ancestry_closed(&self, class: &str) -> bool {
        let yes = self.order.ancestry_closed(class);
        self.note(Asked::Closed(class.to_string(), yes));
        yes
    }

    fn merges_lists(&self) -> bool {
        let yes = self.order.merges_lists();
        self.note(Asked::Merges(yes));
        yes
    }
}

impl<T: Clone> Clone for SharedList<T> {
    fn clone(&self) -> Self {
        SharedList::fresh(self.items.clone())
    }
}

impl<T> std::ops::Deref for SharedList<T> {
    type Target = Vec<T>;
    fn deref(&self) -> &Vec<T> {
        &self.items
    }
}

/// A fact of a whole subtree a [`SharedList`] remembers: (known bit, holds bit).
#[derive(Clone, Copy)]
pub(crate) enum NodeMark {
    /// A pass's hold (`Pending`).
    Pass,
    /// A method's own invocant (`FirstParam`).
    Invocant,
    /// A shared list (`HoldsShared`), one level down.
    Nests,
    /// A lazy right side (`Lazy`), which no answer leaving the registry holds.
    Lazy,
}

impl NodeMark {
    fn bits(self) -> (u8, u8) {
        match self {
            NodeMark::Pass => (1, 2),
            NodeMark::Invocant => (4, 8),
            NodeMark::Nests => (16, 32),
            NodeMark::Lazy => (64, 128),
        }
    }
}

impl<T> SharedList<T> {
    /// The fact `m` of this list, found by `find` the first time asked.
    fn fact(&self, m: NodeMark, find: impl FnOnce(&[T]) -> bool) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        let (known, holds) = m.bits();
        let now = self.facts.load(Relaxed);
        if now & known != 0 {
            return now & holds != 0;
        }
        let yes = find(&self.items);
        self.facts.fetch_or(known | if yes { holds } else { 0 }, Relaxed);
        yes
    }
}

impl<T> Drop for Shared<T> {
    fn drop(&mut self) {
        // SAFETY: the one drop of the field, which nothing reads after.
        with_stack_headroom(|| unsafe { std::mem::ManuallyDrop::drop(&mut self.0) })
    }
}

pub type SharedKeys = Shared<(String, Option<Held>)>;

/// What [`InferredType::holds_never_part`] found of each shared list it
/// walked, by the list and the layout it was read through.
type NeverParts = std::collections::HashMap<(usize, u32, u32), bool, crate::model::witnesses::FixedState>;
pub type SharedSeq = Shared<Held>;

/// Whether a container is its values spread into a list (`@a`, `%h`,
/// `(1, 2)`, `return @rows`) or a reference to one (`[..]`, `{..}`, `\@a`).
/// Set where the value is produced; the two never merge in a join, and only
/// values give more than one value where a list is read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
pub enum ListForm {
    #[default]
    Ref,
    Values,
}

// One byte on the wire, not an enum tag's four: every shape carries one.
impl From<ListForm> for u8 {
    fn from(f: ListForm) -> u8 {
        f as u8
    }
}

impl TryFrom<u8> for ListForm {
    type Error = String;
    fn try_from(b: u8) -> Result<ListForm, String> {
        match b {
            0 => Ok(ListForm::Ref),
            1 => Ok(ListForm::Values),
            _ => Err(format!("no list form {b}")),
        }
    }
}

/// A positional container: a prefix of slots, then a rest group repeated any
/// number of times, then a suffix (`docs/adr/sequence-types.md`). The slots
/// are one shared list, prefix then rest group then suffix, so a walk over a
/// sequence's slots is one walk over one list. No rest group means the length
/// is exact.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "SeqWire", from = "SeqWire")]
pub struct Seq {
    slots: SharedSeq,
    rest: u32,
    suffix: u32,
    pub form: ListForm,
}

/// [`Seq`] on the wire: an exact tuple, the common one, spends one byte on
/// its layout.
#[derive(Serialize, Deserialize)]
struct SeqWire {
    slots: SharedSeq,
    layout: Option<(u32, u32)>,
    form: ListForm,
}

impl From<Seq> for SeqWire {
    fn from(s: Seq) -> SeqWire {
        let layout = (s.rest != 0 || s.suffix != 0).then_some((s.rest, s.suffix));
        SeqWire { slots: s.slots, layout, form: s.form }
    }
}

impl From<SeqWire> for Seq {
    fn from(w: SeqWire) -> Seq {
        Seq::from_wire_parts(w.slots, w.layout, w.form)
    }
}

impl Seq {
    /// A sequence as its wire form spells it (`SeqWire`): built as it
    /// stands, no slot read.
    pub(super) fn from_wire_parts(slots: SharedSeq, layout: Option<(u32, u32)>, form: ListForm) -> Seq {
        // A layout past its slots is no layout this code wrote: read it exact
        // rather than slice out of bounds.
        let (rest, suffix) = layout.filter(|(r, s)| *r > 0 && (*r as usize) + (*s as usize) <= slots.len()).unwrap_or((0, 0));
        Seq { slots, rest, suffix, form }
    }
}

/// Where a list ends early: its first slot that may be missing and holds
/// nothing (`Seq::new`).
fn absent_at(slots: &[Held]) -> Option<usize> {
    slots.iter().position(|h| h.is_hoped() && h.term().is_never())
}

impl Seq {
    /// Whether this is a reference to a list of any length of values
    /// nothing names: what `ArrayRef` spells. A slot only hoped for is not
    /// one: the mark is something known of it, and `ArrayRef` has no place
    /// to keep it.
    fn is_any_array(&self) -> bool {
        self.form == ListForm::Ref && self.rest == 1 && self.slots.len() == 1 && untyped(&self.slots[0])
    }

    /// An exact tuple of `slots`.
    pub fn tuple(slots: SharedSeq, form: ListForm) -> Seq {
        match absent_at(&slots) {
            Some(i) => Seq { slots: SharedSeq::new(slots[..i].to_vec()), rest: 0, suffix: 0, form },
            None => Seq { slots, rest: 0, suffix: 0, form },
        }
    }

    /// A prefix, a rest group (empty for none) and a suffix.
    ///
    /// A slot that may be missing and holds nothing is missing, and a list
    /// is contiguous, so the list ends there: in the prefix, it and every
    /// slot after it go; in the rest group, no lap is whole, so the list is
    /// the prefix and at most the group's slots before it (each maybe
    /// missing); in the suffix, it and the suffix after it go.
    pub fn new(prefix: Vec<Held>, rest: Vec<Held>, suffix: Vec<Held>, form: ListForm) -> Seq {
        if let Some(i) = absent_at(&prefix) {
            let mut prefix = prefix;
            prefix.truncate(i);
            return Seq::new(prefix, Vec::new(), Vec::new(), form);
        }
        if let Some(j) = absent_at(&rest) {
            let lap = rest.into_iter().take(j).map(|h| h.hoped(true));
            return Seq::new(prefix.into_iter().chain(lap).collect(), Vec::new(), Vec::new(), form);
        }
        if let Some(k) = absent_at(&suffix) {
            let mut suffix = suffix;
            suffix.truncate(k);
            return Seq::new(prefix, rest, suffix, form);
        }
        // With no rest the length is exact and every slot is the prefix:
        // one layout per list, so a read or edit from the front finds them.
        if rest.is_empty() {
            let slots = prefix.into_iter().chain(suffix).collect::<Vec<_>>();
            return Seq { slots: SharedSeq::new(slots), rest: 0, suffix: 0, form };
        }
        if !suffix.is_empty() {
            return Seq::folded(prefix, rest.into_iter().chain(suffix), form);
        }
        let r = rest.len() as u32;
        let slots = prefix.into_iter().chain(rest).collect::<Vec<_>>();
        Seq { slots: SharedSeq::new(slots), rest: r, suffix: 0, form }
    }

    /// An open list keeps a prefix and a repeated part, no suffix: what
    /// follows the prefix is one repeated slot of any of `tail`. A list of
    /// that family has a least join with any other (the solver's L5, Lean
    /// `Lists5.lean`): `[a, b…]` and `[c…, d]` have no least common layout.
    fn folded(prefix: Vec<Held>, tail: impl Iterator<Item = Held>, form: ListForm) -> Seq {
        let one = tail
            .map(|h| h.open().into_owned())
            .reduce(|a, b| join(&a, &b, &Unordered))
            .expect("an open list repeats a slot");
        let slots = prefix.into_iter().chain([Held::new(one)]).collect::<Vec<_>>();
        Seq { slots: SharedSeq::new(slots), rest: 1, suffix: 0, form }
    }

    /// `slots` laid out as a group of `rest` slots and `suffix` slots after
    /// it, the rest the prefix: for a walker that made the slots of a
    /// layout it knows (an escape's opening, kept once per allocation).
    pub fn laid_out(slots: SharedSeq, rest: u32, suffix: u32, form: ListForm) -> Seq {
        debug_assert!((rest + suffix) as usize <= slots.len() && (rest > 0 || suffix == 0));
        if absent_at(&slots).is_some() {
            return Seq::split(&slots, rest, suffix, form);
        }
        if suffix > 0 {
            let p = slots.len() - (rest + suffix) as usize;
            return Seq::folded(slots[..p].to_vec(), slots[p..].iter().cloned(), form);
        }
        Seq { slots, rest, suffix, form }
    }

    /// This sequence's layout over other slots, in the same order.
    pub fn with_slots(&self, slots: SharedSeq) -> Seq {
        debug_assert_eq!(slots.len(), self.slots.len());
        if absent_at(&slots).is_some() {
            return Seq::split(&slots, self.rest, self.suffix, self.form);
        }
        Seq { slots, rest: self.rest, suffix: self.suffix, form: self.form }
    }

    /// `slots` read as a prefix, a `rest` group and a `suffix`, through
    /// [`Seq::new`].
    fn split(slots: &[Held], rest: u32, suffix: u32, form: ListForm) -> Seq {
        let (n, r, x) = (slots.len(), rest as usize, suffix as usize);
        let p = if r == 0 { n } else { n - r - x };
        let (prefix, tail) = slots.split_at(p);
        let (group, suffix) = tail.split_at(if r == 0 { 0 } else { r });
        Seq::new(prefix.to_vec(), group.to_vec(), suffix.to_vec(), form)
    }

    /// Every slot: prefix, rest group, suffix.
    pub fn slots(&self) -> &SharedSeq {
        &self.slots
    }

    pub fn slots_mut(&mut self) -> &mut SharedSeq {
        &mut self.slots
    }

    pub fn prefix(&self) -> &[Held] {
        &self.slots[..self.slots.len() - (self.rest + self.suffix) as usize]
    }

    /// The group the rest repeats; empty when the length is exact.
    pub fn rest(&self) -> &[Held] {
        let end = self.slots.len() - self.suffix as usize;
        &self.slots[end - self.rest as usize..end]
    }

    pub fn suffix(&self) -> &[Held] {
        &self.slots[self.slots.len() - self.suffix as usize..]
    }

    /// No rest group: the length is the slot count.
    pub fn is_exact(&self) -> bool {
        self.rest == 0
    }

    /// How the slots lie: prefix, rest group and suffix lengths. An exact
    /// length is all prefix.
    pub(super) fn layout(&self) -> (usize, usize, usize) {
        match self.is_exact() {
            true => (self.slots.len(), 0, 0),
            false => (self.prefix().len(), self.rest as usize, self.suffix as usize),
        }
    }
}

/// What a keyed shape holds at a key it does not name: a key type and a
/// value type (`HashRef[Int]` is a rest of (Str, Int); a spread or a computed
/// key leaves one of (unknown, unknown)).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct KeyRest {
    pub key: Held,
    pub value: Held,
}

impl KeyRest {
    /// A rest nothing types: the key set is not all known.
    pub fn unknown() -> KeyRest {
        KeyRest { key: Held::new(InferredType::Unknown), value: Held::new(InferredType::Unknown) }
    }
}

/// What a shape holds at a key or an index. A slot on a cycle holds the
/// cycle as a recursion, and the one way to the value is [`Held::open`],
/// which reads it one level out: a reader cannot take a recursion for a
/// value of its own, because it is never handed one. [`Held::new`] is the
/// one way in, and holds a value that is a recursion read one level out as
/// that recursion, so a shape is spelled one way however it was reached.
///
/// A slot not proven present (`Hopefully`) carries the mark on the slot, not
/// in its term: the mark is a fact about the edge to the value, so a
/// recursion's shapes stay the same shapes whichever of their slots are
/// hoped for, and the graph that settles a recursion compares the mark as
/// part of each head. `new` takes the mark off a `Hopefully` value and
/// `open` puts it back.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "HeldWire", from = "HeldWire")]
pub struct Held {
    term: Box<InferredType>,
    hoped: bool,
}

/// [`Held`] on the wire: its term, a hoped-for one wrapped as `Hopefully`.
/// No term is ever `Hopefully` (`Held::new` takes the mark off), so the
/// spelling is unambiguous and a proven slot spends no byte on its mark.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct HeldWire(InferredType);

impl From<Held> for HeldWire {
    fn from(h: Held) -> HeldWire {
        HeldWire(match h.hoped {
            true => InferredType::Hopefully(h.term),
            false => *h.term,
        })
    }
}

impl From<HeldWire> for Held {
    fn from(w: HeldWire) -> Held {
        Held::from_wire(w.0)
    }
}

impl Held {
    /// A slot as its wire form spells it (`HeldWire`): a `Hopefully` term
    /// is the mark, anything else the term as it stands.
    pub(super) fn from_wire(t: InferredType) -> Held {
        match t {
            InferredType::Hopefully(term) => Held { term, hoped: true },
            t => Held::raw(t),
        }
    }
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.hoped {
            write!(f, "Hopefully(")?;
            self.term.fmt(f)?;
            write!(f, ")")
        } else {
            self.term.fmt(f)
        }
    }
}

impl From<InferredType> for Held {
    fn from(value: InferredType) -> Held {
        Held::new(value)
    }
}

impl Held {
    pub fn new(value: InferredType) -> Held {
        match value {
            InferredType::Hopefully(inner) => super::recursion::fold(*inner).hoped(true),
            InferredType::Open(known) if matches!(*known, InferredType::Hopefully(_)) => {
                let InferredType::Hopefully(inner) = *known else {
                    unreachable!("matched above")
                };
                super::recursion::fold(InferredType::Open(inner)).hoped(true)
            }
            value => super::recursion::fold(value),
        }
    }

    /// A slot over exactly `term`: for the walkers that carry a recursion
    /// as it is written.
    pub(super) fn raw(term: InferredType) -> Held {
        Held {
            term: Box::new(term),
            hoped: false,
        }
    }

    /// This slot, marked not proven present (or proven).
    pub fn hoped(mut self, hoped: bool) -> Held {
        self.hoped = hoped;
        self
    }

    /// Whether the slot is not proven present.
    pub fn is_hoped(&self) -> bool {
        self.hoped
    }

    /// What the slot holds as it is written, a recursion unopened and its
    /// mark off: for the walkers that carry one (rendering, the graph),
    /// never for a read.
    pub(super) fn term(&self) -> &InferredType {
        &self.term
    }

    /// The value the slot holds.
    pub fn open(&self) -> std::borrow::Cow<'_, InferredType> {
        let value = match &*self.term {
            InferredType::Rec(r) => std::borrow::Cow::Owned(r.open()),
            t => std::borrow::Cow::Borrowed(t),
        };
        match self.hoped {
            true => std::borrow::Cow::Owned(InferredType::hoped(value.into_owned())),
            false => value,
        }
    }

    /// [`Self::open`], owned.
    pub fn into_open(self) -> InferredType {
        let value = match *self.term {
            InferredType::Rec(r) => r.open(),
            t => t,
        };
        match self.hoped {
            true => InferredType::hoped(value),
            false => value,
        }
    }

    /// Change the value the slot holds in place.
    ///
    /// A write proves nothing present, so the mark stays: through the value
    /// alone it would not, as a slot that may only be missing opens as
    /// `Never`, which carries no mark.
    pub fn edit<R>(&mut self, f: impl FnOnce(&mut InferredType) -> R) -> R {
        self.map(|value| {
            let mut value = value.clone();
            let out = f(&mut value);
            (value, out)
        })
    }

    /// The slot holding what `f` makes of its value, the mark kept (see [`Self::edit`]).
    pub fn map<R>(&mut self, f: impl FnOnce(&InferredType) -> (InferredType, R)) -> R {
        let hoped = self.hoped;
        let (value, out) = f(&self.open());
        let new = Held::new(value);
        let hoped = hoped || new.hoped;
        *self = new.hoped(hoped);
        out
    }
}

impl<T> Shared<T> {
    pub fn new(v: Vec<T>) -> Self {
        Shared::of(std::sync::Arc::new(SharedList::fresh(v)))
    }

    fn of(list: std::sync::Arc<SharedList<T>>) -> Self {
        Shared(std::mem::ManuallyDrop::new(list))
    }

    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    /// The allocation's identity, what a walker memoizes by.
    pub fn addr(&self) -> usize {
        std::sync::Arc::as_ptr(&self.0) as usize
    }
}

impl<T: Clone> Shared<T> {
    /// This list as an escape leaves it, under `layout` (what besides the
    /// items the opening reads: a list's group bounds) and `order`. `open`
    /// answers the opened items, or `None` when opening changes nothing.
    /// Kept on the list ([`ListMemo`]), so every holder of the allocation
    /// opens to one allocation too.
    pub fn opened_once(&self, layout: u64, order: &dyn TypeOrder, open: impl FnOnce(&[T], &dyn TypeOrder) -> Option<Vec<T>>) -> Option<Shared<T>> {
        let kept = self.0.memo.get().and_then(|m| m.opened.get());
        if let Some(done) = kept.filter(|k| k.value.layout == layout && k.answers.iter().all(|a| a.holds_under(order))) {
            crate::util::ghost_stats::count("list_memo.opened.hit");
            return done.value.list.clone();
        }
        let log = OrderLog::new(order);
        let list = open(&self.0.items, &log).map(Shared::new);
        if let (None, Some(answers)) = (kept, log.answers()) {
            let _ = self.0.memo().opened.set(Kept { value: Opened { layout, list: list.clone() }, answers });
        }
        list
    }

    /// Any one of this list's items, as `join` makes it under `order`,
    /// kept on the list ([`ListMemo`]).
    pub fn joined_once(&self, order: &dyn TypeOrder, join: impl FnOnce(&[T], &dyn TypeOrder) -> Option<InferredType>) -> Option<InferredType> {
        let kept = self.0.memo.get().and_then(|m| m.joined.get());
        if let Some(done) = kept.filter(|k| k.answers.iter().all(|a| a.holds_under(order))) {
            crate::util::ghost_stats::count("list_memo.joined.hit");
            return done.value.clone();
        }
        let log = OrderLog::new(order);
        let joined = join(&self.0.items, &log);
        if let (None, Some(answers)) = (kept, log.answers()) {
            let _ = self.0.memo().joined.set(Kept { value: joined.clone(), answers });
        }
        joined
    }
}

/// The one order a shape's keys are held in. The order keys were written
/// in is no part of a shape, and two spellings of one shape are two values
/// to every comparison: a literal met alone would differ from the same
/// literal once a join had passed over it. An index sorts as the number it
/// is, so a list read as a map keeps its positions in order.
pub fn key_order(a: &str, b: &str) -> std::cmp::Ordering {
    fn index(k: &str) -> Option<u64> {
        (k == "0" || !k.starts_with('0')).then(|| k.parse().ok()).flatten()
    }
    match (index(a), index(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

impl SharedKeys {
    /// `keys`, each named once, in [`key_order`]; a proven key holding a
    /// value nothing names is a key nothing types, spelled the one way.
    pub fn in_order(mut keys: Vec<(String, Option<Held>)>) -> SharedKeys {
        crate::util::ghost_stats::count_by("shape.keys.in_order", keys.len() as u64);
        if !keys.is_sorted_by(|x, y| key_order(&x.0, &y.0).is_lt()) {
            crate::util::ghost_stats::count("shape.keys.reordered");
            keys.sort_by(|x, y| key_order(&x.0, &y.0));
        }
        for (_, v) in &mut keys {
            if v.as_ref().is_some_and(untyped) {
                *v = None;
            }
        }
        debug_assert!(keys.windows(2).all(|w| w[0].0 != w[1].0), "a key named twice");
        SharedKeys::new(keys)
    }

    /// Where `key` is, or where it goes.
    pub fn place(&self, key: &str) -> Result<usize, usize> {
        self.binary_search_by(|(k, _)| key_order(k, key))
    }

    /// `key` holding `value`, in place of what it held.
    pub fn put(&mut self, key: String, value: Option<Held>) {
        let value = value.filter(|v| !untyped(v));
        match self.place(&key) {
            Ok(i) => self.to_mut()[i].1 = value,
            Err(i) => self.to_mut().insert(i, (key, value)),
        }
    }

    fn is_in_order(&self) -> bool {
        self.windows(2).all(|w| key_order(&w[0].0, &w[1].0).is_lt())
    }
}

impl<T: Clone> Shared<T> {
    /// Copy-on-write access for the one mutation path (shape extension).
    /// Clones the list only when the allocation is shared.
    pub fn to_mut(&mut self) -> &mut Vec<T> {
        let list = std::sync::Arc::make_mut(&mut self.0);
        // What it holds is about to change: every fact found is void.
        *list.facts.get_mut() = 0;
        list.memo = std::sync::OnceLock::new();
        &mut list.items
    }
}

impl<T> std::ops::Deref for Shared<T> {
    type Target = [T];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> From<Vec<T>> for Shared<T> {
    fn from(v: Vec<T>) -> Self {
        Shared::new(v)
    }
}

impl<T> FromIterator<T> for Shared<T> {
    fn from_iter<I: IntoIterator<Item = T>>(i: I) -> Self {
        Shared::new(i.into_iter().collect())
    }
}

impl<'a, T> IntoIterator for &'a Shared<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// What the structural walks over shared lists remember within one
/// outermost walk, per thread: a comparison of two DAGs meets the same pair
/// of allocations once per path to it, and a write of one meets the same
/// allocation likewise. Each table lives from the outermost entry to its
/// exit (`Walk`), so an address in it is of an allocation the walk holds.
mod shared_walk {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet};

    #[derive(Default)]
    pub(super) struct Tables {
        depth: Cell<u32>,
        /// Pairs found equal.
        pub equal: RefCell<HashSet<(usize, usize), crate::model::witnesses::FixedState>>,
        /// Allocations written, by the number the wire form names them.
        pub written: RefCell<HashMap<usize, u32, crate::model::witnesses::FixedState>>,
        /// Allocations read back, by that number.
        pub read: RefCell<Vec<std::sync::Arc<dyn std::any::Any + Send + Sync>>>,
        /// Allocations printed.
        pub printed: RefCell<HashSet<usize, crate::model::witnesses::FixedState>>,
    }

    thread_local! {
        static EQ: Tables = Tables::default();
        static SER: Tables = Tables::default();
        static DE: Tables = Tables::default();
        static FMT: Tables = Tables::default();
    }

    #[derive(Clone, Copy)]
    pub(super) enum Kind {
        Eq,
        Ser,
        De,
        Fmt,
    }

    /// Run `f` inside the walk of `kind`, clearing its tables when the
    /// outermost one ends (an unwind included: a table outliving its walk
    /// would name freed allocations).
    pub(super) fn within<R>(kind: Kind, f: impl FnOnce(&Tables) -> R) -> R {
        let key = match kind {
            Kind::Eq => &EQ,
            Kind::Ser => &SER,
            Kind::De => &DE,
            Kind::Fmt => &FMT,
        };
        key.with(|t| {
            struct Leave<'a>(&'a Tables);
            impl Drop for Leave<'_> {
                fn drop(&mut self) {
                    let d = self.0.depth.get() - 1;
                    self.0.depth.set(d);
                    if d == 0 {
                        self.0.equal.borrow_mut().clear();
                        self.0.written.borrow_mut().clear();
                        self.0.read.borrow_mut().clear();
                        self.0.printed.borrow_mut().clear();
                    }
                }
            }
            t.depth.set(t.depth.get() + 1);
            let _leave = Leave(t);
            f(t)
        })
    }
}

/// Whether a list's parts can themselves be shared lists: only then can a
/// walk meet it more than once per path, and only then is it remembered.
pub trait HoldsShared {
    fn holds_shared(&self) -> bool;
}

impl HoldsShared for InferredType {
    fn holds_shared(&self) -> bool {
        !matches!(
            self,
            InferredType::ClassName(_)
                | InferredType::FirstParam { .. }
                | InferredType::HashRef
                | InferredType::ArrayRef
                | InferredType::CodeRef { .. }
                | InferredType::Regexp
                | InferredType::Numeric
                | InferredType::String
                | InferredType::Undef
                | InferredType::Bool
                | InferredType::Unknown
                | InferredType::Never
                | InferredType::RecVar(_)
                | InferredType::Pending { so_far: None, .. }
        )
    }
}

impl HoldsShared for Held {
    fn holds_shared(&self) -> bool {
        self.term.holds_shared()
    }
}

impl HoldsShared for (String, Option<Held>) {
    fn holds_shared(&self) -> bool {
        self.1.as_ref().is_some_and(HoldsShared::holds_shared)
    }
}

/// What a list's element says of mark `m` below it.
pub(crate) trait HoldsMark {
    fn holds_mark_below(&self, m: NodeMark) -> bool;
}

impl HoldsMark for InferredType {
    fn holds_mark_below(&self, m: NodeMark) -> bool {
        self.holds_mark(m)
    }
}

impl HoldsMark for Held {
    fn holds_mark_below(&self, m: NodeMark) -> bool {
        self.holds_mark(m)
    }
}

impl HoldsMark for (String, Option<Held>) {
    fn holds_mark_below(&self, m: NodeMark) -> bool {
        self.1.as_ref().is_some_and(|h| h.holds_mark(m))
    }
}

impl<T> Shared<T> {
    /// Whether any node below this list is of mark `m`, found once per
    /// allocation.
    pub(crate) fn holds_mark(&self, m: NodeMark) -> bool
    where
        T: HoldsMark,
    {
        self.0.fact(m, |items| items.iter().any(|t| t.holds_mark_below(m)))
    }
}

impl<T: HoldsShared> Shared<T> {
    fn nests(&self) -> bool {
        self.0.fact(NodeMark::Nests, |items| items.iter().any(HoldsShared::holds_shared))
    }
}

impl<T: Ord + HoldsShared> PartialOrd for Shared<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<T: Ord + HoldsShared> Ord for Shared<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        if std::sync::Arc::ptr_eq(&self.0, &other.0) {
            return std::cmp::Ordering::Equal;
        }
        if !self.nests() && !other.nests() {
            return self.0.cmp(&other.0);
        }
        let pair = (self.addr(), other.addr());
        shared_walk::within(shared_walk::Kind::Eq, |t| {
            if t.equal.borrow().contains(&pair) {
                return std::cmp::Ordering::Equal;
            }
            let ord = with_stack_headroom(|| self.0.cmp(&other.0));
            if ord.is_eq() {
                t.equal.borrow_mut().insert(pair);
            }
            ord
        })
    }
}

/// Consistent with `PartialEq`: by content, except that a list nesting
/// shared lists hashes only its length, since hashing through shared parts
/// would walk a shape once per path to it.
impl<T: std::hash::Hash + HoldsShared> std::hash::Hash for Shared<T> {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.0.len().hash(h);
        if !self.nests() {
            self.0.hash(h)
        }
    }
}

impl<T: PartialEq + HoldsShared> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        if std::sync::Arc::ptr_eq(&self.0, &other.0) {
            return true;
        }
        if self.0.len() != other.0.len() {
            return false;
        }
        if !self.nests() && !other.nests() {
            return self.0.items == other.0.items;
        }
        let pair = (self.addr(), other.addr());
        shared_walk::within(shared_walk::Kind::Eq, |t| {
            if t.equal.borrow().contains(&pair) {
                return true;
            }
            let eq = with_stack_headroom(|| self.0.items == other.0.items);
            if eq {
                t.equal.borrow_mut().insert(pair);
            }
            eq
        })
    }
}

impl<T: Eq + HoldsShared> Eq for Shared<T> {}

impl<T: std::fmt::Debug + HoldsShared> std::fmt::Debug for Shared<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.nests() {
            return self.0.fmt(f);
        }
        shared_walk::within(shared_walk::Kind::Fmt, |t| {
            if !t.printed.borrow_mut().insert(self.addr()) {
                return f.write_str("<shared>");
            }
            with_stack_headroom(|| self.0.fmt(f))
        })
    }
}

/// The wire form: a list in full the first time a value holds it, its
/// number after.
#[derive(Deserialize)]
enum SharedWire<T> {
    Def(Vec<T>),
    Ref(u32),
}

impl<T: Serialize + HoldsShared> Serialize for Shared<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        shared_walk::within(shared_walk::Kind::Ser, |t| {
            if let Some(n) = t.written.borrow().get(&self.addr()) {
                return s.serialize_newtype_variant("SharedWire", 1, "Ref", n);
            }
            let out = with_stack_headroom(|| s.serialize_newtype_variant("SharedWire", 0, "Def", &self.0.items))?;
            let mut written = t.written.borrow_mut();
            let n = written.len() as u32;
            written.insert(self.addr(), n);
            Ok(out)
        })
    }
}

impl<'de, T: serde::Deserialize<'de> + Send + Sync + 'static> serde::Deserialize<'de> for Shared<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        shared_walk::within(shared_walk::Kind::De, |t| match with_stack_headroom(|| SharedWire::<T>::deserialize(d))? {
            SharedWire::Def(v) => {
                let arc = std::sync::Arc::new(SharedList::fresh(v));
                t.read.borrow_mut().push(arc.clone());
                Ok(Shared::of(arc))
            }
            SharedWire::Ref(n) => t
                .read
                .borrow()
                .get(n as usize)
                .and_then(|a| a.clone().downcast::<SharedList<T>>().ok())
                .map(Shared::of)
                .ok_or_else(|| serde::de::Error::custom("a shared list referred to before it was written")),
        })
    }
}

/// One plugin-owned fact on a [`InferredType::Branded`] value. `ns` is the
/// owning plugin's id, so two plugins' keys never collide; `value` is the
/// literal the plugin parsed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Mark {
    pub ns: String,
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub scope: MarkScope,
}

/// What a [`Mark`] describes, which decides whether it survives a
/// construction (`ReturnExpr::New`, `Callee::Construct`): a new value of a
/// branded class keeps the class's marks and none of the old value's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MarkScope {
    /// This value (a route's controller default, an app instance).
    #[default]
    Value,
    /// The class the value is an instance of.
    Class,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum InferredType {
    /// `$p = Point->new(...)` — variable is an instance of ClassName.
    ClassName(String),
    /// `my ($self) = @_` in `package Foo` — first param is the class.
    FirstParam { package: String },
    /// `$x = {}` or `$x = { ... }` — unblessed hash reference.
    HashRef,
    /// `$x = []` or `$x = [ ... ]` — unblessed array reference.
    ArrayRef,
    /// `$x = sub { ... }` — code reference. `return_edge` is a
    /// witness-bag attachment whose type IS the callable's return
    /// when invoked. Two shapes populate it:
    ///
    ///   - Anonymous-sub literals (`sub { ... }`) → the anon sub's
    ///     `Symbol(sub_id)`, whose return arms the bag folds like any
    ///     named sub's.
    ///   - Named-sub references (`\&foo`, `\&Foo::bar`) →
    ///     `Member { package, name }`. Same attachment the
    ///     bag's existing edge-chase uses for method dispatch —
    ///     resolves in-file via the named-sub's Symbol witnesses
    ///     AND cross-file via `module_index` (the bag transparently
    ///     recurses into the cached module's bag).
    ///
    /// Survives variable rebinding because chain typing propagates
    /// the whole `InferredType` through `my $sub = ...` via the
    /// bag's TC machinery — so `helper(name => sub {...})` and
    /// `my $cb = \&foo; helper(name => $cb)` both reach the same
    /// attachment-driven resolution.
    ///
    /// `None` for opaque sources (params typed `CodeRef`, deref-
    /// shape narrowing, `Rep::Code` observations) where no body or
    /// named target is reachable from the syntax alone.
    CodeRef { return_edge: Option<crate::model::witnesses::WitnessAttachment> },
    /// `$x = qr/.../` — compiled regular expression.
    Regexp,
    /// Used in numeric context (`+`, `-`, `==`, etc.).
    Numeric,
    /// Used in string context (`.`, `eq`, `=~`, etc.).
    String,
    /// Parametric type — a sealed enum where each variant carries
    /// its own data shape (concrete flavors) or wraps an operand
    /// for type-level projections. Per-axis methods on
    /// `ParametricType` (`class_name`, `column_row`) carry per-flavor policy. **Match
    /// invariant: never `_ => …`** — compiler exhaustiveness is
    /// the safety net for the future `Plugin` escape hatch variant.
    /// See `docs/adr/parametric-types.md`.
    Parametric(ParametricType),
    /// Positional container — `my @arr = (...)`, `[1, 'x']`, a call's
    /// passed arguments: a prefix, a rest group and a suffix ([`Seq`]).
    ///
    /// Placed at the END of the enum so bincode-serialized cache
    /// blobs keep their existing variant indices stable. Inserting
    /// new variants in the middle would shift every subsequent
    /// variant's wire-format index and silently misread old blobs.
    Sequence(Seq),
    /// A Type::Tiny / Types::Standard constraint *object* —
    /// `InstanceOf['Foo']`, `ArrayRef[Int]`, … — carrying the type it
    /// constrains values to. The constraint is a value in its own right:
    /// method dispatch on it routes to `Type::Tiny` (deferred), NOT the
    /// inner type. Its one job here is projection: an `isa => <constraint>`
    /// gives its accessor the *constrained* (inner) type via
    /// `constrained_inner()`.
    ///
    /// The inner is OPTIONAL because a name can be known to be a
    /// constraint while its inner is not expressible: `Object`, `Any` and
    /// `Defined` are registered Type::Tiny / Moose types that no
    /// `InferredType` describes, and a bare `InstanceOf` carries no class
    /// yet. Those are constraints with an unknown inner — distinct from a
    /// name the vocabulary does not recognise at all, which is not a
    /// constraint and types as nothing. Collapsing the two is what makes a
    /// registered type look like a user class.
    ///
    /// See `docs/adr/type-constraints.md`. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    TypeConstraintOf(Option<Box<InferredType>>),
    /// A value carrying plugin-owned **marks**: facts a plugin minted on
    /// it (a Mojo route's inherited controller) that ride the value
    /// through assignment, chaining and receiver-returning calls. `base`
    /// is what the value IS — dispatch, hover and completion project
    /// through it — and `marks` are opaque to core, which only carries,
    /// overlays and joins them (`docs/adr/brands.md`). Built through
    /// [`InferredType::branded`], so `marks` is never empty and `base` is
    /// never itself branded. Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    Branded {
        base: Box<InferredType>,
        marks: Vec<Mark>,
    },
    /// `{ host => 'x', port => 5432 }` — a hash literal with literal
    /// keys, each carrying its value's type when inferable (`None` =
    /// key present, value type unknown). `rest` types the keys it does not
    /// name: a spread (`%$other`) or a dynamic key leaves a rest nothing
    /// types, so an unknown key is not a claimable miss. `->{key}` narrows via
    /// [`InferredType::key_value_type`]; nesting recurses naturally
    /// (the value's own `HashWithKeys` rides in the box). Kept at the
    /// END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    HashWithKeys {
        keys: SharedKeys,
        rest: Option<KeyRest>,
        form: ListForm,
    },
    /// `Optional(Box<T>)` — value-or-undef (Type::Tiny `Maybe[T]` /
    /// `Optional[T]`). Produced when an arm/branch fold sees `{T, undef}`:
    /// the join of a concrete arm with an undef arm. `defined $x` /
    /// `blessed $x` narrowing strips it back to `T`. NOT a class itself —
    /// `class_name()` returns `None` (an optional is not *definitely* an
    /// instance), so it cannot dispatch until narrowed. See
    /// `docs/adr/optional-types.md`. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    Optional(Box<InferredType>),
    /// The bottom element — a value proven `undef`. Produced only by
    /// flow narrowing: the negative side of a `defined`/`blessed` guard
    /// (`if (defined $x) {} else { ... }`, `return if defined $x`). NOT a
    /// class (`class_name()` → `None`), so a method call on it stays
    /// unresolved (a value-known-undef can't dispatch). Never produced by
    /// the return-arm join (that signals undef via a source tag, not a
    /// type — `docs/adr/optional-types.md`). Kept at the END for
    /// bincode variant-index stability (bump `EXTRACT_VERSION`).
    Undef,
    /// A boolean-valued expression — a comparison (`$a == $b`, `$x eq $y`),
    /// a logical negation (`!$x`, `!!$x`, `not $x`), a truth-test builtin
    /// (`defined`, `exists`), a Moo/Moose `isa => 'Bool'` accessor, or a
    /// C++ `bool` declaration / `true`/`false` literal / relational-or-
    /// logical operator. NOT a class (`class_name()` → `None`).
    ///
    /// Perl has no distinct boolean value — truth is `1` / `''`, so Bool
    /// is a *sub-lattice of Numeric*: it prints and dispatches like a
    /// number, and a return-arm fold that sees `{Bool, Numeric}` joins to
    /// `Numeric` (`Subsumption::BoolIntoNumeric`) rather than degrading to
    /// Unknown. The variant lets the analyzer *say* "this is a truth
    /// value" where it knows one — hover, inlay hints, future
    /// boolean-context diagnostics — without lying that it's a general
    /// number. Kept at the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    Bool,
    /// A value flowed here that the walker could not name: the RHS of a
    /// reassignment nothing types. It is a real answer, not an absence —
    /// latest-wins lets it retire the belief the write replaced, and the
    /// scope walk stops on it instead of falling through to a shadowed
    /// namesake. Consumers read it as "no information".
    Unknown,
    /// The string `ref`/`reftype`/`blessed` returns: it names what its
    /// operand held at `site`. Asked of a variable (`subject`), comparing
    /// it to a literal is a guard on that variable
    /// (`docs/adr/flow-narrowing.md`). `of` is the operand's value, for a
    /// function whose string can name a class; the registry lowers it into
    /// `names`, the class the string spells, and a class name meets its
    /// class in the join (`Subsumption::ClassNameIsClass`). A `String` to
    /// every other consumer; it means nothing outside the sub that computed
    /// it, so the Surface sees `String`. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    RefTagOf {
        subject: Option<String>,
        site: Span,
        via: RefTagFn,
        of: Option<crate::model::witnesses::WitnessAttachment>,
        /// The class the string spells, as a class value: its class marks
        /// ride along, so `(ref $self)->new` builds on the class the call
        /// was made on, `Self` included.
        names: Option<Box<InferredType>>,
    },
    /// `A|B`: a value that is one of several types the join could not
    /// put a single type above. Built only by [`join`], so the arms are
    /// canonical: two or more, sorted, deduped, none a union, an
    /// `Optional`, `Undef` or `Unknown` (a maybe-undef union is
    /// `Optional(Union)`), no class beside one of its ancestors, and at
    /// most [`UNION_WIDTH_CAP`]. NOT a class (`class_name()` → `None`):
    /// a union is not definitely any one class. Kept at the END for
    /// bincode variant-index stability (bump `EXTRACT_VERSION`).
    Union(UnionArms),
    /// The type of an expression that does not complete: `die`, `return`,
    /// a call whose callee never comes back. The identity of [`join`], so an
    /// arm that leaves drops out of every value fold. A registry projection
    /// of the effect lane, never stored (`docs/adr/cfg-tier.md` §Effects):
    /// a callable whose every arm is `Never` yields no value and answers
    /// nothing. Distinct from `None`, which is no evidence.
    Never,
    /// `X | …`: a value that is at least one of the inner's arms on some
    /// path, and on another path something nothing could name. Built only by
    /// [`join`] where an `Unknown` arm meets a typed one, so the inner is
    /// never `Open`, `Unknown` or `Never`. A known arm is a real possibility
    /// (completion, navigation and a per-arm diagnostic may read it); the
    /// `…` forbids every claim about the WHOLE value — not a class, not
    /// provably undef, never a decided misfit (`docs/adr/union-types.md`
    /// §Open unions). Kept at the END for bincode variant-index stability.
    Open(Box<InferredType>),
    /// A value that holds itself (a parser node holding the node below it,
    /// a list's tail): the shapes of its cycle, read from one of them. Only
    /// ever what a [`Held`] holds, so nothing reads one without opening it,
    /// and built only by the settlement in `recursion`, so equal recursions
    /// are equal values. `docs/adr/structural-shapes.md`. Kept at the END
    /// for bincode variant-index stability.
    Rec(Recursion),
    /// Inside a [`Recursion`]'s shape, the slot that holds another shape of
    /// the same recursion.
    RecVar(DefIndex),
    /// The value of a fixpoint pass the registry is still solving, by the
    /// pass's name: `so_far` is the pass's answer up to now, which a read
    /// into it reads (`so_far`), and a slot holds it by the name alone. The
    /// pass closes over every hold when it ends, so no answer that leaves a
    /// query has one.
    ///
    /// With a `part`, the part of the pass's value those reads take from
    /// it (`recursion::Read`): what a reader copied out of the answer so
    /// far, which is that part of the final answer. A slot holds a part
    /// with its copy, since the copy is all a later read of the slot has.
    Pending {
        pass: u32,
        so_far: Option<Box<InferredType>>,
        part: Vec<super::recursion::Read>,
    },
    /// A slot not proven present: an index into a list's rest, a key only
    /// some of a join's arms name. It dispatches, completes and hovers as
    /// the inner (`class_name`, `receiver_arms`), a `defined` guard strips it
    /// (`defined_part`), and only the opt-in `unchecked-index` /
    /// `unchecked-key` lints read the mark. Absence is a fact beside the
    /// value, so the mark sits outermost over any inner, `Open`, `Optional`
    /// and `Unknown` included, and no join takes it off ([`InferredType::hoped`];
    /// `docs/adr/order-free-solver.md` §The lattice). The inner is never
    /// `Never` or another `Hopefully`
    /// (`docs/adr/sequence-types.md` §Proven and hoped-for slots). Kept at
    /// the END for bincode variant-index stability.
    Hopefully(Box<InferredType>),
    /// The right side of a slot write, typed only when a read opens the
    /// slot (`docs/adr/lazy-right-sides.md`): the write's expression under
    /// the binders of the query that laid it. Never leaves the registry:
    /// every answer it hands out is forced (`ReducerRegistry::query`). Kept
    /// at the END for bincode variant-index stability.
    Lazy(Box<crate::model::witnesses::LazyRhs>),
}

/// Which builtin minted a [`InferredType::RefTagOf`] — what its string can
/// say: `ref` a reftype token or a class, `reftype` only a token, `blessed`
/// only a class.
#[derive(Debug, Clone, Copy, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RefTagFn {
    Ref,
    RefType,
    Blessed,
}

impl RefTagFn {
    /// Can the string name a class? `reftype`'s never does.
    pub fn can_name_a_class(self) -> bool {
        match self {
            RefTagFn::Ref | RefTagFn::Blessed => true,
            RefTagFn::RefType => false,
        }
    }
}

/// The arms of an [`InferredType::Union`]. The field is private so the
/// canonical form is the constructor's job, not every caller's: the one
/// way in is [`join`].
#[derive(Debug, Clone, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnionArms(pub(super) Vec<InferredType>);

impl std::ops::Deref for UnionArms {
    type Target = [InferredType];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl UnionArms {
    /// Rewrite every arm and re-join, so a rewrite that makes two arms
    /// equal still yields a canonical type.
    pub fn map(&self, f: impl FnMut(&InferredType) -> InferredType) -> InferredType {
        let arms: Vec<InferredType> = self.0.iter().map(f).collect();
        join_all(&arms, &Unordered).unwrap_or(InferredType::Unknown)
    }

    /// Every arm, mutably, for rewrites that keep each arm's identity
    /// (span remaps, attachment rewrites).
    pub fn arms_mut(&mut self) -> impl Iterator<Item = &mut InferredType> {
        self.0.iter_mut()
    }
}

/// Concrete parametric flavors + type-level operators. Each
/// concrete flavor carries the data its semantics need; operators
/// (`RowOf`) wrap a sub-`InferredType` and project via the
/// value-side accessors (`class_name` / `column_row`), or in
/// symbol-declarative form via `ReturnExprReducer`'s `Operator(RowOf)`
/// arm.
///
/// **Match invariant: never `_ => …` arms.** Every consumer
/// explicitly handles every variant. The compiler enforces this
/// when the (deferred) `Plugin` escape hatch lands.
#[derive(Debug, Clone, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ParametricType {
    /// DBIC `$schema->resultset('Foo')` shape. `base` is the
    /// resolved resultset class (default
    /// `DBIx::Class::ResultSet`, or a discovered custom resultset
    /// class — see `goto_def_offers_custom_resultset_method` red-
    /// pin). `row` is the row class (where `add_columns`
    /// synthesizes its column accessors). Two distinct fields
    /// because the value carries dual identity:
    ///   - method dispatch goes through `base`
    ///   - hash-key arg owner / direct hash-key access go through `row`
    ///
    /// Pinned by internal-shape tests so a refactor to a single-class
    /// encoding can't silently merge the two dimensions.
    ///
    /// The row-of projection (`find`/`first`/… → the row class) lives on
    /// the deferred side as `ReturnExpr::Operator(RowOf)`, which
    /// `eval_return_expr` projects eagerly to `ClassName(row)` — there is
    /// no value-side `RowOf` variant.
    ResultSet { base: String, row: RowSource },

    /// A template/generic instance — `Box<Widget> b;` peeled from its
    /// declared-type spelling. `base` is the unqualified template name
    /// (`Box`) — the dispatch axis, so member gd / completion / refs
    /// resolve through the SAME `Member`/ancestor machinery a
    /// plain class uses. `args` ride along un-consumed (each is a
    /// `ClassName(canonical spelling)` leaf or a nested `Instance`):
    /// they are the substitution witness instantiation-aware typing
    /// consumes; nothing here interprets them. `exact_spelling()`
    /// reconstructs the canonical full spelling (`Box<Widget>`) —
    /// presentation, and the per-spec dispatch key when a
    /// specialization class by that exact spelling exists.
    ///
    /// Kept AFTER `ResultSet` for bincode variant-index stability
    /// (bump `EXTRACT_VERSION`).
    Instance { base: String, args: Vec<InferredType> },

    /// A row of a DBIC source named by its MONIKER (`Artist` in
    /// `$schema->resultset('Artist')->first`), not yet a class: which
    /// result class registers the moniker is an index question, answered
    /// by `dispatch_ladder_of`'s `Row` arm. `schema` is the schema class the
    /// `resultset` receiver was, when its type named one — it scopes the
    /// moniker to that schema's sources.
    Row { moniker: String, schema: Option<String> },
}

/// What a `resultset(...)` argument names, decided where it is read: a
/// package name (qualified, or a package the file declares) is the row
/// CLASS; anything else is a source MONIKER the schema registered.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RowSource {
    Class(String),
    Moniker { moniker: String, schema: Option<String> },
}

impl RowSource {
    /// The type a row of this source is: the class itself, or a `Row`
    /// that resolves its moniker at dispatch.
    pub fn row_type(&self) -> InferredType {
        match self {
            RowSource::Class(c) => InferredType::ClassName(c.clone()),
            RowSource::Moniker { moniker, schema } => InferredType::Parametric(ParametricType::Row {
                moniker: moniker.clone(),
                schema: schema.clone(),
            }),
        }
    }

    /// The row class when the source names one; a moniker names none
    /// until the index resolves it.
    pub fn class(&self) -> Option<&str> {
        match self {
            RowSource::Class(c) => Some(c.as_str()),
            RowSource::Moniker { .. } => None,
        }
    }

}

/// The source as written: a label shows the moniker the code spelled.
impl std::fmt::Display for RowSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RowSource::Class(c) => f.write_str(c),
            RowSource::Moniker { moniker, .. } => f.write_str(moniker),
        }
    }
}

impl ParametricType {
    /// Class to consult for method dispatch on this value.
    /// `$rs->all` resolves against `class_name()`'s answer.
    pub fn class_name(&self) -> Option<&str> {
        match self {
            ParametricType::ResultSet { base, .. } => Some(base.as_str()),
            ParametricType::Instance { base, .. } => Some(base.as_str()),
            // A moniker is a class only once the index says which.
            ParametricType::Row { .. } => None,
        }
    }

    /// The row whose columns key this value's verb arguments
    /// (`$rs->search({ col => … })`): a ResultSet's. Which verbs take
    /// column keys is the plugin's (`column_keyed_verbs()`); which class
    /// the row is, the index's (`FileAnalysis::key_class_of`).
    pub fn column_row(&self) -> Option<&RowSource> {
        match self {
            ParametricType::ResultSet { row, .. } => Some(row),
            ParametricType::Instance { .. } | ParametricType::Row { .. } => None,
        }
    }

    /// What `method` returns on a value of this flavor, when the flavor
    /// itself says: a ResultSet's row-taking verbs answer its row. Read at
    /// the call with the receiver's full type, after the receiver's class
    /// declared nothing, so a file needs no `resultset('X')` of its own for
    /// `$rs->first` to type, and a subclass's own `find` still answers first.
    pub fn method_returns(&self, method: &str) -> Option<InferredType> {
        match self {
            ParametricType::ResultSet { row, .. } => matches!(
                method,
                "find" | "first" | "single" | "next" | "create" | "find_or_new" | "find_or_create"
                    | "update_or_create" | "new_result"
            )
            .then(|| row.row_type()),
            // Members come from the base class's own defs; return
            // projection (arg substitution) is instantiation-aware
            // typing's job, not a declaration table.
            ParametricType::Instance { .. } | ParametricType::Row { .. } => None,
        }
    }

    /// The canonical full spelling of a template `Instance`
    /// (`Box<Widget>`, `formatter<int, char>`) — `None` for every other
    /// flavor. Two consumers: presentation (hover shows the args even
    /// though dispatch uses the base), and the per-spec dispatch key —
    /// when a specialization class by this exact spelling exists
    /// (`template<> struct formatter<int>` minted `formatter<int>`),
    /// member resolution keys there instead of the base primary
    /// (`FileAnalysis::dispatch_class_of`). Canonical by construction:
    /// args were canonicalized at peel time and joined `", "`, matching
    /// `canonical_template_spelling`'s output for the source text.
    pub fn exact_spelling(&self) -> Option<String> {
        match self {
            ParametricType::ResultSet { .. } | ParametricType::Row { .. } => None,
            ParametricType::Instance { base, args } => {
                let parts: Vec<String> = args
                    .iter()
                    .map(|a| match a {
                        // A leaf arg IS its carried spelling.
                        InferredType::ClassName(n) => n.clone(),
                        // A nested instance reconstructs recursively;
                        // anything else (never minted by the peel, but
                        // reachable if a future pass substitutes) renders
                        // through the shared formatter.
                        InferredType::Parametric(p) => p
                            .exact_spelling()
                            .unwrap_or_else(|| format_parametric_type(p)),
                        other => format_inferred_type(other),
                    })
                    .collect();
                Some(format!("{}<{}>", base, parts.join(", ")))
            }
        }
    }

    /// Structurally peel a `Base<Args>` type spelling into
    /// `Instance { base, args }` — the ONE peel every consumer routes
    /// through (cpp `annot_type`, the `TypeName` alias-chase terminal).
    /// `None` when the text isn't a well-formed template spelling
    /// (no `<…>`, unbalanced brackets, non-identifier base) — callers
    /// fall through to their existing non-template handling.
    ///
    /// The base keeps its LAST `::` segment (matching how `annot_type`
    /// keys classes unqualified); arg spellings are carried VERBATIM
    /// (namespace-qualified, uninterpreted — `int` stays
    /// `ClassName("int")`, not `Numeric`) so the exact-spelling dispatch
    /// key reconstructs and substitution stays a later pass's decision.
    /// Whitespace canonicalizes per `canonical_template_spelling`; a
    /// template-shaped arg recurses into its own `Instance`.
    pub fn instance_from_spelling(text: &str) -> Option<ParametricType> {
        let t = text.trim();
        let lt = t.find('<')?;
        if !t.ends_with('>') || t.len() < lt + 2 {
            return None;
        }
        let base_full = t[..lt].trim_end();
        let ident_ok = !base_full.is_empty()
            && base_full.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
            && base_full.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':');
        if !ident_ok {
            return None;
        }
        let inner = &t[lt + 1..t.len() - 1];
        // Split on top-level commas only — nested `<…>` / `(…)` / `[…]`
        // keep their commas.
        let mut raw_args: Vec<&str> = Vec::new();
        let mut depth = 0i32;
        let mut start = 0usize;
        for (i, c) in inner.char_indices() {
            match c {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => {
                    depth -= 1;
                    if depth < 0 {
                        return None;
                    }
                }
                ',' if depth == 0 => {
                    raw_args.push(&inner[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        if depth != 0 {
            return None;
        }
        raw_args.push(&inner[start..]);
        let base = base_full.rsplit("::").next().unwrap_or(base_full).to_string();
        let mut args = Vec::with_capacity(raw_args.len());
        for raw in raw_args {
            let spelling = canonical_template_spelling(raw.trim());
            if spelling.is_empty() {
                return None;
            }
            args.push(match ParametricType::instance_from_spelling(&spelling) {
                Some(p) => InferredType::Parametric(p),
                None => InferredType::ClassName(spelling),
            });
        }
        Some(ParametricType::Instance { base, args })
    }
}

/// The ONE whitespace-canonical form for a C++ template spelling — the
/// identity key a specialization/instantiation is filed under
/// (`formatter<int, char>`), however the source spaced or wrapped it. Rules:
/// every whitespace RUN collapses; a space survives only between two word
/// characters (`[A-Za-z0-9_]`), where it is lexically load-bearing
/// (`unsigned long`); a comma is followed by exactly one space when more
/// text follows. Ordinary identifiers (no whitespace, no comma) pass
/// through unchanged. Lives in the Model layer so the `Instance` peel and
/// the Build-layer pack `shape_name` share one rule.
pub fn canonical_template_spelling(raw: &str) -> String {
    if !raw.contains(|c: char| c.is_whitespace() || c == ',') {
        return raw.to_string();
    }
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            let prev_word = out.chars().next_back().is_some_and(is_word);
            let next_word = chars.peek().copied().is_some_and(is_word);
            if prev_word && next_word {
                out.push(' ');
            }
        } else if c == ',' {
            out.push(',');
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            if chars.peek().is_some() {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Substitute a class's template parameters with a receiver instance's
/// type arguments, structurally: a `ClassName` leaf naming `params[i]`
/// becomes `args[i]`; a nested `Instance` recurses so a param one hop
/// under a template spelling (`vector<T>`) substitutes; everything else
/// passes through. The value-side twin of `ParametricOp::ParamOf` —
/// fields substitute here at query time, methods through the reducer.
pub fn substitute_type_params(
    ty: &InferredType,
    params: &[String],
    args: &[InferredType],
) -> InferredType {
    match ty {
        InferredType::ClassName(n) => {
            if let Some(a) = params.iter().position(|p| p == n).and_then(|i| args.get(i)) {
                return a.clone();
            }
            ty.clone()
        }
        InferredType::Parametric(p) => match p {
            // A ResultSet's row/base are Perl package names — no C++
            // template params can occur inside them.
            ParametricType::ResultSet { .. } | ParametricType::Row { .. } => ty.clone(),
            ParametricType::Instance { base, args: inner } => {
                InferredType::Parametric(ParametricType::Instance {
                    base: base.clone(),
                    args: inner
                        .iter()
                        .map(|a| substitute_type_params(a, params, args))
                        .collect(),
                })
            }
        },
        other => other.clone(),
    }
}

/// Structural match of a concrete template instance against a partial
/// specialization's PATTERN (`formatter<vector<int>>` vs the spec
/// `formatter<vector<T>>`, `params = ["T"]`). On success returns the
/// bindings in PARAM ORDER (`T → int`) — the receiver args a member query
/// on the spec's class substitutes — plus a specificity score (count of
/// literal structure the pattern pinned; more literal = more specific,
/// the tie-break when several partial patterns match). `None` when the
/// shapes differ or a param stays unbound / binds inconsistently.
///
/// A general walk, never per-name: a pattern leaf that IS a param binds
/// the whole concrete arg; a leaf with one param embedded at a word
/// boundary (`T*`, `const T`) binds the middle against the literal
/// prefix/suffix; nested instances recurse. Template-template patterns
/// (a param in base position) are out of scope — parked with the
/// deduction rungs.
pub fn match_template_pattern(
    pattern: &ParametricType,
    params: &[String],
    concrete: &ParametricType,
) -> Option<(Vec<InferredType>, u32)> {
    let (
        ParametricType::Instance { base: pb, args: pa },
        ParametricType::Instance { base: cb, args: ca },
    ) = (pattern, concrete)
    else {
        return None;
    };
    if pb != cb || pa.len() != ca.len() {
        return None;
    }
    let mut bound: Vec<Option<InferredType>> = vec![None; params.len()];
    let mut score = 1u32; // the base literal itself
    for (p, c) in pa.iter().zip(ca.iter()) {
        match_pattern_arg(p, c, params, &mut bound, &mut score)?;
    }
    let bindings: Option<Vec<InferredType>> = bound.into_iter().collect();
    bindings.map(|b| (b, score))
}

/// One pattern-arg vs concrete-arg step of `match_template_pattern`.
/// `Some(())` = matched (bindings/score updated); `None` = mismatch.
fn match_pattern_arg(
    pattern: &InferredType,
    concrete: &InferredType,
    params: &[String],
    bound: &mut [Option<InferredType>],
    score: &mut u32,
) -> Option<()> {
    let bind = |i: usize, val: InferredType, bound: &mut [Option<InferredType>]| -> Option<()> {
        match &bound[i] {
            Some(prev) if *prev != val => None, // inconsistent re-binding
            _ => {
                bound[i] = Some(val);
                Some(())
            }
        }
    };
    match pattern {
        InferredType::ClassName(p) => {
            // The leaf IS a param → binds the whole concrete arg.
            if let Some(i) = params.iter().position(|q| q == p) {
                return bind(i, concrete.clone(), bound);
            }
            // One param embedded at a word boundary (`T*`, `const T&`):
            // the literal prefix/suffix anchors, the middle binds.
            let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            for (i, q) in params.iter().enumerate() {
                let Some(pos) = p.match_indices(q.as_str()).find_map(|(pos, _)| {
                    let before_ok =
                        pos == 0 || !p[..pos].chars().next_back().is_some_and(is_word);
                    let after_ok = p[pos + q.len()..].chars().next().is_none_or(|c| !is_word(c));
                    (before_ok && after_ok).then_some(pos)
                }) else {
                    continue;
                };
                let (prefix, suffix) = (&p[..pos], &p[pos + q.len()..]);
                let InferredType::ClassName(cs) = concrete else { return None };
                let mid = cs.strip_prefix(prefix)?.strip_suffix(suffix)?;
                if mid.is_empty() {
                    return None;
                }
                *score += 1; // the literal structure around the hole
                return bind(i, InferredType::ClassName(mid.to_string()), bound);
            }
            // Pure literal: spellings must agree.
            let InferredType::ClassName(cs) = concrete else { return None };
            (cs == p).then(|| *score += 1)
        }
        InferredType::Parametric(pp) => {
            // Recurse with the SAME binding table: an inner pattern
            // (`vector<T>`) shares the spec's params.
            let InferredType::Parametric(cp) = concrete else { return None };
            let (
                ParametricType::Instance { base: pb, args: pa },
                ParametricType::Instance { base: cb, args: ca },
            ) = (pp, cp)
            else {
                return None;
            };
            if pb != cb || pa.len() != ca.len() {
                return None;
            }
            *score += 1; // the nested base literal
            for (p, c) in pa.iter().zip(ca.iter()) {
                match_pattern_arg(p, c, params, bound, score)?;
            }
            Some(())
        }
        // Peel-minted patterns only carry ClassName / Instance leaves.
        _ => None,
    }
}

/// The callable a code value holds: a declaration in this file, or a
/// named callable by its package and name (`\\&f`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldCallable<'t> {
    Symbol(SymbolId),
    Named { package: &'t str, name: &'t str },
}

/// How many values a value gives where a list is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListValues {
    Exactly(u32),
    /// Some even number: a hash's pairs.
    Even,
    /// Any number.
    Any,
}

/// How many values a list entry's syntax gives where a list is read
/// (`(f(), $x)`), minted where the entry is written. It decides only an
/// entry nothing types: a typed entry gives what its value gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryGives {
    /// Exactly one value: a scalar, an element or key read, a literal, an
    /// operator that makes one value.
    One,
    /// A list whose length only the entry's value says: a call, an array
    /// or hash, a dereference, a slice.
    List,
}

impl InferredType {
    /// The callable a code value holds, where its value names one.
    pub fn held_callable(&self) -> Option<HeldCallable<'_>> {
        use crate::model::witnesses::{MemberAspect, WitnessAttachment};
        match self {
            InferredType::CodeRef { return_edge: Some(WitnessAttachment::Symbol(sid)) } => Some(HeldCallable::Symbol(*sid)),
            InferredType::CodeRef {
                return_edge: Some(WitnessAttachment::Member { owner, name, aspect: MemberAspect::Returns, .. }),
            } => Some(HeldCallable::Named { package: owner, name }),
            _ => None,
        }
    }
}

impl InferredType {
    /// Rewrite every class name the type carries through `f`, recursing
    /// into the shapes that nest one (sequence elements, optionals, keyed
    /// values, parametric bases and arguments). The extractor's identity
    /// pass maps a written spelling to the FQN it names with this, so a
    /// class name never reaches the bag unresolved whatever shape wraps it.
    pub fn map_class_names(self, f: &mut dyn FnMut(&str) -> String) -> Self {
        use InferredType::*;
        let mapped = self.rewrite(&mut |_| None, &mut |t| match t {
            ClassName(c) => Some(ClassName(f(c))),
            FirstParam { package } => Some(FirstParam { package: f(package) }),
            Parametric(ParametricType::ResultSet { base, row }) => Some(Parametric(ParametricType::ResultSet {
                base: f(base),
                row: match row {
                    RowSource::Class(c) => RowSource::Class(f(c)),
                    RowSource::Moniker { moniker, schema } => {
                        RowSource::Moniker { moniker: moniker.clone(), schema: schema.as_deref().map(&mut *f) }
                    }
                },
            })),
            Parametric(ParametricType::Row { moniker, schema }) => {
                Some(Parametric(ParametricType::Row { moniker: moniker.clone(), schema: schema.as_deref().map(&mut *f) }))
            }
            Parametric(ParametricType::Instance { base, args }) => {
                Some(Parametric(ParametricType::Instance { base: f(base), args: args.clone() }))
            }
            _ => None,
        });
        mapped.unwrap_or(self)
    }

    /// Every class name the type carries, in the shapes `map_class_names`
    /// rewrites.
    pub fn for_each_class_name(&self, f: &mut dyn FnMut(&str)) {
        use InferredType::*;
        self.any_node(&mut |t| {
            match t {
                ClassName(c) => f(c),
                FirstParam { package } => f(package),
                Parametric(ParametricType::ResultSet { base, row }) => {
                    f(base);
                    match row {
                        RowSource::Class(c) => f(c),
                        RowSource::Moniker { schema, .. } => schema.iter().for_each(|s| f(s)),
                    }
                }
                Parametric(ParametricType::Row { schema, .. }) => schema.iter().for_each(|s| f(s)),
                Parametric(ParametricType::Instance { base, .. }) => f(base),
                _ => {}
            }
            false
        });
    }

    /// Extract the class name if this is an object type
    /// (ClassName, FirstParam, or Parametric — the latter
    /// delegates to the flavor's `class_name()`). For the row
    /// class a value's keys belong to, see `FileAnalysis::key_class_of`.
    pub fn class_name(&self) -> Option<&str> {
        match self {
            InferredType::ClassName(name) => Some(name.as_str()),
            InferredType::FirstParam { package } => Some(package.as_str()),
            InferredType::Parametric(p) => p.class_name(),
            InferredType::Branded { base, .. } => base.class_name(),
            InferredType::Hopefully(inner) => inner.class_name(),
            _ => None,
        }
    }

    /// The values a RECEIVER may be: the arms of its defined part (a
    /// union's arms, else the defined part alone); none for `Undef`. Every
    /// consumer that asks a receiver for a member reads this, so a union
    /// and an `Optional` of one distribute the same way everywhere.
    pub fn receiver_arms(&self) -> &[InferredType] {
        match self.defined_part() {
            Some(InferredType::Open(known)) => known.receiver_arms(),
            Some(InferredType::Union(arms)) => arms,
            Some(t) => std::slice::from_ref(t),
            None => &[],
        }
    }

    /// Whether a receiver holding this may be a value nothing types: open,
    /// or with an arm that is.
    pub fn receiver_is_open(&self) -> bool {
        match self.defined_part() {
            Some(InferredType::Open(_) | InferredType::Unknown) => true,
            Some(InferredType::Union(arms)) => arms.iter().any(|a| matches!(a, InferredType::Open(_) | InferredType::Unknown)),
            Some(_) | None => false,
        }
    }

    /// Whether a method called on this may dispatch to a class nothing
    /// here names: the receiver may be untyped, or a bare `HashRef` /
    /// `ArrayRef` / `CodeRef`, which says what the referent is and never
    /// that it is unblessed (a use as a hash takes a blessed hash). A
    /// literal's shape (`{..}`, `[..]`) is known unblessed.
    pub fn dispatches_open(&self) -> bool {
        self.is_open()
            || self.receiver_is_open()
            || self.receiver_arms().iter().any(|a| {
                matches!(a.without_hope(), InferredType::HashRef | InferredType::ArrayRef | InferredType::CodeRef { return_edge: None })
            })
    }

    /// The value once it is defined: an `Optional<T>`'s `T` (however
    /// nested), nothing for `Undef`, else the value itself. A receiver is
    /// read through this — the author may not have written the `defined`
    /// guard yet, and the "might be undef" warning belongs to a deref
    /// diagnostic, not to the silence of a dead receiver.
    pub fn defined_part(&self) -> Option<&InferredType> {
        let mut t = self;
        while let InferredType::Optional(inner) | InferredType::Hopefully(inner) = t {
            t = inner;
        }
        (!t.is_undef()).then_some(t)
    }

    /// The value once a guard or an exit has ruled out undef: the
    /// [`Self::defined_part`], and an open value keeps its `…` — its undef
    /// arm is as real as its known ones, while the path nothing names may
    /// be anything once set (`Maybe<Foo>|…` is `Foo|…`).
    pub fn without_undef(&self) -> Option<InferredType> {
        match self {
            InferredType::Open(known) => known.defined_part().map(|t| InferredType::Open(Box::new(t.clone()))),
            t => t.defined_part().cloned(),
        }
    }

    /// Whether this is the type of an expression that does not complete.
    pub fn is_never(&self) -> bool {
        matches!(self, InferredType::Never)
    }

    /// A container that needs a part which never has a value: a key proven
    /// present, or a list slot outside its repeated group, holding `Never`
    /// or such a container. None is ever built (composites are strict, as
    /// the solver's are, `graph.rs` `Arm::strict_slots`), so a join drops
    /// it as it drops `Never`. A slot that may be missing, a key past the
    /// named ones and a repeated group may hold nothing.
    pub fn holds_never_part(&self) -> bool {
        self.never_part_in(&mut Default::default())
    }

    /// [`Self::holds_never_part`], each shared list's answer found once per
    /// walk: a shape that holds one list under two keys would otherwise be
    /// walked once per path, twice per level. A list is its slots under a
    /// layout, so a list's answer is kept under the layout it was read
    /// through.
    fn never_part_in(&self, seen: &mut NeverParts) -> bool {
        fn strict(h: &Held, seen: &mut NeverParts) -> bool {
            !h.is_hoped() && (h.term().is_never() || h.term().never_part_in(seen))
        }
        fn once(nests: bool, list: (usize, u32, u32), seen: &mut NeverParts, find: impl FnOnce(&mut NeverParts) -> bool) -> bool {
            if !nests {
                return find(seen);
            }
            if let Some(&known) = seen.get(&list) {
                return known;
            }
            let found = find(seen);
            seen.insert(list, found);
            found
        }
        with_stack_headroom(|| match self {
            InferredType::HashWithKeys { keys, .. } => once(keys.nests(), (keys.addr(), 0, 0), seen, |seen| {
                keys.iter().any(|(_, v)| v.as_ref().is_some_and(|v| strict(v, seen)))
            }),
            InferredType::Sequence(s) => once(s.slots().nests(), (s.slots().addr(), s.rest, s.suffix), seen, |seen| {
                s.prefix().iter().chain(s.suffix()).any(|v| strict(v, seen))
            }),
            InferredType::Union(arms) => arms.iter().all(|a| a.never_part_in(seen)),
            _ => false,
        })
    }

    /// This container with each part it needs that holds `Never` marked as
    /// maybe missing instead; `None` when it holds no such part at its own
    /// level. For a slot a lazy right side forced to `Never`: the write
    /// never finished, so the slot may be missing, and the container (whose
    /// kind a read of its top decided before any slot was forced) stands.
    pub fn hope_never_slots(&self) -> Option<InferredType> {
        let never = |h: &Held| !h.is_hoped() && h.term().is_never();
        match self {
            InferredType::HashWithKeys { keys, rest, form } if keys.iter().any(|(_, v)| v.as_ref().is_some_and(never)) => {
                let keys = keys.iter().map(|(k, v)| (k.clone(), v.clone().map(|h| if never(&h) { h.hoped(true) } else { h }))).collect();
                Some(InferredType::HashWithKeys { keys: SharedKeys::in_order(keys), rest: rest.clone(), form: *form })
            }
            InferredType::Sequence(s) if s.prefix().iter().chain(s.suffix()).any(never) => {
                let slots = s.slots().iter().map(|h| if never(h) { h.clone().hoped(true) } else { h.clone() }).collect::<Vec<_>>();
                Some(InferredType::Sequence(s.with_slots(SharedSeq::new(slots))))
            }
            _ => None,
        }
    }

    /// Whether the value is known to be possibly undef: an `Optional` or
    /// `Undef` itself. `Unknown` says nothing either way, and neither does an
    /// open union: an undef arm beside one nothing names says only that the
    /// value may be absent, never what it is.
    pub fn may_be_undef(&self) -> bool {
        matches!(self.without_hope(), InferredType::Optional(_) | InferredType::Undef)
    }

    /// Whether a `defined` test says something of this value: it may be
    /// undef, or it is only hoped for (`Hopefully`), which the test proves.
    pub fn may_be_absent(&self) -> bool {
        self.may_be_undef() || matches!(self, InferredType::Hopefully(_))
    }

    /// `t` as a slot not proven present holds it ([`InferredType::Hopefully`]).
    /// Absence is its own fact beside every other (`docs/adr/order-free-solver.md`
    /// §The lattice): the mark goes outermost, over an open value, an undef
    /// one and `Unknown` alike, so neither `…` nor `Optional` swallows it.
    pub fn hoped(t: InferredType) -> InferredType {
        match t {
            // TODO(hoped-hold): a hold of a frame keeps no mark of its own
            // yet; `close_pass` reads `Hopefully(Pending)` as no hold. The
            // mark belongs on the hold (Lean review of the solver port, item 8).
            // Owner: the solver port.
            InferredType::Never | InferredType::Hopefully(_) | InferredType::Pending { .. } => t,
            t => InferredType::Hopefully(Box::new(t)),
        }
    }

    /// The value with its absence mark taken off, and whether it had one:
    /// the one place the join reads absence, so it joins the rest and puts
    /// the mark back once.
    fn split_absence(&self) -> (bool, &InferredType) {
        match self {
            InferredType::Hopefully(inner) => (true, inner),
            t => (false, t),
        }
    }

    /// The value a slot not proven present holds, its mark removed; the
    /// value itself for any other.
    pub fn without_hope(&self) -> &InferredType {
        match self {
            InferredType::Hopefully(inner) => inner,
            t => t,
        }
    }

    /// Whether some path holds a value nothing could name (`X | …`): the
    /// known arms are possibilities, never the whole story.
    pub fn is_open(&self) -> bool {
        match self {
            InferredType::Open(_) => true,
            InferredType::Hopefully(inner) => inner.is_open(),
            _ => false,
        }
    }

    /// `f` over each value a receiver may be (`receiver_arms`), joined
    /// under `order`. An arm `f` answers nothing for adds no evidence —
    /// whether its member is untyped or absent there: the value is what
    /// the access yields where it does not die, and an arm lacking the
    /// member is the missing-member diagnostic's to report.
    pub fn join_over_arms(
        &self,
        order: &dyn TypeOrder,
        f: impl FnMut(&InferredType) -> Option<InferredType>,
    ) -> Option<InferredType> {
        let answers: Vec<InferredType> = self.receiver_arms().iter().filter_map(f).collect();
        join_all(&answers, order)
    }

    /// [`Self::join_over_arms`] where an arm `f` answers nothing for voids
    /// the whole answer: the join of proofs, where a value that proves
    /// nothing leaves nothing proven.
    pub fn join_over_every_arm(
        &self,
        order: &dyn TypeOrder,
        f: impl FnMut(&InferredType) -> Option<InferredType>,
    ) -> Option<InferredType> {
        let answers: Option<Vec<InferredType>> = self.receiver_arms().iter().map(f).collect();
        join_all(&answers?, order)
    }

    /// The wrapped type of an `Optional<T>`, else `None`. The `defined` /
    /// `blessed` guards strip an optional to its inner via this.
    pub fn optional_inner(&self) -> Option<&InferredType> {
        match self {
            InferredType::Optional(inner) => Some(inner),
            _ => None,
        }
    }

    /// The class this value **dispatches / navigates to**, leniently
    /// peeling `Optional<...>` layers. Distinct from `class_name()` (which
    /// the fold's return-type math relies on staying strict — a sub that
    /// returns `Optional<Foo>` must keep *typing* as `Optional<Foo>`):
    /// this is the consumer-side projection for receiver resolution, where
    /// an `Optional<Foo>` should still resolve methods/goto/hover on `Foo`.
    /// The author may simply not have written the `defined` guard yet; a
    /// future deref diagnostic owns the "might be undef" warning, not the
    /// silence of a dead receiver. `Undef` peels to nothing — it is
    /// definitely not an object.
    pub fn class_name_lenient(&self) -> Option<&str> {
        self.defined_part()?.class_name()
    }

    /// `->{key}` narrowing on a structurally-typed hash (rule #10: ask
    /// the value). `Some(Some(t))` = key present with a known value
    /// type; `Some(None)` = key present, value type unknown; `None` =
    /// not a key of this value (or not a keyed hash at all). Closed
    /// shapes answer `None` for unknown keys; open shapes (spread)
    /// also answer `None` — the caller can't claim a miss either way,
    /// the distinction is for future diagnostics.
    /// Hash-shaped rep, regardless of key knowledge — the predicate
    /// every "is this a hashref" gate asks instead of `== HashRef`.
    /// A hash nothing is known of: `HashRef`, or a shape with no keys whose
    /// rest takes any key to any value.
    pub fn is_any_hash(&self) -> bool {
        match self {
            InferredType::HashRef => true,
            InferredType::HashWithKeys { keys, rest: Some(r), .. } => {
                keys.is_empty() && !r.key.is_hoped() && !r.value.is_hoped() && *r.key.term() == InferredType::Unknown && *r.value.term() == InferredType::Unknown
            }
            _ => false,
        }
    }

    pub fn is_hash_shaped(&self) -> bool {
        matches!(
            self,
            InferredType::HashRef | InferredType::HashWithKeys { .. }
        )
    }

    /// A structure a write can grow: a keyed hash or a tuple
    /// (`docs/adr/structural-shapes.md`).
    pub fn is_shape(&self) -> bool {
        matches!(self, InferredType::HashWithKeys { .. } | InferredType::Sequence(_))
    }

    /// A shape code out of sight may write to: its rest is one nothing
    /// types, as an escape or a read out of a stored place leaves it. What
    /// is read out of it may have been written the same way.
    pub fn open_to_unseen_writes(&self) -> bool {
        let unseen = |h: &Held| matches!(*h.term(), InferredType::Unknown);
        match self {
            InferredType::HashWithKeys { rest: Some(r), .. } => unseen(&r.key) && unseen(&r.value),
            InferredType::Sequence(seq) => matches!(seq.rest(), [one] if unseen(one)),
            InferredType::Hopefully(inner) => inner.open_to_unseen_writes(),
            _ => false,
        }
    }

    /// Some value this may be is a shape: the arms of its defined part
    /// (`receiver_arms`). A guard can narrow such a value to the shape, so a
    /// write under the guard may still grow it.
    pub fn may_be_shape(&self) -> bool {
        self.receiver_arms().iter().any(InferredType::is_shape)
    }

    /// Array-shaped rep, regardless of element knowledge — the
    /// `is_hash_shaped` twin for `== ArrayRef` gates.
    pub fn is_array_shaped(&self) -> bool {
        matches!(self, InferredType::ArrayRef | InferredType::Sequence(_))
    }

    /// What `->{key}` reads off this value: `None` for a value that is no
    /// keyed shape, `Some(None)` for a key nothing types. A key the shape
    /// does not name reads its rest's value, hoped for; a key a closed shape
    /// lacks is absent, which reads `undef` (as the solver reads it); a key
    /// read through a shape that may be absent is hoped for too.
    pub fn key_value(&self, key: &str) -> Option<Option<InferredType>> {
        match self {
            InferredType::HashWithKeys { keys, rest, .. } => match keys.iter().find(|(k, _)| k == key) {
                Some((_, t)) => Some(t.as_ref().map(|s| s.open().into_owned())),
                None => match rest {
                    None => Some(Some(InferredType::Undef)),
                    // A rest nothing types holds the key untyped.
                    Some(r) => Some((!matches!(*r.value.open(), InferredType::Unknown))
                        .then(|| InferredType::hoped(r.value.open().into_owned()))),
                },
            },
            InferredType::Hopefully(inner) => inner.key_value(key).map(|v| v.map(InferredType::hoped)),
            _ => None,
        }
    }

    /// Brand `base` with `marks`: a branded base contributes its own marks
    /// underneath (the new ones win per `(ns, key)`), and no marks at all is
    /// the plain base. The one constructor, so `Branded` stays canonical.
    /// The marks on this value that describe its class.
    pub fn class_marks(&self) -> Vec<Mark> {
        match self {
            InferredType::Branded { marks, .. } => marks.iter().filter(|m| m.scope == MarkScope::Class).cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// A new value of this value's class: the class and its class marks,
    /// none of this value's own. A `ref`/`blessed` string's class is the
    /// one it names (`bless {}, ref $x`), each class it names building its
    /// own; a value naming no class builds nothing.
    pub fn constructed(self) -> Option<InferredType> {
        let class = self.class_marks();
        match self {
            InferredType::Branded { base, .. } => Some(InferredType::branded(*base, class)),
            InferredType::RefTagOf { names, .. } => names.and_then(|c| c.constructed()),
            InferredType::Union(arms) => {
                let made: Option<Vec<InferredType>> = arms.iter().cloned().map(InferredType::constructed).collect();
                join_all(&made?, &Unordered)
            }
            InferredType::Open(known) => known.constructed().map(|made| join(&made, &InferredType::Unknown, &Unordered)),
            other if other.class_name().is_some() || other.as_parametric().is_some() => Some(other),
            _ => None,
        }
    }

    /// The object a constructor makes when handed this one value as the
    /// class to make it in (`bless {}, ref $self`): a class name string or
    /// an object stands for its class ([`Self::into_invocant`]); any other
    /// string names a class nothing here knows, so builds no value named.
    /// The string `ref` / `reftype` / `blessed` makes of this value at
    /// `site`: on each arm of the defined part, the class that arm is (its
    /// marks ride along, so `(ref $self)->new` builds on the class the call
    /// was made on), and the string names them all (`Fixed|Percent`). An
    /// arm that is no object spells a reftype token or nothing, so the
    /// string names no class; an open value names its known classes open,
    /// as the value is. An operand with no value makes none.
    pub fn ref_tag(&self, via: RefTagFn, site: Span, subject: Option<String>) -> InferredType {
        if matches!(self, InferredType::Never) {
            return self.clone();
        }
        let value = self.so_far();
        let spelled: Option<Vec<InferredType>> = value
            .receiver_arms()
            .iter()
            .map(|arm| match arm.without_hope() {
                // The invocant's class is still the invocant's: `ref $self`
                // names whatever class the call was made on.
                InferredType::FirstParam { package } => Some(InferredType::FirstParam { package: package.clone() }),
                one => one.class_name().map(|c| InferredType::branded(InferredType::ClassName(c.to_string()), one.class_marks())),
            })
            .collect();
        // The arms come from one canonical value, so no class is beside an
        // ancestor of its own: the join only dedups two arms of one class.
        let names = spelled.and_then(|arms| join_all(&arms, &Unordered)).map(|named| match value.receiver_is_open() {
            true => join(&named, &InferredType::Unknown, &Unordered),
            false => named,
        });
        InferredType::RefTagOf { subject, site, via, of: None, names: names.map(Box::new) }
    }

    pub fn new_object(self) -> Option<InferredType> {
        Some(self.into_invocant()).filter(|t| !t.is_string()).and_then(InferredType::constructed)
    }

    pub fn branded(base: InferredType, marks: Vec<Mark>) -> InferredType {
        let (base, mut all) = match base {
            InferredType::Branded { base, marks } => (*base, marks),
            other => (other, Vec::new()),
        };
        for m in marks {
            all.retain(|e| e.ns != m.ns || e.key != m.key);
            all.push(m);
        }
        if all.is_empty() {
            return base;
        }
        all.sort();
        InferredType::Branded { base: Box::new(base), marks: all }
    }

    /// The value without its marks.
    pub fn unbranded(&self) -> &InferredType {
        match self {
            InferredType::Branded { base, .. } => base,
            other => other,
        }
    }

    /// Owned [`unbranded`](Self::unbranded).
    pub fn into_unbranded(self) -> InferredType {
        match self {
            InferredType::Branded { base, .. } => *base,
            other => other,
        }
    }

    /// Every mark the value carries; empty when it is not branded.
    pub fn marks(&self) -> &[Mark] {
        match self {
            InferredType::Branded { marks, .. } => marks,
            // a value that may also be one nothing types carries the marks
            // of the instance it names (`Route<controller=x>|…`)
            InferredType::Open(known) => known.marks(),
            _ => &[],
        }
    }

    /// Lay `set` over the marks in namespace `ns` and remove the `drop`
    /// keys, keeping every other namespace's marks.
    pub fn overlay(self, ns: &str, set: &[(String, String)], drop: &[String]) -> InferredType {
        let (base, mut marks) = match self {
            InferredType::Branded { base, marks } => (*base, marks),
            other => (other, Vec::new()),
        };
        marks.retain(|m| m.ns != ns || !drop.contains(&m.key));
        let set = set
            .iter()
            .map(|(k, v)| Mark { ns: ns.to_string(), key: k.clone(), value: v.clone(), scope: MarkScope::Value })
            .collect();
        InferredType::branded(InferredType::branded(base, marks), set)
    }


    /// Project a `TypeConstraintOf(inner)` to its constrained inner type —
    /// the type a value satisfying this constraint has. `None` for any
    /// non-constraint type. This is the rule-#10 "ask the value" entry
    /// point: `has`'s isa→accessor projection calls it without ever
    /// matching on the constraint's shape itself.
    pub fn constrained_inner(&self) -> Option<&InferredType> {
        match self {
            InferredType::TypeConstraintOf(inner) => inner.as_deref(),
            _ => None,
        }
    }

    /// Is this a constraint VALUE, whatever it constrains?
    ///
    /// Distinct from `constrained_inner().is_some()`: a constraint whose
    /// inner is unknown is still a constraint, and a consumer asking
    /// "should I treat this as a Type::Tiny object" wants this, not the
    /// projection.
    pub fn is_type_constraint(&self) -> bool {
        matches!(self, InferredType::TypeConstraintOf(_))
    }

    /// Is this the definitive bottom (`Undef`)?
    ///
    /// Consumers deciding whether a value can back a CONTRACT ask the value
    /// rather than matching the variant (rule #10).
    pub fn is_undef(&self) -> bool {
        matches!(self, InferredType::Undef)
    }

    /// True if this is any object-shaped variant (ClassName,
    /// FirstParam, or a Parametric flavor that has a class_name).
    pub fn is_object(&self) -> bool {
        self.class_name().is_some()
    }

    /// Direct accessor to the parametric flavor, when this type
    /// is `Parametric(_)`. Lets consumers route to flavor-specific
    /// methods (`column_row`, etc.) without re-matching.
    pub fn as_parametric(&self) -> Option<&ParametricType> {
        match self {
            InferredType::Parametric(p) => Some(p),
            _ => None,
        }
    }

    /// Every witness attachment this value carries, mutably. Exhaustive so a
    /// variant that grows an attachment can't be skipped by a span rewrite.
    pub fn for_each_attachment_mut(&mut self, f: &mut dyn FnMut(&mut crate::model::witnesses::WitnessAttachment)) {
        let rewritten = self.rewrite(
            &mut |t| match t {
                InferredType::CodeRef { return_edge: Some(a) } => {
                    let mut a = a.clone();
                    f(&mut a);
                    Some(InferredType::CodeRef { return_edge: Some(a) })
                }
                InferredType::RefTagOf { subject, site, via, of: Some(a), names } => {
                    let mut a = a.clone();
                    f(&mut a);
                    Some(InferredType::RefTagOf {
                        subject: subject.clone(),
                        site: *site,
                        via: *via,
                        of: Some(a),
                        names: names.clone(),
                    })
                }
                _ => None,
            },
            &mut |_| None,
        );
        if let Some(t) = rewritten {
            *self = t;
        }
    }

    /// Whether the value is, or holds, a method's own invocant: a value
    /// that stands for whatever object the method is called on.
    pub fn names_invocant(&self) -> bool {
        self.holds_mark(NodeMark::Invocant)
    }

    /// The value with each invocant it holds replaced by what `f` says a
    /// method of that package was called on.
    pub fn settle_invocant(self, f: &mut dyn FnMut(&str) -> InferredType) -> InferredType {
        let settled = self.rewrite(
            &mut |t| match t {
                InferredType::FirstParam { package } => Some(f(package)),
                _ => None,
            },
            &mut |_| None,
        );
        settled.unwrap_or(self)
    }

    /// This value as the receiver a method called on it runs with: a
    /// string naming a class calls the class's method (`(ref $self)->new`),
    /// whose `$class` is that class, and one naming several dispatches on
    /// each. Every reader that splits a receiver into the classes it
    /// dispatches on reads it through this.
    pub fn into_invocant(self) -> InferredType {
        match self {
            InferredType::RefTagOf { names: Some(c), .. } => *c,
            t => t,
        }
    }

    /// A string value: `String`, or a [`InferredType::RefTagOf`] — which is
    /// one to everything but the guard that reads its subject.
    pub fn is_string(&self) -> bool {
        matches!(self, InferredType::String | InferredType::RefTagOf { .. })
    }

    /// Witness-bag attachment whose type IS this callable's return
    /// when invoked. `Expr(span)` for anon-sub literals (resolves
    /// at query time via the body's last-expression witnesses);
    /// `Member{owner, name}` for named-sub references
    /// (`\&foo`, `\&Foo::bar` — resolves via the bag's existing
    /// MRO + cross-file machinery, same shape used by method
    /// dispatch). Returns `None` for opaque coderef sources.
    ///
    /// Survives variable rebinding: chain typing propagates the
    /// `InferredType` through `my $cb = ...` via the bag's TC
    /// machinery, so consumers see the same attachment whether
    /// the callable arrives as a literal or a rebound scalar.
    pub fn callable_return_edge(&self) -> Option<&crate::model::witnesses::WitnessAttachment> {
        match self {
            InferredType::CodeRef { return_edge } => return_edge.as_ref(),
            _ => None,
        }
    }

    /// True when `self` is at least as informative as `narrowing`
    /// — adding the narrowing's TC would not refine `self` further.
    /// "Informativeness" is defined per-variant: same discriminant
    /// AND, where the variant carries refinable payload, `self`'s
    /// payload is at least as specific as `narrowing`'s.
    ///
    /// Used by `infer_deref_type` to suppress the
    /// `$cb->()`-shaped narrowing TC when the operand was already
    /// typed with a richer attachment (e.g. an anon-sub literal's
    /// `CodeRef { return_edge: Some(_) }` should NOT be clobbered
    /// by the deref's `CodeRef { return_edge: None }` under
    /// latest-wins reduction).
    ///
    /// Conservative: returns false on different discriminants
    /// (let the reducer-stack decide the conflict). Variants
    /// without refinable payload (HashRef/ArrayRef/Regexp/Numeric/
    /// String) subsume themselves trivially.
    /// `false` for `Unknown` — the answer that says a value flowed here but
    /// nothing could name it. Display surfaces (hover, inlay, signature) and
    /// verdicts that need a CONFIDENT type ask this instead of matching the
    /// variant, so "no information" is spelled once.
    pub fn is_known(&self) -> bool {
        !matches!(self.without_hope(), InferredType::Unknown)
    }

    /// A closed hash shape that has no `key`: its known keys, which a read
    /// of `key` must have misspelled. An empty shape qualifies — nothing
    /// was written, so any read is of a key it lacks.
    pub fn closed_keys_lacking(&self, key: &str) -> Option<Vec<String>> {
        match self {
            InferredType::HashWithKeys { keys, rest: None, .. }
                if !keys.iter().any(|(k, _)| k == key) =>
            {
                Some(keys.iter().map(|(k, _)| k.clone()).collect())
            }
            _ => None,
        }
    }

    pub fn subsumes_narrowing(&self, narrowing: &InferredType) -> bool {
        match (self, narrowing) {
            // Refinable-payload variants — `self` subsumes only
            // if its payload is at least as specific.
            (
                InferredType::CodeRef { return_edge: have },
                InferredType::CodeRef { return_edge: want },
            ) => want.is_none() || have.is_some(),
            (InferredType::ClassName(a), InferredType::ClassName(b)) => a == b,
            (InferredType::FirstParam { package: a }, InferredType::FirstParam { package: b }) => {
                a == b
            }
            (InferredType::Parametric(a), InferredType::Parametric(b)) => a == b,
            // A value carrying every mark of the narrowing (and more) is at
            // least as informative, so a re-derivation with fewer marks never
            // clobbers an accumulated brand.
            (
                InferredType::Branded { base: hb, marks: hm },
                InferredType::Branded { base: wb, marks: wm },
            ) => hb.subsumes_narrowing(wb) && wm.iter().all(|m| hm.contains(m)),
            // Structure dominates rep: a keyed hash / positional tuple is
            // strictly more informative than the bare ref a deref-
            // narrowing observation re-derives. Structured-vs-structured
            // only subsumes on equality (a genuine reassignment with a
            // different shape must win as latest).
            (InferredType::HashWithKeys { .. }, InferredType::HashRef) => true,
            (a @ InferredType::HashWithKeys { .. }, b @ InferredType::HashWithKeys { .. }) => {
                a == b
            }
            (InferredType::Sequence(_), InferredType::ArrayRef) => true,
            (a @ InferredType::Sequence(_), b @ InferredType::Sequence(_)) => a == b,
            // Several shapes the value may be are structure too: a write
            // that grew each of them is a different value, and wins as latest.
            (a @ InferredType::Union(_), b @ InferredType::Union(_)) => a == b,
            // A name is a value of its own: a write over a pass (an aux
            // unknown) is not the pass, and wins as latest.
            (a @ InferredType::Pending { .. }, b @ InferredType::Pending { .. }) => a == b,
            // Identity dominates rep: a blessed object accessed as
            // `$self->{field}` / `$self->[i]` / `$self->()` reveals its
            // internal REPRESENTATION, it does not narrow the object's TYPE
            // to a bare ref. The class identity stays — the same
            // structure-over-rep rule above, lifted to class-over-rep. So a
            // deref-narrowing never clobbers an invocant's class at its
            // access site (which would otherwise mask the identity at inner-
            // scope reads, since the rep witness lands on the nested block
            // while the class lives on the sub scope).
            (
                a,
                InferredType::HashRef | InferredType::ArrayRef | InferredType::CodeRef { .. },
            ) if a.class_name().is_some() => true,
            // An optional subsumes a narrowing only as specifically as its
            // inner does; a CONCRETE self is at least as specific as an
            // optional narrowing (the narrowing already happened). The
            // reverse — `Optional` vs a concrete narrowing — falls to the
            // discriminant check below and is `false`, so a `defined` /
            // `blessed` guard's `Optional<T> → T` refinement wins.
            (InferredType::Optional(a), InferredType::Optional(b)) => a.subsumes_narrowing(b),
            (a, InferredType::Optional(b)) => a.subsumes_narrowing(b),
            // Unit-shape variants subsume themselves; mismatched
            // discriminants don't subsume.
            (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
        }
    }
}

/// Where a type judgement came from. Lets debugging surface "the
/// analyzer worked this out from your code" vs "a plugin override
/// said so" without changing the shape of `InferredType` at every
/// callsite. Stored in a sidecar map keyed by SymbolId — entries
/// only exist for non-default provenances, so the common case (an
/// inferred type) costs nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeProvenance {
    /// Derived from the analyzed source — return statements,
    /// last-expression inference, framework synthesis, constructor
    /// patterns. The default; never stored explicitly.
    Inferred,
    /// Asserted by a plugin's `overrides()` manifest because
    /// inference can't (or shouldn't) reach the right answer here.
    /// Carries the asserting plugin's id and a free-form reason for
    /// the debugger.
    PluginOverride { plugin_id: String, reason: String },
    /// Produced by a witness-bag fold at type-resolution time.
    /// `reducer` names the rule that fired (currently only
    /// `"return_arms"` is answered — `FileAnalysis::return_type_provenance`);
    /// `evidence` is a short list of human-readable facts the fold
    /// leaned on. Read-only debugging aid surfaced by `--dump-package`.
    /// Empty `evidence` is fine — the reducer name alone often answers
    /// "why".
    ReducerFold { reducer: String, evidence: Vec<String> },
    /// Tail-delegation: the sub's body ends in `shift->M(...)` /
    /// `$self->M(...)` / `return Y()` and inherits the tail's
    /// return type. `via` is the delegate's name; `kind` is
    /// "self_method_tail" or "sub_return". Lets `--dump-package`
    /// answer "get returns ClassName(Route) — because it tails on
    /// _generate_route which the framework-aware reducer typed as
    /// ClassName(Route)".
    Delegation { kind: String, via: String },
    /// Core framework synthesis — Mojo::Base / Moo / Moose `has`,
    /// DBIx::Class `add_columns` / `has_many` / etc. The accessor
    /// has no source body to fold; the type comes directly from the
    /// declaration shape (Mojo writers always return the invocant;
    /// Moo getters honour `isa`; DBIC relationships return the
    /// related class). `framework` names the rule set
    /// ("Mojo::Base" / "Moo" / "Moose" / "DBIx::Class") and
    /// `reason` describes the specific accessor ("`has 'level'`
    /// fluent writer", "DBIx::Class row relationship `book`").
    /// Distinct from `PluginOverride` because plugins are user-installed
    /// and configurable; framework synthesis is built into the analyzer.
    FrameworkSynthesis { framework: String, reason: String },
}

/// Past this many arms a union widens: its class arms collapse to their
/// common class, and if that leaves it still too wide, to `Unknown`. Bounds
/// the lattice's height, which a fixpoint over cycles needs.
pub const UNION_WIDTH_CAP: usize = 4;

/// A language's claim that one family of types sits above another in a
/// join. The lattice's core (equality, unions, undef, the cap, structural
/// shape merges) is the same in every language; these are what differ.
/// Closed so a new rule makes every language decide whether it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Subsumption {
    /// `Bool` folds into `Numeric`: truth is a number (Perl's `1`/`''`,
    /// Python's `bool <: int`, C++ integral promotion).
    BoolIntoNumeric,
    /// A string naming a class is that class wherever one meets the
    /// other: Perl calls methods on, and blesses into, a class's name, so
    /// `ref $proto || $proto` is `$proto`'s class.
    ClassNameIsClass,
    /// A list is a map keyed by position: PHP's one `array`. A sequence
    /// meeting a keyed shape joins as the keyed shape its positions make
    /// (`Seq::as_keyed`), so `[1, 2]` and `['k' => 2]` are one array.
    ListIntoMap,
}

/// The subsumption rules one language declares (`LangPack::lattice`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatticeRules(std::borrow::Cow<'static, [Subsumption]>);

impl LatticeRules {
    pub const fn new(rules: &'static [Subsumption]) -> Self {
        LatticeRules(std::borrow::Cow::Borrowed(rules))
    }

    pub fn holds(&self, rule: Subsumption) -> bool {
        self.0.contains(&rule)
    }
}

/// What a join reads beyond the types themselves: the class order and the
/// language's subsumption rules. The lattice knows neither inheritance nor
/// languages; it asks.
pub trait TypeOrder {
    /// `child` is `ancestor` or inherits from it.
    fn isa(&self, child: &str, ancestor: &str) -> bool;
    /// The one least class every class in `classes` is an instance of;
    /// `None` when there is none or it is not unique.
    fn common_class(&self, classes: &[&str]) -> Option<String>;
    /// The language whose values are joined declares `rule`.
    fn holds(&self, rule: Subsumption) -> bool;
    /// Does the order see every class `class` inherits from, so that an
    /// `isa` it answers no to is no? An order that holds no declarations
    /// sees none.
    fn ancestry_closed(&self, _class: &str) -> bool {
        false
    }
    /// Two lists join as their structural merge ([`merge_seqs`]) rather
    /// than staying arms: a loop head's join, where each pass's list is one
    /// value seen at another length.
    fn merges_lists(&self) -> bool {
        false
    }
}

/// A language's rules with no class graph in hand: a class is an instance
/// only of itself, and a family absorbs another as the language declares.
impl TypeOrder for LatticeRules {
    fn isa(&self, child: &str, ancestor: &str) -> bool {
        child == ancestor
    }

    fn common_class(&self, classes: &[&str]) -> Option<String> {
        Unordered.common_class(classes)
    }

    fn holds(&self, rule: Subsumption) -> bool {
        LatticeRules::holds(self, rule)
    }
}

/// No inheritance and no language rules in hand: a class is an instance
/// only of itself, and no family absorbs another.
pub struct Unordered;

impl TypeOrder for Unordered {
    fn isa(&self, child: &str, ancestor: &str) -> bool {
        child == ancestor
    }

    fn common_class(&self, classes: &[&str]) -> Option<String> {
        let (first, rest) = classes.split_first()?;
        rest.iter().all(|c| c == first).then(|| first.to_string())
    }

    fn holds(&self, _: Subsumption) -> bool {
        false
    }
}

/// The least upper bound of two types: the one value-flow join every fold
/// reads (return arms, ternary and `||` arms, slot writes, hash-key values).
/// Total: where no single type sits above both, the answer is their union.
///
/// - equal → that type; `Unknown` absorbs (an arm nothing can name makes the
///   join something nothing can name)
/// - an `Optional` or `Undef` arm makes the join `Optional<the rest>`
/// - otherwise each arm folds into an arm it joins precisely with
///   ([`join_precise`]) and the rest stay side by side as a union, widened
///   past [`UNION_WIDTH_CAP`]
pub fn join(a: &InferredType, b: &InferredType, order: &dyn TypeOrder) -> InferredType {
    join_traced(a, b, order, &mut |_| {})
}

/// Does a value sit within a bound? Three answers, because the class order
/// a query holds may not see every edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Joining the value in leaves the bound where it was.
    Yes,
    /// It does not, and no edge the order cannot see could change that.
    No,
    /// The order cannot place it: the value's ancestry runs past what the
    /// order sees, so an edge it does not hold could put it under the
    /// bound. An `Unknown` value is undecided too, and so is an open one.
    Undecided,
}

/// How `value` fits `bound`, read off the same lattice [`join`] folds by, so
/// a bound and a fold never disagree about what is above what. A class
/// whose whole ancestry the order sees (`TypeOrder::ancestry_closed`) is
/// decided; one with an ancestor the order cannot see is not. A value is
/// its arms (`receiver_arms`, so `?Iface` and `A|B` bound like `Iface`):
/// one arm decidedly outside puts it outside, and it is undecided only
/// when every arm outside is a class the order cannot place.
pub fn fit(value: &InferredType, bound: &InferredType, order: &dyn TypeOrder) -> Fit {
    // An open union's `…` may sit anywhere, so nothing it holds decides.
    if !value.is_known() || value.is_open() {
        return Fit::Undecided;
    }
    let top = join(bound, bound, order);
    let within = |v: &InferredType| join(v, bound, order) == top || refines(v, bound, order);
    if within(value) || refines(value, bound, order) {
        return Fit::Yes;
    }
    if value.defined_part() != Some(value) && !within(&InferredType::Undef) {
        return Fit::No;
    }
    // TODO(callable-classes): no class sits under `CodeRef`, so `Closure`
    // (or any class with `__invoke`) decidedly misfits a `callable` bound.
    let classes = bound.receiver_arms().iter().any(|a| a.class_name().is_some());
    let mut fit = Fit::Yes;
    for arm in value.receiver_arms().iter().filter(|a| !within(a)) {
        match arm.class_name() {
            Some(c) if classes && !order.ancestry_closed(c) => fit = Fit::Undecided,
            _ => return Fit::No,
        }
    }
    fit
}

/// A container whose every value fits what a declared container holds in
/// that place: a shape's keys under a map's value, a tuple's slots under a
/// list's element. The join cannot say so, since a key one side names and
/// the other does not is a hoped-for key of the join.
fn refines(value: &InferredType, bound: &InferredType, order: &dyn TypeOrder) -> bool {
    // Every key or index of a declared container is one it may lack.
    let fits = |v: &InferredType, b: &InferredType| fit(v.without_hope(), b.without_hope(), order) == Fit::Yes;
    match (value, bound) {
        // Absence is its own fact: a hoped value under a hoped bound fits
        // as what each holds.
        (InferredType::Hopefully(v), InferredType::Hopefully(b)) => refines(v, b, order) || fits(v, b),
        (InferredType::HashWithKeys { keys, rest, form }, InferredType::HashWithKeys { keys: bk, rest: Some(br), form: bf })
            if bk.is_empty() && form == bf =>
        {
            let (bkey, bval) = (br.key.open(), br.value.open());
            keys.iter().all(|(_, v)| v.as_ref().is_none_or(|v| fits(&v.open(), &bval)))
                && rest.as_ref().is_none_or(|r| fits(&r.key.open(), &bkey) && fits(&r.value.open(), &bval))
        }
        (InferredType::Sequence(s), InferredType::Sequence(b))
            if b.prefix().is_empty() && b.suffix().is_empty() && b.rest().len() == 1 && s.form == b.form =>
        {
            let elem = b.rest()[0].open();
            s.slots().iter().all(|v| fits(&v.open(), &elem))
        }
        // A shaped hash is a hash: it sits under a bare `HashRef` though the
        // join keeps it beside one (its keys stay readable). So is a list
        // where every list is a map.
        (InferredType::HashWithKeys { .. }, InferredType::HashRef) => true,
        (InferredType::Sequence(_) | InferredType::ArrayRef, InferredType::HashRef) => order.holds(Subsumption::ListIntoMap),
        // An instance of the class a generic bound names, its arguments
        // unwritten, is one of the bound's.
        (v, InferredType::Parametric(ParametricType::Instance { base, .. }))
            if !matches!(v, InferredType::Parametric(_)) && v.class_name() == Some(base.as_str()) =>
        {
            true
        }
        _ => false,
    }
}

/// How a join lost precision: the closed set of widening steps, reported to
/// the `trace` of [`join_traced`] / [`join_all_traced`]. Never stored —
/// widening is a pure function of the arms and the class order, so
/// `--dump-package` re-derives it on demand instead of the blob carrying it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Widening {
    /// Too many arms and no single common class: the join is `Unknown`.
    Top { members: Vec<InferredType> },
    /// Too many arms; the sequences among them merged into one.
    Sequences {
        members: Vec<InferredType>,
        to: InferredType,
    },
}

/// [`join`], reporting every widening step (nested key-value joins
/// included) to `trace`. A step is handed over as a thunk, so a trace that
/// ignores it (plain [`join`]) never builds the report.
pub fn join_traced(
    a: &InferredType,
    b: &InferredType,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> InferredType {
    as_one_join(order, trace, |trace| join_exact(a, b, order, trace))
}

/// The join itself, never widened: a least upper bound, so it answers the
/// same in whatever order and grouping values meet. Past
/// [`UNION_WIDTH_CAP`] it only notes that some union ran wide
/// ([`as_one_join`]).
fn join_exact(
    a: &InferredType,
    b: &InferredType,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> InferredType {
    // A container holding a never part is never (`holds_never_part`).
    match (a.holds_never_part(), b.holds_never_part()) {
        (true, true) => return InferredType::Never,
        (true, false) => return b.clone(),
        (false, true) => return a.clone(),
        (false, false) => {}
    }
    if a == b {
        return a.clone();
    }
    if a.is_never() {
        return b.clone();
    }
    if b.is_never() {
        return a.clone();
    }
    let ((ha, a), (hb, b)) = (a.split_absence(), b.split_absence());
    if ha || hb {
        return InferredType::hoped(join_exact(a, b, order, trace));
    }
    join_arms(a, b, order, trace)
}

thread_local! {
    /// How many joins deep this thread is, and whether a union made since
    /// the outermost began is wider than the cap.
    static ONE_JOIN: (std::cell::Cell<u32>, std::cell::Cell<bool>) = const { (std::cell::Cell::new(0), std::cell::Cell::new(false)) };
}

/// A join under way on this thread: every join begun while it stands is
/// exact.
pub(super) struct Exact;

impl Exact {
    pub(super) fn enter() -> Exact {
        ONE_JOIN.with(|(depth, _)| depth.set(depth.get() + 1));
        Exact
    }
}

impl Drop for Exact {
    fn drop(&mut self) {
        ONE_JOIN.with(|(depth, wide)| {
            depth.set(depth.get() - 1);
            if depth.get() == 0 {
                wide.set(false);
            }
        });
    }
}

/// `f` as one join: every join it makes is exact, at every depth, and what
/// it answers is widened once, when the outermost returns
/// ([`InferredType::widened`]). The cap is no part of the join: a union
/// cut to `Unknown` half way through a fold forgets arms a later value
/// would have absorbed, so a join that capped as it went would answer by
/// the order its values came in. Anything that joins more than two values
/// to one answer (a fold over arms, a list's slots merged, a graph node's
/// members) runs as one join for that reason.
pub(super) fn as_one_join(
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
    f: impl FnOnce(&mut dyn FnMut(&dyn Fn() -> Widening)) -> InferredType,
) -> InferredType {
    let _exact = Exact::enter();
    let joined = f(trace);
    let (outermost, wide) = ONE_JOIN.with(|(depth, wide)| (depth.get() == 1, wide.get()));
    if !outermost {
        return joined;
    }
    crate::util::ghost_stats::count("join.outermost");
    if !wide {
        return joined;
    }
    crate::util::ghost_stats::count("join.widened");
    joined.widened(order, trace)
}

/// [`join`] of two unlike values, neither `Never`.
fn join_arms(
    a: &InferredType,
    b: &InferredType,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> InferredType {
    let mut arms = Vec::new();
    let mut absent = Absence::Proven;
    let mut open = false;
    for t in [a, b] {
        t.collect_arms(&mut arms, &mut absent, &mut open);
    }
    if !open {
        return from_arms(arms, absent, order, trace);
    }
    // An arm nothing names leaves the known arms standing as possibilities
    // (`X | …`), and may itself be undef or missing: what the known arms
    // say of the value's presence says nothing of the whole, so an open
    // value carries no such mark. Kept, the mark would be there or not by
    // whether the unnamed arm met the undef one before any known arm did.
    if arms.is_empty() {
        return InferredType::Unknown;
    }
    match from_arms(arms, Absence::Proven, order, trace) {
        InferredType::Unknown => InferredType::Unknown,
        known => InferredType::Open(Box::new(known)),
    }
}

/// The key lists one outermost [`join`] has joined, by the pair of lists.
struct SharedJoins;

type JoinedKeys = std::collections::HashMap<
    (usize, usize),
    Vec<(
        SharedKeys,
        SharedKeys,
        Option<KeyRest>,
        Option<KeyRest>,
        SharedKeys,
    )>,
    crate::model::witnesses::FixedState,
>;

/// The lists one outermost [`join`] has merged, by the pair of slot lists:
/// each entry holds both sides (so neither address is reused while it
/// stands), whether the order merged lists of two lengths, and the merge.
type JoinedSeqs = std::collections::HashMap<
    (usize, usize),
    Vec<(Seq, Seq, bool, InferredType)>,
    crate::model::witnesses::FixedState,
>;

thread_local! {
    static SHARED_JOINS: (std::cell::Cell<u32>, std::cell::RefCell<JoinedKeys>) = Default::default();
    static SHARED_SEQ_JOINS: std::cell::RefCell<JoinedSeqs> = Default::default();
}

impl SharedJoins {
    fn enter() -> SharedJoins {
        SHARED_JOINS.with(|(depth, _)| depth.set(depth.get() + 1));
        SharedJoins
    }

    /// The keys a pair of lists joined to under these rests: a key one side
    /// lacks reads the other side's rest, so the rests are part of the ask.
    fn get(pair: (usize, usize), ra: &Option<KeyRest>, rb: &Option<KeyRest>) -> Option<SharedKeys> {
        SHARED_JOINS.with(|(_, joined)| {
            joined
                .borrow()
                .get(&pair)?
                .iter()
                .find(|e| &e.2 == ra && &e.3 == rb)
                .map(|e| e.4.clone())
        })
    }

    fn put(
        pair: (usize, usize),
        entry: (
            SharedKeys,
            SharedKeys,
            Option<KeyRest>,
            Option<KeyRest>,
            SharedKeys,
        ),
    ) {
        SHARED_JOINS.with(|(_, joined)| joined.borrow_mut().entry(pair).or_default().push(entry));
    }

    /// What a pair of lists merged to, where the layouts are the ones asked
    /// about: two lists over one slot list differ by their layout alone.
    fn get_seq(pair: (usize, usize), a: &Seq, b: &Seq, merges_lists: bool) -> Option<InferredType> {
        let same = |x: &Seq, y: &Seq| x.rest == y.rest && x.suffix == y.suffix && x.form == y.form;
        SHARED_SEQ_JOINS.with(|joined| {
            joined
                .borrow()
                .get(&pair)?
                .iter()
                .find(|e| same(&e.0, a) && same(&e.1, b) && e.2 == merges_lists)
                .map(|e| e.3.clone())
        })
    }

    fn put_seq(pair: (usize, usize), entry: (Seq, Seq, bool, InferredType)) {
        SHARED_SEQ_JOINS.with(|joined| joined.borrow_mut().entry(pair).or_default().push(entry));
    }
}

impl Drop for SharedJoins {
    fn drop(&mut self) {
        SHARED_JOINS.with(|(depth, joined)| {
            depth.set(depth.get() - 1);
            if depth.get() == 0 {
                // Taken out before it drops: dropping a list can run no join,
                // but the borrow must not outlive the table's contents.
                let done = std::mem::take(&mut *joined.borrow_mut());
                drop(done);
                let seqs = SHARED_SEQ_JOINS.with(|joined| std::mem::take(&mut *joined.borrow_mut()));
                drop(seqs);
            }
        });
    }
}

impl InferredType {
    /// Split `self` into union arms and what it says of the value's
    /// presence; `open` when some part is a value nothing names (`Unknown`,
    /// or an open union's `…`).
    fn collect_arms(&self, arms: &mut Vec<InferredType>, absent: &mut Absence, open: &mut bool) {
        match self {
            InferredType::Unknown => *open = true,
            InferredType::Open(known) => {
                *open = true;
                known.collect_arms(arms, absent, open);
            }
            InferredType::Undef => *absent = Absence::MaybeUndef,
            InferredType::Optional(inner) => {
                *absent = Absence::MaybeUndef;
                inner.collect_arms(arms, absent, open);
            }
            InferredType::Hopefully(inner) => {
                *absent = (*absent).max(Absence::Unproven);
                inner.collect_arms(arms, absent, open);
            }
            InferredType::Union(us) => arms.extend(us.iter().filter(|a| !a.holds_never_part()).cloned()),
            t if t.holds_never_part() => {}
            t => arms.push(t.clone()),
        }
    }
}

/// What a join's arms say of the value's presence, weakest claim last: a
/// join is as present as its least present arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Absence {
    Proven,
    /// Some arm is a slot not proven present (`Hopefully`).
    Unproven,
    /// Some arm may be undef (`Optional`, `Undef`).
    MaybeUndef,
}

/// `t` folded into `out`, arms no two of which join precisely: it joins
/// each arm it joins precisely with ([`join_precise`]) until none is left.
fn insert_arm(
    out: &mut Vec<InferredType>,
    mut t: InferredType,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) {
    while let Some((i, joined)) =
        out.iter().enumerate().find_map(|(i, u)| join_precise(u, &t, order, trace).map(|j| (i, j)))
    {
        out.swap_remove(i);
        t = joined;
    }
    out.push(t);
}

/// How many arms count against [`UNION_WIDTH_CAP`]. An arm that is the
/// value's own name (a pass's seed, a callable's cycle on itself) is no arm
/// of its own once the pass closes: it adds no width.
/// Each list form counts once (its lists merge only past the cap, L8).
fn width(arms: &[InferredType]) -> usize {
    let forms = [ListForm::Ref, ListForm::Values]
        .iter()
        .filter(|f| arms.iter().any(|t| matches!(t, InferredType::Sequence(s) if s.form == **f)))
        .count();
    forms + arms.iter().filter(|t| !t.is_pending() && !matches!(t, InferredType::Sequence(_))).count()
}

/// The canonical type over `arms` (none a union, `Optional`, `Hopefully`,
/// `Undef` or `Unknown`), `Optional` or `Hopefully` as `absent` says. Each arm folds into one it
/// joins precisely with, until no two do; the result depends only on the
/// set of arms, not their order, so a join folded in any order (callers in
/// path order, arms in source order) answers the same everywhere.
fn from_arms(
    arms: Vec<InferredType>,
    absent: Absence,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> InferredType {
    let mut out: Vec<InferredType> = Vec::new();
    for t in arms {
        insert_arm(&mut out, t, order, trace);
    }
    if over_cap(&out) {
        ONE_JOIN.with(|(_, wide)| wide.set(true));
    }
    out.sort();
    let value = match out.len() {
        0 => None,
        1 => out.pop(),
        _ => Some(InferredType::Union(UnionArms(out))),
    };
    match (value, absent) {
        (Some(t), Absence::MaybeUndef) => InferredType::Optional(Box::new(t)),
        (Some(t), Absence::Unproven) => InferredType::Hopefully(Box::new(t)),
        (Some(t), Absence::Proven) => t,
        (None, _) => InferredType::Undef,
    }
}

/// Arms past [`UNION_WIDTH_CAP`], widened: the lists of a form merged once there are more than the
/// cap of them, and only those; `Unknown` once the kinds (each list form
/// counting once, [`width`]) pass the cap. Exact lists of two lengths sit
/// under nothing but lists of their length or an open list, so a bigger
/// value has at least as many or is already merged: monotone (L8). No
/// class widens to an ancestor: the pick is monotone only where the class
/// graph is a tree, and it arrives late from the index.
fn capped(
    mut out: Vec<InferredType>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> InferredType {
    if width(&out) > UNION_WIDTH_CAP {
        out.sort();
        trace(&|| Widening::Top { members: out.clone() });
        return InferredType::Unknown;
    }
    merge_sequence_arms(&mut out, order, trace);
    out.sort();
    match out.len() {
        1 => out.pop().expect("one arm"),
        _ => InferredType::Union(UnionArms(out)),
    }
}

/// More arms than [`UNION_WIDTH_CAP`], counting each list: a value
/// [`capped`] has work to do on.
fn over_cap(arms: &[InferredType]) -> bool {
    arms.iter().filter(|t| !t.is_pending()).count() > UNION_WIDTH_CAP
}

thread_local! {
    /// The merged values [`InferredType::widened`] is widening, outermost
    /// first.
    static WIDENING: std::cell::RefCell<Vec<InferredType>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl InferredType {
    /// This value with every union in it within [`UNION_WIDTH_CAP`]: the
    /// widening a join's answer takes once, on the way out
    /// ([`as_one_join`]). A function of the value alone, so it is the same
    /// however the join reached the value.
    fn widened(self, order: &dyn TypeOrder, trace: &mut dyn FnMut(&dyn Fn() -> Widening)) -> InferredType {
        use InferredType as T;
        let trace = std::cell::RefCell::new(trace);
        let narrow = self.rewrite(&mut |_| None, &mut |t| match t {
            T::Union(arms) if over_cap(arms) => {
                let capped = capped(arms.to_vec(), order, &mut **trace.borrow_mut());
                // Within the cap as it stands (more lists than kinds, none
                // past the cap of its form): its arms widen on their own.
                if matches!(&capped, T::Union(c) if c.0 == arms.0) {
                    return None;
                }
                // Lists merged here hold joins of their own. Widening them
                // can meet this very value again (a recursion read back over
                // the union it was merged from), and from there it would
                // widen into itself until the budget ran out: a value already
                // being widened is the top.
                if WIDENING.with(|w| w.borrow().contains(&capped)) {
                    trace.borrow_mut()(&|| Widening::Top { members: vec![capped.clone()] });
                    return Some(T::Unknown);
                }
                WIDENING.with(|w| w.borrow_mut().push(capped.clone()));
                struct Pop;
                impl Drop for Pop {
                    fn drop(&mut self) {
                        WIDENING.with(|w| drop(w.borrow_mut().pop()));
                    }
                }
                let _pop = Pop;
                Some(capped.widened(order, &mut **trace.borrow_mut()))
            }
            // `Unknown` swallows undef and `…`, never absence: a value
            // nothing names may still be missing (`hoped`).
            T::Optional(t) | T::Open(t) if **t == T::Unknown => Some(T::Unknown),
            // A list whose every slot was cut to `Unknown` is an array
            // nothing is known of.
            T::Sequence(seq) if seq.is_any_array() => Some(T::ArrayRef),
            // A key whose value was cut to `Unknown` is a key nothing
            // types, spelled the one way a join spells it.
            T::HashWithKeys { keys, rest, form } if keys.iter().any(|(_, v)| v.as_ref().is_some_and(untyped)) => {
                Some(T::HashWithKeys { keys: SharedKeys::in_order(keys.to_vec()), rest: rest.clone(), form: *form })
            }
            _ => None,
        });
        narrow.unwrap_or(self)
    }
}

/// Past the union cap, sequence arms of one form widen to their structural
/// merge ([`merge_seqs`]) instead of to `Unknown`: the answer stays a typed
/// sequence, and a list that grows a slot per pass stops at a prefix and a
/// rest.
fn merge_sequence_arms(
    out: &mut Vec<InferredType>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) {
    for form in [ListForm::Ref, ListForm::Values] {
        let mut seqs: Vec<InferredType> = Vec::new();
        out.retain(|t| match t {
            InferredType::Sequence(s) if s.form == form => {
                seqs.push(t.clone());
                false
            }
            _ => true,
        });
        match seqs.len() {
            n if n <= UNION_WIDTH_CAP => out.extend(seqs),
            _ => {
                seqs.sort();
                let refs: Vec<&Seq> = seqs
                    .iter()
                    .map(|t| match t {
                        InferredType::Sequence(s) => s,
                        _ => unreachable!("kept only sequences"),
                    })
                    .collect();
                let to = merge_seqs(&refs, order, trace);
                trace(&|| Widening::Sequences {
                    members: seqs.clone(),
                    to: to.clone(),
                });
                out.push(to);
            }
        }
    }
}

/// The one type above two union-free arms short of a union, if the lattice
/// has one:
/// - equal → that type
/// - a class and one of its ancestors → the ancestor
/// - two keyed hashes → every key either holds, sorted by key so the join
///   is commutative and its bytes don't depend on arm order; each key's
///   values [`join`]ed. Other hash shapes → `HashRef`
/// - `Bool` ⊔ `Numeric` → `Numeric`, where the language declares
///   [`Subsumption::BoolIntoNumeric`]
fn join_precise(
    a: &InferredType,
    b: &InferredType,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> Option<InferredType> {
    use InferredType as T;
    crate::util::query_budget::charge_work(1);
    if a == b {
        return Some(a.clone());
    }
    if let Some(node) = super::recursion::join_placeholders(a, b, order) {
        return Some(node);
    }
    if order.holds(Subsumption::ClassNameIsClass) {
        match (a, b) {
            (T::RefTagOf { names: Some(c), .. }, other) | (other, T::RefTagOf { names: Some(c), .. })
                if other.class_name().is_some() && other.class_name() == c.class_name() =>
            {
                return Some(other.clone());
            }
            _ => {}
        }
    }
    match (a.class_name(), b.class_name()) {
        // TODO(brand-join): one class spelled two ways (a mark, a
        // parametric flavor) stays two arms until the join agrees on the
        // base and keeps the shared marks (docs/adr/brands.md).
        (Some(x), Some(y)) if x == y => return None,
        (Some(x), Some(y)) if order.isa(x, y) => return Some(b.clone()),
        (Some(x), Some(y)) if order.isa(y, x) => return Some(a.clone()),
        (Some(_), Some(_)) => return None,
        // An object and a hash overlap without either holding the other: an
        // object may be no hash (`bless [], C`, a core `class`), and a bare
        // `HashRef` may be blessed into any class. Two arms.
        (Some(_), None) | (None, Some(_)) => return None,
        (None, None) => {}
    }
    if order.holds(Subsumption::ListIntoMap) {
        // Every list is a map there, the one nothing is known of as much
        // as a measured one, and it meets every map as one: a list that
        // joined some maps and stood beside others would land in whichever
        // arm it met first.
        let as_map = |t: &InferredType| match t {
            T::Sequence(seq) => Some(seq.as_keyed(order)),
            T::ArrayRef => Some(InferredType::map_of(T::Numeric, T::Unknown, ListForm::Ref)),
            _ => None,
        };
        // A map nothing is known of takes in either form, as it does of
        // a keyed shape.
        let form = |t: &InferredType| match t {
            T::HashWithKeys { form, .. } => *form,
            _ => ListForm::Ref,
        };
        for (list, map) in [(a, b), (b, a)] {
            if let Some(keyed) = as_map(list).filter(|keyed| *map == T::HashRef || (map.is_hash_shaped() && form(keyed) == form(map))) {
                return join_precise(&keyed, map, order, trace);
            }
        }
    }
    match (a, b) {
        // A list's values and a reference to one are two values a read
        // tells apart (a list read counts one, the other many): two arms.
        (T::HashWithKeys { form: fa, .. }, T::HashWithKeys { form: fb, .. }) if fa != fb => None,
        (T::Sequence(sa), T::Sequence(sb)) if sa.form != sb.form => None,
        (
            T::HashWithKeys {
                keys: ka,
                rest: ra,
                form,
            },
            T::HashWithKeys {
                keys: kb, rest: rb, ..
            },
        ) => {
            debug_assert!(ka.is_in_order() && kb.is_in_order(), "a shape's keys are made in order (`SharedKeys::in_order`)");
            let rest = join_key_rests(ra.as_ref(), rb.as_ref(), order, trace);
            // Two shapes that each share their parts meet the same pair of
            // lists once per path to it: joined once, remembered for the
            // rest of the outermost join. The entry holds both lists and
            // both rests, so neither address is reused while it stands.
            let pair = (ka.nests() && kb.nests()).then(|| (ka.addr(), kb.addr()));
            let _scope = SharedJoins::enter();
            if let Some(keys) = pair.and_then(|p| SharedJoins::get(p, ra, rb)) {
                return Some(T::HashWithKeys {
                    keys,
                    rest,
                    form: *form,
                });
            }
            let keys = join_keys(ka, ra.as_ref(), kb, rb.as_ref(), order, trace);
            if let Some(pair) = pair {
                SharedJoins::put(
                    pair,
                    (ka.clone(), kb.clone(), ra.clone(), rb.clone(), keys.clone()),
                );
            }
            Some(T::HashWithKeys {
                keys,
                rest,
                form: *form,
            })
        }
        // `HashRef` beside a shaped hash: the shape's keys stay readable,
        // the bare hash's part answers anything.
        // A shape with no keys whose rest takes anything is `HashRef`, spelled
        // the other way.
        (T::HashRef, h) | (h, T::HashRef) if h.is_any_hash() => Some(T::HashRef),
        (T::HashRef, T::HashWithKeys { .. }) | (T::HashWithKeys { .. }, T::HashRef) => None,
        // Tuples of two lengths stay arms with their lengths intact
        // (`(A, B) | (A, B, C)`); past the union cap [`from_arms`] merges
        // them. A list of no known length takes in every list it meets,
        // slot by slot. It cannot pick the ones whose layout sits inside
        // its own: a list two others each admit would join whichever it
        // met first, and the arms left would say the order. By the layouts
        // alone, never by what the slots hold: a recursion's join is made
        // on the heads before any slot is solved
        // (`recursion::Graph::join_skels`), so a head that waited on its
        // slots would be one head there and another once they are known.
        // Two lists of one layout lose which value went with which slot:
        // `(Int, Str) | (Str, Int)` is `(Int|Str, Int|Str)`; no read tells
        // them apart.
        // TODO(tuple-arm-pairing): when a guard narrows on one slot's value
        // (`if ($t->[0] eq 'ok') { $t->[1] }`), same-layout arms must survive
        // the join: re-split them once the slots are solved, or give slots
        // literal types. Owner: the array-types design thread.
        (T::Sequence(sa), T::Sequence(sb)) => join_seqs(sa, sb, order, trace),
        // An array nothing is known of is a list of any length of values
        // nothing names, and joins as that list does: what the other list
        // holds stays as what a slot may hold (`X | …`). Taking the list
        // in whole would drop those arms, or keep them, by whether the
        // list met this array before or after a list that kept them. A
        // list's values are no reference, so they stay an arm beside it.
        (T::ArrayRef, T::Sequence(seq)) | (T::Sequence(seq), T::ArrayRef) => (seq.form == ListForm::Ref).then(|| {
            let any = Seq::new(Vec::new(), vec![Held::raw(T::Unknown)], Vec::new(), ListForm::Ref);
            merge_seqs(&[&any, seq], order, trace)
        }),
        (T::Bool, T::Numeric) | (T::Numeric, T::Bool) if order.holds(Subsumption::BoolIntoNumeric) => {
            Some(T::Numeric)
        }
        // Tags naming different subjects (or a tag and a literal) are all
        // strings; what one arm's tag says about its subject the join can't keep.
        _ if a.is_string() && b.is_string() => Some(T::String),
        _ => None,
    }
}

/// Two lists of one form: merged, or `None` for exact tuples of two
/// lengths outside a loop head. Its own function so the memo's locals stay
/// out of [`join_precise`]'s frame, which every nested join recurses
/// through.
fn join_seqs(
    sa: &Seq,
    sb: &Seq,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> Option<InferredType> {
    // At a loop head, lists of one form merge at every depth.
    let tuples_apart = sa.is_exact() && sb.is_exact() && sa.slots().len() != sb.slots().len();
    if !order.merges_lists() && tuples_apart {
        return None;
    }
    // Two lists that share their parts meet the same pair of slot lists once
    // per path to it, as keyed shapes do: merged once, remembered for the
    // rest of the outermost join. Unremembered, a recursion's lists are
    // merged once per path through it.
    let pair = (sa.slots.nests() && sb.slots.nests()).then(|| (sa.slots.addr(), sb.slots.addr()));
    let _scope = SharedJoins::enter();
    if let Some(merged) = pair.and_then(|p| SharedJoins::get_seq(p, sa, sb, order.merges_lists())) {
        return Some(merged);
    }
    let merged = merge_seqs(&[sa, sb], order, trace);
    if let Some(p) = pair {
        SharedJoins::put_seq(p, (sa.clone(), sb.clone(), order.merges_lists(), merged.clone()));
    }
    Some(merged)
}

/// Every key either shape names. A key both name joins its values; a key
/// one names is not proven present after the join, so its slot is hoped
/// for, joined with what the other side's rest holds.
///
/// A key nothing types holds a value nothing names, and joins as one: the
/// typed side stays as what the key may hold (`X | …`), the way an untyped
/// arm leaves any join. Were it to add nothing instead, it could not carry
/// the mark of a key one side lacks, and the mark would be there or not by
/// the order the shapes met.
fn join_keys(
    ka: &SharedKeys,
    ra: Option<&KeyRest>,
    kb: &SharedKeys,
    rb: Option<&KeyRest>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> SharedKeys {
    // Borrowed, never copied: a slot's term is boxed, and a copy per key
    // per join was most of a join's cost.
    let unknown = Held::raw(InferredType::Unknown);
    fn slot_or<'a>(v: &'a Option<Held>, unknown: &'a Held) -> &'a Held {
        v.as_ref().unwrap_or(unknown)
    }
    // On the slot, so a placeholder of the graph settling a recursion
    // carries the mark too.
    let one_sided = |v: &Option<Held>,
                     other_rest: Option<&KeyRest>,
                     trace: &mut dyn FnMut(&dyn Fn() -> Widening)| {
        let v = slot_or(v, &unknown);
        match other_rest {
            Some(r) => super::recursion::join_slots(v, &r.value, order, trace),
            None => v.clone(),
        }
        .hoped(true)
    };
    // Both sides hold their keys in `key_order`: one walk over the two
    // gives every key once, already in order.
    let mut keys: Vec<(String, Option<Held>)> = Vec::with_capacity(ka.len().max(kb.len()));
    let (mut i, mut j) = (0, 0);
    while i < ka.len() || j < kb.len() {
        let side = match (ka.get(i), kb.get(j)) {
            (Some((x, _)), Some((y, _))) => key_order(x, y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, _) => std::cmp::Ordering::Greater,
        };
        match side {
            std::cmp::Ordering::Equal => {
                let ((k, va), (_, vb)) = (&ka[i], &kb[j]);
                keys.push((k.clone(), Some(super::recursion::join_slots(slot_or(va, &unknown), slot_or(vb, &unknown), order, trace))));
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => {
                let (k, va) = &ka[i];
                keys.push((k.clone(), Some(one_sided(va, rb, trace))));
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                let (k, vb) = &kb[j];
                keys.push((k.clone(), Some(one_sided(vb, ra, trace))));
                j += 1;
            }
        }
    }
    SharedKeys::in_order(keys)
}

/// A slot proven present that holds a value nothing names: what a key
/// with no value says.
fn untyped(slot: &Held) -> bool {
    !slot.is_hoped() && *slot.term() == InferredType::Unknown
}

/// Arms that are all lists of one form, merged structurally at once
/// ([`merge_seqs`]): what a loop head holds, so a list a loop appends to
/// settles in two passes instead of growing one union arm per pass
/// (`docs/adr/sequence-types.md` §Writes). A union arm is each of its own
/// arms: the join is associative, so a head entered holding two lists
/// merges them with the pass's as it would three arms. `None` when an arm
/// is no list.
pub fn merge_list_arms(arms: &[InferredType], order: &dyn TypeOrder) -> Option<InferredType> {
    fn lists<'a>(arm: &'a InferredType, out: &mut Vec<&'a Seq>) -> Option<()> {
        match arm {
            InferredType::Sequence(s) => out.push(s),
            InferredType::Union(inner) => inner.iter().try_for_each(|a| lists(a, out))?,
            _ => return None,
        }
        Some(())
    }
    let mut seqs: Vec<&Seq> = Vec::with_capacity(arms.len());
    arms.iter().try_for_each(|a| lists(a, &mut seqs))?;
    let form = seqs.first()?.form;
    if seqs.len() < 2 || seqs.iter().any(|s| s.form != form) {
        return None;
    }
    // The passes also nest what they copy (`push @a, [@a]`): each pass's
    // copy is a list one longer than the last, so the lists a slot may hold
    // merge the same way, at every depth, or they grow an arm per pass.
    Some(as_one_join(order, &mut |_| {}, |trace| merge_seqs(&seqs, &LoopHead(order), trace)))
}

/// The order a loop head joins under: the language's, where lists merge
/// at every depth (`TypeOrder::merges_lists`).
struct LoopHead<'o>(&'o dyn TypeOrder);

impl TypeOrder for LoopHead<'_> {
    fn isa(&self, child: &str, ancestor: &str) -> bool {
        self.0.isa(child, ancestor)
    }

    fn common_class(&self, classes: &[&str]) -> Option<String> {
        self.0.common_class(classes)
    }

    fn holds(&self, rule: Subsumption) -> bool {
        self.0.holds(rule)
    }

    fn ancestry_closed(&self, class: &str) -> bool {
        self.0.ancestry_closed(class)
    }

    fn merges_lists(&self) -> bool {
        true
    }
}

/// Sequences merged into one: what a single container's own slots use, and
/// what a join widens sequence arms to past the union cap. The result is
/// order-free in its inputs, so a fold over arms answers the same in any
/// order.
///
/// Exact tuples of one length merge slot by slot. Otherwise the merge is the
/// least list of the open family holding every side (the solver's L7, Lean
/// Lists5.lean `lj_least`): the prefix is the shortest prefix; the repeated
/// group's length is the gcd of every side's group length and every side's
/// overhang past that prefix; group slot `k` joins every position `i` past
/// the prefix with `(i - p) mod g = k`, an open side's taken over its
/// overhang and one lap of its group, which covers it. A rest of one unknown
/// slot and nothing else is `ArrayRef`, the one spelling of an array nothing
/// is known about.
///
/// The sides share one [`ListForm`]; the join never merges two forms.
pub(super) fn merge_seqs(
    seqs: &[&Seq],
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> InferredType {
    let form = seqs[0].form;
    let fold = |slots: &mut dyn Iterator<Item = &Held>,
                trace: &mut dyn FnMut(&dyn Fn() -> Widening)|
     -> Held {
        let first = slots.next().expect("a slot to fold").clone();
        slots.fold(first, |acc, s| {
            super::recursion::join_slots(&acc, s, order, trace)
        })
    };
    // (slots, prefix length, group length); an open list holds no suffix
    // (`Seq::new`), so its slots are its prefix and one lap of its group.
    let sides: Vec<(&[Held], usize, usize)> = seqs
        .iter()
        .map(|s| {
            let slots: &[Held] = &s.slots()[..];
            if s.is_exact() { (slots, slots.len(), 0) } else { (slots, s.prefix().len(), slots.len() - s.prefix().len()) }
        })
        .collect();
    fn gcd(a: usize, b: usize) -> usize {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let p = sides.iter().map(|s| s.1).min().unwrap_or(0);
    let g = sides.iter().fold(0, |acc, s| gcd(gcd(acc, s.2), s.1 - p));
    let prefix: Vec<Held> = (0..p).map(|i| fold(&mut sides.iter().map(|s| &s.0[i]), trace)).collect();
    if g == 0 {
        return InferredType::Sequence(Seq::tuple(SharedSeq::new(prefix), form));
    }
    let rest: Vec<Held> = (0..g)
        .map(|k| {
            let mut parts = sides.iter().flat_map(|&(slots, _, _)| (p..slots.len()).filter(move |i| (i - p) % g == k).map(move |i| &slots[i]));
            fold(&mut parts, trace)
        })
        .collect();
    // `ArrayRef` is a reference to a list of anything; a list of values
    // read nowhere is still values, never a reference to them.
    let merged = Seq::new(prefix, rest, Vec::new(), form);
    if merged.is_any_array() {
        return InferredType::ArrayRef;
    }
    InferredType::Sequence(merged)
}

/// The rest of two keyed shapes joined: either side's when only one has
/// one, each half joined when both do.
fn join_key_rests(
    a: Option<&KeyRest>,
    b: Option<&KeyRest>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> Option<KeyRest> {
    match (a, b) {
        (Some(a), Some(b)) => Some(KeyRest {
            key: super::recursion::join_slots(&a.key, &b.key, order, trace),
            value: super::recursion::join_slots(&a.value, &b.value, order, trace),
        }),
        (a, b) => a.or(b).cloned(),
    }
}

/// One rewrite over a value: `pre` replaces a node without descending,
/// `post` a node whose parts are already rewritten; both answer values,
/// never a recursion. A shared list is rewritten once per rewrite however
/// many times the value holds it, and a part nothing changed keeps its
/// allocation, so a rewrite is linear in the DAG and leaves it one.
struct Rewrite<'f> {
    pre: &'f mut dyn FnMut(&InferredType) -> Option<InferredType>,
    post: &'f mut dyn FnMut(&InferredType) -> Option<InferredType>,
    /// By the shared list a node holds: each node met holding it (a node is
    /// more than its list, so the node is the key's second half) and what it
    /// rewrote to.
    /// Keyed by whether the node stood inside a recursion's defs, where
    /// its unions are gathered, not joined (`in_defs`).
    done: std::collections::HashMap<(usize, bool), Vec<(InferredType, Option<InferredType>)>, crate::model::witnesses::FixedState>,
    /// Each recursion rewritten, by its defs: what each def is now.
    recursions: std::collections::HashMap<usize, Option<Vec<InferredType>>, crate::model::witnesses::FixedState>,
    /// How many recursions' defs the rewrite stands inside: a def's arms
    /// may hold its back-references, free there, which no join outside the
    /// recursion's graph can read, so they are gathered as they are and
    /// the defs settled again whole (`recanon`).
    in_defs: u32,
}

impl Held {
    fn rewrite_in(&self, rw: &mut Rewrite) -> Option<Held> {
        match self.term() {
            InferredType::Rec(r) => {
                let defs = r.defs();
                if !rw.recursions.contains_key(&defs.addr()) {
                    // Shapes the rewrite made alike are one shape, so the
                    // recursion is settled again.
                    rw.in_defs += 1;
                    let now = rewrite_all(defs, rw);
                    rw.in_defs -= 1;
                    let now = now.map(|defs| super::recursion::recanon(&Shared::new(defs), r));
                    rw.recursions.insert(defs.addr(), now);
                }
                let hoped = self.hoped;
                rw.recursions[&defs.addr()]
                    .as_ref()
                    .map(|now| Held::raw(now[r.root() as usize].clone()).hoped(hoped))
            }
            InferredType::RecVar(_) => None,
            t => t.rewrite_in(rw).map(|t| Held::new(t).hoped(self.hoped)),
        }
    }

    fn any_node_in(
        &self,
        f: &mut dyn FnMut(&InferredType) -> bool,
        seen: &mut std::collections::HashSet<usize, crate::model::witnesses::FixedState>,
    ) -> bool {
        match self.term() {
            t @ InferredType::Rec(r) => {
                f(t) || (seen.insert(r.defs().addr()) && r.defs().iter().any(|d| d.any_node_in(f, seen)))
            }
            t => t.any_node_in(f, seen),
        }
    }

    fn any_node_marked_in(
        &self,
        m: NodeMark,
        f: &mut dyn FnMut(&InferredType) -> bool,
        seen: &mut std::collections::HashSet<usize, crate::model::witnesses::FixedState>,
    ) -> bool {
        match self.term() {
            t @ InferredType::Rec(r) => {
                f(t) || r.defs().holds_mark(m) && seen.insert(r.defs().addr()) && r.defs().iter().any(|d| d.any_node_marked_in(m, f, seen))
            }
            t => t.any_node_marked_in(m, f, seen),
        }
    }

    fn holds_mark(&self, m: NodeMark) -> bool {
        self.any_node_marked_in(m, &mut |t| t.is_mark(m), &mut Default::default())
    }
}

impl InferredType {
    /// This value rewritten by `pre` and `post` (`Rewrite`), or `None`
    /// where neither changed anything.
    pub fn rewrite(
        &self,
        pre: &mut dyn FnMut(&InferredType) -> Option<InferredType>,
        post: &mut dyn FnMut(&InferredType) -> Option<InferredType>,
    ) -> Option<InferredType> {
        self.rewrite_in(&mut Rewrite { pre, post, done: Default::default(), recursions: Default::default(), in_defs: 0 })
    }

    fn rewrite_in(&self, rw: &mut Rewrite) -> Option<InferredType> {
        with_stack_headroom(|| self.rewrite_node(rw))
    }

    fn rewrite_node(&self, rw: &mut Rewrite) -> Option<InferredType> {
        // A rewrite of one large value is where a single join can run on
        // without end: a spent query rewrites nothing further.
        if crate::util::query_budget::spent().is_some() {
            return None;
        }
        let out = self.rewrite_node_parts(rw);
        if out.is_some() {
            crate::util::query_budget::charge_bytes(REWRITTEN_NODE_BYTES);
        }
        out
    }

    fn rewrite_node_parts(&self, rw: &mut Rewrite) -> Option<InferredType> {
        use InferredType as T;
        if let Some(t) = (rw.pre)(self) {
            return Some(t);
        }
        let shared = match self {
            T::HashWithKeys { keys, .. } if keys.nests() => Some(keys.addr()),
            T::Sequence(seq) if seq.slots().nests() => Some(seq.slots().addr()),
            _ => None,
        }
        .map(|k| (k, rw.in_defs > 0));
        if let Some(done) = shared.and_then(|k| rw.done.get(&k)).and_then(|met| met.iter().find(|(node, _)| node == self)) {
            return done.1.clone();
        }
        let parts: Option<T> = match self {
            T::HashWithKeys { keys, rest, form } => {
                let new: Vec<Option<Held>> = keys.iter().map(|(_, v)| v.as_ref().and_then(|s| s.rewrite_in(rw))).collect();
                let new_rest = rest.as_ref().map(|r| (r.key.rewrite_in(rw), r.value.rewrite_in(rw)));
                let rest_changed = new_rest.as_ref().is_some_and(|(k, v)| k.is_some() || v.is_some());
                (rest_changed || new.iter().any(Option::is_some)).then(|| T::HashWithKeys {
                    // A slot rewritten to a value nothing names is a key nothing
                    // types, spelled the one way (`SharedKeys::in_order`).
                    keys: keys.iter().zip(new).map(|((k, v), n)| (k.clone(), match n { Some(n) => (!untyped(&n)).then_some(n), None => v.clone() })).collect(),
                    rest: rest.as_ref().zip(new_rest).map(|(r, (k, v))| KeyRest {
                        key: k.unwrap_or_else(|| r.key.clone()),
                        value: v.unwrap_or_else(|| r.value.clone()),
                    }),
                    form: *form,
                })
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                let new: Vec<Option<Held>> = elems.iter().map(|s| s.rewrite_in(rw)).collect();
                new.iter().any(Option::is_some).then(|| {
                    T::Sequence(seq.with_slots(elems.iter().zip(new).map(|(s, n)| n.unwrap_or_else(|| s.clone())).collect()))
                })
            }
            T::Parametric(ParametricType::Instance { base, args }) => {
                rewrite_all(args, rw).map(|args| T::Parametric(ParametricType::Instance { base: base.clone(), args }))
            }
            // Two arms the rewrite made alike are one arm.
            T::Union(arms) => rewrite_all(arms, rw).map(|arms| match rw.in_defs {
                0 => join_all(&arms, &Unordered).unwrap_or(InferredType::Unknown),
                _ => gathered_arms(arms),
            }),
            // A wrapper over what the rewrite made a wrapped value is one
            // wrapper, spelled as the join spells it (`Open(Open(T))` is
            // `Open(T)`), as a union's alike arms are one arm.
            T::Optional(t) => t.rewrite_in(rw).map(|t| match rw.in_defs {
                0 => join(&t, &T::Undef, &Unordered),
                _ => T::Optional(Box::new(t)),
            }),
            T::Open(t) => t.rewrite_in(rw).map(|t| match rw.in_defs {
                0 => join(&t, &T::Unknown, &Unordered),
                _ => T::Open(Box::new(t)),
            }),
            // Absence is a fact beside the value (`hoped`): a held value the
            // rewrite found untyped is still a part that may be missing.
            T::Hopefully(t) => t.rewrite_in(rw).map(InferredType::hoped),
            T::TypeConstraintOf(Some(t)) => t
                .rewrite_in(rw)
                .map(|t| T::TypeConstraintOf(Some(Box::new(t)))),
            T::Branded { base, marks } => base.rewrite_in(rw).map(|base| T::Branded {
                base: Box::new(base),
                marks: marks.clone(),
            }),
            T::Pending {
                pass,
                so_far: Some(t),
                part,
            } => t.rewrite_in(rw).map(|t| T::Pending {
                pass: *pass,
                so_far: Some(Box::new(t)),
                part: part.clone(),
            }),
            T::ClassName(_)
            | T::FirstParam { .. }
            | T::HashRef
            | T::ArrayRef
            | T::CodeRef { .. }
            | T::Regexp
            | T::Numeric
            | T::String
            | T::Parametric(ParametricType::ResultSet { .. })
            | T::Parametric(ParametricType::Row { .. })
            | T::TypeConstraintOf(None)
            | T::Undef
            | T::Bool
            | T::Unknown
            | T::RefTagOf { .. }
            | T::Never
            | T::Rec(_)
            | T::RecVar(_)
            // A term names no pass (none is laid over a pending binder), so
            // nothing settles inside it.
            | T::Lazy(_)
            | T::Pending { so_far: None, .. } => None,
        };
        let out = match (rw.post)(parts.as_ref().unwrap_or(self)) {
            Some(t) => Some(t),
            None => parts,
        };
        if let Some(k) = shared {
            // The memo holds an entry per node met, which a rewrite nested in
            // a `post` (a widening's merged lists) keeps alive under the one
            // that called it: charged as it is kept, or a deep one outgrows
            // the query's bytes uncounted.
            crate::util::query_budget::charge_bytes(REWRITE_MEMO_ENTRY_BYTES);
            // Most lists are met as one node: a list that grew by the default
            // step would hold room for four.
            rw.done.entry(k).or_insert_with(|| Vec::with_capacity(1)).push((self.clone(), out.clone()));
        }
        out
    }

    /// `f` over every node of this value, a shared list's once however
    /// many times the value holds it; stops at the first `true`, which it
    /// returns.
    pub fn any_node(&self, f: &mut dyn FnMut(&InferredType) -> bool) -> bool {
        self.any_node_in(f, &mut Default::default())
    }

    /// `any_node` past the shared lists `seen` already names: a list met
    /// there is passed over, and every list met here is added to it.
    pub(crate) fn any_node_beyond(
        &self,
        seen: &mut std::collections::HashSet<usize, crate::model::witnesses::FixedState>,
        f: &mut dyn FnMut(&InferredType) -> bool,
    ) -> bool {
        self.any_node_in(f, seen)
    }

    /// Whether any node of this value is of mark `m` (`any_node` with that
    /// test), each shared list below answered by what it remembers.
    pub(crate) fn holds_mark(&self, m: NodeMark) -> bool {
        self.any_node_marked(m, &mut |t| t.is_mark(m))
    }

    fn is_mark(&self, m: NodeMark) -> bool {
        match m {
            NodeMark::Pass => matches!(self, InferredType::Pending { .. }),
            NodeMark::Invocant => matches!(self, InferredType::FirstParam { .. }),
            NodeMark::Nests => self.holds_shared(),
            NodeMark::Lazy => matches!(self, InferredType::Lazy(_)),
        }
    }

    /// `any_node` where `f` can only answer `true` on a node of mark `m`: a
    /// shared list holding none is passed over without a walk.
    pub(crate) fn any_node_marked(&self, m: NodeMark, f: &mut dyn FnMut(&InferredType) -> bool) -> bool {
        self.any_node_marked_in(m, f, &mut Default::default())
    }

    fn any_node_marked_in(
        &self,
        m: NodeMark,
        f: &mut dyn FnMut(&InferredType) -> bool,
        seen: &mut std::collections::HashSet<usize, crate::model::witnesses::FixedState>,
    ) -> bool {
        use InferredType as T;
        if f(self) {
            return true;
        }
        with_stack_headroom(|| match self {
            T::HashWithKeys { keys, rest, .. } => {
                rest.as_ref().is_some_and(|r| r.key.any_node_marked_in(m, f, seen) || r.value.any_node_marked_in(m, f, seen))
                    || keys.holds_mark(m)
                        && (!keys.nests() || seen.insert(keys.addr()))
                        && keys.iter().filter_map(|(_, v)| v.as_ref()).any(|s| s.any_node_marked_in(m, f, seen))
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                elems.holds_mark(m) && (!elems.nests() || seen.insert(elems.addr())) && elems.iter().any(|s| s.any_node_marked_in(m, f, seen))
            }
            T::Parametric(ParametricType::Instance { args, .. }) => args.iter().any(|t| t.any_node_marked_in(m, f, seen)),
            T::Union(arms) => arms.iter().any(|t| t.any_node_marked_in(m, f, seen)),
            T::Optional(t)
            | T::Open(t)
            | T::Hopefully(t)
            | T::TypeConstraintOf(Some(t))
            | T::Pending {
                so_far: Some(t), ..
            } => t.any_node_marked_in(m, f, seen),
            T::Branded { base, .. } => base.any_node_marked_in(m, f, seen),
            // A recursion is settled from shapes no pass names any more, but
            // a slot in it may still hold a lazy right side.
            T::Rec(r) if matches!(m, NodeMark::Lazy) => {
                let defs = r.defs();
                defs.holds_mark(m) && seen.insert(defs.addr()) && defs.iter().any(|d| d.any_node_marked_in(m, f, seen))
            }
            _ => false,
        })
    }

    /// Does any part of this value hold a lazy right side? No answer that
    /// leaves the registry does.
    pub fn holds_lazy(&self) -> bool {
        self.holds_mark(NodeMark::Lazy)
    }

    /// Nodes this value has written out as a tree, a shared list counted
    /// at every place it stands (as the wire's `Ref`s expand); saturates.
    /// Linear in the value as held: a shared list is sized once.
    pub fn expanded_nodes(&self) -> u64 {
        type Sizes = std::collections::HashMap<usize, u64, crate::model::witnesses::FixedState>;
        fn held(h: &Held, sizes: &mut Sizes) -> u64 {
            match h.term() {
                InferredType::Rec(r) => {
                    let defs = r.defs();
                    if let Some(n) = sizes.get(&defs.addr()) {
                        return *n;
                    }
                    sizes.insert(defs.addr(), 1);
                    let n = defs.iter().fold(1u64, |n, d| n.saturating_add(go(d, sizes)));
                    sizes.insert(defs.addr(), n);
                    n
                }
                t => go(t, sizes),
            }
        }
        fn go(t: &InferredType, sizes: &mut Sizes) -> u64 {
            use InferredType as T;
            1u64.saturating_add(with_stack_headroom(|| match t {
                T::HashWithKeys { keys, rest, .. } => {
                    let r = rest.as_ref().map_or(0, |r| held(&r.key, sizes).saturating_add(held(&r.value, sizes)));
                    let k = match keys.nests().then(|| sizes.get(&keys.addr()).copied()).flatten() {
                        Some(n) => n,
                        None => {
                            let n = keys.iter().filter_map(|(_, v)| v.as_ref()).fold(0u64, |n, s| n.saturating_add(1).saturating_add(held(s, sizes)));
                            if keys.nests() {
                                sizes.insert(keys.addr(), n);
                            }
                            n
                        }
                    };
                    r.saturating_add(k)
                }
                T::Sequence(seq) => {
                    let elems = seq.slots();
                    match elems.nests().then(|| sizes.get(&elems.addr()).copied()).flatten() {
                        Some(n) => n,
                        None => {
                            let n = elems.iter().fold(0u64, |n, s| n.saturating_add(held(s, sizes)));
                            if elems.nests() {
                                sizes.insert(elems.addr(), n);
                            }
                            n
                        }
                    }
                }
                T::Parametric(ParametricType::Instance { args, .. }) => args.iter().fold(0u64, |n, t| n.saturating_add(go(t, sizes))),
                T::Union(arms) => arms.iter().fold(0u64, |n, t| n.saturating_add(go(t, sizes))),
                T::Optional(t)
                | T::Open(t)
                | T::Hopefully(t)
                | T::TypeConstraintOf(Some(t))
                | T::Pending {
                    so_far: Some(t), ..
                } => go(t, sizes),
                T::Branded { base, .. } => go(base, sizes),
                _ => 0,
            }))
        }
        go(self, &mut Sizes::default())
    }

    fn any_node_in(
        &self,
        f: &mut dyn FnMut(&InferredType) -> bool,
        seen: &mut std::collections::HashSet<usize, crate::model::witnesses::FixedState>,
    ) -> bool {
        use InferredType as T;
        if f(self) {
            return true;
        }
        with_stack_headroom(|| match self {
            T::HashWithKeys { keys, rest, .. } => {
                rest.as_ref().is_some_and(|r| r.key.any_node_in(f, seen) || r.value.any_node_in(f, seen))
                    || (!keys.nests() || seen.insert(keys.addr()))
                        && keys.iter().filter_map(|(_, v)| v.as_ref()).any(|s| s.any_node_in(f, seen))
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                (!elems.nests() || seen.insert(elems.addr())) && elems.iter().any(|s| s.any_node_in(f, seen))
            }
            T::Parametric(ParametricType::Instance { args, .. }) => args.iter().any(|t| t.any_node_in(f, seen)),
            T::Union(arms) => arms.iter().any(|t| t.any_node_in(f, seen)),
            T::Optional(t)
            | T::Open(t)
            | T::Hopefully(t)
            | T::TypeConstraintOf(Some(t))
            | T::Pending {
                so_far: Some(t), ..
            } => t.any_node_in(f, seen),
            T::Branded { base, .. } => base.any_node_in(f, seen),
            _ => false,
        })
    }
}

/// The bytes a rewrite charges the query for each node it builds anew.
const REWRITTEN_NODE_BYTES: u64 = 64;
/// The bytes a rewrite's memo keeps per node it remembers: the node, what
/// it rewrote to, and the list's slot in the map.
const REWRITE_MEMO_ENTRY_BYTES: u64 = (std::mem::size_of::<(InferredType, Option<InferredType>)>()
    + std::mem::size_of::<(usize, Vec<(InferredType, Option<InferredType>)>)>()) as u64;

/// Arms gathered into one union without joining them: nested unions
/// flattened, equal arms once. Only for a recursion's def, which `recanon`
/// settles whole after.
fn gathered_arms(arms: Vec<InferredType>) -> InferredType {
    let mut out: Vec<InferredType> = Vec::new();
    for a in arms {
        match a {
            InferredType::Union(inner) => out.extend(inner.0),
            a => out.push(a),
        }
    }
    out.sort();
    out.dedup();
    match out.len() {
        0 => InferredType::Unknown,
        1 => out.pop().expect("one arm"),
        _ => InferredType::Union(UnionArms(out)),
    }
}

fn rewrite_all(ts: &[InferredType], rw: &mut Rewrite) -> Option<Vec<InferredType>> {
    let new: Vec<Option<InferredType>> = ts.iter().map(|t| t.rewrite_in(rw)).collect();
    new.iter().any(Option::is_some).then(|| ts.iter().zip(new).map(|(t, n)| n.unwrap_or_else(|| t.clone())).collect())
}

/// `join` over every type in `types`, as one join ([`as_one_join`]): the
/// same answer in whatever order they stand. `None` for an empty list.
pub fn join_all(types: &[InferredType], order: &dyn TypeOrder) -> Option<InferredType> {
    join_all_traced_by(types, order, &mut |_| {})
}

/// [`join_all`], with every widening step it took.
pub fn join_all_traced(types: &[InferredType], order: &dyn TypeOrder) -> Option<(InferredType, Vec<Widening>)> {
    let mut steps = Vec::new();
    let t = join_all_traced_by(types, order, &mut |w| steps.push(w()))?;
    Some((t, steps))
}

pub(super) fn join_all_traced_by(
    types: &[InferredType],
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> Option<InferredType> {
    let (first, rest) = types.split_first()?;
    Some(as_one_join(order, trace, |trace| rest.iter().fold(first.clone(), |acc, t| join_exact(&acc, t, order, trace))))
}

/// Join return/branch arms where some arm may be `undef` (a bare
/// `return;`, `return undef`, or an `undef` branch): the value arms'
/// [`join_all`], joined with `Undef` when an undef arm exists —
/// `{Foo, undef} → Optional<Foo>`, `{Foo, Bar, undef} → Optional<Bar|Foo>`.
/// Only-undef arms stay `None` (no useful value type). See
/// `docs/adr/optional-types.md`.
pub fn join_return_arms(
    value_types: &[InferredType],
    has_undef_arm: bool,
    order: &dyn TypeOrder,
) -> Option<InferredType> {
    let base = join_all(value_types, order)?;
    // Arms that all leave beside an undef arm: only undef comes back.
    if base.is_never() && has_undef_arm {
        return None;
    }
    Some(if has_undef_arm { join(&base, &InferredType::Undef, order) } else { base })
}


impl From<Vec<InferredType>> for Shared<Held> {
    fn from(v: Vec<InferredType>) -> Self {
        v.into_iter().collect()
    }
}

impl FromIterator<InferredType> for Shared<Held> {
    fn from_iter<I: IntoIterator<Item = InferredType>>(i: I) -> Self {
        Shared::new(i.into_iter().map(Held::new).collect())
    }
}

/// Tests read a slot as it is written, a recursion unopened.
#[cfg(test)]
impl std::ops::Deref for Held {
    type Target = InferredType;
    fn deref(&self) -> &InferredType {
        &self.term
    }
}

#[cfg(test)]
impl PartialEq<InferredType> for Held {
    fn eq(&self, other: &InferredType) -> bool {
        *self.open() == *other
    }
}
