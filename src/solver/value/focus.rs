//! A question is asked with only the parts it touches.
//!
//! A write through `$h->{k}` changes what `k` holds, and a join of two steps
//! of one value changes the parts they differ in; every other part stands
//! (Lean `OneKey.lean`: `write_named`, `join_same`, `path_read`). So the
//! store is handed the value with each other part named, not spelled out, and
//! what it answers is told with the parts put back where their names stand: a
//! program that builds a value a step at a time asks as much at its last step
//! as at its first, and the value it is answered shares what did not change.
//!
//! Three things are named:
//!
//! - A list or hash no hop of the question goes into, by a stand-in for the
//!   whole of it. Equal ones go by one name, so a join of a part with itself
//!   is that part. One that comes back beside anything a container of its
//!   kind may be joined with was asked about after all.
//! - The keys of a hash the question names none of, by two stand-in keys, one
//!   that is there and one that may be missing: a join with a hash that lacks
//!   them leaves both maybe missing, and one that may hold others by a rest
//!   joins what the rest holds into each (`met_keys`). Where either comes back
//!   holding anything else, the question said something of every key.
//!
//! - The slots of a list the question names none of, by one stand-in slot
//!   for each stretch of them. The slots after it move up, so the question
//!   names each place by where it stands in the shorter list
//!   ([`Parts::moved`]). One that comes back in a place of its own is told as
//!   the stretch; anywhere else, the question said something of its slots.
//!
//! Where what comes back can't be told so, the question is asked whole.

use super::join::UNION_WIDTH_CAP;
use super::{Held, KeyRest, Kinds, ListForm, Seq, SharedKeys, SharedSeq, Value};
use crate::solver::graph::{place_in_list, Hop, PStep, Step};
use crate::solver::order::TypeOrder;
use crate::solver::shared::NodeMark;
use crate::solver::{HashMap, HashSet};
use crate::util::stack::with_stack_headroom;
use std::collections::BTreeSet;

/// Fewer keys than this are not worth naming, nor is a container that prints
/// as no more nodes.
const WORTH_NAMING: usize = 8;

/// The names the stand-ins go by, which no program spells.
const THERE: &str = "\0there";
const MAYBE: &str = "\0maybe";
const PART: &str = "\0part";
const SLOTS: &str = "\0slots";

/// A value that goes by `name`: one nothing a hash's rest names takes in.
fn by_name<K: Kinds>(name: String) -> Value<K> {
    let named = Value::HashWithKeys { keys: SharedKeys::in_order(vec![(name, None)]), rest: None, form: ListForm::Ref, made: true };
    Value::TypeConstraintOf(Some(Box::new(named)))
}

/// The name `v` goes by, where it is one of [`by_name`]'s.
fn name_of<K: Kinds>(v: &Value<K>) -> Option<&str> {
    let Value::TypeConstraintOf(Some(named)) = v else { return None };
    let Value::HashWithKeys { keys, .. } = &**named else { return None };
    Some(keys.iter().next()?.0.as_str()).filter(|n| n.starts_with('\0'))
}

/// What a stand-in key holds.
fn stand_in_key<K: Kinds>(hoped: bool) -> Option<Held<K>> {
    Some(Held::new(by_name(THERE.to_string())).hoped(hoped))
}

/// The stand-in for part `n`.
fn stand_in<K: Kinds>(n: usize) -> Value<K> {
    by_name(format!("{PART}{n}"))
}

/// Whether `v` stands in for a part. It may be one with an arm beside it, so
/// no width counts it: a union cut for one would say nothing of it, and what
/// it stands for is counted where the answer is told ([`Parts::told`]).
pub(super) fn stands_in<K: Kinds>(v: &Value<K>) -> bool {
    name_of(v).is_some()
}

/// The part `v` stands in for.
fn stands_for<K: Kinds>(v: &Value<K>) -> Option<usize> {
    name_of(v)?.strip_prefix(PART)?.parse().ok()
}

/// How a container the question goes into is spelled to it.
#[derive(Clone, Copy, PartialEq)]
enum Shown {
    /// Each slot of it, what they hold named or shown in turn.
    Slots,
    /// The keys its group asks for, the others by the stand-in keys.
    Keys(usize),
    /// The slots its run asks for, the others by the stand-in slot.
    Places(usize),
}

/// Hashes that hold the same under every key but those asked for.
struct Group<K: Kinds> {
    of: SharedKeys<K>,
    asked: BTreeSet<String>,
    /// The rests of the hashes met that lack the keys left out.
    rests: Vec<KeyRest<K>>,
}

impl<K: Kinds> Group<K> {
    fn new(of: SharedKeys<K>) -> Self {
        Group { of, asked: BTreeSet::new(), rests: Vec::new() }
    }
}

/// A hash as it is spelled: its keys and its rest.
type KeysAndRest<'v, K> = (&'v SharedKeys<K>, Option<&'v KeyRest<K>>);

/// Lists of which any two that have a slot at a place hold the same there, at
/// each place below `upto` but those asked for.
struct Run<K: Kinds> {
    /// The longest of them.
    of: SharedSeq<K>,
    /// Where the places each has of its own end. A list is told from one of
    /// another length, so no stand-in is for places on both sides of an end.
    ends: BTreeSet<usize>,
    /// One of them has no known length, and meets what the others hold past
    /// its own places.
    open: bool,
    asked: BTreeSet<usize>,
    /// Every slot is spelled after all.
    all: bool,
}

/// How a run's lists are spelled below `upto`: the places asked for, and one
/// stand-in slot for each stretch of the others.
struct Kept {
    upto: usize,
    spelled: Vec<Spelled>,
}

#[derive(Clone)]
enum Spelled {
    Place(usize),
    /// The places from the first up to the second.
    LeftOut(usize, usize),
}

impl<K: Kinds> Run<K> {
    fn new(of: SharedSeq<K>) -> Self {
        Run { of, ends: BTreeSet::new(), open: false, asked: BTreeSet::new(), all: false }
    }

    fn upto(&self) -> usize {
        let end = if self.open { self.ends.first() } else { self.ends.last() };
        end.copied().unwrap_or(0)
    }

    fn kept(&self) -> Option<Kept> {
        let upto = self.upto();
        let asked = || self.asked.range(..upto).copied();
        if self.all || upto - asked().count() < WORTH_NAMING {
            return None;
        }
        let mut spelled = Vec::new();
        let mut next = 0;
        // A stretch goes up to the next place asked for, or the next end.
        let mut stops: Vec<(usize, bool)> = asked().map(|at| (at, true)).chain(self.ends.range(..=upto).map(|at| (*at, false))).collect();
        stops.sort_unstable();
        for (at, place) in stops {
            match at.saturating_sub(next) {
                0 => {}
                1 => spelled.push(Spelled::Place(next)),
                _ => spelled.push(Spelled::LeftOut(next, at)),
            }
            next = next.max(at);
            if place {
                spelled.push(Spelled::Place(at));
                next = at + 1;
            }
        }
        Some(Kept { upto, spelled })
    }
}

impl Spelled {
    fn starts(&self) -> usize {
        match self {
            Spelled::Place(at) | Spelled::LeftOut(at, _) => *at,
        }
    }
}

impl Kept {
    /// Where the slot at `at` stands in the shorter list.
    fn moved(&self, at: usize) -> usize {
        match at.checked_sub(self.upto) {
            Some(past) => self.spelled.len() + past,
            None => self.spelled.partition_point(|s| match s {
                Spelled::Place(p) => *p < at,
                Spelled::LeftOut(_, to) => *to <= at,
            }),
        }
    }
}

/// A question's parts: which containers it goes into, and what stands behind
/// each name it was given. A container is known by its list's address, which
/// the values asked about hold for as long as the question runs.
struct Parts<'o, K: Kinds> {
    shown: HashMap<usize, Shown>,
    groups: Vec<Group<K>>,
    runs: Vec<Run<K>>,
    /// The stretches left out, by the number each stand-in slot goes by: the
    /// run and the places. Numbered as they come, so that questions about
    /// different places of a list are one question.
    stretches: Vec<(usize, usize, usize)>,
    /// The run of the lists a step names a place of, by the path it is on
    /// and how many steps are left there.
    steps: HashMap<(usize, usize), Option<usize>>,
    /// The path the question is following.
    path: usize,
    named: Vec<Value<K>>,
    by_value: HashMap<Value<K>, usize>,
    met: HashSet<Vec<usize>>,
    /// Each list cut so far, by its address: one held twice is cut once.
    cuts: Rebuilt<K>,
    /// Whether a list is a hash of numbered keys: the two meet.
    maps: bool,
    /// No part can be named: the question is asked whole.
    whole: bool,
    /// The question is a join under this order: what it does to a key left
    /// out, a join does to that key alone.
    joins: Option<&'o dyn TypeOrder>,
    /// Kinds past which the question cuts a union.
    cap: usize,
}

/// Lists as a walk rebuilt them, by the address of each: a value holds one
/// list in many places, and is as many times larger spelled out.
struct Rebuilt<K: Kinds> {
    keys: HashMap<usize, SharedKeys<K>>,
    slots: HashMap<usize, SharedSeq<K>>,
}

impl<K: Kinds> Default for Rebuilt<K> {
    fn default() -> Self {
        Rebuilt { keys: HashMap::default(), slots: HashMap::default() }
    }
}

/// The containers among what `v` may be.
fn containers<'v, K: Kinds>(v: &'v Value<K>, out: &mut Vec<&'v Value<K>>) {
    match v {
        Value::HashWithKeys { .. } | Value::Sequence(_) | Value::Rec(_) | Value::HashRef | Value::ArrayRef => out.push(v),
        Value::Optional(t) | Value::Open(t, _) | Value::Hopefully(t) => containers(t, out),
        Value::Branded { base, .. } => containers(base, out),
        // a question goes through an object to what it holds
        Value::Object { inside, .. } => containers(inside.term(), out),
        Value::Union(arms) => arms.iter().for_each(|a| containers(a, out)),
        _ => {}
    }
}

/// Whether nothing of a write's path is left but how it lands.
fn ends(below: &[Step]) -> bool {
    below.iter().all(|s| matches!(s, Step::W(Hop::Replaces | Hop::ByValue)))
}

/// Whether all `v` may be is a list. A write by index makes a list, or where
/// a list is a hash a key, of what is none (undef), and names it by the place
/// it was asked for; read as an array it is the empty list, which meets each
/// slot of the others.
fn is_list<K: Kinds>(v: &Value<K>) -> bool {
    match v {
        Value::Sequence(_) => true,
        Value::Branded { base, .. } => is_list(base),
        Value::Union(arms) => arms.iter().all(is_list),
        _ => false,
    }
}

/// Whether some of what `v` may be is untyped.
fn may_be_untyped<K: Kinds>(v: &Value<K>) -> bool {
    match v {
        Value::Open(_, _) | Value::Unknown => true,
        Value::Optional(t) | Value::Hopefully(t) => may_be_untyped(t),
        Value::Branded { base, .. } => may_be_untyped(base),
        Value::Union(arms) => arms.iter().any(may_be_untyped),
        _ => false,
    }
}

/// The lists among `found`.
fn lists_of<'v, K: Kinds>(found: &[&'v Value<K>]) -> Vec<&'v Seq<K>> {
    found.iter().filter_map(|v| if let Value::Sequence(s) = v { Some(s) } else { None }).collect()
}

/// The first place `step` makes on its way to the one it writes: past the
/// end of the shortest of `lists`, or each where `vs` may be no list. `None`
/// for a step that writes none.
fn made_from<K: Kinds>(step: &Step, vs: &[&Value<K>], lists: &[&Value<K>]) -> Option<usize> {
    let shortest = || lists_of(lists).iter().map(|s| s.prefix().len()).min().unwrap_or(0);
    matches!(step, Step::W(_)).then(|| if vs.iter().all(|v| is_list(v)) { shortest() } else { 0 })
}

fn containers_of<'v, K: Kinds>(vs: &[&'v Value<K>]) -> Vec<&'v Value<K>> {
    let mut out = Vec::new();
    vs.iter().for_each(|v| containers(v, &mut out));
    out
}

fn address<K: Kinds>(v: &Value<K>) -> Option<usize> {
    match v {
        Value::HashWithKeys { keys, .. } => Some(keys.addr()),
        Value::Sequence(seq) => Some(seq.slots().addr()),
        _ => None,
    }
}

impl<'o, K: Kinds> Parts<'o, K> {
    fn new(maps: bool, joins: Option<&'o dyn TypeOrder>, cap: usize) -> Self {
        Parts { shown: HashMap::default(), groups: Vec::new(), runs: Vec::new(), stretches: Vec::new(), steps: HashMap::default(), path: 0, named: Vec::new(), by_value: HashMap::default(), met: HashSet::default(), cuts: Rebuilt::default(), maps, whole: false, joins, cap }
    }

    /// `v` spelled slot by slot; not one already asked for some keys only.
    fn show(&mut self, v: &Value<K>) {
        match address(v) {
            Some(at) => match *self.shown.entry(at).or_insert(Shown::Slots) {
                Shown::Slots => {}
                Shown::Keys(_) => self.whole = true,
                Shown::Places(r) => self.runs[r].all = true,
            },
            None => self.whole = true,
        }
    }

    /// `lists` as one run, asked for each place two of them differ in: those
    /// places, and the run. `None` where each is spelled slot by slot.
    fn run(&mut self, lists: &[&Seq<K>]) -> Option<(usize, Vec<usize>)> {
        let mut runs: Vec<usize> = Vec::new();
        let mut spelled = false;
        for l in lists {
            match self.shown.get(&l.slots().addr()) {
                Some(Shown::Places(r)) if !runs.contains(r) => runs.push(*r),
                Some(Shown::Places(_)) | None => {}
                Some(_) => spelled = true,
            }
        }
        if runs.is_empty() {
            spelled |= lists.iter().all(|l| l.prefix().len() <= WORTH_NAMING);
        }
        if spelled || runs.len() > 1 {
            runs.iter().for_each(|r| self.runs[*r].all = true);
            lists.iter().for_each(|l| { self.shown.entry(l.slots().addr()).or_insert(Shown::Slots); });
            return None;
        }
        let r = runs.first().copied().unwrap_or_else(|| {
            self.runs.push(Run::new(lists[0].slots().clone()));
            self.runs.len() - 1
        });
        let run = &mut self.runs[r];
        for l in lists {
            run.open |= !l.is_exact();
            run.ends.insert(l.prefix().len());
        }
        let upto = run.upto();
        let mut differ: Vec<usize> = Vec::new();
        for l in lists.iter().map(|l| l.slots()) {
            if l.addr() != run.of.addr() {
                differ.extend((0..upto.min(l.len()).min(run.of.len())).filter(|i| l[*i] != run.of[*i]));
            }
            if l.len() > run.of.len() {
                run.of = l.clone();
            }
        }
        differ.sort_unstable();
        differ.dedup();
        run.asked.extend(differ.iter().copied());
        lists.iter().for_each(|l| { self.shown.insert(l.slots().addr(), Shown::Places(r)); });
        Some((r, differ))
    }

    /// Whether nothing asks yet how the slots of `v` are spelled.
    fn free(&self, v: &Value<K>) -> bool {
        address(v).is_none_or(|at| !self.shown.contains_key(&at))
    }

    /// The lists among `found`, asked for the place `at` of each, and what
    /// they may hold there. `below`: the steps left after this one. `made`: a
    /// write there makes each place from this one on that a list lacks.
    fn ask_place<'v>(&mut self, found: &[&'v Value<K>], at: i64, made: Option<usize>, below: usize) -> Vec<&'v Value<K>> {
        let seqs = lists_of(found);
        if seqs.is_empty() {
            return Vec::new();
        }
        let place = usize::try_from(at).ok();
        let run = match place {
            Some(_) => self.run(&seqs),
            // Counted from the end.
            None => {
                found.iter().filter(|v| matches!(v, Value::Sequence(_))).for_each(|v| self.show(v));
                None
            }
        };
        let step = (self.path, below);
        let run = run.map(|(r, _)| r);
        if let Some(had) = self.steps.insert(step, run).filter(|had| *had != run) {
            // One step names one place: the lists it goes into are spelled alike.
            [had, run].into_iter().flatten().for_each(|r| self.runs[r].all = true);
        }
        let Some(place) = place else { return seqs.into_iter().flat_map(|s| s.slots().iter().map(Held::term)).collect() };
        if let Some(r) = run {
            self.runs[r].asked.extend(made.unwrap_or(place)..place);
            self.runs[r].asked.insert(place);
        }
        seqs.iter().flat_map(|s| match s.prefix().get(place) {
            Some(slot) => std::slice::from_ref(slot),
            None => &s.slots()[s.prefix().len()..],
        }).map(Held::term).collect()
    }

    /// `path`, the question's `n`th, with each place it names named by where
    /// it stands in the lists as they are spelled.
    fn moved(&self, n: usize, path: &[Step]) -> Vec<Step> {
        let mut path = path.to_vec();
        let len = path.len();
        for (i, step) in path.iter_mut().enumerate() {
            let Some(Some(run)) = self.steps.get(&(n, len - i - 1)) else { continue };
            let Some(kept) = self.runs[*run].kept() else { continue };
            match step {
                Step::W(Hop::Index(at)) | Step::P(PStep::ArrayIndex(at)) => *at = kept.moved(*at as usize) as i64,
                Step::W(Hop::Hash(k)) | Step::P(PStep::HashKey(k)) => {
                    let at = place_in_list(k).expect("a key asked for as a place (`place_of`)");
                    *k = kept.moved(at as usize).to_string();
                }
                _ => unreachable!("no other step names a place (`ask_place`)"),
            }
        }
        path
    }

    /// A question that may join any two of `vs`: where two containers of one
    /// kind differ, it goes into both.
    fn meet(&mut self, vs: &[&Value<K>]) {
        with_stack_headroom(|| self.meet_here(vs))
    }

    fn meet_here(&mut self, vs: &[&Value<K>]) {
        let mut found = containers_of(vs);
        let mut seen: HashSet<&Value<K>> = HashSet::default();
        found.retain(|v| seen.insert(*v));
        if self.whole || found.len() < 2 {
            return;
        }
        let mut key: Vec<usize> = found.iter().filter_map(|v| address(v)).collect();
        key.sort_unstable();
        if !self.met.insert(key) {
            return;
        }
        // A container nothing spells, and a value that holds itself, meet
        // the others by rules of their own.
        let spelled = |v: &&&Value<K>| address(v).is_some();
        if !found.iter().all(|v| spelled(&v)) {
            let (hash, list) = (found.iter().any(|v| matches!(v, Value::HashRef)), found.iter().any(|v| matches!(v, Value::ArrayRef)));
            let rec = found.iter().any(|v| matches!(v, Value::Rec(_)));
            let meets = |v: &Value<K>| match v {
                Value::HashWithKeys { .. } => hash || rec || self.maps,
                Value::Sequence(_) => list || rec || self.maps,
                _ => rec,
            };
            if found.iter().any(|v| meets(v)) {
                self.whole = true;
                return;
            }
        }
        let hashes: Vec<KeysAndRest<K>> = found.iter().filter_map(|v| if let Value::HashWithKeys { keys, rest, .. } = v { Some((keys, rest.as_ref())) } else { None }).collect();
        let lists = lists_of(&found);
        if self.maps && !hashes.is_empty() && !lists.is_empty() {
            self.whole = true;
            return;
        }
        if hashes.len() > 1 {
            // Where a list is a hash, a rest may take the numbered keys.
            let rest = |v: &&&Value<K>| if let Value::HashWithKeys { rest, .. } = v { Some(rest.clone()) } else { None };
            let rests_differ = || found.iter().filter_map(|v| rest(&v)).collect::<Vec<_>>().windows(2).any(|w| w[0] != w[1]);
            if self.maps && rests_differ() {
                self.whole = true;
                return;
            }
            let asked = self.meet_hashes(&hashes);
            let rests: Vec<&Value<K>> = hashes.iter().filter_map(|(_, r)| Some(r.as_ref()?.value.term())).collect();
            if !containers_of(&rests).is_empty() {
                // A key one of them lacks is met by what its rest holds; a
                // join meets the keys left out one by one (`met_keys`).
                let slots: Vec<&Value<K>> = match asked.filter(|_| self.joins.is_some()) {
                    Some(asked) => hashes.iter().flat_map(|(h, _)| asked.iter().filter_map(|k| Some(h.held(k)?.as_ref()?.term()))).collect(),
                    None => hashes.iter().flat_map(|(h, _)| h.iter()).filter_map(|(_, s)| Some(s.as_ref()?.term())).collect(),
                };
                let all: Vec<&Value<K>> = rests.into_iter().chain(slots).collect();
                self.meet(&all);
            }
        }
        if lists.len() > 1 {
            let past = match self.run(&lists) {
                Some((r, differ)) => {
                    for at in differ {
                        self.meet(&lists.iter().filter_map(|s| s.slots().get(at)).map(Held::term).collect::<Vec<_>>());
                    }
                    self.runs[r].upto()
                }
                None => 0,
            };
            self.meet(&lists.iter().flat_map(|s| s.slots().iter().skip(past).map(Held::term)).collect::<Vec<_>>());
        }
    }

    /// The keys a join of `hashes` answers one by one: those two of them
    /// differ in. The most of them left out are one group's: those keys,
    /// where some are left out.
    fn meet_hashes(&mut self, spelled: &[KeysAndRest<K>]) -> Option<BTreeSet<String>> {
        let hashes: Vec<&SharedKeys<K>> = spelled.iter().map(|(h, _)| *h).collect();
        let grouped = |s: &Self, h: &SharedKeys<K>| match s.shown.get(&h.addr()) {
            Some(Shown::Keys(g)) => Some(*g),
            _ => None,
        };
        let group = hashes.iter().find_map(|h| grouped(self, h));
        let of = match group {
            Some(g) => self.groups[g].of.clone(),
            None => match hashes.iter().filter(|h| !self.shown.contains_key(&h.addr())).max_by_key(|h| h.len()) {
                Some(h) => (*h).clone(),
                // Each is spelled by all its keys already.
                None => SharedKeys::in_order(vec![]),
            },
        };
        let mut asked: BTreeSet<String> = BTreeSet::new();
        // The ones spelled by all their keys, and those the group spells.
        let (mut slots, mut keys) = (Vec::new(), Vec::new());
        for h in &hashes {
            if h.addr() == of.addr() {
                keys.push(*h);
                continue;
            }
            let few = !self.maps && h.len() * WORTH_NAMING <= of.len();
            match self.shown.get(&h.addr()) {
                Some(Shown::Slots) => slots.push(*h),
                None if few => slots.push(*h),
                _ => {
                    asked.extend(of.apart(h).into_iter().map(|(a, b)| a.or(b).expect("a key one of them has").0.clone()));
                    keys.push(*h);
                }
            }
        }
        for h in &slots {
            asked.extend(h.iter().map(|(k, _)| k.clone()));
        }
        // Where a list is a hash, a numbered key one of them lacks goes into
        // the rest: none is left out but what each of them holds.
        if self.maps && !slots.is_empty() {
            self.whole = true;
            return None;
        }
        let mut left_out = None;
        let all = asked.len() + group.map_or(0, |g| self.groups[g].asked.len());
        if all + WORTH_NAMING > of.len() {
            if group.is_some() {
                self.whole = true;
                return None;
            }
            for h in &hashes {
                self.whole |= *self.shown.entry(h.addr()).or_insert(Shown::Slots) != Shown::Slots;
                asked.extend(h.iter().map(|(k, _)| k.clone()));
            }
        } else {
            let g = group.unwrap_or(self.groups.len());
            if group.is_none() {
                self.groups.push(Group::new(of.clone()));
            }
            for h in slots {
                self.whole |= *self.shown.entry(h.addr()).or_insert(Shown::Slots) != Shown::Slots;
            }
            for h in keys {
                self.whole |= *self.shown.entry(h.addr()).or_insert(Shown::Keys(g)) != Shown::Keys(g);
            }
            let lack = spelled.iter().filter(|(h, _)| self.shown.get(&h.addr()) == Some(&Shown::Slots)).filter_map(|(_, r)| r.cloned());
            self.groups[g].rests.extend(lack);
            self.groups[g].asked.extend(asked.iter().cloned());
            left_out = Some(asked.clone());
        }
        for k in &asked {
            let held: Vec<&Value<K>> = hashes.iter().filter_map(|h| h.held(k)?.as_ref().map(Held::term)).collect();
            self.meet(&held);
        }
        left_out
    }

    /// `keys` asked for `key`, and what it holds there.
    fn ask_key<'v>(&mut self, keys: &'v SharedKeys<K>, key: Option<&str>) -> Option<&'v Value<K>> {
        let g = match self.shown.get(&keys.addr()) {
            Some(Shown::Slots | Shown::Places(_)) => None,
            Some(Shown::Keys(g)) => Some(*g),
            None if keys.len() <= WORTH_NAMING => {
                self.shown.insert(keys.addr(), Shown::Slots);
                None
            }
            None => {
                self.shown.insert(keys.addr(), Shown::Keys(self.groups.len()));
                self.groups.push(Group::new(keys.clone()));
                Some(self.groups.len() - 1)
            }
        };
        let key = key?;
        if let Some(g) = g {
            self.groups[g].asked.insert(key.to_string());
        }
        keys.held(key)?.as_ref().map(Held::term)
    }

    /// A question through `path` from any of `vs`, which at its end may join
    /// `written` in.
    fn along(&mut self, vs: &[&Value<K>], path: &[Step], written: &[&Value<K>]) {
        let Some((step, below)) = path.split_first() else {
            return self.meet(&vs.iter().chain(written).copied().collect::<Vec<_>>());
        };
        let found = containers_of(vs);
        if found.iter().any(|v| matches!(v, Value::Rec(_))) {
            self.whole = true;
        }
        if self.whole {
            return;
        }
        match step {
            // What a container holds as a list or hash of values is spelled of
            // its keys and slots; a list of unlike ones is joined into one.
            Step::P(PStep::Deref(hash)) => {
                let one = found.len() == 1 && vs.iter().all(|v| is_list(v));
                // Beside another it is joined with it, of another length or
                // the empty list undef is: any slot may stand at any place.
                if let ([Step::P(PStep::ArrayIndex(_) | PStep::Element), after @ ..], false, false, false) = (below, *hash, self.maps, one) {
                    let held: Vec<&Value<K>> = lists_of(&found).into_iter().flat_map(|s| s.slots().iter().map(Held::term)).collect();
                    found.iter().for_each(|v| self.ask_parts(v));
                    self.read_out(&held);
                    self.along(&held, after, written);
                    return self.meet(&held);
                }
                for v in &found {
                    match v {
                        // An array read as one keeps each value in its place.
                        Value::Sequence(s) if !hash && !self.maps && one => drop(self.run(&[s])),
                        _ => self.ask_parts(v),
                    }
                }
                self.along(vs, below, written)
            }
            // Whether a part is sure is lost where a name stands for it.
            Step::P(PStep::Untold(_) | PStep::Unsure(_)) => self.whole = true,
            Step::P(PStep::Unblessed | PStep::Kept | PStep::Defined | PStep::Stored | PStep::Present | PStep::Scalar(_)) => self.along(vs, below, written),
            // Which arms stand turns on the kind of each alone. An untyped
            // part stands as a bare container, which meets a spelled one by
            // rules of its own.
            Step::P(PStep::Admits(_) | PStep::Refuses(_) | PStep::Numbers { .. } | PStep::Referring | PStep::Kind(_)) | Step::W(Hop::Admits(_)) => {
                let bare = matches!(step, Step::P(PStep::Admits(_) | PStep::Kind(_)) | Step::W(Hop::Admits(_))) && vs.iter().any(|v| may_be_untyped(v));
                self.whole |= bare && !found.is_empty();
                self.ask_kinds(&found);
                self.along(vs, below, written)
            }
            Step::W(Hop::Replaces | Hop::ByValue) if ends(below) => self.along(vs, below, written),
            Step::W(Hop::Remove) if ends(below) => {}
            Step::W(Hop::Hash(k) | Hop::Default(k)) | Step::P(PStep::HashKey(k)) => {
                if let Step::P(_) = step {
                    let part = |v: &&Value<K>| if let Value::HashWithKeys { keys, rest: Some(_), .. } = v { Some(keys.held(k)?.as_ref()?.term().clone()) } else { None };
                    let parts: Vec<Value<K>> = found.iter().filter_map(part).collect();
                    self.read_out(&parts.iter().collect::<Vec<_>>());
                }
                match self.place_of(&found, k).filter(|_| !matches!(step, Step::W(Hop::Default(_)))) {
                    Some(at) => {
                        let held = self.ask_place(&found, at, made_from(step, vs, &found), below.len());
                        with_stack_headroom(|| self.along(&held, below, written))
                    }
                    None => self.along_key(&found, k, below, written),
                }
            }
            Step::W(Hop::Keys(ks)) => ks.iter().for_each(|k| self.along_key(&found, k, below, written)),
            Step::W(Hop::Index(_) | Hop::AnyIndex) | Step::P(PStep::ArrayIndex(_) | PStep::Element) if !self.maps => {
                let mut held = Vec::new();
                let place = match step {
                    Step::W(Hop::Index(at)) | Step::P(PStep::ArrayIndex(at)) => Some(*at),
                    _ => None,
                };
                if let Some(at) = place {
                    held = self.ask_place(&found, at, made_from(step, vs, &found), below.len());
                }
                for v in found {
                    match v {
                        // A loop over a hash binds what it holds.
                        Value::HashWithKeys { keys, rest, .. } if *step == Step::P(PStep::Element) => {
                            self.show(v);
                            held.extend(keys.iter().filter_map(|(_, s)| Some(s.as_ref()?.term())));
                            held.extend(rest.iter().map(|r| r.value.term()));
                        }
                        Value::HashWithKeys { keys, .. } => drop(self.ask_key(keys, None)),
                        Value::Sequence(s) if place.is_none() => {
                            self.show(v);
                            held.extend(s.slots().iter().map(Held::term));
                        }
                        _ => {}
                    }
                }
                if let Step::P(_) = step {
                    self.read_out(&held);
                }
                self.along(&held, below, written);
                // A value a list gains or repeats may stand beside any other.
                self.meet(&held);
            }
            // Those that touch an end of a list, and leave each other slot as
            // it is.
            Step::W(Hop::Append | Hop::Prepend | Hop::Extend | Hop::Shift | Hop::Pop) if ends(below) && (!self.maps || of_lists(&found)) && found.iter().all(|v| !matches!(v, Value::Sequence(_)) || self.free(v)) => {
                found.iter().for_each(|v| if let Value::HashWithKeys { keys, .. } = v {
                    self.ask_key(keys, None);
                });
                let seqs = lists_of(&found);
                let mut held: Vec<&Value<K>> = written.to_vec();
                for s in seqs {
                    let fixed = s.prefix().len();
                    if let Some((r, _)) = self.run(&[s]) {
                        self.runs[r].asked.extend([0, fixed - 1]);
                    }
                    held.extend(s.slots()[fixed..].iter().map(Held::term));
                }
                // What is written is spelled of its slots where they are added.
                for v in containers_of(written) {
                    if let Value::Sequence(s) = v {
                        self.show(v);
                        held.extend(s.slots().iter().map(Held::term));
                    }
                }
                self.meet(&held);
            }
            Step::W(Hop::Append | Hop::Prepend | Hop::Insert(_) | Hop::Extend | Hop::Shift | Hop::Pop) if below.is_empty() && !self.maps => {
                found.iter().for_each(|v| if let Value::HashWithKeys { keys, .. } = v {
                    self.ask_key(keys, None);
                });
                let mut held: Vec<&Value<K>> = written.to_vec();
                for v in found.into_iter().chain(containers_of(written)) {
                    if let Value::Sequence(s) = v {
                        self.show(v);
                        held.extend(s.slots().iter().map(Held::term));
                    }
                }
                self.meet(&held);
            }
            Step::W(Hop::Unknown | Hop::Opened | Hop::AnyKey | Hop::AnyEntry) => {
                let mut held = Vec::new();
                for v in found {
                    match v {
                        Value::HashWithKeys { keys, rest, .. } => {
                            self.show(v);
                            held.extend(keys.iter().filter_map(|(_, s)| Some(s.as_ref()?.term())));
                            held.extend(rest.iter().map(|r| r.value.term()));
                        }
                        Value::Sequence(s) => {
                            self.show(v);
                            let slots: Vec<&Value<K>> = s.slots().iter().map(Held::term).collect();
                            // Any of them may move to any place of the list.
                            self.meet(&slots);
                            held.extend(slots);
                        }
                        _ => {}
                    }
                }
                if self.maps && held.iter().any(|v| !containers_of(&[v]).is_empty()) {
                    self.whole = true;
                }
                if below.is_empty() && written.is_empty() {
                    return;
                }
                held.iter().for_each(|v| self.along(&[v], below, written));
                self.meet(&held);
            }
            Step::W(Hop::Clear) if ends(below) => self.ask_kinds(&found),
            // These build an answer out of all a container holds, or go on
            // past a step that ends a write.
            Step::W(Hop::Index(_) | Hop::AnyIndex | Hop::Append | Hop::Prepend | Hop::Shift | Hop::Pop | Hop::Insert(_) | Hop::Extend | Hop::Merge | Hop::Clear | Hop::Reorder | Hop::Other(_) | Hop::Remove | Hop::Replaces | Hop::ByValue)
            | Step::P(
                PStep::ArrayIndex(_)
                | PStep::Element
                | PStep::ListElement { .. }
                | PStep::Values
                | PStep::Slot(_)
                | PStep::Tail(_)
                | PStep::Reference { .. }
                | PStep::Constructed
                | PStep::Invocant
                | PStep::RefTag(_)
                | PStep::List(_)
                | PStep::Lookup(_)
                | PStep::Entries(..)
                | PStep::Every(_)
                | PStep::Named
                | PStep::Compared(_)
                | PStep::Other(_),
            )
            | Step::UnderKey(_)
            | Step::Refs
            | Step::Single => self.whole = true,
        }
    }

    /// What each of `found` is, and nothing it holds.
    fn ask_kinds(&mut self, found: &[&Value<K>]) {
        found.iter().for_each(|v| if let Value::HashWithKeys { keys, .. } = v {
            self.ask_key(keys, None);
        });
        let lists = lists_of(found);
        if !lists.is_empty() {
            self.run(&lists);
        }
    }

    /// `v` as a list or hash of its parts: its keys by the stand-in keys, or
    /// each slot.
    fn ask_parts(&mut self, v: &Value<K>) {
        match v {
            Value::HashWithKeys { keys, .. } => drop(self.ask_key(keys, None)),
            Value::Sequence(s) => {
                self.show(v);
                self.meet(&s.slots().iter().map(Held::term).collect::<Vec<_>>());
            }
            _ => {}
        }
    }

    /// `parts` read out of a container code out of sight may write to: the
    /// read opens what each holds, as an escape of it does.
    fn read_out(&mut self, parts: &[&Value<K>]) {
        self.along(parts, &[Step::W(Hop::Unknown)], &[]);
    }

    /// Whether each of `found` is a list with a slot of its own at `key`,
    /// which names that place where a list is a hash.
    fn place_of(&self, found: &[&Value<K>], key: &str) -> Option<i64> {
        let at = place_in_list(key).filter(|_| self.maps && of_lists(found))?;
        let there = |v: &&Value<K>| matches!(v, Value::Sequence(s) if usize::try_from(at).is_ok_and(|at| at < s.prefix().len()));
        found.iter().all(there).then(|| i64::try_from(at).ok()).flatten()
    }

    fn along_key(&mut self, found: &[&Value<K>], key: &str, below: &[Step], written: &[&Value<K>]) {
        let mut held = Vec::new();
        for v in found {
            match v {
                Value::HashWithKeys { keys, rest, .. } => {
                    held.extend(self.ask_key(keys, Some(key)));
                    if keys.held(key).is_none() {
                        held.extend(rest.iter().map(|r| r.value.term()));
                    }
                }
                Value::Sequence(_) if self.maps => self.whole = true,
                Value::Sequence(_) => self.show(v),
                _ => {}
            }
        }
        with_stack_headroom(|| self.along(&held, below, written))
    }

    /// `v` as the question is given it.
    fn cut(&mut self, v: &Value<K>) -> Value<K> {
        let shown = address(v).map(|at| self.shown.get(&at).copied());
        match (v, shown) {
            // What holds it may be one turn of it, so the two are one value or
            // two by what the question does there.
            (Value::Rec(_), _) => v.clone(),
            (Value::HashWithKeys { .. } | Value::Sequence(_), None | Some(None)) => self.named(v),
            (Value::HashWithKeys { keys, rest, form, made }, Some(Some(shown))) => {
                let rest = rest.as_ref().map(|r| KeyRest { key: r.key.clone(), value: self.cut_slot(&r.value) });
                let keys = match self.cuts.keys.get(&keys.addr()) {
                    Some(cut) => cut.clone(),
                    None => {
                        let cut = self.cut_keys(keys, shown);
                        self.cuts.keys.insert(keys.addr(), cut.clone());
                        cut
                    }
                };
                Value::HashWithKeys { keys, rest, form: *form, made: *made }
            }
            (Value::Sequence(seq), Some(Some(_))) => {
                let at = seq.slots().addr();
                if !self.cuts.slots.contains_key(&at) {
                    let kept = if let Some(Some(Shown::Places(r))) = shown { Some(r).zip(self.runs[r].kept()) } else { None };
                    let slots: Vec<Held<K>> = match kept {
                        Some((r, kept)) => {
                            // One of a known length may end before the others.
                            let own = if seq.is_exact() { seq.slots().len() } else { kept.upto };
                            let below = kept.spelled.iter().take_while(|s| s.starts() < own).map(|s| match s {
                                Spelled::Place(p) => self.cut_slot(&seq.slots()[*p]),
                                Spelled::LeftOut(from, to) => {
                                    let stretch = (r, *from, *to);
                                    let n = self.stretches.iter().position(|s| *s == stretch).unwrap_or_else(|| {
                                        self.stretches.push(stretch);
                                        self.stretches.len() - 1
                                    });
                                    Held::new(by_name(format!("{SLOTS}{n}")))
                                }
                            });
                            let mut slots: Vec<Held<K>> = below.collect();
                            slots.extend(seq.slots().iter().skip(kept.upto).map(|s| self.cut_slot(s)));
                            slots
                        }
                        None => seq.slots().iter().map(|s| self.cut_slot(s)).collect(),
                    };
                    self.cuts.slots.insert(at, SharedSeq::new(slots));
                }
                seq.with_slots(self.cuts.slots[&at].clone())
            }
            (Value::Optional(t), _) => Value::Optional(Box::new(self.cut(t))),
            (Value::Open(t, by), _) => Value::Open(Box::new(self.cut(t)), *by),
            (Value::Hopefully(t), _) => Value::Hopefully(Box::new(self.cut(t))),
            (Value::Branded { base, marks }, _) => Value::Branded { base: Box::new(self.cut(base)), marks: marks.clone() },
            (Value::Object { on, inside }, _) => Value::object_with((**on).clone(), self.cut_slot(inside)),
            (Value::Union(arms), _) => Value::union_of(arms.iter().map(|a| self.cut(a)).collect()),
            _ => v.clone(),
        }
    }

    fn cut_keys(&mut self, keys: &SharedKeys<K>, shown: Shown) -> SharedKeys<K> {
        let slots: Vec<(String, Option<Held<K>>)> = match shown {
            Shown::Slots | Shown::Places(_) => keys.iter().map(|(k, s)| (k.clone(), s.clone())).collect(),
            Shown::Keys(g) => self.groups[g].asked.iter().filter_map(|k| Some((k.clone(), keys.held(k)?.clone()))).collect(),
        };
        let mut slots: Vec<_> = slots.into_iter().map(|(k, s)| (k, s.map(|s| self.cut_slot(&s)))).collect();
        if let Shown::Keys(g) = shown {
            slots.push((format!("{THERE}{g}"), stand_in_key(false)));
            slots.push((format!("{MAYBE}{g}"), stand_in_key(true)));
        }
        SharedKeys::in_order(slots)
    }

    fn cut_slot(&mut self, slot: &Held<K>) -> Held<K> {
        Held::raw(with_stack_headroom(|| self.cut(slot.term()))).hoped(slot.is_hoped())
    }

    /// `v`, a container the question does not go into, by its name.
    fn named(&mut self, v: &Value<K>) -> Value<K> {
        // One that means something only where it stands, or that a join
        // answers of wherever it is (a part with no value, a union to cut).
        let stands = [NodeMark::Back, NodeMark::Never, NodeMark::Wide, NodeMark::Pass].iter().all(|m| !v.holds_mark(*m));
        if !stands || super::lower::printed_size(v) <= WORTH_NAMING {
            return v.clone();
        }
        let next = self.named.len();
        let n = *self.by_value.entry(v.clone()).or_insert(next);
        if n == next {
            self.named.push(v.clone());
        }
        stand_in(n)
    }

    /// `v`, an answer or a part of one, with what its stand-ins stand for in
    /// their place. `None` where it says something of what was left out.
    fn told(&self, v: &Value<K>, back: &mut Told<K>) -> Option<Value<K>> {
        if let Some(n) = stands_for(v) {
            back.named.insert(n);
            return self.named.get(n).cloned();
        }
        Some(match v {
            Value::HashWithKeys { keys, rest, form, made } => {
                let rest = match rest {
                    Some(r) => Some(KeyRest { key: r.key.clone(), value: self.told_slot(&r.value, back)? }),
                    None => None,
                };
                let told = match back.lists.keys.get(&keys.addr()) {
                    Some(told) => told.clone(),
                    None => {
                        let told = self.told_keys(keys, back)?;
                        let told = one_of(&mut back.keys, told);
                        back.lists.keys.insert(keys.addr(), told.clone());
                        told
                    }
                };
                Value::HashWithKeys { keys: told, rest, form: *form, made: *made }
            }
            Value::Sequence(seq) => {
                let at = seq.slots().addr();
                if !back.lists.slots.contains_key(&at) {
                    let slots = self.told_places(seq, back)?;
                    let slots = one_of(&mut back.slots, SharedSeq::new(slots));
                    back.lists.slots.insert(at, slots);
                }
                seq.with_slots(back.lists.slots[&at].clone())
            }
            Value::Optional(t) => Value::Optional(Box::new(self.told(t, back)?)),
            Value::Open(t, by) => Value::Open(Box::new(self.told(t, back)?), *by),
            Value::Hopefully(t) => Value::Hopefully(Box::new(self.told(t, back)?)),
            Value::Branded { base, marks } => Value::Branded { base: Box::new(self.told(base, back)?), marks: marks.clone() },
            Value::Object { on, inside } => Value::object_with((**on).clone(), self.told_slot(inside, back)?),
            Value::Union(arms) => {
                let mut kinds: Vec<Kind> = Vec::new();
                let named = arms.iter().any(|a| stands_for(a).is_some());
                let arms: Vec<Value<K>> = arms.iter().map(|a| self.told(a, back)).collect::<Option<_>>()?;
                for a in arms.iter().filter(|_| named) {
                    let Some(kind) = Kind::of(a) else { continue };
                    if kinds.iter().any(|k| self.maps || *k == kind || matches!((k, kind), (Kind::Either, _) | (_, Kind::Either))) {
                        return None;
                    }
                    kinds.push(kind);
                }
                // Counted with what the names stand for, it is one to cut.
                if named && arms.len() > self.cap && crate::solver::graph::kinds(arms.iter().map(Value::counts_as)) > self.cap {
                    return None;
                }
                Value::union_of(arms)
            }
            // A stand-in anywhere else is an answer about a part left out.
            v if v.any_node(&mut |n| name_of(n).is_some()) => return None,
            v => v.clone(),
        })
    }

    /// `keys` of an answer, with the keys left out of them back.
    fn told_keys(&self, keys: &SharedKeys<K>, back: &mut Told<K>) -> Option<SharedKeys<K>> {
        let mut stood: Vec<(usize, &Option<Held<K>>, bool)> = Vec::new();
        let mut slots: Vec<(String, Option<Held<K>>)> = Vec::new();
        for (k, s) in keys.iter() {
            if let Some(g) = k.strip_prefix(THERE) {
                stood.push((g.parse().ok()?, s, false));
            } else if let Some(g) = k.strip_prefix(MAYBE) {
                stood.push((g.parse().ok()?, s, true));
            } else {
                slots.push((k.clone(), match s {
                    Some(s) => Some(self.told_slot(s, back)?),
                    None => None,
                }));
            }
        }
        Some(match &stood[..] {
            [] => SharedKeys::in_order(slots),
            [(g, one, maybe), (h, other, _)] if g == h => {
                let (there, may) = if *maybe { (*other, *one) } else { (*one, *other) };
                let Group { of, asked, .. } = &self.groups[*g];
                let mut keys = match may == &stand_in_key(true) {
                    true if there == &stand_in_key(false) => of.clone(),
                    true if there == &stand_in_key(true) => of.hoped_all(),
                    _ => self.met_keys(*g, there, may)?,
                };
                let had: HashSet<&String> = slots.iter().map(|(k, _)| k).collect();
                for k in asked.iter().filter(|k| !had.contains(k)) {
                    keys.remove(k);
                }
                for (k, s) in slots {
                    // A key no part of the question names.
                    if !asked.contains(&k) && of.held(&k).is_some() {
                        return None;
                    }
                    keys.set(k, s);
                }
                keys
            }
            _ => return None,
        })
    }

    /// The slots of a list of an answer, with those left out back where their
    /// stand-in is. It is one place, wherever a push or a shift moved it to;
    /// in a part that repeats, or one that may be missing, it says something
    /// of each of them.
    fn told_places(&self, seq: &Seq<K>, back: &mut Told<K>) -> Option<Vec<Held<K>>> {
        let mut slots: Vec<Held<K>> = Vec::with_capacity(seq.slots().len());
        let fixed = seq.prefix().len();
        for (at, s) in seq.slots().iter().enumerate() {
            match name_of(s.term()).and_then(|n| n.strip_prefix(SLOTS)) {
                Some(stretch) if at < fixed && !s.is_hoped() => {
                    let n = stretch.parse::<usize>().ok()?;
                    let (r, from, to) = *self.stretches.get(n)?;
                    back.stretches.insert(n);
                    slots.extend_from_slice(self.runs[r].of.get(from..to)?);
                }
                Some(_) => return None,
                None => slots.push(self.told_slot(s, back)?),
            }
        }
        Some(slots)
    }

    /// The keys group `g` leaves out, each met by the rests of the hashes
    /// that lack it, where that is what the answer did to its stand-ins:
    /// `there`, one that is there, and `may`, one that may be missing.
    fn met_keys(&self, g: usize, there: &Option<Held<K>>, may: &Option<Held<K>>) -> Option<SharedKeys<K>> {
        let (Group { of, rests, .. }, Some(order)) = (&self.groups[g], self.joins) else { return None };
        // A key that means something only where it stands is asked about
        // there.
        if [NodeMark::Back, NodeMark::Never, NodeMark::Pass].iter().any(|m| of.holds_mark(*m)) {
            return None;
        }
        let rest = |r: &KeyRest<K>| Value::HashWithKeys { keys: SharedKeys::in_order(vec![]), rest: Some(r.clone()), form: ListForm::Ref, made: true };
        let rest = rests.iter().map(rest).reduce(|a, b| super::join::join(&a, &b, order))?;
        let met = |hoped| met_by_rest(&stand_in_key(hoped), &rest, order);
        (met(false).as_ref() == Some(there) && met(true).as_ref() == Some(may)).then(|| of.met_by_rest(&rest, order))?
    }

    fn told_slot(&self, slot: &Held<K>, back: &mut Told<K>) -> Option<Held<K>> {
        let t = with_stack_headroom(|| self.told(slot.term(), back))?;
        match t == *slot.term() {
            true => Some(slot.clone()),
            false => Some(Held::new(t).hoped(slot.is_hoped())),
        }
    }
}

/// What a key holding `slot` holds once its hash is joined with `rest`, one
/// that names no key and holds others.
pub(super) fn met_by_rest<K: Kinds>(slot: &Option<Held<K>>, rest: &Value<K>, order: &dyn TypeOrder) -> Option<Option<Held<K>>> {
    let one = Value::HashWithKeys { keys: SharedKeys::in_order(vec![(THERE.to_string(), slot.clone())]), rest: None, form: ListForm::Ref, made: true };
    match super::join::join(&one, rest, order) {
        Value::HashWithKeys { keys, .. } => keys.held(THERE).cloned(),
        _ => None,
    }
}

/// What an answer has been told so far: the parts whose names came back in
/// it, and each of its lists.
struct Told<K: Kinds> {
    named: HashSet<usize>,
    /// The stretches of slots that came back.
    stretches: HashSet<usize>,
    lists: Rebuilt<K>,
    /// Every list made, so that equal ones are one list again.
    keys: HashSet<SharedKeys<K>>,
    slots: HashSet<SharedSeq<K>>,
}

/// `made`, or the one of `all` it equals.
fn one_of<T: Clone + Eq + std::hash::Hash>(all: &mut HashSet<T>, made: T) -> T {
    match all.get(&made) {
        Some(had) => had.clone(),
        None => {
            all.insert(made.clone());
            made
        }
    }
}

/// What a container joins with.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Hash,
    List,
    /// A value that holds itself.
    Either,
}

impl Kind {
    fn of<K: Kinds>(v: &Value<K>) -> Option<Kind> {
        match v {
            Value::HashWithKeys { .. } | Value::HashRef => Some(Kind::Hash),
            Value::Sequence(_) | Value::ArrayRef => Some(Kind::List),
            Value::Rec(_) => Some(Kind::Either),
            Value::Branded { base, .. } => Kind::of(base),
            _ => None,
        }
    }
}

/// Whether `found` are lists and nothing else.
fn of_lists<K: Kinds>(found: &[&Value<K>]) -> bool {
    found.iter().all(|v| matches!(v, Value::Sequence(_)))
}

/// Whether what a question answers holds each value it is asked of.
enum Joins<'o> {
    No,
    /// It does, beside what else the question did to them.
    Along,
    /// It is their join under this order, and nothing more.
    Only(&'o dyn TypeOrder),
}

/// `ask` of `values` through `paths`, given only the parts `plan` says the
/// question goes into.
#[allow(clippy::too_many_arguments)]
fn asked<K: Kinds>(values: &[&Value<K>], paths: &[Vec<Step>], maps: bool, cap: usize, joins: Joins, plan: impl FnOnce(&mut Parts<K>), ask: &mut dyn FnMut(&[&Value<K>], &[Vec<Step>]) -> Option<Value<K>>) -> Option<Value<K>> {
    // What a question costs is what its values are spelled with.
    let ask = &mut |vs: &[&Value<K>], ps: &[Vec<Step>]| {
        if crate::util::ghost_stats::enabled() {
            crate::util::ghost_stats::count_by("focus.asked_size", vs.iter().map(|v| super::lower::printed_size(*v) as u64).fold(0, u64::saturating_add).min(u64::from(u32::MAX)));
        }
        ask(vs, ps)
    };
    if values.iter().all(|v| super::lower::printed_size(*v) <= 2 * WORTH_NAMING) {
        return ask(values, paths);
    }
    let (joins, order) = match joins {
        Joins::No => (false, None),
        Joins::Along => (true, None),
        Joins::Only(order) => (true, Some(order)),
    };
    let mut parts = Parts::new(maps, order, cap);
    plan(&mut parts);
    if !parts.whole {
        // Those the question answers of though it names none of them: a hash
        // is one turn of a value in it that holds itself, and a join cuts a
        // wide union though each side holds it.
        for m in [Some(NodeMark::Loops), joins.then_some(NodeMark::Wide)].into_iter().flatten() {
            for g in &mut parts.groups {
                g.asked.extend(g.of.marked(m).into_iter().map(|(k, _)| k.clone()));
            }
            for r in parts.runs.iter_mut().filter(|r| r.of.holds_mark(m)) {
                let marked = |v: &Value<K>| if matches!(m, NodeMark::Loops) { holds_itself(v) } else { v.holds_mark(m) };
                r.asked.extend((0..r.upto()).filter(|i| marked(r.of[*i].term())));
            }
        }
        let small: Vec<Value<K>> = values.iter().map(|v| parts.cut(v)).collect();
        if !parts.named.is_empty() || !parts.groups.is_empty() || !parts.runs.is_empty() {
            let moved: Vec<Vec<Step>> = paths.iter().enumerate().map(|(n, p)| parts.moved(n, p)).collect();
            // No answer about the parts is none about the whole.
            let answer = ask(&small.iter().collect::<Vec<_>>(), &moved)?;
            let mut back = Told { named: HashSet::default(), stretches: HashSet::default(), lists: Rebuilt::default(), keys: HashSet::default(), slots: HashSet::default() };
            if let Some(all) = parts.told(&answer, &mut back) {
                // A join that lost one took it for a kind of another value, or
                // made one list of more lengths than a union holds.
                if !joins || back.named.len() == parts.named.len() && back.stretches.len() == parts.stretches.len() {
                    return Some(all);
                }
            }
            crate::util::ghost_stats::count("focus.asked_again");
        }
    } else {
        crate::util::ghost_stats::count("focus.whole");
    }
    ask(values, paths)
}

/// A write of `value` through `path` on `base`, which cuts nothing: `ask` of the two and the
/// path to write through.
pub fn written<K: Kinds>(base: &Value<K>, path: Vec<Step>, value: Option<&Value<K>>, maps: bool, ask: &mut dyn FnMut(&Value<K>, &[Step], Option<&Value<K>>) -> Option<Value<K>>) -> Option<Value<K>> {
    let values: Vec<&Value<K>> = std::iter::once(base).chain(value).collect();
    let paths = [path];
    asked(&values, &paths, maps, usize::MAX, Joins::No, |p| p.along(&[base], &paths[0], &values[1..]), &mut |vs, ps| ask(vs[0], &ps[0], vs.get(1).copied()))
}

/// `base` joined with what the writes through `paths` leave on it.
pub fn opened<K: Kinds>(base: &Value<K>, paths: &[Vec<Step>], maps: bool, ask: &mut dyn FnMut(&Value<K>, &[Vec<Step>]) -> Option<Value<K>>) -> Option<Value<K>> {
    let plan = |p: &mut Parts<K>| {
        for (n, path) in paths.iter().enumerate() {
            p.path = n;
            p.along(&[base], path, &[]);
        }
    };
    asked(&[base], paths, maps, UNION_WIDTH_CAP, Joins::Along, plan, &mut |vs, ps| ask(vs[0], ps))
}

/// The join of `values`, cut past `cap` kinds.
pub fn joined<K: Kinds>(values: &[&Value<K>], order: &dyn TypeOrder, maps: bool, cap: usize, ask: &mut dyn FnMut(&[&Value<K>]) -> Option<Value<K>>) -> Option<Value<K>> {
    asked(values, &[], maps, cap, Joins::Only(order), |p| p.meet(values), &mut |vs, _| ask(vs))
}

/// What `path` reads off `base`.
pub fn read<K: Kinds>(base: &Value<K>, path: &[Step], maps: bool, ask: &mut dyn FnMut(&Value<K>, &[Step]) -> Option<Value<K>>) -> Option<Value<K>> {
    let paths = [path.to_vec()];
    asked(&[base], &paths, maps, UNION_WIDTH_CAP, Joins::No, |p| p.along(&[base], path, &[]), &mut |vs, ps| ask(vs[0], &ps[0]))
}

/// Whether `v` is, or may be, a value that holds itself.
pub(super) fn holds_itself<K: Kinds>(v: &Value<K>) -> bool {
    containers_of(&[v]).iter().any(|v| matches!(v, Value::Rec(_)))
}

/// Whether a join cuts this union: it may hold more kinds than one leaves.
pub(super) fn is_wide<K: Kinds>(v: &Value<K>) -> bool {
    matches!(v, Value::Union(arms) if arms.len() > UNION_WIDTH_CAP)
}

#[cfg(test)]
#[path = "focus_tests.rs"]
mod focus_tests;
