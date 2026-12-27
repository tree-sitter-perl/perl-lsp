//! A keyed list whose copies share what they do not change.
//!
//! A program builds a hash one key at a time, and every step's value is one
//! somebody may read: `$h{a} = …; $h{b} = …;` has N of them, each with every
//! key before it. Held as one list each, they are N² keys to copy, compare,
//! hash and walk. Held as a tree of short lists, a step makes the lists on
//! the way to its key and shares the rest, and two steps apart by one key
//! are told apart by walking down to it.
//!
//! The tree is a function of the keys alone: a list ends after a key whose
//! hash says so (`rises`), never where the writes that made it happened to
//! split. So two equal lists are the same tree however each was made, they
//! compare list by list, and what is not shared is what differs.

use super::order::TypeOrder;
use super::shared::{shared_walk, Each, Join, Met, HoldsMark, HoldsShared, NodeMark, Shared};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// An item that is filed under a key.
pub trait Keyed {
    fn key(&self) -> &str;
    /// The order the keys stand in.
    fn order(a: &str, b: &str) -> Ordering;
}

/// Up to this many items are one list: most hashes never split.
const WHOLE: usize = 32;

/// How many levels of list end after `key`: one key in sixteen ends its list
/// of items, one of sixteen of those the list of lists above it, and on.
fn rises(key: &str) -> u32 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 32;
    h = h.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (h >> 1).leading_zeros().saturating_sub(1) / 4
}

/// The items under some of the keys: a list of them, or of what stands below.
pub enum Node<T: Keyed + HoldsShared> {
    Items(Shared<T>),
    Below(Shared<Node<T>>),
}

/// The list. Clone is a refcount.
pub struct KeyedList<T: Keyed + HoldsShared>(Node<T>);

impl<T: Keyed + HoldsShared> Clone for Node<T> {
    fn clone(&self) -> Self {
        match self {
            Node::Items(l) => Node::Items(l.clone()),
            Node::Below(l) => Node::Below(l.clone()),
        }
    }
}

impl<T: Keyed + HoldsShared> Clone for KeyedList<T> {
    fn clone(&self) -> Self {
        KeyedList(self.0.clone())
    }
}

impl<T: Keyed + HoldsShared> Node<T> {
    fn len(&self) -> usize {
        match self {
            Node::Items(l) => l.len(),
            Node::Below(l) => l.under(Node::len),
        }
    }

    pub(crate) fn below(kids: Vec<Node<T>>) -> Node<T> {
        Node::Below(Shared::new(kids))
    }

    fn last_key(&self) -> &str {
        match self {
            Node::Items(l) => l.last().expect("no empty list below another").key(),
            Node::Below(l) => l.last().expect("no empty list below another").last_key(),
        }
    }

    fn first_key(&self) -> &str {
        match self {
            Node::Items(l) => l.first().expect("no empty list below another").key(),
            Node::Below(l) => l.first().expect("no empty list below another").first_key(),
        }
    }

    pub(crate) fn addr(&self) -> usize {
        match self {
            Node::Items(l) => l.addr(),
            Node::Below(l) => l.addr(),
        }
    }

    /// How many lists of lists stand over its items.
    fn height(&self) -> u32 {
        match self {
            Node::Items(_) => 0,
            Node::Below(l) => 1 + l.first().expect("no empty list below another").height(),
        }
    }

    /// The nodes of height `h` below it, itself of height `own`.
    fn at_height(&self, own: u32, h: u32, out: &mut Vec<Node<T>>) {
        match self {
            Node::Below(l) if own > h => l.iter().for_each(|k| k.at_height(own - 1, h, out)),
            n => out.push(n.clone()),
        }
    }

    /// The bytes of the lists no holder has counted yet, which count as
    /// counted from now on.
    fn newly_held(&self) -> usize {
        match self {
            Node::Items(l) if l.count_in() => l.own_bytes(),
            Node::Below(l) if l.count_in() => l.own_bytes() + l.iter().map(Node::newly_held).sum::<usize>(),
            _ => 0,
        }
    }

    /// The bytes that go when this holder does.
    fn held_alone(&self) -> usize {
        match self {
            Node::Items(l) if l.is_held_once() => l.own_bytes(),
            Node::Below(l) if l.is_held_once() => l.own_bytes() + l.iter().map(Node::held_alone).sum::<usize>(),
            _ => 0,
        }
    }
}

fn each_new<'a, T: Keyed + HoldsShared, I: Eq + std::hash::Hash>(n: &'a Node<T>, name: &dyn Fn(&Node<T>) -> I, seen: &mut super::HashSet<I>, f: &mut dyn FnMut(&'a T, &mut super::HashSet<I>)) {
    if seen.insert(name(n)) {
        match n {
            Node::Items(l) => l.iter().for_each(|t| f(t, seen)),
            Node::Below(l) => l.iter().for_each(|k| each_new(k, name, seen, f)),
        }
    }
}

/// `items` cut after each that `ends`.
fn cut<X>(items: Vec<X>, ends: impl Fn(&X) -> bool) -> Vec<Vec<X>> {
    let mut out: Vec<Vec<X>> = Vec::new();
    let mut open = false;
    for x in items {
        let end = ends(&x);
        match out.last_mut() {
            Some(last) if open => last.push(x),
            _ => out.push(vec![x]),
        }
        open = !end;
    }
    out
}

/// The lists of items under `items`.
fn leaves<T: Keyed + HoldsShared>(items: Vec<T>) -> Vec<Node<T>> {
    cut(items, |t| rises(t.key()) >= 1).into_iter().map(|l| Node::Items(Shared::new(l))).collect()
}

/// The lists over `kids`, which stand at height `h - 1`.
fn gathered<T: Keyed + HoldsShared>(kids: Vec<Node<T>>, h: u32) -> Vec<Node<T>> {
    cut(kids, |k| rises(k.last_key()) > h).into_iter().map(Node::below).collect()
}

impl<T: Keyed + HoldsShared + Clone> KeyedList<T> {
    /// `items`, in order and each key once.
    pub fn new(items: Vec<T>) -> Self {
        debug_assert!(items.windows(2).all(|w| T::order(w[0].key(), w[1].key()).is_lt()), "a keyed list is made in order");
        if items.len() <= WHOLE {
            return KeyedList(Node::Items(Shared::new(items)));
        }
        Self::over(leaves(items), 0)
    }

    /// The one list over `nodes`, which stand at height `h`.
    fn over(mut nodes: Vec<Node<T>>, mut h: u32) -> Self {
        while nodes.len() > 1 {
            h += 1;
            nodes = gathered(nodes, h);
        }
        KeyedList(nodes.pop().expect("some items"))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The allocation's identity, what a walker memoizes by.
    pub fn addr(&self) -> usize {
        self.0.addr()
    }

    pub fn iter(&self) -> Iter<'_, T> {
        let mut it = Iter { up: Vec::new(), items: [].iter(), left: self.len() };
        it.enter(&self.0);
        it
    }

    pub fn to_vec(&self) -> Vec<T> {
        self.iter().cloned().collect()
    }

    /// The item under `key`.
    pub fn get(&self, key: &str) -> Option<&T> {
        let mut at = &self.0;
        loop {
            match at {
                Node::Items(l) => return l.binary_search_by(|t| T::order(t.key(), key)).ok().map(|i| &l[i]),
                Node::Below(l) => at = l.get(l.partition_point(|n| T::order(n.last_key(), key).is_lt()))?,
            }
        }
    }

    /// Whether `f` holds of an item no list `seen` names holds, and every
    /// list met on the way is added to it: past a list `self` was made of by
    /// one write, only what the write made is met. One short list of plain
    /// items is met each time, which costs less than to remember it.
    pub(crate) fn any_unseen(&self, seen: &mut super::HashSet<usize>, f: &mut dyn FnMut(&T, &mut super::HashSet<usize>) -> bool) -> bool {
        fn go<T: Keyed + HoldsShared>(n: &Node<T>, seen: &mut super::HashSet<usize>, f: &mut dyn FnMut(&T, &mut super::HashSet<usize>) -> bool) -> bool {
            seen.insert(n.addr())
                && match n {
                    Node::Items(l) => l.iter().any(|t| f(t, seen)),
                    Node::Below(l) => l.iter().any(|k| go(k, seen, f)),
                }
        }
        match &self.0 {
            Node::Items(l) if !self.nests() => l.iter().any(|t| f(t, seen)),
            n => go(n, seen, f),
        }
    }

    /// `f` of each item of the lists `seen` does not name, which it names
    /// from here on.
    pub(crate) fn each_unseen<'a>(&'a self, seen: &mut super::HashSet<usize>, f: &mut dyn FnMut(&'a T, &mut super::HashSet<usize>)) {
        each_new(&self.0, &Node::addr, seen, f)
    }

    /// `each_unseen`, a list named by what it holds: what is met does not
    /// turn on which equal lists happen to be one.
    pub(crate) fn each_unlike<'a>(&'a self, seen: &mut super::HashSet<u64>, f: &mut dyn FnMut(&'a T, &mut super::HashSet<u64>))
    where
        T: std::hash::Hash,
    {
        let digest = |n: &Node<T>| match n {
            Node::Items(l) => l.digest(),
            Node::Below(l) => l.digest(),
        };
        each_new(&self.0, &digest, seen, f)
    }

    /// Each item changed as `f` says, `None` leaving it, its key kept. `None`
    /// when nothing changed; what did not change is shared.
    pub fn mapped(&self, f: &mut dyn FnMut(&T) -> Option<T>) -> Option<Self> {
        self.mapped_in(&|_| true, f)
    }

    /// `mapped`, a list of items `under` answers `false` of passed over.
    pub(crate) fn mapped_in(&self, under: &dyn Fn(&Node<T>) -> bool, f: &mut dyn FnMut(&T) -> Option<T>) -> Option<Self> {
        fn go<T: Keyed + HoldsShared + Clone>(n: &Node<T>, under: &dyn Fn(&Node<T>) -> bool, f: &mut dyn FnMut(&T) -> Option<T>) -> Option<Node<T>> {
            fn list<X: Clone>(items: &[X], mut f: impl FnMut(&X) -> Option<X>) -> Option<Vec<X>> {
                let mut out: Option<Vec<X>> = None;
                for (i, x) in items.iter().enumerate() {
                    if let Some(y) = f(x) {
                        out.get_or_insert_with(|| items.to_vec())[i] = y;
                    }
                }
                out
            }
            match n {
                _ if !under(n) => None,
                Node::Items(l) => list(l, |t| f(t)).map(|l| Node::Items(Shared::new(l))),
                Node::Below(l) => list(l, |k| go(k, under, f)).map(Node::below),
            }
        }
        go(&self.0, under, f).map(KeyedList)
    }

    /// `item` under its key, in place of what stood there.
    pub fn put(&mut self, item: T) {
        if self.len() < WHOLE || (self.len() == WHOLE && self.get(item.key()).is_some()) {
            let Node::Items(l) = &mut self.0 else { unreachable!("so few items are one list") };
            match l.binary_search_by(|t| T::order(t.key(), item.key())) {
                Ok(i) => l.to_mut()[i] = item,
                Err(i) => l.to_mut().insert(i, item),
            }
            return;
        }
        if let Node::Items(l) = &self.0 {
            if l.len() == WHOLE {
                let mut items = l.to_vec();
                let i = items.partition_point(|t| T::order(t.key(), item.key()).is_lt());
                items.insert(i, item);
                *self = Self::new(items);
                return;
            }
        }
        /// `n` with `item` in it, as the nodes of its height that makes, and
        /// that height.
        fn go<T: Keyed + HoldsShared + Clone>(n: &Node<T>, item: T) -> (Vec<Node<T>>, u32) {
            match n {
                Node::Items(l) => {
                    let mut items = l.to_vec();
                    match items.binary_search_by(|t| T::order(t.key(), item.key())) {
                        Ok(i) => items[i] = item,
                        Err(i) => items.insert(i, item),
                    }
                    (leaves(items), 0)
                }
                Node::Below(l) => {
                    let at = l.partition_point(|k| T::order(k.last_key(), item.key()).is_lt()).min(l.len() - 1);
                    let (new, h) = go(&l[at], item);
                    let mut kids = l.to_vec();
                    kids.splice(at..=at, new);
                    (gathered(kids, h + 1), h + 1)
                }
            }
        }
        let (nodes, h) = go(&self.0, item);
        *self = Self::over(nodes, h);
    }

    /// Each of `items`, in order, under its key. Many are laid in one walk.
    pub fn put_all(&mut self, items: Vec<T>) {
        if items.len() * WHOLE < self.len() {
            items.into_iter().for_each(|t| self.put(t));
            return;
        }
        let mut out = Vec::with_capacity(self.len() + items.len());
        let mut new = items.into_iter().peekable();
        for t in self.iter() {
            while let Some(n) = new.next_if(|n| T::order(n.key(), t.key()).is_lt()) {
                out.push(n);
            }
            out.push(new.next_if(|n| n.key() == t.key()).unwrap_or_else(|| t.clone()));
        }
        out.extend(new);
        *self = Self::new(out);
    }

    /// Without `key`; whether it was there.
    pub fn remove(&mut self, key: &str) -> bool {
        if self.get(key).is_none() {
            return false;
        }
        if self.len() <= WHOLE + 1 {
            let left = self.iter().filter(|t| T::order(t.key(), key).is_ne()).cloned().collect();
            *self = Self::new(left);
            return true;
        }
        /// Two neighbours of height `h`, of which the first no longer ends
        /// where a node of its height does.
        fn met<T: Keyed + HoldsShared + Clone>(a: &Node<T>, b: &Node<T>, h: u32) -> Node<T> {
            match (a, b) {
                (Node::Items(a), Node::Items(b)) => Node::Items(Shared::new(a.iter().chain(b.iter()).cloned().collect())),
                (Node::Below(a), Node::Below(b)) => {
                    let mut kids = a.to_vec();
                    let mut rest = b.iter().cloned();
                    if rises(a.last().expect("no empty list").last_key()) < h {
                        let (x, y) = (kids.pop().expect("no empty list"), rest.next().expect("no empty list"));
                        kids.push(met(&x, &y, h - 1));
                    }
                    kids.extend(rest);
                    Node::below(kids)
                }
                _ => unreachable!("neighbours stand at one height"),
            }
        }
        fn go<T: Keyed + HoldsShared + Clone>(n: &Node<T>, key: &str) -> (Option<Node<T>>, u32) {
            match n {
                Node::Items(l) => {
                    let left: Vec<T> = l.iter().filter(|t| T::order(t.key(), key).is_ne()).cloned().collect();
                    ((!left.is_empty()).then(|| Node::Items(Shared::new(left))), 0)
                }
                Node::Below(l) => {
                    let at = l.partition_point(|k| T::order(k.last_key(), key).is_lt());
                    let (new, h) = go(&l[at], key);
                    let mut kids = l.to_vec();
                    match new {
                        None => {
                            kids.remove(at);
                        }
                        Some(new) => {
                            let open = rises(new.last_key()) <= h;
                            kids[at] = new;
                            if open && at + 1 < kids.len() {
                                let next = kids.remove(at + 1);
                                kids[at] = met(&kids[at], &next, h);
                            }
                        }
                    }
                    ((!kids.is_empty()).then(|| Node::below(kids)), h + 1)
                }
            }
        }
        let mut left = go(&self.0, key).0.expect("more than one item");
        while let Node::Below(l) = &left {
            let [only] = &l[..] else { break };
            left = only.clone();
        }
        self.0 = left;
        true
    }

    /// Each key under which the two hold different items, with both, in
    /// order. What they share is passed over whole, so this costs what
    /// differs and the way down to it.
    pub fn apart<'a>(&'a self, other: &'a Self) -> Vec<(Option<&'a T>, Option<&'a T>)>
    where
        T: PartialEq,
    {
        let mut out = Vec::new();
        if self.addr() == other.addr() {
            return out;
        }
        let (mut a, mut b) = (self.iter(), other.iter());
        loop {
            a.pass_shared(&mut b);
            let (x, y) = (a.peek(), b.peek());
            let ord = match (x, y) {
                (None, None) => return out,
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(x), Some(y)) => T::order(x.key(), y.key()),
            };
            match ord {
                Ordering::Less => out.push((a.next(), None)),
                Ordering::Greater => out.push((None, b.next())),
                Ordering::Equal => {
                    let (x, y) = (a.next(), b.next());
                    if x != y {
                        out.push((x, y));
                    }
                }
            }
        }
    }
}

impl<T: Keyed + HoldsShared> KeyedList<T> {
    /// The list it is, or the lists it is made of.
    pub(crate) fn node(&self) -> &Node<T> {
        &self.0
    }

    /// The list `node` is the whole of: its items, or lists, stand under the
    /// keys of another list's, one for one, so it is cut where that one is.
    pub(crate) fn like(node: Node<T>) -> Self {
        KeyedList(node)
    }
}

/// The lists many keyed lists are made of, each once: what a walk over all
/// of them goes over, in place of every key of each.
pub(crate) struct ListTable<T: Keyed + HoldsShared> {
    at: super::HashMap<usize, usize>,
    /// Each list, and where the ones it is made of stand, all before it.
    lists: Vec<(Node<T>, Vec<usize>)>,
}

impl<T: Keyed + HoldsShared> Default for ListTable<T> {
    fn default() -> Self {
        ListTable { at: Default::default(), lists: Vec::new() }
    }
}

impl<T: Keyed + HoldsShared> ListTable<T> {
    /// Where `list` stands.
    pub(crate) fn add(&mut self, list: &KeyedList<T>) -> usize {
        self.add_node(&list.0)
    }

    fn add_node(&mut self, n: &Node<T>) -> usize {
        if let Some(&at) = self.at.get(&n.addr()) {
            return at;
        }
        let kids = match n {
            Node::Items(_) => Vec::new(),
            Node::Below(l) => l.iter().map(|k| self.add_node(k)).collect(),
        };
        self.lists.push((n.clone(), kids));
        self.at.insert(n.addr(), self.lists.len() - 1);
        self.lists.len() - 1
    }

    pub(crate) fn at(&self, list: &KeyedList<T>) -> usize {
        self.at[&list.0.addr()]
    }

    pub(crate) fn len(&self) -> usize {
        self.lists.len()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = ListOf<'_, T>> {
        self.lists.iter().map(|(n, kids)| match n {
            Node::Items(l) => ListOf::Items(l),
            Node::Below(_) => ListOf::Lists(kids),
        })
    }
}

/// What a list of a [`ListTable`] holds.
pub(crate) enum ListOf<'a, T> {
    Items(&'a [T]),
    /// Where the lists it is made of stand.
    Lists(&'a [usize]),
}

/// What a maker of many like lists keeps while it makes them: each list of a
/// tree once, and what two trees came to run by run ([`KeyedList::met`]). It
/// holds the nodes it names, so an address in it is of a list that stands;
/// they go with it.
pub(crate) struct KeptLists<T: Keyed + HoldsShared> {
    runs: super::HashMap<Box<[usize]>, Run<T>>,
    lists: super::HashMap<u64, Vec<Node<T>>>,
    /// What was told of all of a list held here (`each_untold`).
    told: super::HashSet<(usize, Told)>,
}

struct Run<T: Keyed + HoldsShared> {
    _of: Vec<Node<T>>,
    made: Vec<Node<T>>,
}

impl<T: Keyed + HoldsShared> Default for KeptLists<T> {
    fn default() -> Self {
        KeptLists { runs: Default::default(), lists: Default::default(), told: Default::default() }
    }
}

impl<T: Keyed + HoldsShared> KeptLists<T> {
    /// What two lists came to is asked afresh: `items` may answer otherwise
    /// from here on.
    pub(crate) fn forget_runs(&mut self) {
        self.runs.clear();
    }

    /// `f` of each item of `list` that `so` does not hold of, passing over
    /// the lists `seen` names. What is told of an item once holds of it for
    /// good, so a list kept here is asked once whether it holds of all of it:
    /// past the lists it does hold of, only what a write made is asked.
    pub(crate) fn each_untold(&mut self, list: &KeyedList<T>, told: Told, so: &dyn Fn(&T) -> bool, seen: &mut super::HashSet<usize>, f: &mut dyn FnMut(&T)) {
        self.untold(&list.0, told, so, seen, f);
    }

    /// Whether `so` held of all of `n`.
    fn untold(&mut self, n: &Node<T>, told: Told, so: &dyn Fn(&T) -> bool, seen: &mut super::HashSet<usize>, f: &mut dyn FnMut(&T)) -> bool {
        if self.told.contains(&(n.addr(), told)) {
            return true;
        }
        let kept = match n {
            Node::Items(l) => l.is_known(),
            Node::Below(l) => l.is_known(),
        };
        if kept && !seen.insert(n.addr()) {
            return false;
        }
        let mut all = true;
        match n {
            Node::Items(l) => l.iter().filter(|t| !so(t)).for_each(|t| {
                all = false;
                f(t);
            }),
            Node::Below(l) => l.iter().for_each(|k| all &= self.untold(k, told, so, seen, f)),
        }
        if all && kept {
            self.told.insert((n.addr(), told));
        }
        all
    }
}

/// What a list may be told to hold of every item of it
/// ([`KeptLists::each_untold`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Told {
    /// Its slot has a value.
    Valued,
    /// Its slot names a cell no round changes any more.
    Final,
}

impl<T: Keyed + HoldsShared + Clone + PartialEq + std::hash::Hash> KeptLists<T> {
    /// `list` made of the lists held here: two that hold the same are one,
    /// however each was made, and are told to be by their address.
    pub(crate) fn one_of(&mut self, list: &KeyedList<T>) -> KeyedList<T> {
        match list.is_long() {
            true => KeyedList(self.one(&list.0)),
            false => list.clone(),
        }
    }

    fn one(&mut self, n: &Node<T>) -> Node<T> {
        use std::hash::{BuildHasher, Hash, Hasher};
        let known = match n {
            Node::Items(l) => l.is_known(),
            Node::Below(l) => l.is_known(),
        };
        if known {
            return n.clone();
        }
        let mut h = super::FixedState.build_hasher();
        let n = match n {
            Node::Items(l) => {
                l.hash(&mut h);
                n.clone()
            }
            Node::Below(l) => {
                let kids: Vec<Node<T>> = l.iter().map(|k| self.one(k)).collect();
                kids.iter().for_each(|k| k.addr().hash(&mut h));
                match kids.iter().zip(l.iter()).all(|(a, b)| a.addr() == b.addr()) {
                    true => n.clone(),
                    false => Node::below(kids),
                }
            }
        };
        let alike = self.lists.entry(h.finish()).or_default();
        if let Some(one) = alike.iter().find(|o| n.is_made_of(o)) {
            return one.clone();
        }
        match &n {
            Node::Items(l) => l.set_known(),
            Node::Below(l) => l.set_known(),
        }
        alike.push(n.clone());
        n
    }
}

/// What the item under a key comes to, of the one each list has there, and
/// whether that is the same whenever the two are asked of again. Equal items
/// come to themselves.
pub(crate) type MeetItems<'f, T> = &'f mut dyn FnMut(Option<&T>, Option<&T>) -> (T, bool);

/// Two lists met node by node.
struct Meeting<'m, 'f, T: Keyed + HoldsShared> {
    by: [usize; 4],
    runs: &'m mut KeptLists<T>,
    items: MeetItems<'f, T>,
}

impl<T: Keyed + HoldsShared + Clone + PartialEq> Meeting<'_, '_, T> {
    /// The nodes of height `h` over what `a` and `b` hold, two rows of nodes
    /// of that height, and whether they are to be kept.
    fn rows(&mut self, a: &[Node<T>], b: &[Node<T>], h: u32) -> (Vec<Node<T>>, bool) {
        let (mut i, mut j) = (0, 0);
        let (mut out, mut stays) = (Vec::with_capacity(a.len().max(b.len())), true);
        while i < a.len() || j < b.len() {
            // the least run of each row that ends where the other's does
            let (mut x, mut y) = (i, j);
            match (a.get(i), b.get(j)) {
                (Some(p), Some(q)) if p.addr() == q.addr() => {
                    out.push(p.clone());
                    (i, j) = (i + 1, j + 1);
                    continue;
                }
                (Some(p), Some(q)) => {
                    let before = |p: &Node<T>, q: &Node<T>| T::order(p.last_key(), q.first_key()).is_lt() && rises(p.last_key()) > h;
                    if before(p, q) {
                        x += 1;
                    } else if before(q, p) {
                        y += 1;
                    } else {
                        (x, y) = (x + 1, y + 1);
                        loop {
                            match T::order(a[x - 1].last_key(), b[y - 1].last_key()) {
                                Ordering::Less if x < a.len() => x += 1,
                                Ordering::Greater if y < b.len() => y += 1,
                                _ => break,
                            }
                        }
                    }
                }
                (Some(_), None) => x += 1,
                _ => y += 1,
            }
            let (made, stay) = self.run(&a[i..x], &b[j..y], h);
            out.extend(made);
            stays &= stay;
            (i, j) = (x, y);
        }
        (out, stays)
    }

    fn run(&mut self, a: &[Node<T>], b: &[Node<T>], h: u32) -> (Vec<Node<T>>, bool) {
        let named = self.by.into_iter().chain(a.iter().map(Node::addr)).chain([0]).chain(b.iter().map(Node::addr)).collect::<Box<[usize]>>();
        if let Some(run) = self.runs.runs.get(&named) {
            return (run.made.clone(), true);
        }
        let (mut made, stays) = match h {
            0 => self.leaves(a, b),
            _ => {
                let kids = |row: &[Node<T>]| {
                    let mut kids = Vec::new();
                    row.iter().for_each(|n| n.at_height(h, h - 1, &mut kids));
                    kids
                };
                let (kids, stays) = self.rows(&kids(a), &kids(b), h - 1);
                (gathered(kids, h), stays)
            }
        };
        // a list equal to one of theirs is that one
        for n in &mut made {
            if let Some(same) = a.iter().chain(b).find(|o| n.is_made_of(o)) {
                *n = same.clone();
            }
        }
        if stays {
            self.runs.runs.insert(named, Run { _of: a.iter().chain(b).cloned().collect(), made: made.clone() });
        }
        (made, stays)
    }

    /// `rows` of lists of items: one for each stretch no list of either ends
    /// within.
    fn leaves(&mut self, a: &[Node<T>], b: &[Node<T>]) -> (Vec<Node<T>>, bool) {
        fn items<T: Keyed + HoldsShared>(n: Option<&Node<T>>) -> &[T] {
            match n {
                Some(Node::Items(l)) => l,
                Some(Node::Below(_)) => unreachable!("a row of lists of items"),
                None => &[],
            }
        }
        let (mut i, mut j) = (0, 0);
        let (mut p, mut q) = (items(a.first()), items(b.first()));
        let (mut out, mut stays) = (Vec::new(), true);
        loop {
            if p.is_empty() && i < a.len() {
                i += 1;
                p = items(a.get(i));
            }
            if q.is_empty() && j < b.len() {
                j += 1;
                q = items(b.get(j));
            }
            // a last list that ends nowhere in particular goes on as the other does
            let upto = |s: &[T], end: &str| s.partition_point(|t| T::order(t.key(), end).is_le());
            let (m, n) = match (p.last(), q.last()) {
                (None, None) => return (out, stays),
                (Some(x), Some(y)) => match T::order(x.key(), y.key()) {
                    Ordering::Less if rises(x.key()) > 0 => (p.len(), upto(q, x.key())),
                    Ordering::Greater if rises(y.key()) > 0 => (upto(p, y.key()), q.len()),
                    _ => (p.len(), q.len()),
                },
                _ => (p.len(), q.len()),
            };
            let several = a.len() + b.len() > 1;
            let whole = match (m, n) {
                (_, 0) if several && m == items(a.get(i)).len() => Some((&a[i..=i], &b[..0])),
                (0, _) if several && n == items(b.get(j)).len() => Some((&a[..0], &b[j..=j])),
                _ => None,
            };
            let (made, stay) = match whole {
                Some((a, b)) => self.run(a, b, 0),
                None => {
                    let (made, stay) = met_items(&p[..m], &q[..n], self.items);
                    (vec![Node::Items(Shared::new(made))], stay)
                }
            };
            out.extend(made);
            stays &= stay;
            (p, q) = (&p[m..], &q[n..]);
        }
    }
}

fn met_items<T: Keyed>(a: &[T], b: &[T], meet: MeetItems<T>) -> (Vec<T>, bool) {
    let (mut i, mut j) = (0, 0);
    let (mut out, mut stays) = (Vec::with_capacity(a.len().max(b.len())), true);
    while i < a.len() || j < b.len() {
        let (x, y) = match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) => match T::order(x.key(), y.key()) {
                Ordering::Less => (Some(x), None),
                Ordering::Greater => (None, Some(y)),
                Ordering::Equal => (Some(x), Some(y)),
            },
            alone => alone,
        };
        let (t, stay) = meet(x, y);
        out.push(t);
        stays &= stay;
        (i, j) = (i + x.is_some() as usize, j + y.is_some() as usize);
    }
    (out, stays)
}

impl<T: Keyed + HoldsShared + PartialEq> Node<T> {
    /// Whether it holds just what `other` does, its lists the same ones.
    fn is_made_of(&self, other: &Self) -> bool {
        match (self, other) {
            (Node::Items(a), Node::Items(b)) => a == b,
            (Node::Below(a), Node::Below(b)) => a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| a.addr() == b.addr()),
            _ => false,
        }
    }
}

impl<T: Keyed + HoldsShared + Clone + PartialEq> KeyedList<T> {
    /// The list with an item under each key either has, as `items` makes it.
    ///
    /// Where the two are one list the answer is that list, and a run of lists
    /// met before under the same `by` (what `items` reads besides the two
    /// items) is what `runs` says it came to. So N lists, each a write apart
    /// from the one before, are met by N others alike in what the writes
    /// made, not in N times what they hold.
    pub(crate) fn met(&self, other: &Self, by: [usize; 4], runs: &mut KeptLists<T>, items: MeetItems<T>) -> Self {
        if self.addr() == other.addr() {
            return self.clone();
        }
        if let (Node::Items(a), Node::Items(b), false, false) = (&self.0, &other.0, self.is_long(), other.is_long()) {
            let (made, _) = met_items(a, b, items);
            return match () {
                _ if made[..] == a[..] => self.clone(),
                _ if made[..] == b[..] => other.clone(),
                _ => Self::new(made),
            };
        }
        let (own, others) = (self.0.height(), other.0.height());
        let h = own.min(others);
        let row = |list: &Self, own: u32| match &list.0 {
            // one list whatever its keys say, till it meets a longer one
            Node::Items(l) if !list.is_long() => leaves(l.to_vec()),
            n => {
                let mut row = Vec::new();
                n.at_height(own, h, &mut row);
                row
            }
        };
        let (a, b) = (row(self, own), row(other, others));
        let (made, _) = Meeting { by, runs, items }.rows(&a, &b, h);
        let made = Self::over(made, h);
        match () {
            _ if made.0.is_made_of(&self.0) => self.clone(),
            _ if made.0.is_made_of(&other.0) => other.clone(),
            _ => made,
        }
    }

    /// Whether it is more than the one list a short one is.
    pub(crate) fn is_long(&self) -> bool {
        !matches!(&self.0, Node::Items(l) if l.len() <= WHOLE)
    }

    /// The bytes of its lists no holder has counted yet, counted from now on.
    pub(crate) fn newly_held(&self) -> usize {
        self.0.newly_held()
    }

    /// The bytes that go when this holder does.
    pub(crate) fn held_alone(&self) -> usize {
        self.0.held_alone()
    }
}

impl<T: Keyed + HoldsShared + Clone> Default for KeyedList<T> {
    fn default() -> Self {
        KeyedList::new(Vec::new())
    }
}

/// A list a test spells out, its keys in order.
#[cfg(test)]
impl<T: Keyed + HoldsShared + Clone> From<Vec<T>> for KeyedList<T> {
    fn from(items: Vec<T>) -> Self {
        KeyedList::new(items)
    }
}

#[cfg(test)]
impl<T: Keyed + HoldsShared + Clone> std::ops::Index<usize> for KeyedList<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        self.iter().nth(i).expect("an item of the list")
    }
}

/// The items in order.
pub struct Iter<'a, T: Keyed + HoldsShared> {
    /// The lists of lists it stands in, each at what comes next there.
    up: Vec<std::slice::Iter<'a, Node<T>>>,
    items: std::slice::Iter<'a, T>,
    left: usize,
}

impl<T: Keyed + HoldsShared> Clone for Iter<'_, T> {
    fn clone(&self) -> Self {
        Iter { up: self.up.clone(), items: self.items.clone(), left: self.left }
    }
}

impl<'a, T: Keyed + HoldsShared> Iter<'a, T> {
    fn enter(&mut self, mut n: &'a Node<T>) {
        loop {
            match n {
                Node::Items(l) => {
                    self.items = l.iter();
                    return;
                }
                Node::Below(l) => {
                    let mut kids = l.iter();
                    n = kids.next().expect("no empty list below another");
                    self.up.push(kids);
                }
            }
        }
    }

    /// Off a list that has run out, into the next one.
    fn settle(&mut self) {
        while self.items.as_slice().is_empty() {
            let Some(kids) = self.up.last_mut() else { return };
            match kids.next() {
                Some(n) => self.enter(n),
                None => {
                    self.up.pop();
                }
            }
        }
    }

    fn peek(&mut self) -> Option<&'a T> {
        self.settle();
        self.items.as_slice().first()
    }

    /// Moves both past every list they are about to read that is one list.
    fn pass_shared(&mut self, other: &mut Self) {
        loop {
            self.settle();
            other.settle();
            let (a, b) = (self.items.as_slice(), other.items.as_slice());
            if a.is_empty() || !std::ptr::eq(a, b) {
                return;
            }
            self.left -= a.len();
            other.left -= b.len();
            self.items = [].iter();
            other.items = [].iter();
            // The lists after it, a whole one at a time where they are one.
            while let (Some(x), Some(y)) = (self.up.last_mut(), other.up.last_mut()) {
                let same = x.as_slice().iter().zip(y.as_slice()).take_while(|(x, y)| x.addr() == y.addr()).fold((0, 0), |(n, held), (x, _)| (n + 1, held + x.len()));
                if same.0 > 0 {
                    x.nth(same.0 - 1);
                    y.nth(same.0 - 1);
                    self.left -= same.1;
                    other.left -= same.1;
                }
                if !x.as_slice().is_empty() || !y.as_slice().is_empty() {
                    break;
                }
                self.up.pop();
                other.up.pop();
            }
        }
    }
}

impl<'a, T: Keyed + HoldsShared> Iterator for Iter<'a, T> {
    type Item = &'a T;
    fn next(&mut self) -> Option<&'a T> {
        self.settle();
        let t = self.items.next()?;
        self.left -= 1;
        Some(t)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}
impl<T: Keyed + HoldsShared> ExactSizeIterator for Iter<'_, T> {}

impl<'a, T: Keyed + HoldsShared + Clone> IntoIterator for &'a KeyedList<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;
    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

/// A list below another says of itself what its items say.
impl<T: Keyed + HoldsShared> HoldsShared for Node<T> {
    type Joined = T::Joined;
    fn holds_shared(&self) -> bool {
        match self {
            Node::Items(l) => l.nests(),
            Node::Below(l) => l.nests(),
        }
    }
}

impl<T: Keyed + HoldsShared + HoldsMark> HoldsMark for Node<T> {
    fn holds_mark_below(&self, m: NodeMark) -> bool {
        match self {
            Node::Items(l) => l.holds_mark(m),
            Node::Below(l) => l.holds_mark(m),
        }
    }

    fn name_passes(&self, out: &mut Vec<u32>) {
        match self {
            Node::Items(l) => l.name_passes(out),
            Node::Below(l) => l.name_passes(out),
        }
    }
}

impl<T: Keyed + HoldsShared> KeyedList<T> {
    pub fn holds_mark(&self, m: NodeMark) -> bool
    where
        T: HoldsMark,
    {
        self.0.holds_mark_below(m)
    }

    /// `Shared::name_passes`.
    pub fn name_passes(&self, out: &mut Vec<u32>)
    where
        T: HoldsMark,
    {
        self.0.name_passes(out)
    }

    /// The items that hold mark `m`; a list holding none is passed over.
    pub fn marked(&self, m: NodeMark) -> Vec<&T>
    where
        T: HoldsMark,
    {
        fn go<'a, T: Keyed + HoldsShared + HoldsMark>(n: &'a Node<T>, m: NodeMark, out: &mut Vec<&'a T>) {
            match n {
                _ if !n.holds_mark_below(m) => {}
                Node::Items(l) => out.extend(l.iter().filter(|t| t.holds_mark_below(m))),
                Node::Below(l) => l.iter().for_each(|n| go(n, m, out)),
            }
        }
        let mut out = Vec::new();
        go(&self.0, m, &mut out);
        out
    }

    /// `mapped`, over the items that hold mark `m`.
    pub fn mapped_marked(&self, m: NodeMark, f: &mut dyn FnMut(&T) -> T) -> Self
    where
        T: HoldsMark + Clone,
    {
        fn go<T: Keyed + HoldsShared + HoldsMark + Clone>(n: &Node<T>, m: NodeMark, f: &mut dyn FnMut(&T) -> T) -> Node<T> {
            match n {
                _ if !n.holds_mark_below(m) => n.clone(),
                Node::Items(l) => Node::Items(Shared::new(l.iter().map(|t| if t.holds_mark_below(m) { f(t) } else { t.clone() }).collect())),
                Node::Below(l) => Node::below(l.iter().map(|k| go(k, m, f)).collect()),
            }
        }
        KeyedList(go(&self.0, m, f))
    }

    /// Whether any item can hold shared lists.
    pub fn nests(&self) -> bool {
        self.0.holds_shared()
    }

    /// `Shared::printed`.
    pub fn printed(&self, size: &dyn Fn(&T) -> u64) -> u64 {
        fn go<T: Keyed + HoldsShared>(n: &Node<T>, size: &dyn Fn(&T) -> u64) -> u64 {
            match n {
                Node::Items(l) => l.printed(size),
                Node::Below(l) => l.printed(|k| go(k, size)),
            }
        }
        go(&self.0, size)
    }
}

impl<T: Keyed + HoldsShared + Clone> KeyedList<T> {
    /// `Shared::met_once`, a list of items at a time: `meet` changes each item
    /// by itself and keeps its key.
    pub fn met_once(&self, with: &T::Joined, order: &dyn TypeOrder, join: Join<T::Joined>, meet: Each<T>) -> Option<Option<Self>>
    where
        T::Joined: PartialEq,
    {
        fn go<T: Keyed + HoldsShared + Clone>(n: &Node<T>, with: &T::Joined, order: &dyn TypeOrder, join: Join<T::Joined>, meet: Each<T>) -> Option<Met<Node<T>>>
        where
            T::Joined: PartialEq,
        {
            Some(match n {
                Node::Items(l) => {
                    let met = l.met_once(with, order, join, meet)?;
                    Met { list: met.list.map(Node::Items), stays: met.stays }
                }
                Node::Below(l) => {
                    let kids = |kids: &[Node<T>], _: &T::Joined, order: &dyn TypeOrder| {
                        let mut out = Met { list: None, stays: true };
                        for (i, k) in kids.iter().enumerate() {
                            let met = go(k, with, order, join, meet)?;
                            out.stays &= met.stays;
                            if let Some(new) = met.list {
                                out.list.get_or_insert_with(|| kids.to_vec())[i] = new;
                            }
                        }
                        Some(out)
                    };
                    let met = l.met_once(with, order, join, &kids)?;
                    Met { list: met.list.map(Node::Below), stays: met.stays }
                }
            })
        }
        Some(go(&self.0, with, order, join, meet)?.list.map(KeyedList))
    }

    /// `Shared::joined_once`.
    pub fn joined_once(&self, order: &dyn TypeOrder, join: impl FnOnce(&Self, &dyn TypeOrder) -> Option<T::Joined>) -> Option<T::Joined> {
        match &self.0 {
            Node::Items(l) => l.joined_once(order, |_, order| join(self, order)),
            Node::Below(l) => l.joined_once(order, |_, order| join(self, order)),
        }
    }
}

/// Items each of a key of its own, in any order.
impl<T: Keyed + HoldsShared + Clone> FromIterator<T> for KeyedList<T> {
    fn from_iter<I: IntoIterator<Item = T>>(i: I) -> Self {
        let mut items: Vec<T> = i.into_iter().collect();
        // a walk of another list hands them over in order: one pass
        items.sort_by(|a, b| T::order(a.key(), b.key()));
        KeyedList::new(items)
    }
}

impl<T: Keyed + HoldsShared + PartialEq> PartialEq for Node<T> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Node::Items(a), Node::Items(b)) => a == b,
            (Node::Below(a), Node::Below(b)) => a == b,
            _ => false,
        }
    }
}

impl<T: Keyed + HoldsShared + PartialEq> PartialEq for KeyedList<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl<T: Keyed + HoldsShared + Eq> Eq for KeyedList<T> {}

impl<T: Keyed + HoldsShared + Clone + Ord> PartialOrd for KeyedList<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// As the two lists of items compare, off the first place they differ.
impl<T: Keyed + HoldsShared + Clone + Ord> Ord for KeyedList<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.addr() == other.addr() {
            return Ordering::Equal;
        }
        let pair = (self.addr(), other.addr());
        shared_walk::within(shared_walk::Kind::Eq, |t| {
            if t.equal.borrow().contains(&pair) {
                return Ordering::Equal;
            }
            let (mut a, mut b) = (self.iter(), other.iter());
            let ord = crate::util::stack::with_stack_headroom(|| loop {
                a.pass_shared(&mut b);
                let (x, y) = (a.next(), b.next());
                // Compared once: asking first whether they are equal walks
                // each level of a nest again at every level above it.
                match x.cmp(&y) {
                    Ordering::Equal if x.is_none() => return Ordering::Equal,
                    Ordering::Equal => {}
                    apart => return apart,
                }
            });
            if ord.is_eq() {
                t.equal.borrow_mut().insert(pair);
            }
            ord
        })
    }
}

impl<T: Keyed + HoldsShared + std::hash::Hash> std::hash::Hash for Node<T> {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        match self {
            Node::Items(l) => l.hash(h),
            Node::Below(l) => l.hash(h),
        }
    }
}

impl<T: Keyed + HoldsShared + std::hash::Hash> std::hash::Hash for KeyedList<T> {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.0.hash(h)
    }
}

impl<T: Keyed + HoldsShared + Clone + std::fmt::Debug> std::fmt::Debug for KeyedList<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.nests() {
            return f.debug_list().entries(self.iter()).finish();
        }
        shared_walk::within(shared_walk::Kind::Fmt, |t| {
            if !t.printed.borrow_mut().insert(self.addr()) {
                return f.write_str("<shared>");
            }
            crate::util::stack::with_stack_headroom(|| f.debug_list().entries(self.iter()).finish())
        })
    }
}

/// The items, for a wire that knows lists only.
struct AsList<'a, T: Keyed + HoldsShared>(&'a KeyedList<T>);

impl<T: Keyed + HoldsShared + Clone + Serialize> Serialize for AsList<'_, T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.0.iter())
    }
}

/// The wire form is `Shared`'s: the items in full where a value first holds
/// the list, its number after. How the tree is cut is nowhere in it.
impl<T: Keyed + HoldsShared + Clone + Serialize> Serialize for KeyedList<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        shared_walk::written_once(self.addr(), &AsList(self), s)
    }
}

impl<'de, T: Keyed + HoldsShared + Clone + Deserialize<'de> + Send + Sync + 'static> Deserialize<'de> for KeyedList<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        shared_walk::read_once(d, KeyedList::new)
    }
}
