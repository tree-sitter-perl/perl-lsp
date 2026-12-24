//! The shared list a value's parts are held in, and what is learned of
//! one once per allocation.

use super::order::{Ancestry, Subsumption, TypeOrder};
use crate::util::stack::with_stack_headroom;
use serde::{Deserialize, Serialize};

/// A shared list of a value's parts: a keyed shape's keys, a sequence's
/// slots, a recursion's definitions. Clone is a refcount.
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
/// (the value's `rewrite`). The wire form names an allocation the first
/// time it is written and refers to it after.
///
/// A chain of holds is as deep as its source is long, and every walker
/// passes through a list at each level: the ones written here (comparison,
/// `Debug`, serde, `Drop`) are where the derived walks re-enter, so each
/// grows the stack there (`with_stack_headroom`).
#[derive(Clone)]
pub struct Shared<T: HoldsShared>(std::mem::ManuallyDrop<std::sync::Arc<SharedList<T>>>);

/// A shared list and what its walkers have learned of it once: whether it
/// nests shared lists, and whether any node below it is a pass's hold or a
/// method's invocant. A list is immutable once shared (`to_mut` copies or
/// forgets), so each fact is its whole subtree's, found at most once per
/// allocation instead of once per walk (a 4,000-key literal was walked
/// whole by every frame that returned it).
pub struct SharedList<T: HoldsShared> {
    items: Vec<T>,
    facts: std::sync::atomic::AtomicU16,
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
struct ListMemo<T: HoldsShared> {
    /// The list as an escape leaves it ([`Shared::opened_once`]).
    opened: std::sync::OnceLock<Kept<Opened<T>>>,
    /// Any one of its items, joined ([`Shared::joined_once`]).
    joined: std::sync::OnceLock<Kept<Option<T::Joined>>>,
}

/// A value made once, with the order's answers it was made from.
struct Kept<V> {
    value: V,
    answers: Answers,
}

/// What [`Shared::opened_once`] made of a list: the layout it was opened
/// under, and the list it became (`None`: opening changed nothing).
struct Opened<T: HoldsShared> {
    layout: u64,
    list: Option<Shared<T>>,
}

impl<T: HoldsShared> SharedList<T> {
    fn fresh(items: Vec<T>) -> Self {
        SharedList { items, facts: std::sync::atomic::AtomicU16::new(0), memo: std::sync::OnceLock::new() }
    }

    fn memo(&self) -> &ListMemo<T> {
        self.memo.get_or_init(|| Box::new(ListMemo { opened: std::sync::OnceLock::new(), joined: std::sync::OnceLock::new() }))
    }
}

/// One question a [`TypeOrder`] was asked, with its answer.
#[derive(Clone, PartialEq)]
enum Asked {
    Holds(Subsumption, bool),
    Closed(String, bool),
}

impl Asked {
    fn holds_under(&self, order: &dyn TypeOrder) -> bool {
        match self {
            Asked::Holds(rule, yes) => order.holds(*rule) == *yes,
            Asked::Closed(c, yes) => order.ancestry_closed(c) == *yes,
        }
    }
}

/// Everything a value was made from.
struct Answers {
    /// Each class asked about. A join reads which of these stand above
    /// which, and nothing of an ancestor no value names.
    classes: Vec<Ancestry>,
    asked: Vec<Asked>,
}

impl Answers {
    fn hold_under(&self, order: &dyn TypeOrder) -> bool {
        let named = self.classes.iter().map(Ancestry::class).collect();
        self.asked.iter().all(|a| a.holds_under(order))
            && self.classes.iter().all(|told| order.ancestry(told.class()).same_among(told, &named))
    }
}

/// More questions than this and a value is made afresh: replaying them
/// would cost about what making it does.
const KEPT_ANSWERS: usize = 16;

/// A class order that writes down what it is asked: a value made through
/// it is the same under every order that answers the same.
pub struct OrderLog<'a> {
    order: &'a dyn TypeOrder,
    asked: std::cell::RefCell<Vec<Asked>>,
    classes: std::cell::RefCell<Vec<Ancestry>>,
    cut: std::cell::Cell<bool>,
}

impl<'a> OrderLog<'a> {
    pub fn new(order: &'a dyn TypeOrder) -> Self {
        OrderLog { order, asked: Default::default(), classes: Default::default(), cut: Default::default() }
    }

    fn note(&self, a: Asked) {
        let mut asked = self.asked.borrow_mut();
        if asked.len() <= KEPT_ANSWERS && !asked.contains(&a) {
            asked.push(a);
        }
    }

    /// The answers given, or `None` when too many were asked to keep, or a
    /// union was cut early.
    fn answers(self) -> Option<Answers> {
        let (asked, classes) = (self.asked.into_inner(), self.classes.into_inner());
        (asked.len() + classes.len() <= KEPT_ANSWERS && !self.cut.get()).then_some(Answers { classes, asked })
    }
}

impl TypeOrder for OrderLog<'_> {
    fn ancestry(&self, class: &str) -> Ancestry {
        let told = self.order.ancestry(class);
        let mut classes = self.classes.borrow_mut();
        if classes.len() <= KEPT_ANSWERS && !classes.iter().any(|a| a.class() == class) {
            classes.push(told.clone());
        }
        told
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

    fn withholds(&self) -> bool {
        self.order.withholds()
    }

    /// The asker hears of it, so what it was made for is never kept: a
    /// reader of the kept value would not.
    fn note_early_cut(&self) {
        if self.order.withholds() {
            self.cut.set(true);
            self.order.note_early_cut();
        }
    }
}

impl<T: Clone + HoldsShared> Clone for SharedList<T> {
    fn clone(&self) -> Self {
        SharedList::fresh(self.items.clone())
    }
}

impl<T: HoldsShared> std::ops::Deref for SharedList<T> {
    type Target = Vec<T>;
    fn deref(&self) -> &Vec<T> {
        &self.items
    }
}

/// A fact of a whole subtree a [`SharedList`] remembers: (known bit, holds bit).
#[derive(Clone, Copy)]
pub enum NodeMark {
    /// A pass's hold (`Pending`).
    Pass,
    /// A method's own invocant (`FirstParam`).
    Invocant,
    /// A shared list (`HoldsShared`), one level down.
    Nests,
    /// A lazy right side (`Lazy`), which no answer leaving the registry holds.
    Lazy,
    /// A part with no value (`Never`), which a join drops or carries up
    /// (`joined_alone`).
    Never,
    /// A reference back into the recursion around it (`RecVar`), which
    /// means nothing read outside that recursion.
    Back,
}

impl NodeMark {
    fn bits(self) -> (u16, u16) {
        match self {
            NodeMark::Pass => (1, 2),
            NodeMark::Invocant => (4, 8),
            NodeMark::Nests => (16, 32),
            NodeMark::Lazy => (64, 128),
            NodeMark::Never => (256, 512),
            NodeMark::Back => (1024, 2048),
        }
    }
}

impl<T: HoldsShared> SharedList<T> {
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

impl<T: HoldsShared> Drop for Shared<T> {
    fn drop(&mut self) {
        // SAFETY: the one drop of the field, which nothing reads after.
        with_stack_headroom(|| unsafe { std::mem::ManuallyDrop::drop(&mut self.0) })
    }
}
impl<T: HoldsShared> Shared<T> {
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

impl<T: Clone + HoldsShared> Shared<T> {
    /// This list as an escape leaves it, under `layout` (what besides the
    /// items the opening reads: a list's group bounds) and `order`. `open`
    /// answers the opened items, or `None` when opening changes nothing.
    /// Kept on the list ([`ListMemo`]), so every holder of the allocation
    /// opens to one allocation too.
    pub fn opened_once(&self, layout: u64, order: &dyn TypeOrder, open: impl FnOnce(&[T], &dyn TypeOrder) -> Option<Vec<T>>) -> Option<Shared<T>> {
        let kept = self.0.memo.get().and_then(|m| m.opened.get());
        if let Some(done) = kept.filter(|k| k.value.layout == layout && k.answers.hold_under(order)) {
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
    pub fn joined_once(&self, order: &dyn TypeOrder, join: impl FnOnce(&[T], &dyn TypeOrder) -> Option<T::Joined>) -> Option<T::Joined> {
        let kept = self.0.memo.get().and_then(|m| m.joined.get());
        if let Some(done) = kept.filter(|k| k.answers.hold_under(order)) {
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
impl<T: Clone + HoldsShared> Shared<T> {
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

impl<T: HoldsShared> std::ops::Deref for Shared<T> {
    type Target = [T];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: HoldsShared> From<Vec<T>> for Shared<T> {
    fn from(v: Vec<T>) -> Self {
        Shared::new(v)
    }
}

impl<T: HoldsShared> FromIterator<T> for Shared<T> {
    fn from_iter<I: IntoIterator<Item = T>>(i: I) -> Self {
        Shared::new(i.into_iter().collect())
    }
}

impl<'a, T: HoldsShared> IntoIterator for &'a Shared<T> {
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
    use crate::solver::{HashMap, HashSet};

    #[derive(Default)]
    pub(super) struct Tables {
        depth: Cell<u32>,
        /// Pairs found equal.
        pub equal: RefCell<HashSet<(usize, usize)>>,
        /// Allocations written, by the number the wire form names them.
        pub written: RefCell<HashMap<usize, u32>>,
        /// Allocations read back, by that number.
        pub read: RefCell<Vec<std::sync::Arc<dyn std::any::Any + Send + Sync>>>,
        /// The hash of each allocation hashed whole ([`hashed_whole`]).
        pub hashed: RefCell<HashMap<usize, u64>>,
        /// Allocations printed.
        pub printed: RefCell<HashSet<usize>>,
    }

    thread_local! {
        static EQ: Tables = Tables::default();
        static SER: Tables = Tables::default();
        static HASH: Tables = Tables::default();
        static DE: Tables = Tables::default();
        static FMT: Tables = Tables::default();
    }

    #[derive(Clone, Copy)]
    pub(super) enum Kind {
        Eq,
        Ser,
        Hash,
        De,
        Fmt,
    }

    /// Whether a walk of `kind` is under way.
    pub(super) fn under_way(kind: Kind) -> bool {
        table(kind, |t| t.depth.get() > 0)
    }

    fn table<R>(kind: Kind, f: impl FnOnce(&Tables) -> R) -> R {
        let key = match kind {
            Kind::Eq => &EQ,
            Kind::Ser => &SER,
            Kind::Hash => &HASH,
            Kind::De => &DE,
            Kind::Fmt => &FMT,
        };
        key.with(f)
    }

    /// Run `f` inside the walk of `kind`, clearing its tables when the
    /// outermost one ends (an unwind included: a table outliving its walk
    /// would name freed allocations).
    pub(super) fn within<R>(kind: Kind, f: impl FnOnce(&Tables) -> R) -> R {
        table(kind, |t| {
            struct Leave<'a>(&'a Tables);
            impl Drop for Leave<'_> {
                fn drop(&mut self) {
                    let d = self.0.depth.get() - 1;
                    self.0.depth.set(d);
                    if d == 0 {
                        self.0.equal.borrow_mut().clear();
                        self.0.written.borrow_mut().clear();
                        self.0.hashed.borrow_mut().clear();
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

/// What a shared list's items say of themselves.
pub trait HoldsShared {
    /// What a join of the items makes ([`Shared::joined_once`]).
    type Joined: Clone + Send + Sync + 'static;
    /// Whether the item can itself hold shared lists: only then can a walk
    /// meet a list more than once per path, and only then is it remembered.
    fn holds_shared(&self) -> bool;
}

/// What a list's element says of mark `m` below it.
pub trait HoldsMark {
    fn holds_mark_below(&self, m: NodeMark) -> bool;
}
impl<T: HoldsShared> Shared<T> {
    /// Whether any node below this list is of mark `m`, found once per
    /// allocation.
    pub fn holds_mark(&self, m: NodeMark) -> bool
    where
        T: HoldsMark,
    {
        self.0.fact(m, |items| items.iter().any(|t| t.holds_mark_below(m)))
    }
}

impl<T: HoldsShared> Shared<T> {
    /// Whether any item can hold shared lists, found once per allocation.
    pub fn nests(&self) -> bool {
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
/// would walk a shape once per path to it. Such a hash tells two lists apart
/// only by a comparison that follows; one taken in the place of a comparison
/// is [`hashed_whole`].
impl<T: std::hash::Hash + HoldsShared> std::hash::Hash for Shared<T> {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.0.len().hash(h);
        if !self.nests() {
            return self.0.hash(h);
        }
        if shared_walk::under_way(shared_walk::Kind::Hash) {
            shared_walk::within(shared_walk::Kind::Hash, |t| {
                let known = t.hashed.borrow().get(&self.addr()).copied();
                let whole = known.unwrap_or_else(|| {
                    let mut own = std::collections::hash_map::DefaultHasher::new();
                    with_stack_headroom(|| self.0.hash(&mut own));
                    let whole = std::hash::Hasher::finish(&own);
                    t.hashed.borrow_mut().insert(self.addr(), whole);
                    whole
                });
                h.write_u64(whole)
            })
        }
    }
}

/// Hash `x` by all it holds, each shared list walked once: what a digest
/// kept in place of the value takes. Equal values hash equal, however their
/// lists are shared.
pub fn hashed_whole<X: std::hash::Hash>(x: &X, h: &mut impl std::hash::Hasher) {
    shared_walk::within(shared_walk::Kind::Hash, |_| x.hash(h))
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

impl<'de, T: serde::Deserialize<'de> + HoldsShared + Send + Sync + 'static> serde::Deserialize<'de> for Shared<T> {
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
