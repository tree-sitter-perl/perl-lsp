//! Shapes that hold themselves (`docs/adr/structural-shapes.md` §Shapes
//! that recur).
//!
//! A value is a head (its constructor, or a union of them) over [`Held`]s.
//! A slot that lies on a cycle holds a [`Recursion`]: the cycle's shapes,
//! each written once, referring to each other by index. Every recursion is
//! minimal (no two of its shapes are the same value) and written in one
//! order, so two values are the same type exactly when they are equal.

use super::types::{as_one_join, join_all_traced_by, join_traced, InferredType, KeyRest, ListForm, ParametricType, Shared, Held, TypeOrder, UnionArms, Unordered, Widening};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// The shapes of one cycle (`defs`), read from `root`. A slot of a def that
/// holds another shape of the cycle holds its [`DefIndex`]; any other slot
/// holds a value complete in itself. Built only by [`Graph`], so the defs
/// are minimal and in canonical order, and the fields stay private: nothing
/// outside this module can make one, or read into one without opening it.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Recursion {
    defs: Shared<InferredType>,
    root: u32,
    names: DefNames,
}

impl std::fmt::Debug for Recursion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recursion").field("defs", &self.defs).field("root", &self.root).finish()
    }
}

/// What a shape of a recursion is the value of, as the pass that closed the
/// cycle knew it: a variable, or what a callable returns. A human surface
/// writes a back-reference by it (`tail: $n`); the spelling is the
/// language's (`LanguageConventions::back_reference`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RecName {
    /// A variable, by its name as the extractor minted it (sigil and all).
    Variable(String),
    /// What the callable of this name returns.
    Returns(String),
}

/// Where what a [`RecName`] names is declared: the declaration's name in
/// the file whose analysis closed the recursion. A recursion read in
/// another file still names this one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DeclSite {
    pub file: std::path::PathBuf,
    pub span: super::Span,
}

/// A [`RecName`] with the site of its declaration, where the pass that
/// minted it knew one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DefName {
    pub name: RecName,
    pub site: Option<DeclSite>,
}

impl DefName {
    pub fn new(name: RecName, site: Option<DeclSite>) -> DefName {
        DefName { name, site }
    }
}

/// Add `name` to `names`, a shape's names by their text: one text is one
/// name however many sites said it, and keeps a site only while they agree
/// — the text a label writes never depends on which site was seen first.
fn add_name(names: &mut Vec<DefName>, name: &DefName) {
    match names.iter_mut().find(|n| n.name == name.name) {
        Some(known) if known.site != name.site => known.site = None,
        Some(_) => {}
        None => names.push(name.clone()),
    }
}

/// The name of each def of a recursion, by its place in `defs`; empty when
/// none has one. Presentation only: two recursions that differ only in
/// their names are one type, so names never split a union, a memo entry or
/// a hash bucket — every comparison here is `Equal`.
///
/// Shared like the defs, so the wire writes a recursion's names once
/// however many terms hold it.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
struct DefNames(Option<Shared<Option<DefName>>>);

impl super::types::HoldsShared for Option<DefName> {
    fn holds_shared(&self) -> bool {
        false
    }
}

impl DefNames {
    fn of(names: Vec<Option<DefName>>) -> DefNames {
        DefNames(names.iter().any(Option::is_some).then(|| Shared::new(names)))
    }

    fn get(&self, i: u32) -> Option<&DefName> {
        self.0.as_ref()?.get(i as usize)?.as_ref()
    }
}

impl PartialEq for DefNames {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for DefNames {}

impl PartialOrd for DefNames {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DefNames {
    fn cmp(&self, _: &Self) -> std::cmp::Ordering {
        std::cmp::Ordering::Equal
    }
}

impl std::hash::Hash for DefNames {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

/// One slot of a value's head, by its place there: the part of a pass a
/// read into the pass holds (`InferredType::Pending::part`). The pass
/// closes over the part by reading the same slot of its answer
/// (`Graph::expand_node`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Read {
    Key(String),
    RestKey,
    RestValue,
    Slot(ListForm, SlotAt),
}

/// A slot's place in a list's layout, counted inside its own region; a
/// rest or suffix slot with the length of the region it was read in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SlotAt {
    Prefix(u32),
    Rest { at: u32, of: u32 },
    Suffix { at: u32, of: u32 },
}

impl Read {
    /// What the slot holds in `t`, over each value `t` may be. A value
    /// that has grown since the slot was read may hold it elsewhere: a key
    /// in its rest, a list slot wherever its layout merged it.
    fn of(&self, t: &InferredType, order: &dyn TypeOrder) -> Option<InferredType> {
        use InferredType as T;
        let value = |h: &Held| h.open().into_owned();
        match (t, self) {
            (T::Union(arms), _) => {
                let read: Vec<T> = arms.iter().filter_map(|a| self.of(a, order)).collect();
                super::types::join_all(&read, order)
            }
            (T::Optional(t) | T::Open(t) | T::Hopefully(t), _) => self.of(t, order),
            (T::HashWithKeys { keys, rest, .. }, Read::Key(k)) => match keys.iter().find(|(name, _)| name == k) {
                Some((_, v)) => v.as_ref().map(value),
                None => rest.as_ref().map(|r| value(&r.value)),
            },
            (T::HashWithKeys { rest, .. }, Read::RestKey) => rest.as_ref().map(|r| value(&r.key)),
            (T::HashWithKeys { rest, .. }, Read::RestValue) => rest.as_ref().map(|r| value(&r.value)),
            (T::Sequence(seq), Read::Slot(form, at)) if seq.form == *form => seq.slot_at(*at, order),
            _ => None,
        }
    }
}

/// What the round under way of one open pass has asked of the pass's value
/// (`docs/adr/cfg-tier.md` §When the rounds stop). A round's
/// answer is a term in the pass's name and in what these questions showed,
/// so a pass whose next value shows every one of them the same would be
/// answered the same term again.
#[derive(Default)]
struct Asked {
    /// Which `round_begins` opened the log: a name two queries share on
    /// one thread is opened by each, and neither reads the other's.
    round: u64,
    /// The parts of the value a reader opened (`InferredType::so_far`): it
    /// saw that part's head, each shape beneath by its name alone.
    parts: std::collections::HashSet<Vec<Read>>,
    /// A read found the pass with no value yet, and read nothing known: a
    /// round that hands one out answers otherwise.
    unsolved: bool,
    /// An arm of a join was dropped while the pass's frame waited to be
    /// asked again: a round that seeds the frame chases the arm.
    awaited: bool,
    /// Whether a pass was taken turned on how many were open, one short of
    /// the bound, while the pass's frame waited: seeded, it counts.
    how_deep: bool,
}

thread_local! {
    static ASKED: std::cell::RefCell<HashMap<u32, Asked>> = std::cell::RefCell::new(HashMap::new());
    static ROUNDS_BEGUN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A round of `pass` begins: what is asked of its value is logged from
/// here. Answers the round's mark, which `round_asked` takes back.
pub fn round_begins(pass: u32) -> u64 {
    let round = ROUNDS_BEGUN.with(|r| {
        r.set(r.get() + 1);
        r.get()
    });
    ASKED.with(|a| a.borrow_mut().insert(pass, Asked { round, ..Asked::default() }));
    round
}

/// `pass` has closed: nothing asks of it again.
pub fn pass_ends(pass: u32) {
    ASKED.with(|a| a.borrow_mut().remove(&pass));
}

fn asked(pass: u32, note: impl FnOnce(&mut Asked)) {
    ASKED.with(|a| {
        if let Some(asked) = a.borrow_mut().get_mut(&pass) {
            note(asked);
        }
    });
}

/// A read of `pass` that found it with no value yet.
pub fn asked_unsolved(pass: u32) {
    asked_unsolved_at(pass, "other");
}

/// `asked_unsolved`, counted by the read that met the name (`site`).
pub fn asked_unsolved_at(pass: u32, site: &str) {
    crate::util::ghost_stats::count(&format!("solver.unsolved.{site}"));
    asked(pass, |a| a.unsolved = true);
}

/// A join dropped an arm because the frame of `pass` waits to be asked
/// again.
pub fn asked_while_awaited(pass: u32) {
    asked(pass, |a| a.awaited = true);
}

/// Whether a pass was taken was decided one short of the nesting bound
/// while the frame of `pass` waited to be asked again.
pub fn asked_how_deep(pass: u32) {
    asked(pass, |a| a.how_deep = true);
}

/// What a round asked of its pass, against the value the round leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundAsked {
    /// Nothing: the round's answer is a term in the pass's name alone.
    Nothing,
    /// Every part it opened shows the same in the value it leaves.
    TheSame,
    /// Something the next round is shown otherwise, by what (a counter tag).
    Otherwise(&'static str),
}

/// Why the round marked `round` of `pass` is no equation the solver can
/// take whole: a reader found the pass with no value and read nothing
/// (an operation with no term), a join dropped an arm while the frame
/// waited, or a pass was refused for depth. `None`: every operation on the
/// pass's name is in the answer as a term.
pub fn round_opaque(pass: u32, round: u64) -> Option<&'static str> {
    ASKED.with(|a| {
        let a = a.borrow();
        let Some(asked) = a.get(&pass) else {
            return Some("log_gone");
        };
        // A later round of the same pass (a loop head's rounds) logs over
        // the first: the log is of the chase that made the value at hand.
        let _ = round;
        match () {
            _ if asked.awaited => Some("awaited"),
            _ if asked.how_deep => Some("how_deep"),
            _ if asked.unsolved => Some("unsolved"),
            _ => None,
        }
    })
}

/// The values `t` may be, each alone: what a reader that takes a value arm
/// by arm sees.
fn each_arm(t: &InferredType, out: &mut std::collections::BTreeSet<InferredType>) {
    match t {
        InferredType::Union(arms) => arms.iter().for_each(|a| each_arm(a, out)),
        InferredType::Optional(t) => {
            out.insert(InferredType::Undef);
            each_arm(t, out);
        }
        InferredType::Open(t) => {
            out.insert(InferredType::Unknown);
            each_arm(t, out);
        }
        InferredType::Hopefully(t) => each_arm(t, out),
        t => {
            out.insert(t.clone());
        }
    }
}

/// The part of `t` the reads `part` take, as each value it may be.
fn arms_at(t: &InferredType, part: &[Read], order: &dyn TypeOrder) -> std::collections::BTreeSet<InferredType> {
    let mut at = std::collections::BTreeSet::new();
    each_arm(t, &mut at);
    for read in part {
        let mut next = std::collections::BTreeSet::new();
        at.iter().filter_map(|arm| read.of(arm, order)).for_each(|t| each_arm(&t, &mut next));
        at = next;
    }
    at
}

/// What the round of `pass` marked `round` asked, where it read `read`
/// (the value the round was handed; `None` for a round handed none) and
/// leaves `left`.
///
/// A round handed no value read nothing known wherever it read, so only
/// one that asked nothing at all would be answered the same. A round
/// handed one is answered the same when every part it opened shows the
/// same head in `left` as in `read`, and the two name the same passes
/// (a value is asked which passes it names wherever it is remembered).
pub fn round_asked(pass: u32, round: u64, read: Option<&InferredType>, left: Option<&InferredType>, order: &dyn TypeOrder) -> RoundAsked {
    // Taken out of the log before anything is read: a read below never
    // finds the log borrowed.
    let asked = ASKED.with(|a| {
        let a = a.borrow();
        let asked = a.get(&pass).filter(|asked| asked.round == round)?;
        Some((asked.awaited, asked.how_deep, asked.unsolved, asked.parts.iter().cloned().collect::<Vec<_>>()))
    });
    let Some((awaited, how_deep, unsolved, parts)) = asked else {
        return RoundAsked::Otherwise("log_lost");
    };
    if awaited {
        return RoundAsked::Otherwise("awaited");
    }
    if how_deep {
        return RoundAsked::Otherwise("how_deep");
    }
    let Some(read) = read else {
        return match unsolved || !parts.is_empty() {
            true => RoundAsked::Otherwise("unsolved"),
            false => RoundAsked::Nothing,
        };
    };
    if parts.is_empty() {
        return RoundAsked::Nothing;
    }
    let Some(left) = left else {
        return RoundAsked::Otherwise("no_value");
    };
    if read == left {
        return RoundAsked::TheSame;
    }
    let names = |t: &InferredType| {
        let mut names = t.passes_named();
        names.sort_unstable();
        names
    };
    if names(read) != names(left) {
        return RoundAsked::Otherwise("passes_named");
    }
    let views = |t: &InferredType, part: &[Read]| -> std::collections::BTreeSet<InferredType> {
        arms_at(t, part, order).iter().map(|arm| arm.head_view(pass, part)).collect()
    };
    match parts.iter().all(|part| views(read, part) == views(left, part)) {
        true => RoundAsked::TheSame,
        false => RoundAsked::Otherwise("view"),
    }
}

/// Does every part of `pass` that `holds` carry a copy of show the same
/// in `left` as in `read`, the value the copies were taken from? A part
/// held with its copy is joined into the pass's value when the pass closes
/// (`Graph::closing`), so the next round's copy has to be this one's.
pub fn held_parts_the_same(pass: u32, holds: &[&InferredType], read: &InferredType, left: &InferredType, order: &dyn TypeOrder) -> bool {
    if read == left {
        return true;
    }
    let mut parts: Vec<Vec<Read>> = Vec::new();
    for held in holds {
        held.any_node(&mut |t| {
            if let InferredType::Pending { pass: p, so_far: Some(_), part } = t {
                if *p == pass && !part.is_empty() && !parts.contains(part) {
                    parts.push(part.clone());
                }
            }
            false
        });
    }
    parts.iter().all(|part| arms_at(read, part, order) == arms_at(left, part, order))
}

impl InferredType {
    /// This value, the answer so far of `pass` (or the part of it `part`
    /// reads), as a read into the pass sees it: its head, each slot that
    /// holds a shape held as that slot of the pass. What the reader does
    /// with a slot (copies it out, holds it deeper, spreads it into a
    /// list) is then done to a part of the pass, which the pass closes
    /// over; a bare copy would be held a level deeper every pass, and no
    /// two passes would agree. A slot's copy is opened the same way when
    /// it is read in turn.
    fn opened_as(&self, pass: u32, part: &[Read]) -> InferredType {
        self.opened(pass, part, true)
    }

    /// What [`Self::opened_as`] shows a reader before it reads further: the
    /// head, each shape beneath it by the part's name alone. Two values of
    /// a pass with one view are one value to a reader that opens this far.
    fn head_view(&self, pass: u32, part: &[Read]) -> InferredType {
        self.opened(pass, part, false)
    }

    fn opened(&self, pass: u32, part: &[Read], copies: bool) -> InferredType {
        use InferredType as T;
        fn shaped(t: &T) -> bool {
            match t {
                T::HashWithKeys { .. } | T::Sequence(_) => true,
                T::Union(arms) => arms.iter().any(shaped),
                T::Optional(t) | T::Open(t) | T::Hopefully(t) => shaped(t),
                _ => false,
            }
        }
        let named = |h: &Held, read: Read| -> Held {
            let copy = h.open();
            if !shaped(&copy) {
                return h.clone();
            }
            let part = part.iter().cloned().chain([read]).collect();
            Held::new(T::Pending { pass, so_far: copies.then(|| Box::new(copy.into_owned())), part }).hoped(h.is_hoped())
        };
        match self {
            T::HashWithKeys { keys, rest, form } => T::HashWithKeys {
                keys: keys.iter().map(|(k, v)| (k.clone(), v.as_ref().map(|h| named(h, Read::Key(k.clone()))))).collect(),
                rest: rest.as_ref().map(|r| KeyRest { key: named(&r.key, Read::RestKey), value: named(&r.value, Read::RestValue) }),
                form: *form,
            },
            T::Sequence(seq) => {
                let (p, r, x) = seq.layout();
                let slots: Vec<Held> = seq
                    .slots()
                    .iter()
                    .enumerate()
                    .map(|(i, h)| {
                        let at = match i {
                            i if i < p => SlotAt::Prefix(i as u32),
                            i if i < p + r => SlotAt::Rest { at: (i - p) as u32, of: r as u32 },
                            i => SlotAt::Suffix { at: (i - p - r) as u32, of: x as u32 },
                        };
                        named(h, Read::Slot(seq.form, at))
                    })
                    .collect();
                T::Sequence(seq.with_slots(slots.into()))
            }
            T::Union(arms) => T::Union(UnionArms(arms.iter().map(|a| a.opened(pass, part, copies)).collect())),
            T::Optional(t) => T::Optional(Box::new(t.opened(pass, part, copies))),
            T::Open(t) => T::Open(Box::new(t.opened(pass, part, copies))),
            T::Hopefully(t) => T::Hopefully(Box::new(t.opened(pass, part, copies))),
            t => t.clone(),
        }
    }
}

/// A shape of the enclosing [`Recursion`], by its place in `defs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DefIndex(u32);

impl DefIndex {
    pub(super) fn get(self) -> u32 {
        self.0
    }
}

impl Recursion {
    pub(super) fn defs(&self) -> &Shared<InferredType> {
        &self.defs
    }

    pub(super) fn root(&self) -> u32 {
        self.root
    }

    /// What the def at `i` is the value of, where the pass that closed it
    /// knew one.
    pub(super) fn name_of(&self, i: u32) -> Option<&DefName> {
        self.names.get(i)
    }

    /// The shape at the root, each slot that refers into the cycle holding
    /// the cycle read from there: one level, which is all a read needs.
    pub(super) fn open(&self) -> InferredType {
        let def = &self.defs[self.root as usize];
        def.map_slots(&mut |s| match s.term() {
            InferredType::RecVar(i) => Some(
                Held::raw(InferredType::Rec(Recursion {
                    defs: self.defs.clone(),
                    root: i.0,
                    names: self.names.clone(),
                }))
                .hoped(s.is_hoped()),
            ),
            _ => None,
        })
        .unwrap_or_else(|| def.clone())
    }

    /// Is `value` this recursion opened?
    fn opens_to(&self, value: &InferredType) -> bool {
        let def = &self.defs[self.root as usize];
        if std::mem::discriminant(def) != std::mem::discriminant(value) {
            return false;
        }
        if let (InferredType::HashWithKeys { keys: a, .. }, InferredType::HashWithKeys { keys: b, .. }) = (def, value) {
            if a.len() != b.len() {
                return false;
            }
        }
        self.open() == *value
    }
}

impl InferredType {
    /// Each slot of this value's head, in the order [`Self::map_slots`]
    /// rebuilds them.
    pub(super) fn for_each_slot<'a>(&'a self, f: &mut dyn FnMut(&'a Held)) {
        use InferredType as T;
        match self {
            T::HashWithKeys { keys, rest, .. } => {
                keys.iter().filter_map(|(_, v)| v.as_ref()).for_each(|s| f(s));
                if let Some(r) = rest {
                    f(&r.key);
                    f(&r.value);
                }
            }
            T::Sequence(seq) => seq.slots().iter().for_each(|s| f(s)),
            T::Union(arms) => arms.iter().for_each(|a| a.for_each_slot(f)),
            T::Optional(t) | T::Open(t) | T::Hopefully(t) | T::TypeConstraintOf(Some(t)) => {
                t.for_each_slot(f)
            }
            T::Branded { base, .. } => base.for_each_slot(f),
            T::Parametric(ParametricType::Instance { args, .. }) => args.iter().for_each(|a| a.for_each_slot(f)),
            _ => {}
        }
    }

    /// This value with each slot of its head replaced by what `f` answers
    /// (`None` keeps it); `None` when every slot was kept.
    pub(super) fn map_slots(&self, f: &mut dyn FnMut(&Held) -> Option<Held>) -> Option<InferredType> {
        use InferredType as T;
        fn all(ts: &[InferredType], f: &mut dyn FnMut(&Held) -> Option<Held>) -> Option<Vec<InferredType>> {
            let new: Vec<Option<InferredType>> = ts.iter().map(|t| t.map_slots(f)).collect();
            new.iter().any(Option::is_some).then(|| ts.iter().zip(new).map(|(t, n)| n.unwrap_or_else(|| t.clone())).collect())
        }
        match self {
            T::HashWithKeys { keys, rest, form } => {
                let new: Vec<Option<Held>> = keys.iter().map(|(_, v)| v.as_ref().and_then(|s| f(s))).collect();
                let new_rest = rest.as_ref().map(|r| (f(&r.key), f(&r.value)));
                let rest_changed = new_rest.as_ref().is_some_and(|(k, v)| k.is_some() || v.is_some());
                (rest_changed || new.iter().any(Option::is_some)).then(|| T::HashWithKeys {
                    keys: keys.iter().zip(new).map(|((k, v), n)| (k.clone(), n.or_else(|| v.clone()))).collect(),
                    rest: rest.as_ref().zip(new_rest).map(|(r, (k, v))| KeyRest {
                        key: k.unwrap_or_else(|| r.key.clone()),
                        value: v.unwrap_or_else(|| r.value.clone()),
                    }),
                    form: *form,
                })
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                let new: Vec<Option<Held>> = elems.iter().map(|s| f(s)).collect();
                new.iter().any(Option::is_some).then(|| {
                    T::Sequence(seq.with_slots(elems.iter().zip(new).map(|(s, n)| n.unwrap_or_else(|| s.clone())).collect()))
                })
            }
            T::Union(arms) => all(arms, f).map(|arms| T::Union(UnionArms(arms))),
            T::Optional(t) => t.map_slots(f).map(|t| T::Optional(Box::new(t))),
            T::Hopefully(t) => t.map_slots(f).map(|t| T::Hopefully(Box::new(t))),
            T::Open(t) => t.map_slots(f).map(|t| T::Open(Box::new(t))),
            T::TypeConstraintOf(Some(t)) => t.map_slots(f).map(|t| T::TypeConstraintOf(Some(Box::new(t)))),
            T::Branded { base, marks } => {
                base.map_slots(f).map(|base| T::Branded { base: Box::new(base), marks: marks.clone() })
            }
            T::Parametric(ParametricType::Instance { base, args }) => {
                all(args, f).map(|args| T::Parametric(ParametricType::Instance { base: base.clone(), args }))
            }
            _ => None,
        }
    }

    /// Is this the value of a pass still being solved, and nothing else?
    pub fn is_pending(&self) -> bool {
        matches!(self, InferredType::Pending { .. })
    }

    /// Does any part of this value name a pass (`Pending`)? No answer that
    /// leaves a query does.
    pub fn names_a_pass(&self) -> bool {
        self.any_node(&mut |t| t.is_pending())
    }

    /// The passes this value names, each once.
    pub fn passes_named(&self) -> Vec<u32> {
        let mut passes = Vec::new();
        self.any_node(&mut |t| {
            if let InferredType::Pending { pass, .. } = t {
                if !passes.contains(pass) {
                    passes.push(*pass);
                }
            }
            false
        });
        passes
    }

    /// What a read into this value reads: a pass's value as far as the pass
    /// has solved it, beside whatever else the value may be; any other
    /// value as it is. A pass not yet solved at all reads as nothing known.
    pub fn so_far(&self) -> std::borrow::Cow<'_, InferredType> {
        use std::borrow::Cow;
        match self {
            InferredType::Pending { pass, so_far: Some(t), part } => {
                asked(*pass, |a| drop(a.parts.insert(part.clone())));
                Cow::Owned(t.opened_as(*pass, part))
            }
            InferredType::Pending { pass, so_far: None, .. } => {
                asked_unsolved_at(*pass, "so_far");
                Cow::Owned(InferredType::Unknown)
            }
            InferredType::Union(arms) if arms.iter().any(InferredType::is_pending) => {
                let read: Vec<InferredType> = arms.iter().map(|a| a.so_far().into_owned()).collect();
                Cow::Owned(super::types::join_all(&read, &Unordered).unwrap_or(InferredType::Unknown))
            }
            InferredType::Optional(inner) => match inner.so_far() {
                Cow::Owned(t) => Cow::Owned(super::types::join(&t, &InferredType::Undef, &Unordered)),
                Cow::Borrowed(_) => Cow::Borrowed(self),
            },
            InferredType::Open(inner) => match inner.so_far() {
                Cow::Owned(t) => Cow::Owned(super::types::join(&t, &InferredType::Unknown, &Unordered)),
                Cow::Borrowed(_) => Cow::Borrowed(self),
            },
            InferredType::Hopefully(inner) => match inner.so_far() {
                Cow::Owned(t) => Cow::Owned(InferredType::hoped(t)),
                Cow::Borrowed(_) => Cow::Borrowed(self),
            },
            t => Cow::Borrowed(t),
        }
    }

    /// What a write can grow this value from: a pass as far as it is
    /// solved, and a pass not solved at all as no value standing there.
    /// `None` when nothing stands.
    pub fn standing(self, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            // A pass solved inside another stands on what the outer one holds so far.
            InferredType::Pending { pass, so_far: Some(t), part } => {
                asked(pass, |a| drop(a.parts.insert(part.clone())));
                t.opened_as(pass, &part).standing(order)
            }
            // A name the solver holds stands for itself: what a write does
            // to it is an operation on the unknown (an aux).
            InferredType::Pending { pass, so_far: None, ref part } if part.is_empty() && crate::model::witnesses::solver::engine::solves(pass) => Some(self),
            InferredType::Pending { pass, so_far: None, .. } => {
                asked_unsolved_at(pass, "standing");
                None
            }
            InferredType::Union(arms) if arms.iter().any(InferredType::is_pending) => {
                let read: Vec<InferredType> = arms.0.into_iter().filter_map(|a| a.standing(order)).collect();
                super::types::join_all(&read, order)
            }
            t => Some(t),
        }
    }

    /// The passes among the values this may be, each by its name alone:
    /// what a value grown from [`Self::standing`] still may be. The grown
    /// shape holds a copy of each pass's answer so far, and a copy says
    /// nothing of the pass: without the name beside it, the next pass holds
    /// that copy one level deeper and no two passes agree.
    pub fn passes_standing(&self) -> Option<InferredType> {
        let named = |t: &InferredType| match t {
            InferredType::Pending { pass, part, .. } => Some(InferredType::Pending { pass: *pass, so_far: None, part: part.clone() }),
            _ => None,
        };
        match self {
            InferredType::Union(arms) => {
                let mut passes: Vec<InferredType> = arms.iter().filter_map(named).collect();
                passes.sort();
                passes.dedup();
                match passes.len() {
                    0 => None,
                    1 => passes.pop(),
                    _ => Some(InferredType::Union(UnionArms(passes))),
                }
            }
            t => named(t),
        }
    }

    /// [`Self::so_far`], owned.
    /// A frame still being solved, held by name with no copy of its value:
    /// what an operation on it must leave to the solver.
    pub fn is_unsolved_name(&self) -> bool {
        matches!(self, InferredType::Pending { so_far: None, part, .. } if part.is_empty())
    }

    pub fn into_so_far(self) -> InferredType {
        match self.so_far() {
            std::borrow::Cow::Owned(t) => t,
            std::borrow::Cow::Borrowed(_) => self,
        }
    }

    /// The value of the pass `pass`, as far as it is solved (`so_far`): what
    /// the pass hands the cycle that comes back round to it. What holds it
    /// holds the pass by name; what reads into it reads `so_far`.
    pub fn pending(pass: u32, so_far: Option<InferredType>) -> InferredType {
        InferredType::Pending { pass, so_far: so_far.map(Box::new), part: Vec::new() }
    }

    /// This value, an answer made while `pass` held another value, as it
    /// is made while the pass holds `so_far`, where what was asked of the
    /// two is the same (`round_asked`): each whole hold of the pass with
    /// its value carries this one.
    pub fn reseeded(&self, pass: u32, so_far: &InferredType) -> InferredType {
        self.rewrite(
            &mut |t| match t {
                InferredType::Pending { pass: p, so_far: Some(_), part } if *p == pass && part.is_empty() => {
                    Some(InferredType::pending(pass, Some(so_far.clone())))
                }
                _ => None,
            },
            &mut |_| None,
        )
        .unwrap_or_else(|| self.clone())
    }

    /// This value without the pass `pass` among the values it may be: a
    /// pass's own answer says nothing of itself (`μN. A | N` is `μN. A`).
    /// `None` when it was only that.
    pub fn without_pass(&self, pass: u32) -> Option<InferredType> {
        let own = |t: &InferredType| matches!(t, InferredType::Pending { pass: p, part, .. } if *p == pass && part.is_empty());
        match self {
            t if own(t) => None,
            InferredType::Union(arms) if arms.iter().any(own) => {
                let mut rest: Vec<InferredType> = arms.iter().filter(|a| !own(a)).cloned().collect();
                match rest.len() {
                    0 => None,
                    1 => rest.pop(),
                    _ => Some(InferredType::Union(UnionArms(rest))),
                }
            }
            InferredType::Optional(inner) => Some(
                inner
                    .without_pass(pass)
                    .map_or(InferredType::Undef, |t| InferredType::Optional(Box::new(t))),
            ),
            InferredType::Open(inner) => Some(
                inner
                    .without_pass(pass)
                    .map_or(InferredType::Unknown, |t| InferredType::Open(Box::new(t))),
            ),
            InferredType::Hopefully(inner) => inner.without_pass(pass).map(InferredType::hoped),
            t => Some(t.clone()),
        }
    }

    /// A value about to be held: a pass among the values it may be is held
    /// by name, not as the pass has solved it so far. A part of one keeps
    /// its copy (`InferredType::Pending`).
    fn held(self) -> InferredType {
        fn seeded(t: &InferredType) -> bool {
            match t {
                InferredType::Pending { so_far, part, .. } => so_far.is_some() && part.is_empty(),
                InferredType::Union(arms) => arms.iter().any(seeded),
                InferredType::Optional(t) | InferredType::Open(t) | InferredType::Hopefully(t) => {
                    seeded(t)
                }
                _ => false,
            }
        }
        if !seeded(&self) {
            return self;
        }
        match self {
            InferredType::Pending { pass, part, .. } if part.is_empty() => InferredType::Pending { pass, so_far: None, part },
            InferredType::Union(arms) => {
                let mut arms: Vec<InferredType> = arms.0.into_iter().map(InferredType::held).collect();
                arms.sort();
                arms.dedup();
                InferredType::Union(UnionArms(arms))
            }
            InferredType::Optional(t) => InferredType::Optional(Box::new(t.held())),
            InferredType::Open(t) => InferredType::Open(Box::new(t.held())),
            InferredType::Hopefully(t) => InferredType::Hopefully(Box::new(t.held())),
            t => t,
        }
    }
}

/// `value` as a slot holds it. Its own slots are canonical already, so the
/// one thing left to notice is a value that is a recursion it holds, opened:
/// a slot of the cycle read one level out is the cycle again, and holds it
/// by the same recursion. Only a recursion held directly can be that: a
/// value on a cycle is held as its recursion wherever it is held.
pub(super) fn fold(value: InferredType) -> Held {
    let value = value.held();
    let mut found = None;
    value.for_each_slot(&mut |s| {
        if found.is_some() {
            return;
        }
        if let InferredType::Rec(r) = s.term() {
            found = (0..r.defs.len() as u32)
                .map(|root| Recursion { defs: r.defs.clone(), root, names: r.names.clone() })
                .find(|r| r.opens_to(&value));
        }
    });
    Held::raw(found.map_or(value, InferredType::Rec))
}

/// A slot of a skeleton: the graph node the slot leads to, or the join of
/// two the skeleton join asked for (`PAIR`).
const NODE: u32 = 1 << 31;
const PAIR: u32 = NODE | 1 << 30;

/// The value of a pass that answered nothing, as a node of the graph: no
/// value at all, which no slot holds and no join gains from.
fn nothing() -> InferredType {
    InferredType::Pending { pass: u32::MAX, so_far: None, part: Vec::new() }
}

fn placeholder(pass: u32) -> Held {
    Held::raw(placeholder_value(pass))
}

fn placeholder_value(pass: u32) -> InferredType {
    InferredType::Pending { pass, so_far: None, part: Vec::new() }
}

fn placeholder_of(s: &Held) -> Option<u32> {
    placeholder_in(s.term())
}

fn placeholder_in(t: &InferredType) -> Option<u32> {
    match t {
        InferredType::Pending { pass, .. } if pass & NODE != 0 && *pass != u32::MAX => Some(*pass),
        _ => None,
    }
}

/// The join of two graph nodes met as values: a read of a skeleton joins
/// the slots it reads (`Graph::expand_node`), and their join is a node of
/// the graph, as it is where two slots join (`join_held`). `None` outside
/// a skeleton join, or for any other pair.
pub(super) fn join_placeholders(a: &InferredType, b: &InferredType, order: &dyn TypeOrder) -> Option<InferredType> {
    // One part of one pass, copied twice, is that part with either copy.
    if let (
        InferredType::Pending { pass, so_far: Some(x), part },
        InferredType::Pending { pass: other, so_far: Some(y), part: other_part },
    ) = (a, b)
    {
        return (pass == other && part == other_part && !part.is_empty()).then(|| InferredType::Pending {
            pass: *pass,
            so_far: Some(Box::new(super::types::join(x, y, order))),
            part: part.clone(),
        });
    }
    let (a, b) = (placeholder_in(a)?, placeholder_in(b)?);
    PAIRS.with(|pairs| {
        let mut pairs = pairs.borrow_mut();
        let pairs = pairs.as_mut()?;
        charge_pair();
        pairs.push(Pair::Nodes(a, b));
        Some(placeholder_value(PAIR | (pairs.len() as u32 - 1)))
    })
}

/// A join a skeleton join asked for: of two nodes, or of a node and a value
/// the lattice supplied itself (a list's index type joined into a hash's
/// rest key, the unknown rest of a shape that had none). Left as the
/// lattice's own join, the second is a value holding a node's placeholder,
/// which no slot reads as a node and which leaves the graph in the answer.
enum Pair {
    Nodes(u32, u32),
    Value(u32, InferredType),
}

/// One skeleton pair: a unit of the query's work, and its bytes.
fn charge_pair() {
    crate::util::query_budget::charge(crate::util::query_budget::Cost { work: 1, bytes: std::mem::size_of::<Pair>() as u64 });
}

thread_local! {
    /// The slot pairs the skeleton join under way has been asked to join.
    static PAIRS: std::cell::RefCell<Option<Vec<Pair>>> = const { std::cell::RefCell::new(None) };
}

/// The join of what two slots hold. Two values that hold no recursion join
/// as their values do. Where one is a recursion the join is solved on the
/// graph of both (`Graph`): joining them by reading meets the same pair
/// again beneath itself, and never ends.
pub(super) fn join_slots(
    x: &Held,
    y: &Held,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening),
) -> Held {
    crate::model::stack::with_stack_headroom(|| join_held(x, y, order, trace))
}

fn join_held(x: &Held, y: &Held, order: &dyn TypeOrder, trace: &mut dyn FnMut(&dyn Fn() -> Widening)) -> Held {
    if x == y {
        return x.clone();
    }
    if let (Some(a), Some(b)) = (placeholder_of(x), placeholder_of(y)) {
        return PAIRS.with(|pairs| {
            let mut pairs = pairs.borrow_mut();
            let pairs = pairs.as_mut().expect("skeletons are joined by the graph that made them");
            charge_pair();
            pairs.push(Pair::Nodes(a, b));
            placeholder(PAIR | (pairs.len() as u32 - 1)).hoped(x.is_hoped() || y.is_hoped())
        });
    }
    let one_node = match (placeholder_of(x), placeholder_of(y)) {
        (Some(node), None) => Some((node, y)),
        (None, Some(node)) => Some((node, x)),
        _ => None,
    };
    if let Some((node, value)) = one_node {
        let pair = PAIRS.with(|pairs| {
            let mut pairs = pairs.borrow_mut();
            let pairs = pairs.as_mut()?;
            charge_pair();
            pairs.push(Pair::Value(node, value.term().clone()));
            Some(placeholder(PAIR | (pairs.len() as u32 - 1)).hoped(x.is_hoped() || y.is_hoped()))
        });
        if let Some(pair) = pair {
            return pair;
        }
    }
    if matches!(x.term(), InferredType::Rec(_)) || matches!(y.term(), InferredType::Rec(_)) {
        let mut g = Graph::new(order, trace);
        let (a, b) = (g.term_node(x.term(), None), g.term_node(y.term(), None));
        let joined = g.join_node(vec![a, b]);
        // A spent budget settles nothing: the slot holds what nothing names.
        let Some(settled) = g.settle(&[joined]) else {
            return Held::new(InferredType::Unknown).hoped(x.is_hoped() || y.is_hoped());
        };
        let class = settled.class[joined];
        // Folded as any value a slot takes is: the join of a recursion with
        // a value that adds nothing to it is that recursion, opened.
        return fold(Readback::new(&g, &settled).term(class)).hoped(x.is_hoped() || y.is_hoped());
    }
    // The mark is the slot's, joined apart from what the slot holds: read
    // back off the joined value it would be lost wherever that value
    // carries none (an unknown one, an open one, one that may be undef).
    Held::new(join_traced(x.term(), y.term(), order, trace)).hoped(x.is_hoped() || y.is_hoped())
}

/// What a closing pass's values are the values of: its answer, and each of
/// its holders by its place in the holders.
#[derive(Default)]
pub struct Naming {
    pub answer: Option<DefName>,
    pub holders: Vec<Option<DefName>>,
}

/// What a pass that has closed settled on, and what held its name.
pub struct Closed {
    /// The pass's value: `None` when it answered nothing but itself.
    pub value: Option<InferredType>,
    /// Each holder, its holds of the pass now the value; `None` for one
    /// that was only the pass, where the pass answered nothing.
    pub holders: Vec<Option<InferredType>>,
}

/// Close the pass `pass` over its answer `body` (`None`: the pass answered
/// nothing) and over every value in `holders` that names it. Each name is
/// the pass's value, so the answer is the recursion its own holds make, and
/// a holder holds that recursion; all of them are settled on one graph, so
/// what they share is walked once.
///
/// `names` says what the answer and each holder are the values of, where
/// the asker knows (`Naming`): a shape of the recursion they settle into
/// is named by them.
pub fn close_pass(
    pass: u32,
    body: Option<&InferredType>,
    holders: &[&InferredType],
    names: &Naming,
    order: &dyn TypeOrder,
) -> Closed {
    // A body that does not hold its own name makes no recursion. A holder
    // that holds the name only among the values it may be (`A | N`) then
    // takes the body in its place by the lattice's join, with no graph to
    // settle; one that holds it inside a slot is read on the graph.
    if !body.is_some_and(|b| b.passes_named().contains(&pass)) {
        let at_head = holders
            .iter()
            .map(|h| match h.without_pass(pass) {
                None => Some(body.cloned()),
                Some(rest) if rest.passes_named().contains(&pass) => None,
                Some(rest) => Some(Some(match body {
                    Some(b) => super::types::join(&rest, b, order),
                    None => rest,
                })),
            })
            .collect::<Option<Vec<_>>>();
        if let Some(holders) = at_head {
            return Closed { value: body.cloned(), holders };
        }
    }
    let mut ignore = |_: &dyn Fn() -> Widening| {};
    let mut g = Graph::new(order, &mut ignore);
    let root = match body {
        Some(body) => g.push(Source::Term(body.clone(), None)),
        None => g.push(Source::Term(nothing(), None)),
    };
    g.env.insert(pass, root);
    g.name(root, names.answer.as_ref());
    let held: Vec<usize> = holders.iter().map(|h| g.term_node(h, None)).collect();
    for (&h, name) in held.iter().zip(&names.holders) {
        g.name(h, name.as_ref());
    }
    let mut roots = vec![root];
    roots.extend(&held);
    // A spent budget closes the pass over what nothing names: the query is
    // answering open, and no name of the pass may outlive it.
    let Some(settled) = g.settle(&roots) else {
        return Closed { value: Some(InferredType::Unknown), holders: vec![Some(InferredType::Unknown); held.len()] };
    };
    let mut read = Readback::new(&g, &settled);
    let value = Some(read.value(settled.class[root])).filter(|t| *t != nothing());
    let holders = held.iter().map(|&h| Some(read.value(settled.class[h])).filter(|t| *t != nothing())).collect();
    Closed { value, holders }
}

/// Close several passes at once, each over a value that names none of
/// them: every holder is read once, on one graph, instead of once per pass
/// it holds. The values are the solver's answers for its aux unknowns.
pub fn close_passes(passes: &[(u32, Option<InferredType>)], holders: &[&InferredType], names: &Naming, order: &dyn TypeOrder) -> Vec<Option<InferredType>> {
    let mut ignore = |_: &dyn Fn() -> Widening| {};
    let mut g = Graph::new(order, &mut ignore);
    let mut roots = Vec::new();
    for (pass, body) in passes {
        let node = g.push(Source::Term(body.clone().unwrap_or_else(nothing), None));
        g.env.insert(*pass, node);
        roots.push(node);
    }
    let held: Vec<usize> = holders.iter().map(|h| g.term_node(h, None)).collect();
    for (&h, name) in held.iter().zip(&names.holders) {
        g.name(h, name.as_ref());
    }
    roots.extend(&held);
    let Some(settled) = g.settle(&roots) else {
        return vec![Some(InferredType::Unknown); held.len()];
    };
    let mut read = Readback::new(&g, &settled);
    held.iter().map(|&h| Some(read.value(settled.class[h])).filter(|t| *t != nothing())).collect()
}

/// The canonical recursion of each def of `defs`, which a rewrite changed:
/// two of its shapes may now be the same value.
pub(super) fn recanon(defs: &Shared<InferredType>, of: &Recursion) -> Vec<InferredType> {
    let mut ignore = |_: &dyn Fn() -> Widening| {};
    let mut g = Graph::new(&Unordered, &mut ignore);
    g.def_names.insert(defs.addr(), of.names.clone());
    let roots: Vec<usize> = (0..defs.len() as u32).map(|i| g.def_node(defs, i)).collect();
    let Some(settled) = g.settle(&roots) else {
        return vec![InferredType::Unknown; roots.len()];
    };
    let mut read = Readback::new(&g, &settled);
    roots.iter().map(|&r| read.term(settled.class[r])).collect()
}

#[derive(Clone)]
enum Source {
    /// A value a slot holds, inside the recursion whose defs it may refer to.
    Term(InferredType, Option<Shared<InferredType>>),
    Def(Shared<InferredType>, u32),
    /// The join of other nodes.
    Join(Vec<usize>),
    /// What a read takes from a node.
    Read(usize, Read),
}

/// The copies the readers of one part took, joined, and the copies that
/// join was found to leave as it stood. A slot that holds a copy is met
/// once per path to it, and joining two whole values is the dearest step a
/// graph takes: a copy that changed nothing changes nothing again while the
/// join stands, so it is joined in once. Found by making the join, never
/// assumed, since a join does not always absorb what went into it; and
/// compared as written, since equality leaves a recursion's names out and
/// the join may carry them over.
struct Copies {
    joined: InferredType,
    /// `joined` as written, once a copy has been compared against it.
    written: Option<Vec<u8>>,
    absorbed: Vec<Vec<u8>>,
}

impl Copies {
    fn of(copy: &InferredType) -> Copies {
        Copies { joined: copy.clone(), written: None, absorbed: Vec::new() }
    }

    fn take(&mut self, copy: &InferredType, order: &dyn TypeOrder) {
        // The join of a value with itself is that value, as it stands.
        if self.joined == *copy {
            return;
        }
        let copy_written = bincode::serialize(copy).ok();
        if copy_written.as_ref().is_some_and(|c| self.absorbed.contains(c)) {
            return;
        }
        let joined = super::types::join(&self.joined, copy, order);
        if self.written.is_none() {
            self.written = bincode::serialize(&self.joined).ok();
        }
        let now = bincode::serialize(&joined).ok();
        match (copy_written, &now) {
            (Some(copy), Some(_)) if now == self.written => self.absorbed.push(copy),
            _ => *self = Copies { joined, written: now, absorbed: Vec::new() },
        }
    }
}

struct Node {
    source: Source,
    /// The node's head, each slot a placeholder for the node it leads to;
    /// an atom's is the value itself.
    skel: Option<InferredType>,
    /// An atom's skeleton, once a join has read into it. Made once: a slot
    /// that lies in the value itself (a hash's rest) lies somewhere new in
    /// every copy of it, so each skeleton made would lead to nodes of its
    /// own, and every join the atom is met in would be a join of new nodes.
    opened: Option<InferredType>,
    /// A value with no recursion in it: never read into unless joined.
    atom: bool,
    expanding: bool,
    /// What the node is the value of, where something said.
    names: Vec<DefName>,
}

/// The values under settlement as a graph: a node per shape, an edge per
/// slot. A name a pass is closing over is the node of its answer, so a hold
/// of the name is an edge back to it; a recursion is the nodes of its defs.
/// Settling finds the nodes that are the same value (the coarsest partition
/// no slot tells apart), and reading back writes each remaining cycle as one
/// [`Recursion`].
struct Graph<'o, 't> {
    order: &'o dyn TypeOrder,
    trace: &'t mut dyn FnMut(&dyn Fn() -> Widening),
    nodes: Vec<Node>,
    /// By the recursion a term stands in and the term's address: one node
    /// however many paths lead to the list that holds it.
    terms: HashMap<(usize, usize), usize, crate::model::witnesses::FixedState>,
    defs: HashMap<(usize, u32), usize, crate::model::witnesses::FixedState>,
    /// The node of each value that holds no recursion (`value_node`).
    atoms: HashMap<InferredType, usize, crate::model::witnesses::FixedState>,
    /// The defs that stand for each recursion met, by its own defs
    /// (`standing_for`), and each recursion that stands, by how it is
    /// written.
    same_as: HashMap<usize, Shared<InferredType>, crate::model::witnesses::FixedState>,
    written: HashMap<Vec<u8>, Shared<InferredType>, crate::model::witnesses::FixedState>,
    joins: HashMap<Vec<usize>, usize, crate::model::witnesses::FixedState>,
    reads: HashMap<(usize, Read), usize, crate::model::witnesses::FixedState>,
    /// What each read's reader took, as far as its pass was solved then.
    copies: HashMap<usize, Copies, crate::model::witnesses::FixedState>,
    /// Every value a skeleton was made of. `terms` knows a slot by where
    /// its term lies, and a copy's rest slots lie in the copy: freed, the
    /// next value to lie there would be taken for the same node.
    kept: Vec<InferredType>,
    /// The passes being closed over, each the node of its value.
    env: HashMap<u32, usize, crate::model::witnesses::FixedState>,
    /// Lists found to hold a recursion or a closing pass, or none.
    recursive: HashMap<usize, bool, crate::model::witnesses::FixedState>,
    /// Each recursion's names, by its defs.
    def_names: HashMap<usize, DefNames, crate::model::witnesses::FixedState>,
}

struct Settled {
    /// Each reached node's class; nodes of one class are the same value.
    class: Vec<u32>,
    /// A node of each class.
    rep: Vec<usize>,
    /// The classes each class's slots lead to.
    kids: Vec<Vec<u32>>,
    /// Each class's label, ranked by the label's own order.
    label: Vec<u32>,
    /// What each class is the value of: the one name its nodes were given,
    /// and none where they were given none or several.
    name: Vec<Option<DefName>>,
}

impl<'o, 't> Graph<'o, 't> {
    fn new(order: &'o dyn TypeOrder, trace: &'t mut dyn FnMut(&dyn Fn() -> Widening)) -> Self {
        Graph {
            order,
            trace,
            nodes: Vec::new(),
            terms: Default::default(),
            defs: Default::default(),
            atoms: Default::default(),
            same_as: Default::default(),
            written: Default::default(),
            joins: Default::default(),
            reads: Default::default(),
            copies: Default::default(),
            kept: Vec::new(),
            env: Default::default(),
            recursive: Default::default(),
            def_names: Default::default(),
        }
    }

    fn push(&mut self, source: Source) -> usize {
        crate::util::query_budget::charge(crate::util::query_budget::Cost { work: 1, bytes: std::mem::size_of::<Node>() as u64 });
        self.nodes.push(Node { source, skel: None, opened: None, atom: false, expanding: false, names: Vec::new() });
        self.nodes.len() - 1
    }

    /// Say what node `id` is the value of.
    fn name(&mut self, id: usize, name: Option<&DefName>) {
        if let Some(name) = name {
            add_name(&mut self.nodes[id].names, name);
        }
    }

    fn term_node(&mut self, term: &InferredType, ctx: Option<&Shared<InferredType>>) -> usize {
        if let Some(node) = self.closing(term) {
            return node;
        }
        match term {
            InferredType::Rec(r) => {
                let defs = self.standing_for(r);
                self.def_node(&defs, r.root)
            }
            InferredType::RecVar(i) => {
                let defs = ctx.expect("a back-reference stands inside its recursion").clone();
                self.def_node(&defs, i.0)
            }
            _ => {
                let key = (ctx.map_or(0, Shared::addr), term as *const InferredType as usize);
                if let Some(&id) = self.terms.get(&key) {
                    return id;
                }
                let id = self.value_node(term, ctx);
                self.terms.insert(key, id);
                id
            }
        }
    }

    /// The node of `value`, met where no node is known yet. A value that
    /// holds no recursion is one value wherever it lies, so one node: two
    /// joins that meet it at two places are then joins of the same members,
    /// and one node solved once. A value that holds a recursion is known
    /// only by where it lies: equality leaves a recursion's names out, and
    /// which of two equal values a slot leads to says whose names the
    /// answer is written by.
    fn value_node(&mut self, value: &InferredType, ctx: Option<&Shared<InferredType>>) -> usize {
        if self.is_recursive(value) {
            return self.push(Source::Term(value.clone(), ctx.cloned()));
        }
        if let Some(&id) = self.atoms.get(value) {
            return id;
        }
        let id = self.push(Source::Term(value.clone(), None));
        self.atoms.insert(value.clone(), id);
        id
    }

    /// The defs whose nodes are `r`'s: those of the first recursion met
    /// that is written as `r` is. Each pass that settles a cycle writes it
    /// into a list of its own, so the values a join meets hold the same
    /// recursion many times over; left as nodes apart, every set of them is
    /// a join of its own, and the sets multiply with the copies. Compared
    /// as written, since that says the names as well, a nested recursion's
    /// among them: two that agree are the same shapes under the same names,
    /// so it makes no difference whose nodes a slot leads to.
    fn standing_for(&mut self, r: &Recursion) -> Shared<InferredType> {
        let at = r.defs.addr();
        if let Some(defs) = self.same_as.get(&at) {
            return defs.clone();
        }
        let names = self.def_names.entry(at).or_insert_with(|| r.names.clone());
        let defs = match bincode::serialize(&(&r.defs, &*names)) {
            Ok(written) => self.written.entry(written).or_insert_with(|| r.defs.clone()).clone(),
            Err(_) => r.defs.clone(),
        };
        self.same_as.insert(at, defs.clone());
        defs
    }

    fn def_node(&mut self, defs: &Shared<InferredType>, i: u32) -> usize {
        let key = (defs.addr(), i);
        if let Some(&id) = self.defs.get(&key) {
            return id;
        }
        let id = self.push(Source::Def(defs.clone(), i));
        self.defs.insert(key, id);
        let name = self.def_names.get(&defs.addr()).and_then(|n| n.get(i)).cloned();
        self.name(id, name.as_ref());
        id
    }

    /// The node of the join of `members`: of every node they are themselves
    /// joins of, so one set of values has one join.
    fn join_node(&mut self, members: Vec<usize>) -> usize {
        let mut flat = Vec::new();
        for m in members {
            match &self.nodes[m].source {
                Source::Join(ms) => flat.extend(ms.iter().copied()),
                _ => flat.push(m),
            }
        }
        flat.sort_unstable();
        flat.dedup();
        if let [only] = flat[..] {
            return only;
        }
        if let Some(&id) = self.joins.get(&flat) {
            return id;
        }
        let id = self.push(Source::Join(flat.clone()));
        self.joins.insert(flat, id);
        id
    }

    /// Is `pass` the name of a node of this graph: a pass being closed
    /// over, or a slot of a skeleton?
    fn closes(&self, pass: u32) -> bool {
        self.env.contains_key(&pass) || (pass & NODE != 0 && pass != u32::MAX)
    }

    /// The node a name leads to: the closing pass's value, or the part of
    /// it the name's reads take. The reader's copy is not that part's
    /// value: joined in, each pass's answer would hold the one before.
    fn closing(&mut self, t: &InferredType) -> Option<usize> {
        let InferredType::Pending { pass, part, so_far } = t else { return None };
        if let Some(p) = placeholder_in(t) {
            debug_assert!(p & PAIR != PAIR, "a pair is made a node before it is read as one");
            return Some((p & !NODE) as usize);
        }
        let mut node = *self.env.get(pass)?;
        for read in part {
            node = self.read_node(node, read);
        }
        if let (false, Some(copy)) = (part.is_empty(), so_far) {
            let order = self.order;
            self.copies.entry(node).and_modify(|held| held.take(copy, order)).or_insert_with(|| Copies::of(copy));
        }
        Some(node)
    }

    fn read_node(&mut self, of: usize, read: &Read) -> usize {
        let key = (of, read.clone());
        if let Some(&id) = self.reads.get(&key) {
            return id;
        }
        let id = self.push(Source::Read(of, read.clone()));
        self.reads.insert(key, id);
        id
    }

    /// Does `v` hold a recursion, or a pass being closed over, at any depth?
    fn is_recursive(&mut self, v: &InferredType) -> bool {
        crate::model::stack::with_stack_headroom(|| self.holds_a_recursion(v))
    }

    fn holds_a_recursion(&mut self, v: &InferredType) -> bool {
        use InferredType as T;
        match v {
            T::Rec(_) | T::RecVar(_) => true,
            T::Pending { pass, so_far, .. } => {
                self.closes(*pass) || so_far.as_deref().is_some_and(|t| self.is_recursive(t))
            }
            T::HashWithKeys { keys, rest, .. } => {
                if rest.as_ref().is_some_and(|r| self.is_recursive(r.key.term()) || self.is_recursive(r.value.term())) {
                    return true;
                }
                if let Some(&known) = self.recursive.get(&keys.addr()) {
                    return known;
                }
                let found = keys.iter().filter_map(|(_, v)| v.as_ref()).any(|s| self.is_recursive(s.term()));
                self.recursive.insert(keys.addr(), found);
                found
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                if let Some(&known) = self.recursive.get(&elems.addr()) {
                    return known;
                }
                let found = elems.iter().any(|s| self.is_recursive(s.term()));
                self.recursive.insert(elems.addr(), found);
                found
            }
            T::Union(arms) => arms.iter().any(|t| self.is_recursive(t)),
            T::Optional(t) | T::Open(t) | T::Hopefully(t) | T::TypeConstraintOf(Some(t)) => {
                self.is_recursive(t)
            }
            T::Branded { base, .. } => self.is_recursive(base),
            T::Parametric(ParametricType::Instance { args, .. }) => args.iter().any(|t| self.is_recursive(t)),
            _ => false,
        }
    }

    /// `v` without the closing passes among the values it may be, and the
    /// nodes of those passes: such an arm is the pass's whole value beside
    /// the others, joined in once the pass's own head is known.
    fn without_closing(&mut self, v: &InferredType, through: &mut Vec<usize>) -> Option<InferredType> {
        use InferredType as T;
        match v {
            T::Pending { .. } => match self.closing(v) {
                Some(node) => {
                    through.push(node);
                    None
                }
                None => Some(v.clone()),
            },
            T::Union(arms) => {
                let mut rest: Vec<T> = arms.iter().filter_map(|a| self.without_closing(a, through)).collect();
                match rest.len() {
                    0 => None,
                    1 => rest.pop(),
                    _ => Some(T::Union(UnionArms(rest))),
                }
            }
            T::Optional(t) => Some(
                self.without_closing(t, through)
                    .map_or(T::Undef, |t| T::Optional(Box::new(t))),
            ),
            T::Open(t) => Some(
                self.without_closing(t, through)
                    .map_or(T::Unknown, |t| T::Open(Box::new(t))),
            ),
            T::Hopefully(t) => self.without_closing(t, through).map(InferredType::hoped),
            T::Branded { base, marks } => self
                .without_closing(base, through)
                .map(|b| InferredType::branded(b, marks.clone())),
            t => Some(t.clone()),
        }
    }

    fn closes_in_head(&self, v: &InferredType) -> bool {
        use InferredType as T;
        match v {
            T::Pending { pass, .. } => self.closes(*pass),
            T::Union(arms) => arms.iter().any(|a| self.closes_in_head(a)),
            T::Optional(t) | T::Open(t) | T::Hopefully(t) => self.closes_in_head(t),
            T::Branded { base, .. } => self.closes_in_head(base),
            _ => false,
        }
    }

    /// `v` with each slot a placeholder for the node it leads to.
    fn skeleton(&mut self, v: &InferredType, ctx: Option<&Shared<InferredType>>) -> InferredType {
        v.map_slots(&mut |s| {
            Some(placeholder(NODE | self.term_node(s.term(), ctx) as u32).hoped(s.is_hoped()))
        })
        .unwrap_or_else(|| v.clone())
    }

    /// The skeleton of `v`, which the graph keeps (`Graph::kept`).
    fn skeleton_of(&mut self, v: InferredType, ctx: Option<&Shared<InferredType>>) -> InferredType {
        let skel = self.skeleton(&v, ctx);
        self.kept.push(v);
        skel
    }

    /// The skeleton of a node already expanded; an atom's is made here,
    /// since only a join reads into one.
    fn open_skel(&mut self, id: usize) -> Option<InferredType> {
        if let Some(opened) = &self.nodes[id].opened {
            return Some(opened.clone());
        }
        let skel = self.nodes[id].skel.clone().filter(|skel| *skel != nothing())?;
        if !self.nodes[id].atom {
            return Some(skel);
        }
        let opened = self.skeleton_of(skel, None);
        self.nodes[id].opened = Some(opened.clone());
        Some(opened)
    }

    /// The join of skeletons: the lattice's own join of the heads, the
    /// slots it would have joined left as nodes of this graph. One join of
    /// them all (`as_one_join`), so a node's head is the same whatever
    /// order its members stand in.
    fn join_skels(&mut self, heads: Vec<InferredType>) -> Option<InferredType> {
        // The join is where a settlement grows without end; once the budget
        // is spent a node's head is nothing, and `settle` gives up.
        if crate::util::query_budget::spent().is_some() {
            return None;
        }
        let (first, rest) = heads.split_first()?;
        if rest.is_empty() {
            return Some(first.clone());
        }
        let outer = PAIRS.with(|p| p.replace(Some(Vec::new())));
        let joined = as_one_join(self.order, self.trace, |trace| {
            rest.iter().fold(first.clone(), |acc, head| join_traced(&acc, head, self.order, trace))
        });
        let pairs = PAIRS.with(|p| p.replace(outer)).expect("set above");
        Some(self.without_pairs(joined, &pairs))
    }

    fn expand(&mut self, id: usize) {
        if self.nodes[id].skel.is_some() || self.nodes[id].expanding {
            return;
        }
        crate::model::stack::with_stack_headroom(|| self.expand_node(id))
    }

    fn expand_node(&mut self, id: usize) {
        self.nodes[id].expanding = true;
        let source = match self.nodes[id].source.clone() {
            Source::Def(defs, i) => Source::Term(defs[i as usize].clone(), Some(defs)),
            source => source,
        };
        let (skel, atom) = match source {
            Source::Term(v, ctx) => self.expand_term(v, ctx),
            Source::Def(..) => unreachable!("read as its term above"),
            // The read the reader made of the answer so far, made of the
            // answer: its slots are this graph's nodes, so what it answers
            // is a term over them.
            Source::Read(of, read) => {
                debug_assert!(!self.waits(id), "a part that waits on a head is not read before the head is made");
                self.expand(of);
                let read_of = self.open_skel(of).and_then(|skel| {
                    let order = self.order;
                    let outer = PAIRS.with(|p| p.replace(Some(Vec::new())));
                    let got = read.of(&skel, order);
                    let pairs = PAIRS.with(|p| p.replace(outer)).expect("set above");
                    Some(self.without_pairs(got?, &pairs))
                });
                match read_of {
                    Some(v) => self.expand_term(v, None),
                    None => (nothing(), false),
                }
            }
            Source::Join(members) => {
                for &m in &members {
                    if !self.waits(m) {
                        self.expand(m);
                    }
                }
                if members.iter().all(|&m| self.nodes[m].atom) {
                    let values: Vec<InferredType> = members.iter().filter_map(|&m| self.nodes[m].skel.clone()).collect();
                    let joined = join_all_traced_by(&values, self.order, self.trace).expect("a join has members");
                    (joined, true)
                } else {
                    let heads: Vec<InferredType> = members.iter().filter_map(|&m| self.head_of(m)).collect();
                    (self.join_skels(heads).unwrap_or_else(nothing), false)
                }
            }
        };
        let node = &mut self.nodes[id];
        node.skel = Some(skel);
        node.atom = atom;
        node.expanding = false;
    }

    fn expand_term(&mut self, v: InferredType, ctx: Option<Shared<InferredType>>) -> (InferredType, bool) {
        if !self.closes_in_head(&v) {
            return match self.is_recursive(&v) {
                true => (self.skeleton_of(v, ctx.as_ref()), false),
                false => (v, true),
            };
        }
        let mut through = Vec::new();
        let rest = self.without_closing(&v, &mut through);
        self.kept.push(v);
        let mut heads: Vec<InferredType> = rest.map(|rest| self.skeleton_of(rest, ctx.as_ref())).into_iter().collect();
        heads.extend(through.into_iter().filter_map(|node| self.head_of(node)));
        (self.join_skels(heads).unwrap_or_else(nothing), false)
    }

    /// Is `id` a part of a head still being made, at any depth of reads?
    /// It has nothing to read until that head is known.
    fn waits(&self, id: usize) -> bool {
        let mut at = id;
        while let (None, Source::Read(of, _)) = (&self.nodes[at].skel, &self.nodes[at].source) {
            if self.nodes[*of].expanding {
                return true;
            }
            at = *of;
        }
        false
    }

    /// The head `id` adds to a value it is among the values of. A part of a
    /// value that is itself among the values that value may be
    /// (`$n = $n->{prev}` round a loop, `$n = $n->{a}{b}`) waits on the head
    /// it adds to: there it is the reader's copy, and the pass runs again
    /// while that grows. The part's own node is left to read the finished
    /// head, so it is one value whichever of the two the walk came to
    /// first. A node reached again through nothing but its own arms adds
    /// nothing to itself.
    fn head_of(&mut self, id: usize) -> Option<InferredType> {
        if self.waits(id) {
            return self.copy_skel(id);
        }
        self.expand(id);
        self.open_skel(id)
    }

    /// The head of the copy the reader of `read` took. The copy is set
    /// aside meanwhile: a copy that leads back to its own read adds
    /// nothing to itself.
    fn copy_skel(&mut self, read: usize) -> Option<InferredType> {
        let copy = self.copies.remove(&read)?;
        let (skel, atom) = self.expand_term(copy.joined.clone(), None);
        self.copies.insert(read, copy);
        (skel != nothing()).then(|| if atom { self.skeleton_of(skel, None) } else { skel })
    }

    /// `v` with each join of two nodes a skeleton join asked for the node
    /// of that join.
    fn without_pairs(&mut self, v: InferredType, pairs: &[Pair]) -> InferredType {
        if pairs.is_empty() {
            return v;
        }
        fn members(p: u32, pairs: &[Pair], g: &mut Graph, out: &mut Vec<usize>) {
            if p & PAIR != PAIR {
                return out.push((p & !NODE) as usize);
            }
            match &pairs[(p & !PAIR) as usize] {
                Pair::Nodes(a, b) => {
                    members(*a, pairs, g, out);
                    members(*b, pairs, g, out);
                }
                Pair::Value(a, value) => {
                    members(*a, pairs, g, out);
                    out.push(g.value_node(value, None));
                }
            }
        }
        let mut node = |p: u32, g: &mut Self| {
            let mut of = Vec::new();
            members(p, pairs, g, &mut of);
            NODE | g.join_node(of) as u32
        };
        // A read answers a slot's own value, so a pair may stand among the
        // values at the head as well as in a slot.
        fn at_head(v: &InferredType, f: &mut dyn FnMut(u32) -> u32) -> InferredType {
            use InferredType as T;
            match v {
                T::Pending { .. } => match placeholder_in(v) {
                    Some(p) if p & PAIR == PAIR => placeholder_value(f(p)),
                    _ => v.clone(),
                },
                T::Union(arms) => T::Union(UnionArms(arms.iter().map(|a| at_head(a, f)).collect())),
                T::Optional(t) => T::Optional(Box::new(at_head(t, f))),
                T::Open(t) => T::Open(Box::new(at_head(t, f))),
                T::Hopefully(t) => T::Hopefully(Box::new(at_head(t, f))),
                t => t.clone(),
            }
        }
        let v = at_head(&v, &mut |p| node(p, self));
        v.map_slots(&mut |s| match placeholder_of(s) {
            Some(p) if p & PAIR == PAIR => Some(placeholder(node(p, self)).hoped(s.is_hoped())),
            _ => None,
        })
        .unwrap_or(v)
    }

    fn kids_of(&self, id: usize) -> Vec<usize> {
        let mut kids = Vec::new();
        if !self.nodes[id].atom {
            if let Some(skel) = &self.nodes[id].skel {
                skel.for_each_slot(&mut |s| kids.extend(placeholder_of(s).map(|p| (p & !NODE) as usize)));
            }
        }
        kids
    }

    /// Expand everything `roots` reach and partition it into the values it
    /// is: nodes start together by their heads and split while some slot
    /// leads them to different classes, which ends at the coarsest partition
    /// under which every class is one value.
    fn settle(&mut self, roots: &[usize]) -> Option<Settled> {
        let mut live = Vec::new();
        let mut reached = vec![false; self.nodes.len()];
        let mut todo: Vec<usize> = roots.to_vec();
        let mut kids: HashMap<usize, Vec<usize>, crate::model::witnesses::FixedState> = Default::default();
        while let Some(id) = todo.pop() {
            if crate::util::query_budget::spent().is_some() {
                return None;
            }
            if reached.get(id).copied().unwrap_or(false) {
                continue;
            }
            self.expand(id);
            reached.resize(self.nodes.len(), false);
            reached[id] = true;
            live.push(id);
            let k = self.kids_of(id);
            todo.extend(k.iter().copied());
            kids.insert(id, k);
        }
        // The last `expand` may have spent the budget, leaving a head the
        // join gave up on: nothing settles from it.
        if crate::util::query_budget::spent().is_some() {
            return None;
        }
        let blank = Held::raw(InferredType::Unknown);
        let mut labels: BTreeMap<InferredType, u32> = BTreeMap::new();
        let mut class = vec![u32::MAX; self.nodes.len()];
        for &id in &live {
            let skel = self.nodes[id].skel.as_ref().expect("expanded");
            let label = match self.nodes[id].atom {
                true => skel.clone(),
                // A slot's mark is part of its head: two shapes that differ
                // only in which slots are hoped for are two shapes.
                false => skel
                    .map_slots(&mut |s| Some(blank.clone().hoped(s.is_hoped())))
                    .unwrap_or_else(|| skel.clone()),
            };
            let next = labels.len() as u32;
            class[id] = *labels.entry(label).or_insert(next);
        }
        let rank: HashMap<u32, u32, crate::model::witnesses::FixedState> =
            labels.values().enumerate().map(|(rank, &id)| (id, rank as u32)).collect();
        let label_of: HashMap<usize, u32, crate::model::witnesses::FixedState> = live.iter().map(|&id| (id, rank[&class[id]])).collect();
        let mut count = labels.len();
        loop {
            let mut next: HashMap<(u32, Vec<u32>), u32, crate::model::witnesses::FixedState> = Default::default();
            let mut refined = class.clone();
            for &id in &live {
                let sig = (class[id], kids[&id].iter().map(|&k| class[k]).collect::<Vec<u32>>());
                let n = next.len() as u32;
                refined[id] = *next.entry(sig).or_insert(n);
            }
            class = refined;
            if next.len() == count {
                break;
            }
            count = next.len();
        }
        let mut rep = vec![usize::MAX; count];
        for &id in &live {
            let c = class[id] as usize;
            if rep[c] == usize::MAX {
                rep[c] = id;
            }
        }
        let class_kids = rep.iter().map(|id| kids[id].iter().map(|&k| class[k]).collect()).collect();
        let label = rep.iter().map(|id| label_of[id]).collect();
        let mut names: Vec<Vec<DefName>> = vec![Vec::new(); count];
        for &id in &live {
            for n in &self.nodes[id].names {
                add_name(&mut names[class[id] as usize], n);
            }
        }
        let name = names.into_iter().map(|mut n| if n.len() == 1 { n.pop() } else { None }).collect();
        Some(Settled { class, rep, kids: class_kids, label, name })
    }
}

/// The settled graph written back as values.
/// The bytes a read-back keeps for each node it builds: the value and the
/// copy its memo holds.
const READ_BACK_NODE_BYTES: u64 = 2 * std::mem::size_of::<InferredType>() as u64;
/// And for each slot of one: the slot and the value it boxes.
const READ_BACK_SLOT_BYTES: u64 = (std::mem::size_of::<Held>() + std::mem::size_of::<InferredType>()) as u64;

struct Readback<'g, 'o, 't> {
    g: &'g Graph<'o, 't>,
    s: &'g Settled,
    /// The cycle each class lies on; classes on none have one of their own.
    scc: Vec<u32>,
    cyclic: Vec<bool>,
    terms: Vec<Option<InferredType>>,
    /// Each cycle's recursion: its defs, and where each class stands in them.
    recursions: HashMap<u32, (Shared<InferredType>, HashMap<u32, u32, crate::model::witnesses::FixedState>, DefNames), crate::model::witnesses::FixedState>,
}

impl<'g, 'o, 't> Readback<'g, 'o, 't> {
    fn new(g: &'g Graph<'o, 't>, s: &'g Settled) -> Self {
        let n = s.rep.len();
        // Tarjan's components, iteratively: a chain of shapes is as deep as
        // its source is long.
        let mut index = vec![u32::MAX; n];
        let mut low = vec![0u32; n];
        let mut on_stack = vec![false; n];
        let mut scc = vec![u32::MAX; n];
        let mut stack: Vec<u32> = Vec::new();
        let mut next = 0u32;
        let mut sccs = 0u32;
        let mut sizes: Vec<u32> = Vec::new();
        for start in 0..n as u32 {
            if index[start as usize] != u32::MAX {
                continue;
            }
            let mut work: Vec<(u32, usize)> = vec![(start, 0)];
            while let Some(&mut (v, ref mut at)) = work.last_mut() {
                let vi = v as usize;
                if *at == 0 {
                    index[vi] = next;
                    low[vi] = next;
                    next += 1;
                    stack.push(v);
                    on_stack[vi] = true;
                }
                if let Some(&w) = s.kids[vi].get(*at) {
                    *at += 1;
                    let wi = w as usize;
                    if index[wi] == u32::MAX {
                        work.push((w, 0));
                    } else if on_stack[wi] {
                        low[vi] = low[vi].min(index[wi]);
                    }
                    continue;
                }
                work.pop();
                if let Some(&(parent, _)) = work.last() {
                    low[parent as usize] = low[parent as usize].min(low[vi]);
                }
                if low[vi] == index[vi] {
                    let mut size = 0;
                    loop {
                        let w = stack.pop().expect("the component's root is on the stack");
                        on_stack[w as usize] = false;
                        scc[w as usize] = sccs;
                        size += 1;
                        if w == v {
                            break;
                        }
                    }
                    sizes.push(size);
                    sccs += 1;
                }
            }
        }
        let cyclic = (0..n).map(|c| sizes[scc[c] as usize] > 1 || s.kids[c].contains(&(c as u32))).collect();
        Readback { g, s, scc, cyclic, terms: vec![None; n], recursions: Default::default() }
    }

    fn skel(&self, class: u32) -> &'g InferredType {
        self.g.nodes[self.s.rep[class as usize]].skel.as_ref().expect("expanded")
    }

    fn is_atom(&self, class: u32) -> bool {
        self.g.nodes[self.s.rep[class as usize]].atom
    }

    /// The class's head over what its slots hold.
    fn filled(&mut self, class: u32, hold: &mut dyn FnMut(&mut Self, u32) -> InferredType) -> InferredType {
        // A read-back value is built whole, a node per class per path the
        // graph's sharing does not cover: charged as it is built.
        crate::util::query_budget::charge_bytes(READ_BACK_NODE_BYTES + READ_BACK_SLOT_BYTES * self.s.kids[class as usize].len() as u64);
        let skel = self.skel(class);
        let mut kids = self.s.kids[class as usize].iter();
        let filled = skel.map_slots(&mut |s| {
            placeholder_of(s)?;
            let kid = *kids.next().expect("a kid per slot");
            // A pass that answered nothing: a slot nothing types.
            Some(
                Held::raw(
                    Some(hold(self, kid))
                        .filter(|t| *t != nothing())
                        .unwrap_or(InferredType::Unknown),
                )
                .hoped(s.is_hoped()),
            )
        });
        tidy(filled.unwrap_or_else(|| skel.clone()))
    }

    /// What a slot that leads to `class` holds.
    fn term(&mut self, class: u32) -> InferredType {
        if let Some(t) = &self.terms[class as usize] {
            return t.clone();
        }
        let t = crate::model::stack::with_stack_headroom(|| {
            if self.is_atom(class) {
                self.skel(class).clone()
            } else if self.cyclic[class as usize] {
                let (defs, at, names) = self.recursion(self.scc[class as usize]);
                InferredType::Rec(Recursion { defs, root: at[&class], names })
            } else {
                self.filled(class, &mut |r, kid| r.term(kid))
            }
        });
        self.terms[class as usize] = Some(t.clone());
        t
    }

    /// `class` as a value of its own: its head, its slots holding terms.
    fn value(&mut self, class: u32) -> InferredType {
        match self.is_atom(class) {
            true => self.skel(class).clone(),
            false => self.filled(class, &mut |r, kid| r.term(kid)),
        }
    }

    /// The recursion of the cycle `scc`. Its defs stand in the order a
    /// breadth-first reading from one of them meets them, and the one read
    /// from is the one whose reading is least: no two shapes of a minimal
    /// cycle read alike, so the order depends on the cycle alone, never on
    /// which shape a value reached it by.
    fn recursion(&mut self, scc: u32) -> (Shared<InferredType>, HashMap<u32, u32, crate::model::witnesses::FixedState>, DefNames) {
        if let Some(known) = self.recursions.get(&scc) {
            return known.clone();
        }
        let members: Vec<u32> = (0..self.s.rep.len() as u32).filter(|&c| self.scc[c as usize] == scc).collect();
        // What the cycle's slots hold outside it, ranked by the value.
        let mut outside: Vec<u32> =
            members.iter().flat_map(|&c| self.s.kids[c as usize].iter().copied()).filter(|&k| self.scc[k as usize] != scc).collect();
        outside.sort_unstable();
        outside.dedup();
        let mut by_value: Vec<(InferredType, u32)> = outside.iter().map(|&k| (self.term(k), k)).collect();
        by_value.sort();
        let rank: HashMap<u32, u32, crate::model::witnesses::FixedState> =
            by_value.iter().enumerate().map(|(rank, (_, k))| (*k, rank as u32)).collect();
        let reading = |from: u32| -> (Vec<u32>, Vec<u32>) {
            let mut order = vec![from];
            let mut at: HashMap<u32, u32, crate::model::witnesses::FixedState> = Default::default();
            at.insert(from, 0);
            let mut key = Vec::new();
            let mut i = 0;
            while i < order.len() {
                let c = order[i];
                key.push(self.s.label[c as usize]);
                for &k in &self.s.kids[c as usize] {
                    key.push(match rank.get(&k) {
                        Some(&outside) => outside * 2 + 1,
                        None => {
                            let next = order.len() as u32;
                            let pos = *at.entry(k).or_insert(next);
                            if pos == next {
                                order.push(k);
                            }
                            pos * 2
                        }
                    });
                }
                i += 1;
            }
            (key, order)
        };
        // Only a shape whose own head and outside slots read least can
        // start the least reading.
        let local = |c: u32| -> (u32, Vec<u32>) {
            (self.s.label[c as usize], self.s.kids[c as usize].iter().map(|k| rank.get(k).map_or(0, |r| r + 1)).collect())
        };
        let least = members.iter().map(|&c| local(c)).min().expect("a cycle has a shape");
        let (_, order) = members
            .iter()
            .filter(|&&c| local(c) == least)
            .map(|&c| reading(c))
            .min()
            .expect("the least shape is a shape");
        let at: HashMap<u32, u32, crate::model::witnesses::FixedState> = order.iter().enumerate().map(|(i, &c)| (c, i as u32)).collect();
        let defs: Shared<InferredType> = order
            .iter()
            .map(|&c| {
                self.filled(c, &mut |r, kid| match at.get(&kid) {
                    Some(&i) => InferredType::RecVar(DefIndex(i)),
                    None => r.term(kid),
                })
            })
            .collect();
        let names = DefNames::of(order.iter().map(|&c| self.s.name[c as usize].clone()).collect());
        self.recursions.insert(scc, (defs.clone(), at.clone(), names.clone()));
        (defs, at, names)
    }
}

/// Unions in `t`'s head in the order their arms sort by: a skeleton's arms
/// were sorted by placeholders.
fn tidy(t: InferredType) -> InferredType {
    use InferredType as T;
    match t {
        T::Union(arms) => {
            let mut arms: Vec<T> = arms.0.into_iter().map(tidy).collect();
            arms.sort();
            arms.dedup();
            match arms.len() {
                1 => arms.remove(0),
                _ => T::Union(UnionArms(arms)),
            }
        }
        T::Optional(t) => T::Optional(Box::new(tidy(*t))),
        T::Open(t) => T::Open(Box::new(tidy(*t))),
        T::Hopefully(t) => T::Hopefully(Box::new(tidy(*t))),
        t => t,
    }
}
