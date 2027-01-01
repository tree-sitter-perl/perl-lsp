//! Closed values as regular trees: a graph of canonical value nodes.
//!
//! A value is `{open, abs, arms}`, the join's normal form: `open` = an arm nothing names was
//! joined (`X|…`), `abs` = the weakest presence any arm claimed (Hopefully /
//! Optional), `arms` = constructor or atom arms, no two of which join
//! precisely. Join is the union of arms with the precise merges, so it is
//! ACI by construction. A recursion is a cycle in the graph.
//!
//! The store is a table `S: cell -> Val` beside the cells' equations. A
//! step is `S[c] := S[c] | op_c(S)` for a cell of the SCC being settled,
//! and a round takes one of each cell that read something new, in the order
//! values flow (`Turns`). The equations are monotone and the join ACI, so
//! whatever order the steps come in the answer is the least fixed point of
//! the cells' equations, reached when no step changes anything. A cell made
//! while evaluating is named by where in the program it was made (a write
//! below its base by its site, a slot join by its set), so an SCC has a
//! finite set of cells and every change raises a bounded rank (`rank`):
//! the rounds end without a cap.

use super::arms::{Arms, Laid, Underway};
use super::keyed::{KeptLists, KeyedList, Keyed, ListOf, ListTable, Node, Told};
use super::shared::{HoldsMark, HoldsShared, NodeMark, Shared};
use super::object::ObjectOf;
use super::mix::{is_passing, Passing};
use std::collections::BTreeSet;
use super::{HashMap, HashSet};

#[cfg(test)]
mod lab;
#[cfg(test)]
pub use lab::NoRules;

pub type N = u32;

/// What may stand in place of a value: nothing (`Proven`), absence (a key
/// not proven present, `Unproven`), undef (`MaybeUndef`), or both. Two
/// independent flags: the join is their union, and an open value swallows
/// undef but never absence. (`Ord` is only for sorting.)
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub enum Abs {
    #[default]
    Proven,
    Unproven,
    MaybeUndef,
    Both,
}

impl Abs {
    fn from_flags(absent: bool, undef: bool) -> Abs {
        match (absent, undef) {
            (false, false) => Abs::Proven,
            (true, false) => Abs::Unproven,
            (false, true) => Abs::MaybeUndef,
            (true, true) => Abs::Both,
        }
    }
    pub fn absent(self) -> bool {
        matches!(self, Abs::Unproven | Abs::Both)
    }
    pub fn undef(self) -> bool {
        matches!(self, Abs::MaybeUndef | Abs::Both)
    }
    pub fn join(self, o: Abs) -> Abs {
        Abs::from_flags(self.absent() || o.absent(), self.undef() || o.undef())
    }
    pub fn without_undef(self) -> Abs {
        Abs::from_flags(self.absent(), false)
    }
    pub fn without_absent(self) -> Abs {
        Abs::from_flags(false, self.undef())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Slot {
    pub n: N,
}

/// A key, an atom's or a class's name: shared, since an arm is copied on
/// every merge and a hash's keys are copied with it (a copied `String`
/// per key was a third of a big hash's solve).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(std::rc::Rc<str>);

impl std::ops::Deref for Name {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}
impl std::borrow::Borrow<str> for Name {
    fn borrow(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Debug for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&*self.0, f)
    }
}
impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&*self.0, f)
    }
}
impl From<&str> for Name {
    fn from(s: &str) -> Name {
        Name(s.into())
    }
}
impl From<String> for Name {
    fn from(s: String) -> Name {
        Name(s.into())
    }
}
impl From<&String> for Name {
    fn from(s: &String) -> Name {
        Name(s.as_str().into())
    }
}
impl PartialEq<str> for Name {
    fn eq(&self, o: &str) -> bool {
        &*self.0 == o
    }
}
impl PartialEq<&str> for Name {
    fn eq(&self, o: &&str) -> bool {
        &*self.0 == *o
    }
}
impl PartialEq<String> for Name {
    fn eq(&self, o: &String) -> bool {
        &*self.0 == o.as_str()
    }
}
impl PartialEq<Name> for String {
    fn eq(&self, o: &Name) -> bool {
        self.as_str() == &*o.0
    }
}
impl PartialEq<Name> for str {
    fn eq(&self, o: &Name) -> bool {
        self == &*o.0
    }
}

/// A hash's keys, in order. A program writes a hash a key at a time, so its
/// N cells hold hashes a key apart, and each is read, joined and compared
/// every round: they share what they have in common (`keyed.rs`), and what a
/// step makes of a shared part it makes once ([`Core::keys_met`]).
pub type Keys = KeyedList<(Name, Slot)>;

impl Keyed for (Name, Slot) {
    fn key(&self) -> &str {
        &self.0
    }
    /// A value's own (`SharedKeys`), so a hash lowered or read back is the
    /// same lists, one for one.
    fn order(a: &str, b: &str) -> std::cmp::Ordering {
        super::value::join::key_order(a, b)
    }
}

impl HoldsShared for (Name, Slot) {
    type Joined = ();
    fn holds_shared(&self) -> bool {
        false
    }
}

impl HoldsMark for (Name, Slot) {
    /// `Pass`: the slot names a join under way (`Passing`).
    fn holds_mark_below(&self, m: NodeMark) -> bool {
        m == NodeMark::Pass && is_passing(self.1.n)
    }
    fn name_passes(&self, _: &mut Vec<u32>) {}
}

/// Who says whether the code made the container a reference is taken to
/// (`\@a`, `\@$x`), the less said the later: a join takes the later one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum Maker {
    /// A variable of the code's own, which nobody who held it whole may have
    /// blessed.
    Own,
    /// What holds the container: it is the one some reference held.
    Held,
    /// A variable other code may have blessed.
    Shared,
}

impl Maker {
    /// Whether the code made the container, where the value says `held`.
    pub fn says(self, held: bool) -> bool {
        match self {
            Maker::Own => true,
            Maker::Held => held,
            Maker::Shared => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Arm {
    /// A unit variant (`Numeric`, `String`, `HashRef`, ...) or an opaque
    /// variant's canonical JSON (starts with `{`).
    Atom(Name),
    Class(ObjectOf<Name>),
    /// `made`: the code made this container and nobody who held it whole may
    /// have blessed it (`value::Value::HashWithKeys`). A join keeps it where
    /// both sides have it, so it is only ever lost while a system is solved.
    Hash { form: u8, keys: Keys, rest: Option<(Slot, Slot)>, made: bool },
    /// A list: a prefix, `rest` slots repeated any number of times (0: a
    /// list of known length). Built by `Arm::seq` alone.
    /// `made`: as a hash's.
    Seq { form: u8, slots: Vec<Slot>, rest: u32, made: bool, laid: Laid },
    /// A reference to the container whose value `cell` holds (`\@a`,
    /// `\%h`): a location, not a copy of what is there (Lean's store
    /// models: a ref is the site atom, its contents the site's own cell).
    /// Always inhabited; a read opens it to the cell's arms held by
    /// reference, and the printer spells it so, a μ where it meets itself.
    // TODO(reference-gate): Lean gates the
    // location on the container's value where the `\` runs, so a reference
    // to a container no run reaches is nothing; here it is a location.
    // The gate must read the container as it stands before writes that
    // land at the same site: a write lands before its value is read (so
    // `push @a, \@a` and `$n->{tail} = $n` hold themselves), and gating on
    // that value makes the cycle the least value, nothing.
    /// `made`: who says whether the code made the container.
    Loc { hash: bool, cell: Slot, made: Maker },
    /// An object, with what it holds for good: `inside` says what its slots
    /// hold, as `bless` left them. An object nothing is known of the
    /// inside of is spelled by its class alone (`Core::respelled`), so an
    /// answer never hangs on which spelling it arrived in.
    Object { on: On, inside: Slot },
}

/// What says the class of an [`Arm::Object`]: the class, or a value held
/// whole that is an object of one (a method's invocant).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum On<N = Name> {
    Class(ObjectOf<N>),
    Whole(N),
}

impl<N> On<N> {
    /// The class as another store or a step spells it.
    pub fn named<M>(&self, f: impl Fn(&N) -> M) -> On<M> {
        match self {
            On::Class(c) => On::Class(c.named(f)),
            On::Whole(x) => On::Whole(f(x)),
        }
    }
}

impl On {
    /// The arm of the object nothing is known of the inside of.
    pub fn bare(&self) -> Arm {
        match self {
            On::Class(c) => Arm::Class(c.clone()),
            On::Whole(x) => Arm::Atom(x.clone()),
        }
    }
}

/// What the engine answers of a value the solver holds whole (an opaque
/// atom, `ty::Opaque`): the rules the solver shares with the engine for
/// those values, read off the value itself, never off its spelling.
pub trait EngineRules: Sync {
    /// The objects `new` builds on the value (`InferredType::new_object`):
    /// each a class or a value held whole, and whether the value stays
    /// open. `None` where the value names no class.
    fn new_object(&self, v: &super::ty::OpaqueValue) -> Option<(Vec<Made>, bool)>;
    /// What a method called on the string `v` runs on
    /// (`InferredType::into_invocant`): each class it names, and whether it
    /// may name others. `None` where the value is no string naming a class.
    fn invocants(&self, v: &super::ty::OpaqueValue) -> Option<(Vec<Made>, bool)>;
    /// The string `ref` makes of a value of the arms `arms` (`top`: it may
    /// be anything; `open`: it may also be a value nothing types; `undef`:
    /// it may be `undef`), by the step's own fields (`InferredType::ref_tag`). `None` where the tag
    /// names nothing the solver holds whole.
    fn ref_tag(&self, arms: &[TagArm<'_>], top: bool, open: bool, undef: bool, step: &super::ty::Opaque) -> Option<super::ty::Opaque>;
    /// The `ref` string `v` is, where it is one.
    fn tag(&self, v: &super::ty::OpaqueValue) -> Option<TagFacts>;
    /// Two `ref` strings made at one place, as the one that says what either
    /// may (`InferredType::tags_joined`).
    fn tags_joined(&self, a: &super::ty::OpaqueValue, b: &super::ty::OpaqueValue) -> Option<super::ty::Opaque>;
    /// The code reference nothing names the body of.
    fn code_ref(&self) -> super::ty::Opaque;
    /// Which uses may hold the value (`Admits`): a code reference, a
    /// string, an object, or anything.
    fn kind(&self, v: &super::ty::OpaqueValue) -> WholeKind;
    /// The class a method invocant (`FirstParam`) settles to when no
    /// receiver is asking (`Value::name_invocants`).
    fn invocant_class(&self, v: &super::ty::OpaqueValue) -> Option<String>;
    /// Whether the value is an invocant of `class` or holds one, as the
    /// string `ref` makes of one does.
    fn names_invocant_of(&self, v: &super::ty::OpaqueValue, class: &str) -> bool;
    /// Whether the value is a right side nobody has typed yet.
    fn is_lazy(&self, v: &super::ty::OpaqueValue) -> bool;
    /// A right side nobody has typed yet, past a use that looks into nothing:
    /// what it is typed as is taken past the use then.
    fn lazy_past(&self, v: &super::ty::OpaqueValue, by: LazyUse) -> Option<super::ty::Opaque>;
    /// A lab document's atom read from its spelling.
    fn read_spelled(&self, text: &str) -> Option<super::ty::OpaqueValue>;
    /// Every class the value is an object of, at once
    /// (`InferredType::facts`); none where it is no object.
    fn objects_of(&self, v: &super::ty::OpaqueValue) -> Vec<ObjectOf>;
    /// Whether a call on the value runs in a class it says, or in none
    /// (`InferredType::dispatches_open`).
    fn says_its_class(&self, v: &super::ty::OpaqueValue) -> bool;
    /// Whether the value stands for one still to come (a pass's value, a
    /// right side nobody has typed): it counts toward no width.
    fn is_placeholder(&self, v: &super::ty::OpaqueValue) -> bool;
    /// What the value says, where it is a text (`Value::Text`).
    fn text_of(&self, v: &super::ty::OpaqueValue) -> Option<String>;
    /// The string that says `said`, held whole; `None` where it is held as
    /// any string (`StatedType::text`).
    fn text(&self, said: &str) -> Option<super::ty::Opaque>;
    /// Whether the value may be a text `texts` lets through
    /// (`Value::may_be_text`).
    fn may_be_text(&self, v: &super::ty::OpaqueValue, texts: &super::value::join::Texts) -> bool;
}

/// What the join asks of a value held whole.
struct OpaqueFacts {
    /// The classes it is an object of (`EngineRules::objects_of`).
    objects: Vec<ObjectOf<Name>>,
    /// Whether it is a string (`WholeKind::String`).
    string: bool,
    tag: Option<TagFacts>,
}

/// What a join asks of a `ref` string.
pub struct TagFacts {
    /// Where it was made: two of one place join (`EngineRules::tags_joined`).
    pub site: String,
    /// How much it says it may be, below [`TAG_RANKS`]: what two join into
    /// says more than either it differs from.
    pub rank: u64,
}

pub const TAG_RANKS: u64 = 64;

/// One object `EngineRules::new_object` builds.
pub enum Made {
    Class(ObjectOf),
    Whole(super::ty::Opaque),
}

/// Which uses may hold a value held whole (`EngineRules::kind`).
pub enum WholeKind {
    Code,
    String,
    Object,
    Other,
}

/// One arm of the value `EngineRules::ref_tag` is asked of.
pub enum TagArm<'a> {
    Class(&'a ObjectOf<Name>),
    Whole(&'a super::ty::OpaqueValue),
    /// An arm known to be blessed into nothing (`Value::unblessed_kind`): a
    /// hash or a list that holds only what was written into it, or (`None`)
    /// no reference.
    Unblessed(Option<&'static str>),
    /// Any other the engine holds no object for (a shape, a reference).
    NoObject,
}

impl Arm {
    /// The arm less what it holds inside: what every question about the
    /// object's class asks.
    pub fn bare(&self) -> std::borrow::Cow<'_, Arm> {
        match self {
            Arm::Object { on, .. } => std::borrow::Cow::Owned(on.bare()),
            a => std::borrow::Cow::Borrowed(a),
        }
    }

    /// The arm's shape with no node ids: two arms of one value never share
    /// it, so it orders a value's arms canonically.
    pub fn key(&self) -> String {
        match self {
            Arm::Atom(a) => format!("0{a}"),
            Arm::Class(c) => format!("1{}{}{}", c.class, if c.exact { "\0" } else { "" }, if c.supposed { "\u{1}" } else { "" }),
            Arm::Hash { form, keys, rest, .. } => {
                let mut s = format!("2{form}{{");
                for (k, _) in keys {
                    s.push_str(&format!("{k:?}"));
                }
                if rest.is_some() {
                    s.push_str("..");
                }
                s
            }
            Arm::Seq { form, slots, rest, .. } => {
                format!("3{form}/{}/{rest}", slots.len())
            }
            Arm::Loc { hash, cell, .. } => format!("4{}/{}", *hash as u8, cell.n),
            Arm::Object { on, .. } => format!("5{}", on.bare().key()),
        }
    }

    /// `self.key().cmp(&other.key())` without formatting either key (a
    /// value's arms are re-sorted on every insert: formatting was a third
    /// of a long-list solve, and of 95_Astro.pm's, whose hash keys print
    /// escaped). Each side is the bytes its key prints, streamed.
    pub fn key_cmp(&self, other: &Arm) -> std::cmp::Ordering {
        fn tag(a: &Arm) -> u8 {
            match a {
                Arm::Atom(_) => 0,
                Arm::Class(_) => 1,
                Arm::Hash { .. } => 2,
                Arm::Seq { .. } => 3,
                Arm::Loc { .. } => 4,
                Arm::Object { .. } => 5,
            }
        }
        match tag(self).cmp(&tag(other)) {
            std::cmp::Ordering::Equal => {}
            o => return o,
        }
        match (self, other) {
            (Arm::Atom(x), Arm::Atom(y)) => x.as_bytes().cmp(y.as_bytes()),
            (Arm::Class(x), Arm::Class(y)) => x.cmp(y),
            (Arm::Loc { hash: ha, cell: ca, .. }, Arm::Loc { hash: hb, cell: cb, .. }) => (ha, ca.n).cmp(&(hb, cb.n)),
            (Arm::Object { on: On::Class(x), .. }, Arm::Object { on: On::Class(y), .. }) => x.cmp(y),
            (Arm::Object { on: On::Whole(x), .. }, Arm::Object { on: On::Whole(y), .. }) => x.as_bytes().cmp(y.as_bytes()),
            (Arm::Object { on: On::Whole(_), .. }, Arm::Object { on: On::Class(_), .. }) => std::cmp::Ordering::Less,
            (Arm::Object { on: On::Class(_), .. }, Arm::Object { on: On::Whole(_), .. }) => std::cmp::Ordering::Greater,
            (Arm::Hash { form: fa, keys: ka, rest: ra, .. }, Arm::Hash { form: fb, keys: kb, rest: rb, .. }) => {
                let (mut a, mut b) = ([0u8; 20], [0u8; 20]);
                hash_key_bytes(dec(u64::from(*fa), &mut a), ka, ra.is_some()).cmp(hash_key_bytes(dec(u64::from(*fb), &mut b), kb, rb.is_some()))
            }
            (Arm::Seq { form: fa, slots: sa, rest: ra, .. }, Arm::Seq { form: fb, slots: sb, rest: rb, .. }) => {
                let mut b = [[0u8; 20]; 6];
                let [b0, b1, b2, b3, b4, b5] = &mut b;
                let a = [dec(*fa as u64, b0), b"/", dec(sa.len() as u64, b1), b"/", dec(*ra as u64, b2)];
                let c = [dec(*fb as u64, b3), b"/", dec(sb.len() as u64, b4), b"/", dec(*rb as u64, b5)];
                a.iter().flat_map(|x| x.iter()).cmp(c.iter().flat_map(|x| x.iter()))
            }
            _ => unreachable!("equal tags"),
        }
    }

    /// The same shape as `key`, borrowed and unformatted: for comparing and
    /// hashing shapes where the order among them is free (`key` stays the
    /// printed order).
    pub fn shape(&self) -> Shape<'_> {
        match self {
            Arm::Atom(a) => Shape::Atom(a),
            Arm::Class(c) => Shape::Class(c),
            Arm::Hash { form, rest, made, .. } => Shape::Hash(*form, rest.is_some(), *made),
            Arm::Seq { form, slots, rest, made, .. } => Shape::Seq(*form, *rest, slots.len(), *made),
            Arm::Loc { hash, cell, made } => Shape::Loc(*hash, cell.n, *made),
            Arm::Object { on, .. } => Shape::Object(on),
        }
    }

    pub(super) fn slots(&self) -> Vec<Slot> {
        match self {
            Arm::Atom(_) | Arm::Class(_) => vec![],
            Arm::Hash { keys, rest, .. } => {
                let mut v: Vec<Slot> = keys.iter().map(|(_, s)| *s).collect();
                if let Some((k, x)) = rest {
                    v.push(*k);
                    v.push(*x);
                }
                v
            }
            Arm::Seq { slots, .. } => slots.clone(),
            Arm::Loc { cell, .. } => vec![*cell],
            Arm::Object { inside, .. } => vec![*inside],
        }
    }

    /// The slots the arm needs inhabited: a key not hoped, a list's
    /// prefix (a repeated part may repeat no times). An object is one
    /// whatever is known of its inside.
    fn strict_slots(&self) -> Vec<Slot> {
        match self {
            Arm::Hash { keys, .. } => keys.iter().map(|(_, s)| *s).collect(),
            Arm::Seq { slots, rest, .. } => slots[..slots.len() - *rest as usize].to_vec(),
            _ => vec![],
        }
    }

    fn map_slots(&self, f: &mut dyn FnMut(Slot) -> Slot) -> Arm {
        match self {
            Arm::Atom(_) | Arm::Class(_) => self.clone(),
            Arm::Hash { form, keys, rest, made } => Arm::Hash {
                form: *form,
                keys: slots_of(keys, &mut |_, s| f(s)),
                rest: rest.map(|(k, v)| (f(k), f(v))),
                made: *made,
            },
            Arm::Seq { form, slots, rest, made, .. } => Arm::seq(*form, slots.iter().map(|s| f(*s)).collect(), *rest, *made),
            Arm::Loc { hash, cell, made } => Arm::Loc { hash: *hash, cell: f(*cell), made: *made },
            Arm::Object { on, inside } => Arm::Object { on: on.clone(), inside: f(*inside) },
        }
    }

    /// `map_slots` where `f` changes only a slot that names a join under way.
    fn map_passing(&self, f: &mut dyn FnMut(Slot) -> Slot) -> Arm {
        match self {
            Arm::Hash { form, keys, rest, made } => Arm::Hash {
                form: *form,
                keys: keys.mapped_marked(NodeMark::Pass, &mut |(k, s)| (k.clone(), f(*s))),
                rest: rest.map(|(k, v)| (f(k), f(v))),
                made: *made,
            },
            a => a.map_slots(f),
        }
    }
}

/// `keys`, each slot as `f` makes it.
fn slots_of(keys: &Keys, f: &mut dyn FnMut(&str, Slot) -> Slot) -> Keys {
    let made = keys.mapped(&mut |(k, s)| {
        let to = f(k, *s);
        (to != *s).then(|| (k.clone(), to))
    });
    made.unwrap_or_else(|| keys.clone())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Shape<'a> {
    Atom(&'a str),
    Class(&'a ObjectOf<Name>),
    /// Its keys apart: they are lists of their own (`minimised_now`).
    Hash(u8, bool, bool),
    Seq(u8, u32, usize, bool),
    Loc(bool, N, Maker),
    Object(&'a On),
}

/// What the open part of a value may be, the less said the later: a join
/// takes the later one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum Beside {
    /// What an operator gives where a class overloads it. The known arms are
    /// what the operator gives anything else, so a person is shown those
    /// alone; no reader takes them as all the value may be.
    Overload,
    /// Anything.
    Anything,
}

/// `==` is syntactic: arms are kept sorted by `Arm::key` and a slot names
/// an interned cell, so a round that changes nothing compares equal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Val {
    /// What nothing here types may stand beside the arms; `None` when the
    /// arms are all there is.
    pub open: Option<Beside>,
    pub abs: Abs,
    pub arms: Arms,
    /// `Never` reached it: still the join's identity, but an answer that is
    /// nothing else says `Never` (a path that does not complete), not "no answer".
    pub never: bool,
    /// Past the width cap: anything. It absorbs in the join (unlike the
    /// open mark beside known arms, `T|…`), so width widening is a closure.
    pub top: bool,
}

impl Val {
    pub fn is_bottom(&self) -> bool {
        self.open.is_none() && self.abs == Abs::Proven && self.arms.is_empty()
    }
    /// absent and nothing else (a key that is never there)
    pub fn is_absent_only(&self) -> bool {
        self.open.is_none() && self.abs == Abs::Unproven && self.arms.is_empty()
    }
}

/// What a container's part holds, as its constructor asks (`Core::built`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// No value: a container that needs it has none.
    Nothing,
    /// No value yet, being the container itself: the μ.
    Itself,
    /// Absence and nothing else.
    Absent,
    Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Step {
    /// What the hashes among the base's arms hold under a key, else their
    /// rest's value: what a write below the key goes by. It goes into a hash
    /// alone, so no other arm, and no open part, says anything here.
    UnderKey(String),
    /// A hop of an engine write (`dispatch.rs::WriteKey`, IR `extend`); a
    /// path holding one is laid by `write_val`.
    W(Hop),
    /// An engine `ProjectionStep` (IR `project`), laid by `project_val`.
    P(PStep),
    /// The references among the base's arms, nothing else of it: the one
    /// value a `Values` read of a reference gives, as a cell of its own
    /// keyed by the read's base (a site), so a list holding it closes as a
    /// cycle through it.
    Refs,
    /// The base less its lists of values (form 1): what a push of it adds
    /// as one value, beside the lists it splices (`write_spliced`), as a
    /// cell of its own keyed by the base (a site).
    Single,
}

impl Step {
    /// Whether this read of what the read `last` answered gives that answer
    /// back: each keeps some of its base and builds nothing, and `last` left
    /// out all this one would. Then the read is named by no cell of its own,
    /// so a loop that stores a slot, reads it where it is there and stores it
    /// again names one cell and not one each round.
    fn adds_nothing_after(&self, last: &Step) -> bool {
        let Step::P(st) = self else { return false };
        let Step::P(last) = last else { return false };
        match st {
            PStep::Stored | PStep::Present => last.leaves_no_absence(),
            PStep::Defined | PStep::Unblessed => st == last,
            _ => false,
        }
    }

    /// Whether this read answers a part of its base (a slot's content, which
    /// may hold absence, or a key or index the base may lack), not an arm
    /// built from the base: off top such a read may answer absent.
    pub(super) fn reads_part(&self) -> bool {
        match self {
            Step::UnderKey(_) | Step::P(PStep::HashKey(_) | PStep::ArrayIndex(_) | PStep::Element | PStep::ListElement { .. } | PStep::Slot(_)) => true,
            Step::W(_) | Step::Refs | Step::Single | Step::P(PStep::Deref(_) | PStep::Values | PStep::Tail(_) | PStep::Defined | PStep::Unblessed | PStep::Stored | PStep::Present | PStep::Admits(_) | PStep::Refuses(_) | PStep::Numbers { .. } | PStep::Referring | PStep::Kind(_) | PStep::Scalar(_) | PStep::Reference { .. } | PStep::Constructed | PStep::Invocant | PStep::RefTag(_) | PStep::List(_) | PStep::Lookup(_) | PStep::Entries(..) | PStep::Every(_) | PStep::Named | PStep::Compared(_) | PStep::Kept | PStep::Untold(_) | PStep::Unsure(_) | PStep::Other(_)) => false,
        }
    }

    /// Whether this read looks into the container its base is or refers to:
    /// asked of an object, it is asked of what the object holds.
    fn looks_inside(&self) -> bool {
        matches!(self, Step::P(PStep::HashKey(_) | PStep::ArrayIndex(_) | PStep::Element | PStep::Deref(_)))
    }

    /// The key a read by this step reads off its base, when it reads
    /// nothing else of it: the flags, the arms other than hashes, and each
    /// hash's form, rest and entry for that key (`read_val`, `project_val`).
    fn key_read(&self) -> Option<&str> {
        match self {
            Step::UnderKey(k) | Step::P(PStep::HashKey(k)) => Some(k),
            _ => None,
        }
    }
}

/// A list's slots, and how many of them, the last ones, repeat.
type Listed = (Vec<Slot>, usize);

/// How a value holds a cell (`Core::reaches_itself`): as the value itself or
/// in a slot of a literal, or as the value itself alone, the lists spliced
/// into it included.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Hold {
    Anywhere,
    Spliced,
}

/// How many slots a list made from other lists keeps by position before
/// the rest takes them (pick 7): a written literal keeps every slot, a
/// computed one this many.
pub const COMPUTED_SLOTS: usize = 64;

/// The list `ListOp::Cut` takes of one holding `slots`, whose last `rest`
/// repeat: the slots it can count to, and the repeated part where it reaches
/// it. `None` where it counts from an end nothing places, or ends inside a
/// repeated group.
fn cut(slots: &[Slot], rest: usize, at: i32, len: Option<i32>) -> Option<Arm> {
    let (n, sure) = (slots.len(), slots.len() - rest);
    if rest == 0 {
        // where a count lands, from the front or back from the end
        let from_end = |i: i32| n.saturating_sub(i.unsigned_abs() as usize);
        let from = if at < 0 { from_end(at) } else { (at as usize).min(n) };
        let to = match len {
            None => n,
            Some(k) if k < 0 => from_end(k).max(from),
            Some(k) => (from + k as usize).min(n),
        };
        return Some(Arm::seq(1, slots[from..to].to_vec(), 0, true));
    }
    let at = usize::try_from(at).ok()?;
    let len = len.map(usize::try_from).transpose().ok()?;
    match len {
        Some(k) if at + k <= sure => Some(Arm::seq(1, slots[at..at + k].to_vec(), 0, true)),
        // a group of more than one comes whole, and a cut inside it does not
        _ if rest == 1 => Some(Arm::seq(1, slots[at.min(sure)..].to_vec(), 1, true)),
        None if at <= sure => Some(Arm::seq(1, slots[at..].to_vec(), rest as u32, true)),
        _ => None,
    }
}

/// How many of `n` positions a computed list keeps before a group of `g`
/// that repeats past them. Whole groups are dropped, so the group still says
/// what stands at each position: cut anywhere else, a list would no longer
/// lie below the ones above it that keep the group in step.
fn kept_before_group(n: usize, g: usize) -> usize {
    if n < COMPUTED_SLOTS + g {
        n
    } else {
        COMPUTED_SLOTS + (n - COMPUTED_SLOTS) % g
    }
}

/// How many values a list entry's syntax gives where a list is read
/// (`(f(), $x)`), minted where the entry is written. It decides only the part
/// of an entry nothing types: a typed entry gives what its value gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum EntryGives {
    /// Exactly one value: a scalar, an element or key read, a literal, an
    /// operator that makes one value.
    One,
    /// A list whose length only the entry's value says: an array or hash, a
    /// dereference, a slice.
    List,
    /// As `List`, but written as one value: a call. Where nothing types it,
    /// one value is the guess its neighbours are placed by, and every
    /// position from it on is open.
    Call,
    /// One value, made only where the entries before it give none: a
    /// parameter's default (`sub f ($x, $y = D)`).
    OneIfReached,
}

impl EntryGives {
    /// Is it exactly one value, by its syntax?
    pub fn is_one(self) -> bool {
        matches!(self, EntryGives::One | EntryGives::OneIfReached)
    }
}

/// A list operator or view (`map`, `grep`, `sort`, `reverse`; `keys`,
/// `values`, `each`), over a list of values: what the engine's
/// `Composite::Transform` applies and `PStep::List` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum ListOp {
    Map,
    Grep,
    Sort,
    Reverse,
    Keys,
    Values,
    /// One entry's key and value, or no values where none is left.
    Each,
    /// `(LIST) x N`, with `N` where it is written as a number.
    Repeat(Option<u32>),
    /// `Each` where a loop's test takes it: the body runs only on an entry.
    EachPair,
    /// The values from `at` on, `len` of them or to the end, no more than the
    /// list has (`splice @a, AT, LEN`). A negative `at` counts from the end,
    /// and a negative `len` leaves that many there.
    Cut { at: i32, len: Option<i32> },
    /// The elements at `from ..= to`, one per index, undef where the list has
    /// none there (`@a[0 .. 2]`).
    Run { from: i32, to: i32 },
    /// Any number of the container's values, each undef where a key names
    /// none (`@h{@keys}`).
    Pick,
    /// What the pass gives, once, where the list has a value, and no values
    /// where it has none (`(LIST)[0, 1]`).
    IfAny,
}

/// What a subscript whose key is a value reads by: its syntax says whether
/// the container is a map or a list, where the language tells them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum LookupBy {
    /// `$h{$k}`: a map's key.
    Key,
    /// `$a[$i]`: a list's position.
    Index,
    /// `xs[i]`: either, as the container is.
    Either,
}

impl LookupBy {
    /// The read of the part `text` names; `None` where it names no place of a
    /// list. A text is a map's key where the syntax does not say.
    pub fn at(self, text: &str) -> Option<PStep> {
        match self {
            LookupBy::Key | LookupBy::Either => Some(PStep::HashKey(text.to_string())),
            LookupBy::Index => text.parse().ok().map(PStep::ArrayIndex),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PStep {
    HashKey(String),
    ArrayIndex(i64),
    Element,
    /// Any of the values a list takes this for (`Values`) at the positions
    /// `at`, `at + every`, …: what the name `at` of `every` names binds in a
    /// loop over it.
    ListElement { at: u32, every: u32 },
    Values,
    Deref(bool),
    Defined,
    /// The value without its class arms: what is left once each class
    /// answers for itself (`Guard::Is`).
    Unblessed,
    /// The value as a slot it is laid in holds it: storing proves the key, so
    /// a value that may be missing is stored as undef (`Value::stored`).
    Stored,
    /// The value where it is there: `Stored` with no undef for the absence.
    Present,
    Slot(u32),
    /// The values a list assignment is given from this one on
    /// (`my ($a, @rest) = …`).
    Tail(u32),
    /// `ProjectionStep::Admits`: the arms a use as a reference leaves
    /// standing (`InferredType::admitted`).
    Admits(Needs),
    /// `ProjectionStep::Admits(Use::Failed)`: every arm but those this
    /// test always passes.
    Refuses(NeedTest),
    /// `ProjectionStep::Admits(Use::Number)`: each arm as the number it may
    /// read as.
    Numbers { plain: bool },
    /// `ProjectionStep::Admits(Use::Reference)`: every arm but those that are
    /// no reference.
    Referring,
    /// `ProjectionStep::Admits(Use::Kind)`: the arms a test of the value's
    /// kind leaves where it held, or where it failed.
    Kind(KindTest),
    /// `ProjectionStep::Admits(Use::Scalar)`: the base, its untyped part
    /// named by what the context makes of it (`"String"`, `"Numeric"`,
    /// `"Regexp"`): `InferredType::used`.
    Scalar(Box<str>),
    /// A reference taken to the base (`\@a`, `\%h` when `true`): the
    /// engine's `InferredType::referenced`.
    Reference { hash: bool, made: Maker },
    /// `ProjectionStep::Constructed`: per arm, a new object of the class
    /// it names (`InferredType::new_object`); an arm naming none, the top.
    Constructed,
    /// `ProjectionStep::Invocant`, and what a call reads its receiver as:
    /// what a method called on the base runs on: a string naming classes is
    /// each class it names (`InferredType::into_invocant`), any other value
    /// itself. A call's guards read its receiver through this, so its cases
    /// are told apart by class however the receiver spells them.
    Invocant,
    /// `ProjectionStep::RefTag`, held whole: the string `ref` makes of the
    /// base (`InferredType::ref_tag`).
    RefTag(super::ty::Opaque),
    /// `ProjectionStep::List`: a list op over the base
    /// (`InferredType::list_op`); for `map` the base is `[list, pass]`.
    List(ListOp),
    /// `ProjectionStep::Lookup`: what a container holds at a key that is a
    /// value too; the base is the pair of them.
    Lookup(LookupBy),
    /// `ProjectionStep::Entries`: the list, of this form, that the entries
    /// the base holds one per slot give, each as its syntax says
    /// (`InferredType::listed`).
    Entries(u8, Box<[EntryGives]>),
    /// `ProjectionStep::Every`: the list, each of its values one that passed.
    Every(EveryPassed),
    /// `ProjectionStep::Named`: the base, or where it is a string the
    /// container it names, which nothing types.
    Named,
    /// `ProjectionStep::Compared`: the base where a test of its text let
    /// these through ([`Core::compared`]).
    Compared(super::value::join::Texts),
    /// What an object holds, as a read of a part of it meets it: any method
    /// of the class may have added to it, so a hash has keys it does not name
    /// and a list may go on.
    Kept,
    /// The base's objects whose class is asked what this read gives: each
    /// that says nothing of its inside, and each whose inside is not sure of
    /// the part. Its class alone, for a case's guard.
    Untold(Box<PStep>),
    /// The object `Untold` leaves where the base, the part one holds, may be
    /// anything or missing; else nothing.
    Unsure(On<String>),
    Other(String),
}

impl PStep {
    /// Whether what this read answers is there, whatever its base: undef may
    /// stand in it, absence never.
    fn leaves_no_absence(&self) -> bool {
        matches!(self, PStep::Stored | PStep::Present | PStep::Defined)
    }

    /// Whether the answer is the base itself, some of its arms or marks
    /// left out: a value read through it is the same container. The one
    /// list of such steps, for the graph (`held_in`) and the terms
    /// (`keeps_container`).
    pub(super) fn keeps_its_base(&self) -> bool {
        match self {
            PStep::Defined | PStep::Unblessed | PStep::Stored | PStep::Present | PStep::Admits(_) | PStep::Refuses(_) | PStep::Numbers { .. } | PStep::Referring | PStep::Kind(_) | PStep::Scalar(_) | PStep::Compared(_) | PStep::Named => true,
            PStep::HashKey(_) | PStep::ArrayIndex(_) | PStep::Element | PStep::ListElement { .. } | PStep::Values | PStep::Deref(_) | PStep::Slot(_) | PStep::Tail(_) => false,
            PStep::Reference { .. } | PStep::Constructed | PStep::Invocant | PStep::RefTag(_) | PStep::List(_) | PStep::Lookup(_) | PStep::Entries(..) | PStep::Every(_) | PStep::Kept | PStep::Untold(_) | PStep::Unsure(_) | PStep::Other(_) => false,
        }
    }
}

/// `witnesses::Passed`, as the solver reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EveryPassed {
    pub defined: bool,
    pub refers: bool,
    pub admits: Option<Needs>,
    pub refuses: Option<NeedTest>,
    pub number: bool,
}

/// A use of a slot that a right side put off can wait out, noted on it and
/// applied once it is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LazyUse {
    /// Someone who may write to what the slot holds was handed it.
    Escape,
    /// It was used as a reference: the values the use dies on are gone.
    Admits(Needs),
}

/// `UseNeeds`, as the lab spells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Needs {
    /// `"HashRef"`, `"ArrayRef"` or the code reference's atom
    pub rep: NeedRep,
    pub strings: bool,
    pub undef: NeedUndef,
    pub objects: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NeedRep {
    Hash,
    Array,
    Code,
}

/// `RefTest`, as the solver reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NeedTest {
    pub hash: bool,
    pub array: bool,
    pub code: bool,
    pub every: bool,
}

impl NeedTest {
    /// `RefTest::ANY`.
    const ANY: NeedTest = NeedTest { hash: true, array: true, code: true, every: false };
}

bitflags::bitflags! {
    /// The kinds of value a test may tell apart (`is_string($x)`). Null is
    /// none of them.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub struct Kinds: u8 {
        const STRING = 1;
        const NUMBER = 1 << 1;
        const BOOL = 1 << 2;
        const ARRAY = 1 << 3;
        const OBJECT = 1 << 4;
    }
}

impl serde::Serialize for Kinds {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.bits().serialize(s)
    }
}

impl<'de> serde::Deserialize<'de> for Kinds {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        u8::deserialize(d).map(Kinds::from_bits_truncate)
    }
}

impl Kinds {
    /// The kind a document's word names.
    pub fn named(word: &str) -> Option<Kinds> {
        Some(match word {
            "string" => Kinds::STRING,
            "number" => Kinds::NUMBER,
            "bool" => Kinds::BOOL,
            "array" => Kinds::ARRAY,
            "object" => Kinds::OBJECT,
            _ => return None,
        })
    }
}

/// A test of a value's kind, and how it came out. It fails on null.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct KindTest {
    /// Every value it holds of is one of these.
    pub passes: Kinds,
    /// It holds of every value that is one of these: `is_int` holds of some
    /// numbers, `is_string` of all strings.
    pub surely: Kinds,
    pub held: bool,
}

impl KindTest {
    /// Whether a value of one of `kinds` may have come out this way.
    pub fn stands(self, kinds: Kinds) -> bool {
        match self.held {
            true => kinds.intersects(self.passes),
            false => !self.surely.contains(kinds),
        }
    }

    /// Whether null may have come out this way.
    pub fn stands_of_null(self) -> bool {
        !self.held
    }

    /// [`Self::stands`], of a value that may be of a kind nothing names where
    /// it may be of every one of them.
    pub fn may_stand(self, kinds: Kinds) -> bool {
        kinds.is_all() || self.stands(kinds)
    }

    /// The test that holds where either does, of two that do.
    pub fn or(self, other: KindTest) -> Option<KindTest> {
        (self.held && other.held).then_some(KindTest { passes: self.passes | other.passes, surely: self.surely | other.surely, held: true })
    }

    /// The test that holds of every value but null, coming out as `held`.
    pub fn set(held: bool) -> KindTest {
        KindTest { passes: Kinds::all(), surely: Kinds::all(), held }
    }

    /// The type that says all a value of the one kind the test holds of is,
    /// for a value nothing types.
    pub fn bare(self) -> Option<&'static str> {
        match self.passes {
            _ if !self.held => None,
            Kinds::STRING => Some("String"),
            Kinds::NUMBER => Some("Numeric"),
            Kinds::BOOL => Some("Bool"),
            Kinds::ARRAY => Some("HashRef"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NeedUndef {
    Vivifies,
    Stays,
    Fails,
}

/// `WriteKey`, plus what an `extend` term says around its hops, and the
/// closure forms Arden's rule makes of a write that changes a list's length.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Hop {
    Hash(String),
    /// Each of these keys, a write of its own (`one_write_each`).
    Keys(std::sync::Arc<[String]>),
    Index(i64),
    AnyKey,
    AnyIndex,
    /// Handed whole to code out of sight, which may write any part of it and
    /// may bless it.
    Unknown,
    /// As `Unknown`, by code that may write any part of it but has no hold
    /// on the container itself, so what it is stays known.
    Opened,
    Append,
    Prepend,
    Shift,
    Pop,
    /// `WriteKey::Insert`: the positions before the number held stay.
    Insert(u32),
    /// The values of the list written added at the end (last on the path).
    Extend,
    /// The keys of the value written land on the map: a named key over the
    /// one there, an unnamed one on any (last on the path).
    Merge,
    Clear,
    /// The same values in another order (last on the path).
    Reorder,
    /// A key a computed subscript names where nothing says which kind of
    /// container it writes: `AnyKey` on a map, `AnyIndex` on a list.
    AnyEntry,
    /// A key given a value only where it has none (last on the path).
    Default(String),
    /// A step no engine write has (a test's): it may change anything below.
    Other(String),
    /// `WriteKey::Admits`: the place becomes what a use of it admits (last
    /// on the path)
    Admits(Needs),
    /// `WriteKey::Remove`: the place leaves its container (last on the path)
    Remove,
    /// `replaces: true` (an assignment, undef): last on the path
    Replaces,
    /// The place is an array or hash itself (`@a`, `%h`), so what a write
    /// makes where nothing stands is its values, not a reference to them:
    /// last on the path.
    ByValue,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Guard {
    /// The value has this entry as an arm: a call dispatched on it.
    Is(ObjectOf),
    /// The value may be an object of the class, however its arm is spelled:
    /// the class's own arm, or an atom that is one of its objects (an
    /// invocant). Whose member a write lands in, so an arm that may be of a
    /// child asks for no more: a child reads the member it inherits.
    Object(String),
    /// As `Is`, for the opaque arm spelled so (an invocant, a parametric
    /// type, a branded value, a string `ref` gave), or an arm that took it
    /// in: which came first says nothing of what the call may run.
    Atom(String),
    /// The value may be one nothing types (open, or the top): a call on it
    /// may run any method.
    Open,
    /// A call on the value may run a method of a class nothing here names,
    /// one rule with the engine (`Value::dispatches_open`): an open value,
    /// and any arm that does not say its class.
    Uncased,
    /// The value may be a list of a length these let through, one rule with
    /// the engine (`Value::may_have_length`).
    Length(super::value::join::Lengths),
    /// The value, read as a string, may be a text these let through, one rule
    /// with the engine (`Value::may_be_text`).
    Text(super::value::join::Texts),
    /// The value may have come out of a test of its kind this way, one rule
    /// with the engine (`Value::may_come_out`).
    Kind(KindTest),
    /// The value is, or holds at any depth, an invocant of the class
    /// (`Value::names_invocant_of`). Read off the cells it reaches
    /// (`Core::holds_invocant`), never off its arms alone.
    Holds(String),
}

/// Which arm of a value a position is in. A value holds at most one arm of
/// each class (two hashes of a form merge, two exact lists of a form and
/// length merge, an open list takes in every list of its form), so a class
/// names one arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ArmClass {
    Hash(u8),
    SeqExact(u8, u32),
    SeqOpen(u8),
}

/// One step down from a value to a slot of one of its arms: what a write
/// below its base is named by, never the id of the slot it found there.
/// A key is named by the key even while the hash's rest holds it: once the
/// key is listed, the join has put the rest's old value into its slot, so
/// the cell's old content only grows (named by the rest, it would go on
/// reading the rest, which then holds every other key).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Pos {
    Key(ArmClass, String),
    Slot(ArmClass, u32),
    /// the clamp: an index or exact length past `lclamp`, or a key outside
    /// the file's keys; every such slot under one parent shares one cell
    Far,
}

/// A write below its base: the static extend cell `e` and the positions
/// from e's base down to the slot written. A function of the program, so a
/// round names the same cells as the round before.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Site {
    pub e: N,
    pub pi: Vec<Pos>,
}

/// The arm class a position names: exact lists of `lclamp` slots or more
/// share one class (their lengths are unbounded; the names must not be).
fn pos_class(c: ArmClass, lclamp: usize) -> ArmClass {
    match c {
        ArmClass::SeqExact(f, n) if n as usize >= lclamp => ArmClass::SeqExact(f, lclamp as u32),
        c => c,
    }
}

/// What one entry of a list written out gives (`Core::entries`).
struct Entry {
    /// The join of the lists its known part may be. `None`: nothing is
    /// known of it.
    known: Option<Listed>,
    /// The one value a call nothing types whole is guessed to give.
    guess: Option<Slot>,
}

/// Where a write lands in an arm, before it is a `Pos`.
enum In<'a> {
    Key(&'a str),
    Index(usize),
    /// Under no key by name: what a map's rest holds.
    Rest,
}

#[derive(Clone, Debug)]
enum Op {
    /// A value fixed when the cell was made (a TYPE, an atom, a vivified
    /// container); it lives in the value table like any other.
    Const,
    /// A μ placeholder while an SCC's equations are built; aliased to its
    /// unknown's head before the SCC's first round.
    Hole,
    Alias(N),
    /// A literal: its arm once every slot it is strict in has a value, else
    /// bottom. Structure stays lazy: the slots still name cells.
    Ctor(Arm),
    Join(Vec<N>),
    /// Members several joins share, held once: a member of joins alone, so
    /// nothing else of the program reads it. Its value is not cut (`form`),
    /// and is brought up to date with its members' before anything reads it
    /// (`Store::bring_parts_current`): a join over it answers, round for
    /// round, what it would with every member spelled out (Lean:
    /// Solver/PartCells.lean, `round_same`, `lag_wrong`).
    Part(Vec<N>),
    /// An unknown of a store that stays open (`Store::stay_open`): the join
    /// of what it was given so far. It may be given more, so nothing finds
    /// it by its members and no join spells them out in its place.
    Grows(Vec<N>),
    Read(N, Step),
    Extend(N, Vec<Step>, N),
    When(N, Guard, N),
    /// The first, each invocant of the class it holds replaced by the last
    /// (`Core::settled`).
    Settled(N, Name, N),
    /// e's write, laid on the old value at the site's position of e's base
    Below(Site),
}

impl Op {
    /// The cells this equation reads by name (a `Below` reads its site's).
    fn operands(&self, sites: &Sites) -> Vec<N> {
        match self {
            Op::Const | Op::Hole => vec![],
            Op::Alias(m) => vec![*m],
            Op::Ctor(a) => a.slots().iter().map(|s| s.n).collect(),
            Op::Join(set) | Op::Part(set) | Op::Grows(set) => set.clone(),
            Op::Read(b, _) => vec![*b],
            Op::Extend(b, _, v) | Op::When(b, _, v) | Op::Settled(b, _, v) => vec![*b, *v],
            Op::Below(site) => {
                let (b, _, v) = &sites[&site.e];
                vec![*b, *v]
            }
        }
    }
}

/// A step that gives of a join what it gives of each member, joined.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum MemberStep {
    Read(Step),
    /// An escape (`Core::opening`).
    Opened,
    /// The object in the place of each invocant of the class
    /// (`Core::settled`).
    Settled(Name, N),
}

/// Counters every run reports; `resist` lists what was not eliminated.
#[derive(Default, Debug, Clone)]
pub struct Stats {
    pub project_unmodelled: u64,
    /// Cell evaluations over every round.
    pub evals: u64,
    pub widened_seqs: u64,
    /// Answers whose printing passed the writer's node budget (printed `…` past it).
    pub print_cut: u64,
    /// Which roots (by position) passed it: an oracle must not judge a cut
    /// answer, whose cut slots print as anything.
    pub cut_roots: Vec<usize>,
    /// Arms or keys the final emptiness check dropped. Literals and writes
    /// are strict, so this stays 0; a count is a strictness hole.
    pub empty_pruned: u64,
    /// With `SolveConfig::check_mono`: evaluations whose value is not above the same
    /// cell's evaluation a round before by meaning (`le`). Monotone
    /// equations keep it 0.
    pub mono_violations: u64,
    /// With `SolveConfig::check_mono`: the same by `==` (it also counts a slot a write
    /// below names by a moved position, which `le` sees through).
    pub mono_syntactic: u64,
    /// With `check_mono` (always in debug builds): slots a committed value
    /// needs inhabited (`Arm::strict_slots`) that name a cell whose value is
    /// bottom (I1 says there are none).
    pub i1_violations: u64,
    pub widened_top: u64,
    /// The asker's query budget ran out (`Store::spent`).
    pub spent: bool,
    /// Rounds over every settle, each settle's stable round included.
    pub rounds: u64,
    /// Cells settled that the system no longer reached at the end of their
    /// settle (a position a merged arm dropped, a lagging pairwise join).
    pub cells_dead: u64,
    /// The largest rank a commit reached below top (`rank`'s last part),
    /// and the largest share of its settle's bound `rank_bound` any reached.
    pub rank_max: u64,
    pub rank_share: f64,
    /// Positions the clamp folded into `Far` (each use counted).
    pub pos_clamped: u64,
    /// Lookups by arm class that met two arms of one class (0: the class names one arm).
    pub arm_class_dup: u64,

    pub resist: Vec<String>,
}

/// Everything but the values: the cells' equations and the tables that name
/// the cells an evaluation makes. An evaluation takes the last round's
/// values as `&[Val]`, so it cannot write them or see the round's own.
pub struct Core {
    ops: Vec<Op>,
    /// The asker's query budget ran out (`Core::charge`): nothing settled
    /// since is a fixed point.
    spent: bool,
    /// Values of the cells made since the store last committed: a constant's
    /// own, bottom for every other (its value in the round that made it).
    fresh: Vec<Val>,
    /// Cells whose value is final: constants, and every cell of a settled SCC.
    frozen: Vec<bool>,
    /// Evaluations per cell, over every round.
    cell_evals: Vec<u32>,
    /// The cells the evaluation under way has read (`cur`), when logged.
    read_log: Option<Vec<N>>,
    /// The cells it read one key of (`cur_key`), by that key.
    key_log: Option<Vec<(N, String)>>,
    /// The members of each join cell, which a join that takes the cell in
    /// takes instead of it: a join is a set of these whichever order its
    /// inputs came in.
    join_base: HashMap<N, Vec<N>>,
    join_memo: HashMap<Vec<N>, N>,
    /// The parts (`Op::Part`) by their members.
    part_memo: HashMap<Vec<N>, N>,
    /// The parts each cell is a member of: what must hear of its change
    /// before anything reads them (`Store::bring_parts_current`).
    part_holders: HashMap<N, Vec<N>>,
    /// What a part became member by member (`part_by_member`), by the step.
    part_steps: HashMap<(N, MemberStep), N>,
    /// `join2`'s answers by their two inputs: the rounds join the same
    /// two slots again on every evaluation. Cleared with `join_memo`'s
    /// dead entries (`seal`).
    join2_memo: HashMap<(N, N), N>,
    /// What each join came to once an escape ended on it (`escaped`): the
    /// calls handed a hash's values each open every slot it holds, and most
    /// find it opened. Cleared as `join2_memo` is.
    escaped_memo: HashMap<N, N>,
    /// The slots on the way of the join of many under way (`joining`).
    passing: Option<Passing>,
    /// The keys the store's values hold, each list of them once, and what
    /// those of two hashes came to where they met (`keys_met`). As long as
    /// the store: what one settle makes the next one reads and meets again.
    keys_met: KeptLists<(Name, Slot)>,
    read_memo: HashMap<(N, Step), N>,
    /// Per write cell and value: whether the value is the write's own
    /// result (`holds_itself_at`).
    holds_itself: HashMap<(N, N, Hold), bool>,
    /// Whether the evaluation under way was told that a value does not hold
    /// its cell itself, and, of a store that stays open, the cells whose last
    /// one was: what they read may come to hold them yet.
    said_no: bool,
    not_held: HashSet<N>,
    stays_open: bool,
    /// The cycle of holding each cell is on (`holding_cycle`), for every
    /// cell read from one whose holdings are all built.
    holding_cycles: HashMap<N, u32>,
    ext_memo: HashMap<(N, Vec<Step>, N), N>,
    when_memo: HashMap<(N, Guard, N), N>,
    settled_memo: HashMap<(N, Name, N), N>,
    /// By the class, which cells may hold an invocant of it, as far as the
    /// cells were made when it was last asked (`may_hold_invocant`).
    invocant_in: HashMap<Name, Vec<bool>>,
    atom_memo: HashMap<String, N>,
    /// Each opaque atom's value, by its spelling (`ty::Opaque`).
    opaque: HashMap<Name, Option<super::ty::OpaqueValue>>,
    /// The opaque atoms that are right sides nobody has typed yet.
    lazy: HashSet<Name>,
    /// Per write cell, the right sides nobody has typed that its write
    /// looked into (`write_val`): what the write needs typed to be exact.
    lazy_written: HashMap<N, BTreeSet<Name>>,
    /// Every right side nobody has typed that an evaluation looked into
    /// (`lazy_opened`): its answer took them for anything.
    lazy_seen: BTreeSet<Name>,
    /// Every constant by its value (`done_keyed`).
    const_memo: HashMap<Val, N>,
    /// Each recursive group's holes by its defs and the binders around it:
    /// one group is one set of cells however often a type spells it, so
    /// joins over its copies are joins over the same cells.
    #[cfg(test)]
    rec_memo: HashMap<(Vec<super::ty::Ty>, Vec<N>), Vec<N>>,
    object_memo: HashMap<ObjectOf, N>,
    /// Every class an object holding something is of: with none, an arm going
    /// in meets no object of its own class (`with_its_twin`).
    ons: HashSet<On>,
    /// What the join asks of each atom in `opaque`, answered once
    /// (`keep_opaque`).
    opaque_facts: HashMap<Name, OpaqueFacts>,
    /// The atoms that stand for a value still to come
    /// (`EngineRules::is_placeholder`): no width counts them.
    placeholders: HashSet<Name>,
    /// Every static write by its cell: what a `Below` of it lays.
    sites: Sites,
    below_memo: HashMap<Site, N>,
    /// The containers a write makes below nothing (`vivify`), by site.
    viv_memo: HashMap<(N, Vec<Hop>, Option<N>, bool), N>,
    /// Inside a settle: every cell made now must be named by a site key
    /// (a memo over cells and the program's names), never minted per
    /// evaluation, or the rounds see a new id for an equal value each time
    /// and never stop (`done` checks it).
    settling: bool,
    /// The program's keys and the longest list or index it names: positions
    /// outside them are `Far`, so the positions are a finite set.
    keys: HashSet<String>,
    l0: usize,
    pub stats: Stats,
    /// Where asked (`ValueStore::join_traced`): each widening a round made,
    /// as its arms stood before.
    pub widen_log: Option<Vec<Widened>>,
    pub bottom: N,
    pub never: N,
    pub top: N,
    /// the value of an `extend` whose RHS the engine had no type for (`vtype: None`)
    pub novalue: N,
    pub(crate) cfg: SolveConfig,
    /// Bytes the store's cells hold, as charged (`Core::charge`).
    pub held: u64,
    pub unknown: N,
    pub hope: N,
    /// The key of a map a list is (`rest_takes`): here from the start, as
    /// the other marks are, since a join asks whether a rest is under it and
    /// may be the first to meet a list.
    numeric: N,
    pub undef: N,
}

/// The cells (`Core`) and their values. Only the store's own rounds write
/// `vals`; everything that makes cells goes through `Core` (by `Deref`).
pub struct Store {
    core: Core,
    vals: Vec<Val>,
    /// every cell below this one is final
    settled: usize,
    /// The settle under way: the largest rank below top committed, and the
    /// longest list layout committed.
    seen: (u64, u64),
    /// `SolveConfig::chaos`: settle by the detector's schedule instead.
    chaos: Option<super::solve::Rng>,
    /// The table `reached` marks, kept between walks.
    marks: Reach,
    /// The one settle of a store that stays open (`Store::stay_open`).
    open: Option<Run>,
}

/// The cells of a settle and what its rounds know of them.
struct Run {
    /// The cells it began with: what they reach is the system.
    roots: Vec<N>,
    cells: Vec<N>,
    rd: Readers,
    /// The cells a change made due while nothing reached them.
    due: HashSet<N>,
    /// Every cell below this one is among `cells`, or never changes.
    known: usize,
    /// What unknowns were given since the last settle, each with the unknown.
    gained: Vec<(N, N)>,
}

impl Run {
    fn of(core: &Core, cells: Vec<N>) -> Run {
        Run { rd: Readers::of(core, &cells), roots: cells.clone(), cells, due: HashSet::default(), known: core.ops.len(), gained: vec![] }
    }
}

/// The cells one walk of `Store::reached` met.
#[derive(Default)]
struct Reach {
    at: Vec<u32>,
    walk: u32,
    /// The names the walk followed.
    cost: u64,
}

impl Reach {
    fn has(&self, c: N) -> bool {
        self.at[c as usize] == self.walk
    }
}

impl std::ops::Deref for Store {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl std::ops::DerefMut for Store {
    fn deref_mut(&mut self) -> &mut Core {
        &mut self.core
    }
}

pub const UNION_WIDTH_CAP: usize = 4;

/// The most members a join of the program holds itself: more are one
/// `Op::Part` (`Core::seal`).
const MOST_SPELLED: usize = 4;

/// How many objects one member of a slot is settled on, one inside the other
/// (`Core::stands_settled`).
const MOST_SETTLED: usize = 4;

/// How a solve runs. `Default` is the production solve; every other setting
/// exists for tests and checks that compare a solve with a variant of itself
/// (a schedule, a full-rounds run, an unwidened iterate), never for tuning.
#[derive(Clone, Debug)]
pub struct SolveConfig {
    /// Kinds past which a value is top (L3, L8); a check of leastness lifts
    /// it to see the unwidened iterate.
    pub width_cap: usize,
    /// Settle by a shuffled one-cell-at-a-time schedule seeded here (the
    /// order check: the answer must not change).
    pub chaos: Option<u64>,
    /// Compare each cell's evaluation with its last (`Stats::mono_violations`).
    pub check_mono: bool,
    /// Nodes an answer prints before its slots print as the top they stand
    /// under (`Stats::cut_roots`).
    pub print_budget: usize,
    /// The language's own lattice rules, Perl's by default.
    pub rules: LangRules,
    /// The engine's rules for the values it hands over whole.
    pub engine: &'static dyn EngineRules,
    /// Whether the store charges the asker's query for the work it does
    /// (`Core::charge`). A store that outlives one query (`ValueStore`)
    /// charges by what it was asked instead: the cells it makes depend on
    /// what earlier queries left in it.
    pub metered: bool,
}

impl std::fmt::Debug for dyn EngineRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EngineRules")
    }
}

/// The language's lattice rules the solver reads (`Subsumption`): every
/// solve and every closed write carries the asker's, so one language's
/// write never lands by another's rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LangRules {
    /// `Bool` folds into `Numeric` (`Subsumption::BoolIntoNumeric`).
    pub bool_into_numeric: bool,
    /// A list is a map keyed by position (`Subsumption::ListIntoMap`): a
    /// key write on a list names a position or makes it a map, and a list
    /// write on a map lands on some key.
    pub list_into_map: bool,
    /// A string's letters are read by position
    /// (`Subsumption::StringIntoLetters`).
    pub string_into_letters: bool,
}

impl LangRules {
    /// The rules an order holds (`TypeOrder::holds`).
    pub fn of(order: &dyn super::order::TypeOrder) -> LangRules {
        use super::order::Subsumption;
        LangRules {
            bool_into_numeric: order.holds(Subsumption::BoolIntoNumeric),
            list_into_map: order.holds(Subsumption::ListIntoMap),
            string_into_letters: order.holds(Subsumption::StringIntoLetters),
        }
    }

    pub const PERL: LangRules = LangRules { bool_into_numeric: true, list_into_map: false, string_into_letters: false };

    /// The rules as the system document spells them (`ir::run_in` reads
    /// them back), so a memo keyed by the document keys by the rules too.
    pub fn to_json(self) -> serde_json::Value {
        serde_json::json!({ "bool_into_numeric": self.bool_into_numeric, "list_into_map": self.list_into_map, "string_into_letters": self.string_into_letters })
    }

    /// The rules a document names; one that names none is Perl's.
    pub fn from_json(v: Option<&serde_json::Value>) -> LangRules {
        let flag = |k: &str, d: bool| v.and_then(|v| v.get(k)).and_then(|b| b.as_bool()).unwrap_or(d);
        LangRules { bool_into_numeric: flag("bool_into_numeric", true), list_into_map: flag("list_into_map", false), string_into_letters: flag("string_into_letters", false) }
    }
}

/// The most classes a value holds, those another of them covers too, and the
/// most strings known by what they say: a table of class names gives as many
/// classes as a table of their objects.
pub const OBJECT_CAP: usize = 16;

impl SolveConfig {
    /// The most objects a value holds, and the most such strings: none for a join another takes as its
    /// own part, whose width is unbounded too.
    pub fn object_cap(&self) -> usize {
        match self.width_cap {
            usize::MAX => usize::MAX,
            _ => OBJECT_CAP,
        }
    }

    /// The production solve, under the engine's rules `engine`: a solve
    /// always names whose values it holds, so none runs by another's rules.
    pub fn new(engine: &'static dyn EngineRules) -> SolveConfig {
        SolveConfig {
            width_cap: UNION_WIDTH_CAP,
            chaos: None,
            check_mono: false,
            print_budget: PRINT_BUDGET,
            rules: LangRules::PERL,
            engine,
            metered: true,
        }
    }
}

/// What one arm of a union counts as, where a cut counts its kinds.
pub enum CountsAs {
    /// A list of the form: the lists of one merge past the cap.
    List(u8),
    /// A string that says what it is.
    Tag,
    Object,
    Itself,
    /// It stands for a value still to come, or left out of the question.
    Nothing,
}

/// The kinds `arms` are of. Each list form counts once, and so do the strings
/// that say what they are and the objects, whichever their classes
/// (`SolveConfig::object_cap` bounds each of the two); every other arm counts
/// itself. Past `width_cap` kinds a value is Top.
pub fn kinds(arms: impl Iterator<Item = CountsAs>) -> usize {
    let (mut lists, mut tags, mut objects, mut others) = ([false; 2], false, false, 0);
    for a in arms {
        match a {
            CountsAs::List(form) => lists[usize::from(form)] = true,
            CountsAs::Tag => tags = true,
            CountsAs::Object => objects = true,
            CountsAs::Itself => others += 1,
            CountsAs::Nothing => {}
        }
    }
    lists.iter().chain([&tags, &objects]).filter(|met| **met).count() + others
}

impl Core {
    fn kinds_of(&self, arms: &[Arm]) -> usize {
        kinds(arms.iter().map(|a| match a {
            Arm::Seq { form, .. } => CountsAs::List(*form),
            a if self.is_tag(a) => CountsAs::Tag,
            a if !self.objects_of(a).is_empty() => CountsAs::Object,
            Arm::Atom(x) if self.placeholders.contains(x) => CountsAs::Nothing,
            _ => CountsAs::Itself,
        }))
    }
}

impl Store {
    /// What a read back may print (`SolveConfig::print_budget`), of a store
    /// brought more since it was made.
    pub fn print_within(&mut self, budget: usize) {
        self.core.cfg.print_budget = budget;
    }

    /// Whether the asker's query budget ran out: the rounds stopped short
    /// of the fixed point, so no value in the store is an answer.
    pub fn spent(&self) -> bool {
        self.core.spent
    }

    pub fn with_config(cfg: SolveConfig) -> Store {
        let chaos = cfg.chaos.map(|seed| super::solve::Rng(0x9E3779B97F4A7C15 ^ seed.wrapping_mul(0x2545F4914F6CDD1D) | 1));
        let core = Core::new(cfg);
        Store { core, vals: vec![], settled: 0, seen: (0, 0), chaos, marks: Reach::default(), open: None }
    }

    /// A closed hash handed in from outside, by the literal's own rule: a
    /// value can spell a part that never has a value, and the hash needing
    /// it is as empty handed in as built here.
    pub fn closed_hash(&mut self, form: u8, keys: Keys, rest: Option<(Slot, Slot)>, made: bool) -> N {
        let keys = self.core.keys_met.one_of(&keys);
        // a list every key of which has a value is asked of once, not again by
        // each hash made of it
        let mut unvalued = false;
        let mut kept = std::mem::take(&mut self.core.keys_met);
        let has_value = |(_, s): &(Name, Slot)| self.core.frozen[self.core.resolve(s.n) as usize] && self.core.closed_part(&self.vals, s.n) == Part::Value;
        kept.each_untold(&keys, Told::Valued, &has_value, &mut HashSet::default(), &mut |_| unvalued = true);
        self.core.keys_met = kept;
        let valued = !unvalued;
        let (asked, valued) = match valued {
            true => (Keys::default(), Some(keys)),
            false => (keys, None),
        };
        self.closed_ctor(Arm::Hash { form, keys: asked, rest, made }, valued)
    }

    /// `closed_hash`, for a list.
    pub fn closed_seq(&mut self, form: u8, slots: Vec<Slot>, rest: u32, made: bool) -> N {
        self.closed_ctor(Arm::seq(form, slots, rest, made), None)
    }

    /// One list of their form that holds each of `lists`, final cells that
    /// are each one list, where their join keeps lists of several lengths
    /// side by side.
    pub fn one_list(&mut self, lists: &[N]) -> N {
        let (mut form, mut all_made) = (0, true);
        let mut seqs = Vec::with_capacity(lists.len());
        for &n in lists {
            for a in self.core.get(&self.vals, n).arms.iter() {
                if let Arm::Seq { form: f, slots, rest, made, .. } = a {
                    form = *f;
                    all_made &= made;
                    seqs.push((slots.clone(), *rest));
                }
            }
        }
        match seqs.is_empty() {
            true => self.core.bottom,
            false => {
                let one = self.core.merge_seqs(form, &seqs, all_made);
                self.closed_ctor(one, None)
            }
        }
    }

    /// `arm`, with `valued` the keys of a hash that needs none of them asked
    /// of.
    fn closed_ctor(&mut self, arm: Arm, valued: Option<Keys>) -> N {
        let mut v = Core::built(arm, |n| self.core.closed_part(&self.vals, n));
        if let Some(all) = valued {
            v.arms = v.arms.renamed(|a| match a {
                Arm::Hash { form, rest, made, .. } => Arm::Hash { form: *form, keys: all.clone(), rest: *rest, made: *made },
                a => a.clone(),
            });
        }
        match v.is_bottom() {
            true => self.core.bottom,
            false => self.core.done(v),
        }
    }

    /// A closed value that may be missing: absence alone where the value is
    /// one that never comes, so the slot reads as one a write proved absent.
    pub fn closed_hoped(&mut self, n: N) -> N {
        let r = self.core.resolve(n);
        match self.core.frozen[r as usize] && self.core.get(&self.vals, r).is_bottom() {
            true => self.core.hope,
            false => self.core.with_hope(r),
        }
    }

    /// The values of the cells made since the last commit join the table.
    fn flush(&mut self) {
        let f = std::mem::take(&mut self.core.fresh);
        self.vals.extend(f);
    }

    /// A cell whose value a round computes: not final, and not a constant,
    /// an alias or a hole.
    fn live(&self, c: N) -> bool {
        !self.core.frozen[c as usize] && !matches!(self.core.ops[c as usize], Op::Const | Op::Hole | Op::Alias(_))
    }

    /// Settles every cell not yet final; the rounds taken (0: nothing to settle).
    pub fn settle(&mut self) -> u64 {
        if self.open.is_some() {
            return self.settle_open();
        }
        let cells: Vec<N> = (self.settled as N..self.core.ops.len() as N).filter(|&c| self.live(c)).collect();
        let r = self.rounds(cells);
        self.settled = self.core.ops.len();
        r
    }

    /// Keeps the store open: its unknowns are cells that can be given more
    /// (`unknown_that_grows`, `gives`) after they were read, and each settle
    /// goes on from the values of the last. What the unknowns were given only
    /// grows, so the values are the ones a store given all of it at once
    /// settles to (Lean: Solver/Grown.lean, `grown_exact`,
    /// `batches_any_order`). No cell is final, as what it reads may be given
    /// more yet (`frozen_wrong`).
    pub fn stay_open(&mut self) {
        assert!(self.vals.is_empty(), "a store that settled cells for good can't stay open");
        self.core.stays_open = true;
        self.open = Some(Run { known: 0, ..Run::of(&self.core, vec![]) });
        self.flush();
    }

    /// An unknown that has been given nothing yet, of a store that stays open.
    pub fn unknown_that_grows(&mut self) -> N {
        self.core.thunk(Op::Grows(vec![]))
    }

    /// Gives the unknown `x` one more value it may be.
    pub fn gives(&mut self, x: N, value: N) {
        let value = self.core.resolve(value);
        let Op::Grows(of) = &mut self.core.ops[x as usize] else { unreachable!("only an unknown that grows is given more") };
        if value != x && value != self.core.bottom && !of.contains(&value) {
            of.push(value);
            self.open.as_mut().expect("a store that stays open").gained.push((x, value));
        }
    }

    /// Settles what was made and given since the last time.
    fn settle_open(&mut self) -> u64 {
        self.flush();
        let mut run = self.open.take().expect("a store that stays open");
        let made: Vec<N> = (run.known as N..self.core.ops.len() as N).filter(|&c| self.live(c)).collect();
        run.known = self.core.ops.len();
        let gained = std::mem::take(&mut run.gained);
        if made.is_empty() && gained.is_empty() {
            self.open = Some(run);
            return 0;
        }
        let outer = std::mem::replace(&mut self.core.settling, true);
        // what holds what may have grown: a "no" said of it is asked again
        self.core.holds_itself.retain(|_, held| *held);
        self.core.holding_cycles.clear();
        let mut woken: Vec<N> = std::mem::take(&mut self.core.not_held).into_iter().collect();
        for (x, value) in gained {
            run.rd.gains(x, value);
            woken.push(x);
        }
        run.roots.extend(&made);
        run.cells.extend(&made);
        let mut turns = Turns::of(&self.core, &run.cells);
        let first = run.cells.len();
        woken.extend(self.bring_parts_current(&[], &made, &mut run.rd, &mut run.cells).readers);
        run.cells[first..].iter().for_each(|&m| turns.made(m, None));
        made.iter().filter(|&&c| !self.core.is_part(c)).for_each(|&c| turns.wake(c));
        for c in woken {
            run.due.remove(&c);
            turns.wake(c);
        }
        let (rounds, _) = self.take_turns(&mut run, turns);
        self.core.stats.rounds += rounds;
        if cfg!(any(test, debug_assertions)) && !self.core.spent {
            let reach = self.reached(&run.roots, &run.rd.deps);
            self.check_idempotent(&run.cells, false, &reach);
        }
        self.seen = (0, 0);
        run.known = self.core.ops.len();
        self.core.settling = outer;
        self.open = Some(run);
        rounds
    }

    /// The least cell `n` with `n = body(n)`, settled.
    pub fn least(&mut self, body: impl FnOnce(&mut Core, N) -> N) -> N {
        let start = self.core.ops.len() as N;
        let hole = self.core.hole();
        let to = body(&mut self.core, hole);
        self.core.fill_hole(hole, to);
        self.core.seal(start);
        self.settle_closed(start);
        self.settle();
        self.core.resolve(hole)
    }

    /// Settles the cells made from `start` on whose values do not depend on
    /// a cycle among them: they are final before the SCC's rounds begin, so
    /// whether another SCC made an equal cell already (a memo hit, or a join
    /// `seal` found) changes no round count.
    pub fn settle_closed(&mut self, start: N) -> u64 {
        let (start, n) = (start as usize, self.core.ops.len());
        // 0 unknown, 1 on the walk, 2 closed, 3 not
        let mut state = vec![0u8; n.saturating_sub(start)];
        let mut cells = vec![];
        let mut walked = 0u64;
        for root in start..n {
            if state[root - start] != 0 || !self.live(root as N) {
                continue;
            }
            let mut walk: Vec<(usize, Vec<N>, bool)> = vec![(root, self.core.ops[root].operands(&self.core.sites), true)];
            state[root - start] = 1;
            walked += 1;
            while let Some((c, ops, ok)) = walk.last_mut() {
                let (c, ok_now) = (*c, *ok);
                match ops.pop() {
                    Some(m) => {
                        let m = self.core.resolve(m) as usize;
                        if self.core.frozen[m] || m < start {
                            continue;
                        }
                        match state[m - start] {
                            0 if self.live(m as N) => {
                                state[m - start] = 1;
                                walked += 1;
                                let next = self.core.ops[m].operands(&self.core.sites);
                                walk.push((m, next, true));
                            }
                            2 => {}
                            // on the walk (a cycle), not closed, or an unfilled hole
                            _ => *ok = false,
                        }
                    }
                    None => {
                        walk.pop();
                        state[c - start] = if ok_now { 2 } else { 3 };
                        if ok_now {
                            cells.push(c as N);
                        } else if let Some(p) = walk.last_mut() {
                            p.2 = false;
                        }
                    }
                }
            }
        }
        self.core.charge(walked, 0);
        self.rounds(cells)
    }

    /// Settles `cells`, and every cell a step makes, from their values now:
    /// `S[c] := S[c] | op_c(S)`, one cell after another, each reading what
    /// the ones before it left. Ends when no cell the system reaches has read
    /// something that changed since. Every change raises the cell's rank,
    /// which is bounded, so the steps end; a change that does not is a broken
    /// join, and panics with both values.
    ///
    /// The system is `cells` and every cell their equations and values name
    /// or their last evaluation read.
    /// A join of three slots makes the join of two on the way, and which two
    /// depends on the order the join meets them: such a cell is named by no
    /// value, and its changes are no change of the system. Counting them
    /// would make the round count depend on the order of ids.
    ///
    /// A round takes the cells that wait in the order values flow (`Turns`).
    /// Only a cell that read a changed cell waits, and only one the system
    /// reaches is taken: an evaluation is a function of the values it read, so
    /// a cell none of whose reads changed gives no change, and a cell the
    /// system no longer names (a list's slot before the list grew) gives it
    /// nothing. Such a cell stays due, and is evaluated once something names
    /// it again; what is still due at the end is forgotten (`close_rounds`).
    /// Its reader sees a value below the settled one until then, which a
    /// monotone equation may (Lean: any fair schedule reaches the one least
    /// fixed point).
    fn rounds(&mut self, cells: Vec<N>) -> u64 {
        let outer = std::mem::replace(&mut self.core.settling, true);
        let r = self.settle_rounds(cells);
        self.core.settling = outer;
        r
    }

    fn settle_rounds(&mut self, cells: Vec<N>) -> u64 {
        self.flush();
        if cells.is_empty() {
            return 0;
        }
        if let Some(rng) = self.chaos.take() {
            let mut rng = rng;
            let r = self.chaotic_rounds(cells, &mut rng);
            self.chaos = Some(rng);
            return r;
        }
        let whole = self.core.cfg.check_mono;
        let turns = Turns::of(&self.core, &cells);
        let mut run = Run::of(&self.core, cells);
        self.bring_parts_current(&[], &run.roots, &mut run.rd, &mut run.cells);
        let mut turns = turns;
        run.cells[run.roots.len()..].iter().for_each(|&m| turns.made(m, None));
        run.cells.iter().filter(|&&c| !self.core.is_part(c)).for_each(|&c| turns.wake(c));
        let (rounds, walked) = self.take_turns(&mut run, turns);
        if self.core.spent {
            self.core.stats.rounds += rounds;
            return rounds;
        }
        // Where the turns ended on a walk, nothing was evaluated since: what
        // it reached is what the settled cells reach.
        let reach = match walked {
            true => std::mem::take(&mut self.marks),
            false => self.reached(&run.roots, &run.rd.deps),
        };
        if cfg!(any(test, debug_assertions)) {
            self.check_idempotent(&run.cells, whole, &reach);
        }
        self.close_rounds(&run.cells, &reach);
        self.marks = reach;
        self.core.stats.rounds += rounds;
        rounds
    }

    /// Takes the cells of `run` that wait, and those a change wakes, until
    /// none the system reaches does; the rounds taken, and whether they ended
    /// on a walk of what the system reaches (`marks`).
    fn take_turns(&mut self, run: &mut Run, mut turns: Turns) -> (u64, bool) {
        let Run { roots, cells, rd, due, .. } = run;
        let check_mono = self.core.cfg.check_mono;
        let mut last_op: HashMap<N, Val> = HashMap::default();
        // evaluation work since the last walk of what is reached, and what
        // that walk cost (a first walk costs a mark per cell at the least)
        let (mut worked, mut walk_cost) = (0u64, roots.len() as u64);
        // evaluations not above the last one by `==`, judged by meaning once
        // the cells they name hold their final values: a write below names
        // a moved slot by another cell than before (`at`), and that cell may
        // lag the old one in the rounds, never at the end
        let mut unmono: Vec<(N, Val, Val, u64)> = vec![];
        // A join cell evaluated before takes only the members that moved
        // since (its value already holds the rest): exact on meanings, as
        // Lean's Solver/Incremental.lean proves, and the I1 check at the
        // end evaluates every cell whole against the settled store.
        let incremental = !check_mono;
        let mut rounds = 1u64;
        loop {
            // The walk is paid by the evaluations since the last one, so
            // walks at most double the rounds' work: a change that wakes a
            // few cells evaluates them all, whoever names them. Once none
            // waits, a walk could only wake a cell that is due.
            let walked = worked >= walk_cost || (turns.none_waits() && !due.is_empty());
            if walked {
                let reach = self.reached(&roots[..], &rd.deps);
                (worked, walk_cost) = (0, reach.cost);
                due.extend(turns.set_aside(|c| !reach.has(c)));
                due.retain(|&c| {
                    let named = reach.has(c);
                    if named {
                        turns.wake(c);
                    }
                    !named
                });
                self.marks = reach;
            }
            let Some((c, round)) = turns.next() else {
                self.judge_mono(unmono);
                return (rounds, walked);
            };
            rounds = round;
            // A cell made here (by the evaluation, or by the join that adds
            // it to what its maker held) reads the table its maker read:
            // each is evaluated before anything commits.
            let (first, made) = (cells.len(), self.core.ops.len());
            let mut evaluated = vec![c];
            let mut parts: Vec<N> = vec![];
            let mut now: Vec<(N, Val)> = vec![];
            let (mut m, mut at) = (made, 0);
            while at < evaluated.len() && !self.core.spent {
                let c = evaluated[at];
                at += 1;
                if !self.live(c) {
                    continue;
                }
                let (op, work) = match (&self.core.ops[c as usize], incremental) {
                    (Op::Join(_) | Op::Grows(_), true) if rd.joins.met(c) => {
                        let moved = rd.joins.take(c);
                        (self.core.join_members(&self.vals, c, &moved), 1 + moved.len() as u64)
                    }
                    (Op::Join(set) | Op::Grows(set), true) => {
                        let mut members: Vec<N> = set.iter().map(|&b| self.core.resolve(b)).collect();
                        let op = self.core.join_members(&self.vals, c, &members);
                        members.sort_unstable();
                        members.dedup();
                        let work = eval_work(&members, &[]);
                        rd.note(&self.core.frozen, c, members, vec![]);
                        rd.joins.meet(c);
                        (op, work)
                    }
                    _ => {
                        let (op, read, keyed) = self.eval_logged(c);
                        let work = eval_work(&read, &keyed);
                        rd.note(&self.core.frozen, c, read, keyed);
                        (op, work)
                    }
                };
                worked += work;
                self.core.charge(work, 0);
                if check_mono {
                    if let Some(p) = last_op.get(&c) {
                        let mut j = op.clone();
                        self.core.join_cell_into(c, &mut j, p);
                        if j != op {
                            self.core.stats.mono_syntactic += 1;
                            unmono.push((c, p.clone(), op.clone(), rounds));
                        }
                    }
                    last_op.insert(c, op.clone());
                }
                let mut acc = self.core.get(&self.vals, c).clone();
                self.core.join_cell_into(c, &mut acc, &op);
                if &acc != self.core.get(&self.vals, c) {
                    now.push((c, acc));
                }
                while m < self.core.ops.len() {
                    match self.core.is_part(m as N) {
                        true => parts.push(m as N),
                        false => evaluated.push(m as N),
                    }
                    m += 1;
                }
            }
            if self.core.spent {
                return (rounds, false);
            }
            // a cell made here is the SCC's from now on
            cells.extend((made as N..m as N).filter(|&m| self.live(m)));
            self.flush();
            let moved: Vec<N> = now.iter().map(|(c, _)| *c).collect();
            let mut woken: Vec<N> = vec![];
            for (c, v) in now {
                woken.extend(self.commit(c, v, rd));
            }
            woken.extend(self.bring_parts_current(&moved, &parts, rd, cells).readers);
            cells[first..].iter().for_each(|&m| turns.made(m, Some(c)));
            for r in woken {
                due.remove(&r);
                turns.wake(r);
            }
        }
    }

    /// I1 (Lean, identity laws): one more evaluation of every cell against
    /// the settled store makes no cell and moves no value, ids included.
    /// With every cell a site this is the equality stop the rounds test.
    ///
    /// A join no root reaches (`reach`) may lag its members: the rounds end
    /// without counting it, and `close_rounds` forgets it, so nothing reads
    /// it again. Any other cell is kept for the next reader and must hold.
    fn check_idempotent(&mut self, cells: &[N], whole: bool, reach: &Reach) {
        let made = self.core.ops.len();
        for &c in cells {
            if !self.live(c) || !reach.has(c) {
                continue;
            }
            let op = self.core.eval(&self.vals, c);
            let now = self.core.get(&self.vals, c).clone();
            let mut acc = now.clone();
            self.core.join_cell_into(c, &mut acc, &op);
            assert!(acc == now, "a settled cell {c} ({:?}) moved on one more evaluation: {now:?} -> {acc:?}", self.core.ops[c as usize]);
        }
        if whole {
            assert_eq!(self.core.ops.len(), made, "one more evaluation of a settled store made cells");
        } else {
            // A join taken whole folds its members one by one, and the
            // partial slot joins the fold passes through are cells of their
            // own; rounds that join only the moved members never pass
            // through them. Such a cell is no part of any settled value.
            let held: HashSet<N> = cells.iter().filter(|c| reach.has(**c)).flat_map(|&c| self.core.get(&self.vals, c).arms.iter().flat_map(|a| a.slots()).map(|s| s.n).collect::<Vec<_>>()).collect();
            for m in made..self.core.ops.len() {
                assert!(
                    matches!(self.core.ops[m], Op::Join(_) | Op::Part(_)) && !held.contains(&(m as N)),
                    "one more evaluation of a settled store made a cell a value holds: n{m} {:?}",
                    self.core.ops[m]
                );
            }
            // Those cells are never settled (the settle that called this
            // counts them as its own): a later join of the same set must make
            // a cell of its own, not find one that holds nothing.
            self.core.forget_joins_from(made as N);
        }
    }

    /// `op_c(S)`, the cells the evaluation read whole, and the cells it
    /// read one key of.
    fn eval_logged(&mut self, c: N) -> (Val, Vec<N>, Vec<(N, String)>) {
        self.core.said_no = false;
        self.core.read_log = Some(vec![]);
        self.core.key_log = Some(vec![]);
        let op = self.core.eval(&self.vals, c);
        let mut read = self.core.read_log.take().unwrap_or_default();
        let mut keyed = self.core.key_log.take().unwrap_or_default();
        read.sort_unstable();
        read.dedup();
        keyed.sort_unstable();
        keyed.dedup();
        if self.core.stays_open {
            match self.core.said_no {
                true => self.core.not_held.insert(c),
                false => self.core.not_held.remove(&c),
            };
        }
        (op, read, keyed)
    }

    /// The parts of this settle that hold a cell of `moved`, and the parts among `made`,
    /// take what their members hold now, members first (a part is made after
    /// each it holds). A part adds no equation of its own to the rounds, it
    /// is its members read together: left to a round it would tell of them a
    /// round late, and a join that heard of others first may have been cut.
    /// A cell the join of two members makes is evaluated here, and is the
    /// SCC's from now on.
    fn bring_parts_current(&mut self, moved: &[N], made: &[N], rd: &mut Readers, cells: &mut Vec<N>) -> Moved {
        // the members to take in, `None` for all of them
        let mut due: std::collections::BTreeMap<N, Option<Vec<N>>> = Default::default();
        due.extend(made.iter().filter(|&&p| self.live(p) && self.core.is_part(p)).map(|&p| (p, None)));
        let tell = |s: &Store, rd: &Readers, due: &mut std::collections::BTreeMap<N, Option<Vec<N>>>, m: N| {
            for &p in s.core.part_holders.get(&m).into_iter().flatten().filter(|&&p| s.live(p) && rd.values(p)) {
                if let Some(some) = due.entry(p).or_insert_with(|| Some(vec![])) {
                    some.push(m);
                }
            }
        };
        moved.iter().for_each(|&m| tell(self, rd, &mut due, m));
        let mut out = Moved::default();
        while let Some((p, some)) = due.pop_first() {
            let members = some.unwrap_or_else(|| self.core.ops[p as usize].operands(&self.core.sites));
            self.core.charge(1 + members.len() as u64, 0);
            let held: Vec<Val> = members.into_iter().map(|m| self.core.cur_unlogged(&self.vals, m)).collect();
            let mut m = self.core.ops.len();
            let acc = self.core.join_all(self.vals[p as usize].clone(), &held);
            let mut born = vec![];
            while m < self.core.ops.len() {
                let c = m as N;
                if self.core.is_part(c) {
                    due.insert(c, None);
                    cells.push(c);
                } else if self.live(c) {
                    let (v, read, keyed) = self.eval_logged(c);
                    self.core.charge(eval_work(&read, &keyed), 0);
                    rd.note(&self.core.frozen, c, read, keyed);
                    cells.push(c);
                    born.push((c, v));
                }
                m += 1;
            }
            self.flush();
            for (c, v) in born {
                if v != self.vals[c as usize] {
                    out.readers.extend(self.commit(c, v, rd));
                    out.cells.push(c);
                }
            }
            if acc != self.vals[p as usize] {
                out.readers.extend(self.commit(p, acc, rd));
                out.cells.push(p);
                tell(self, rd, &mut due, p);
            }
        }
        out
    }

    /// `S[c] := v`, a change: the rank must rise, and with the I1 check on,
    /// every slot the value needs inhabited names a cell with a value.
    /// Tells every join that took `c` in, and answers who had read it: the
    /// one writer of a value in a settle, as a change no join hears of is
    /// missing from it for good (Lean: `Told.untold_wrong`).
    fn commit(&mut self, c: N, v: Val, rd: &mut Readers) -> Vec<N> {
        let old = &self.vals[c as usize];
        let (ro, rn) = (self.core.rank(old), self.core.rank(&v));
        assert!(rn > ro, "rank did not rise at n{c} ({:?}): {ro:?} -> {rn:?}\n  old {old:?}\n  new {v:?}", self.core.ops[c as usize]);
        if rn.0 == 0 {
            self.seen.0 = self.seen.0.max(rn.4);
        }
        for a in &v.arms {
            if let Arm::Seq { slots, .. } = a {
                self.seen.1 = self.seen.1.max(slots.len() as u64);
            }
        }
        let grew = v.arms.newly_held().saturating_sub(old.arms.held_alone());
        let old = std::mem::replace(&mut self.vals[c as usize], v);
        self.core.charge(0, grew as u64);
        if cfg!(debug_assertions) || self.core.cfg.check_mono {
            let v = &self.vals[c as usize];
            for a in &v.arms {
                for s in a.strict_slots() {
                    if self.core.get(&self.vals, s.n).is_bottom() {
                        self.core.stats.i1_violations += 1;
                    }
                }
            }
        }
        rd.moved(c, &old, &self.vals[c as usize], self.core.cfg.rules.list_into_map)
    }

    /// The cells of a settle are final. One nothing reaches may hold a value
    /// below what its equation gives (it lagged its reads, and nothing
    /// evaluated it, nothing
    /// counted it): it is forgotten, so the same equation asked later
    /// makes a cell of its own.
    fn close_rounds(&mut self, cells: &[N], reach: &Reach) {
        let (rank, lmax) = std::mem::take(&mut self.seen);
        let bound = rank_bound(cells.len() as u64, self.core.keys.len() as u64, lmax);
        let st = &mut self.core.stats;
        st.rank_max = st.rank_max.max(rank);
        st.rank_share = st.rank_share.max(rank as f64 / bound as f64);
        for &c in cells {
            self.core.frozen[c as usize] = true;
            if !reach.has(c) {
                self.core.stats.cells_dead += 1;
                self.core.forget(c);
            }
        }
    }

    /// The detector (`SolveConfig::chaos`): every cell commits the moment it
    /// is evaluated, and each pass takes the cells in a shuffled order.
    /// Under monotone equations and an ACI join every fair schedule reaches
    /// the same least fixed point, so an answer that differs from the
    /// one in order is a broken law, never a legitimate difference. A
    /// cell made by an evaluation is evaluated next, from the values its
    /// maker read, and both commit together (I1 holds as in the rounds).
    fn chaotic_rounds(&mut self, mut cells: Vec<N>, rng: &mut super::solve::Rng) -> u64 {
        let roots = cells.len();
        let mut rd = Readers::of(&self.core, &cells);
        let mut passes = 0u64;
        self.bring_parts_current(&[], &cells.clone(), &mut rd, &mut cells);
        loop {
            if self.core.spent {
                return passes;
            }
            passes += 1;
            let mut order = cells.clone();
            rng.shuffle(&mut order);
            let mut changed: Vec<N> = vec![];
            for c in order {
                if !self.live(c) || self.core.is_part(c) {
                    continue;
                }
                let made = self.core.ops.len();
                let (op, read, keyed) = self.eval_logged(c);
                self.core.charge(eval_work(&read, &keyed), 0);
                rd.note(&self.core.frozen, c, read, keyed);
                let mut batch = vec![(c, op)];
                // a cell made here (by the evaluation or by the join that
                // accumulates it) reads the table its maker read, so every
                // made cell is evaluated before anything commits
                let (mut m, mut joined) = (made, 0);
                let mut accs: Vec<(N, Val)> = vec![];
                let mut parts: Vec<N> = vec![];
                loop {
                    while m < self.core.ops.len() {
                        if self.core.is_part(m as N) {
                            parts.push(m as N);
                            cells.push(m as N);
                        } else if self.live(m as N) {
                            let (op, read, keyed) = self.eval_logged(m as N);
                            self.core.charge(eval_work(&read, &keyed), 0);
                            rd.note(&self.core.frozen, m as N, read, keyed);
                            batch.push((m as N, op));
                            cells.push(m as N);
                        }
                        m += 1;
                    }
                    while joined < batch.len() {
                        let (c, op) = &batch[joined];
                        let mut acc = self.core.get(&self.vals, *c).clone();
                        self.core.join_cell_into(*c, &mut acc, op);
                        accs.push((*c, acc));
                        joined += 1;
                    }
                    if m == self.core.ops.len() {
                        break;
                    }
                }
                self.flush();
                let before = changed.len();
                for (c, acc) in accs {
                    if acc != self.vals[c as usize] {
                        self.commit(c, acc, &mut rd);
                        changed.push(c);
                    }
                }
                changed.extend(self.bring_parts_current(&changed[before..], &parts, &mut rd, &mut cells).cells);
            }
            if changed.is_empty() {
                break;
            }
            let reach = self.reached(&cells[..roots], &rd.deps);
            if !changed.iter().any(|&c| reach.has(c)) {
                break;
            }
        }
        let reach = self.reached(&cells[..roots], &rd.deps);
        if cfg!(any(test, debug_assertions)) {
            self.check_idempotent(&cells, true, &reach);
        }
        self.close_rounds(&cells, &reach);
        self.marks = reach;
        self.core.stats.rounds += passes;
        passes
    }

    /// The cells `roots` reach through their equations and the slots of
    /// their values (settled cells name only settled cells).
    fn reached(&mut self, roots: &[N], deps: &HashMap<N, Vec<N>>) -> Reach {
        // the marks are the last walk's, renamed: a walk costs the cells it
        // reaches, never the store
        let mut seen = Reach { at: std::mem::take(&mut self.marks.at), walk: self.marks.walk + 1, cost: 0 };
        seen.at.resize(self.core.ops.len(), 0);
        let mut todo: Vec<N> = roots.to_vec();
        let mut walked = 0u64;
        let mut lists = HashSet::default();
        let settled = self.settled;
        let final_cell = |core: &Core, c: N| (c as usize) < settled && core.frozen[c as usize];
        let mut kept = std::mem::take(&mut self.core.keys_met);
        while let Some(c) = todo.pop() {
            walked += 1;
            let c = self.core.resolve(c);
            // a constant made in these rounds (a vivified container) names
            // their cells; what is final names what is
            if seen.has(c) || final_cell(&self.core, c) || (self.core.frozen[c as usize] && !matches!(self.core.ops[c as usize], Op::Const)) {
                continue;
            }
            seen.at[c as usize] = seen.walk;
            todo.extend(self.core.ops[c as usize].operands(&self.core.sites));
            if let Some(d) = deps.get(&c) {
                todo.extend(d.iter().copied());
            }
            for a in &self.vals[c as usize].arms {
                match a {
                    Arm::Hash { keys, rest, .. } => {
                        let core = &self.core;
                        kept.each_untold(keys, Told::Final, &|(_, s)| final_cell(core, core.resolve(s.n)), &mut lists, &mut |(_, s)| todo.push(s.n));
                        todo.extend(rest.iter().flat_map(|(k, v)| [k.n, v.n]));
                    }
                    a => todo.extend(a.slots().iter().map(|s| s.n)),
                }
            }
        }
        self.core.keys_met = kept;
        self.core.charge(walked, 0);
        self.marks.walk = seen.walk;
        seen.cost = walked;
        seen
    }

    /// Counts the evaluations `==` found not above the last one that are
    /// not above it by meaning either.
    fn judge_mono(&mut self, list: Vec<(N, Val, Val, u64)>) {
        for (_, before, after, _) in list {
            // the order the rounds need is the join's own: before | after is
            // after, as one bisimulation class (le, the meaning order, is
            // coarser and would pass an arm the join keeps but a round lost)
            if !self.below_by_join(&before, &after) {
                self.core.stats.mono_violations += 1;
            }
        }
    }

    /// `a <= b` in the join order: `a | b` and `b` are one value (one
    /// class of the minimal graph). The cells it pushes stay (a join may
    /// have made slot nodes its memo keeps).
    fn below_by_join(&mut self, a: &Val, b: &Val) -> bool {
        let j = self.join_vals(a, b);
        let x = self.core.push(Op::Const, j, true);
        let y = self.core.push(Op::Const, b.clone(), true);
        let (_, cls, _) = self.minimised_now(&[x, y], false);
        cls[0] == cls[1]
    }

    /// The join of two values, as a round joins them (laws only).
    pub fn join_vals(&mut self, a: &Val, b: &Val) -> Val {
        let mut acc = a.clone();
        self.core.join_vals_into(&mut acc, b);
        acc
    }
}

/// A bound on `rank`'s last part for a settle of `b` cells, `k` keys and
/// lists of at most `lmax` slots (design 3.2, with the lexicographic rank's
/// layout part apart): four flags, and at most four arms that are not lists
/// plus five lists per form, each a hash (key, hoped, members per key, and
/// the rest's) or a list (hoped and members per slot).
fn rank_bound(b: u64, k: u64, lmax: u64) -> u64 {
    let hash = 4 + (k + 1) * (2 + b) + 2 * b;
    let list = 1 + (lmax + 1) * (1 + b);
    // doubled, a half for each `HashRef` (`Core::rank`)
    2 * (4 + 14 * hash.max(list).max(2)) + 14
}

/// Whether `a` is a reference to a container: one value in a list, never
/// spread into it.
fn is_reference(a: &Arm) -> bool {
    match a {
        Arm::Seq { form, .. } | Arm::Hash { form, .. } => *form == 0,
        Arm::Loc { .. } => true,
        Arm::Atom(x) => x == "HashRef" || x == "ArrayRef",
        Arm::Class(_) => false,
        // held by its cell, as any reference is, so what it holds comes along
        Arm::Object { .. } => true,
    }
}

/// An evaluation's work: itself and each cell it read, whole or by key.
fn eval_work(read: &[N], keyed: &[(N, String)]) -> u64 {
    1 + read.len() as u64 + keyed.len() as u64
}

/// The joins a settle has evaluated, and the members of each that moved
/// since: a join is told of a move, and never goes over its members to find
/// one. Its members stay the same through a settle.
#[derive(Default)]
struct JoinsTold {
    moved: HashMap<N, Vec<N>>,
}

impl JoinsTold {
    /// `join` has taken in every member.
    fn meet(&mut self, join: N) {
        self.moved.insert(join, vec![]);
    }

    fn met(&self, join: N) -> bool {
        self.moved.contains_key(&join)
    }

    /// `member` moved, and `readers` had read it whole or in part.
    fn tell(&mut self, member: N, readers: &[N]) {
        for r in readers {
            if let Some(moved) = self.moved.get_mut(r) {
                moved.push(member);
            }
        }
    }

    /// The members of `join` that moved since it last took them, each once.
    fn take(&mut self, join: N) -> Vec<N> {
        let mut moved = self.moved.get_mut(&join).map(std::mem::take).unwrap_or_default();
        moved.sort_unstable();
        moved.dedup();
        moved
    }
}

/// The cells a step of the rounds changed, and who had read them.
#[derive(Default)]
struct Moved {
    cells: Vec<N>,
    readers: Vec<N>,
}

/// Whose turn it is in a settle. A round takes the cells that wait in the
/// order values flow, each after what it reads, so all that a loop's body
/// writes goes round the loop together, once a round. In any other order a
/// value may go one step a round and each key of a hash make the trip on its
/// own: a loop of N writes to N keys is then N² steps.
///
/// The one way a settle picks a cell, so no order but this can be asked for.
/// It is the same for the same equations, and no answer turns on it
/// (`Store::chaotic_rounds`) while every union stays within its cap.
///
/// TODO(cap-forgets-classes): a union cut at its cap keeps the classes it met,
/// and is read as "anything" only by whoever reads it, so a parent class met in
/// a later round still takes them in. Today the cut forgets them. With K1..K5
/// under Base, `x = K1|..|K5 | (key k of {j: g, k: Base})` and
/// `g = {v: x} | undef`, `x` is Base where `g`'s cell was made first and
/// "anything" where its own was.
struct Turns {
    /// Each cell's place: its own, or for a cell an evaluation makes, right
    /// after the one evaluated.
    place: HashMap<N, (u32, N)>,
    waits: std::collections::BTreeSet<((u32, N), N)>,
    /// Those whose turn this round has passed.
    later: std::collections::BTreeSet<((u32, N), N)>,
    /// The turn being taken.
    at: Option<((u32, N), N)>,
    round: u64,
}

impl Turns {
    fn of(core: &Core, cells: &[N]) -> Self {
        // depth first through what each reads, a cell placed after all of it
        // but what the walk is on (a cycle's way back)
        let (mut place, mut met) = (HashMap::default(), HashSet::default());
        let ours: HashSet<N> = cells.iter().copied().collect();
        for &root in cells {
            if !met.insert(root) {
                continue;
            }
            let mut walk = vec![(root, core.ops[root as usize].operands(&core.sites))];
            while let Some((c, reads)) = walk.last_mut() {
                match reads.pop() {
                    Some(r) => {
                        let r = core.resolve(r);
                        if ours.contains(&r) && met.insert(r) {
                            walk.push((r, core.ops[r as usize].operands(&core.sites)));
                        }
                    }
                    None => {
                        place.insert(*c, (place.len() as u32, 0));
                        walk.pop();
                    }
                }
            }
        }
        Turns { place, waits: Default::default(), later: Default::default(), at: None, round: 1 }
    }

    /// `c` is the settle's from now on, made by the evaluation of `by`, or
    /// before the first.
    fn made(&mut self, c: N, by: Option<N>) {
        let after = by.and_then(|b| self.place.get(&b)).map_or(u32::MAX, |p| p.0);
        self.place.entry(c).or_insert((after, c));
    }

    /// `c` read something that changed: its turn is this round's if still to
    /// come. A cell another settle values never waits here.
    fn wake(&mut self, c: N) {
        let Some(&p) = self.place.get(&c) else { return };
        match self.at.is_some_and(|at| (p, c) <= at) {
            true => self.later.insert((p, c)),
            false => self.waits.insert((p, c)),
        };
    }

    fn none_waits(&self) -> bool {
        self.waits.is_empty() && self.later.is_empty()
    }

    /// The cells waiting that `drop` picks no longer wait.
    fn set_aside(&mut self, drop: impl Fn(N) -> bool) -> Vec<N> {
        let mut out = vec![];
        for set in [&mut self.waits, &mut self.later] {
            out.extend(set.extract_if(.., |(_, c)| drop(*c)).map(|(_, c)| c));
        }
        out
    }

    /// The next cell, and the round it is taken in.
    fn next(&mut self) -> Option<(N, u64)> {
        if self.waits.is_empty() {
            if self.later.is_empty() {
                return None;
            }
            std::mem::swap(&mut self.waits, &mut self.later);
            self.round += 1;
        }
        self.at = self.waits.pop_first();
        self.at.map(|(_, c)| (c, self.round))
    }
}

/// Who read what in a settle's rounds.
struct Readers {
    /// The parts the settle values: those among the cells it began with, and
    /// each made from this cell on. A part outside them waits for a settle
    /// of its own: valued here, it would name cells this one forgets, no
    /// value it reaches naming them (`Store::close_rounds`).
    parts: HashSet<N>,
    made_from: N,
    /// What each cell's last evaluation read, whole or by key: a read names
    /// the slots it joins only in its own evaluation (a hash's values, a
    /// moved slot), so a change there reaches the system through no value
    /// or operand.
    deps: HashMap<N, Vec<N>>,
    /// The same apart: what the last evaluation read whole, and by key.
    read: HashMap<N, Vec<N>>,
    keyed: HashMap<N, Vec<(N, String)>>,
    /// The reverse of every read any evaluation made. Only grows: a stale
    /// reader costs an evaluation, a missing one a wrong answer.
    whole: HashMap<N, Vec<N>>,
    by_key: HashMap<N, HashMap<String, Vec<N>>>,
    joins: JoinsTold,
}

impl Readers {
    fn of(core: &Core, cells: &[N]) -> Self {
        Readers {
            parts: cells.iter().copied().filter(|&c| core.is_part(c)).collect(),
            made_from: core.ops.len() as N,
            deps: Default::default(),
            read: Default::default(),
            keyed: Default::default(),
            whole: Default::default(),
            by_key: Default::default(),
            joins: Default::default(),
        }
    }

    /// Whether the settle values the part `p`.
    fn values(&self, p: N) -> bool {
        p >= self.made_from || self.parts.contains(&p)
    }

    fn note(&mut self, frozen: &[bool], c: N, read: Vec<N>, keyed: Vec<(N, String)>) {
        let old = self.read.get(&c).map(|v| v.as_slice()).unwrap_or(&[]);
        for &r in &read {
            if !frozen[r as usize] && old.binary_search(&r).is_err() {
                self.whole.entry(r).or_default().push(c);
            }
        }
        let oldk = self.keyed.get(&c).map(|v| v.as_slice()).unwrap_or(&[]);
        for rk in &keyed {
            if !frozen[rk.0 as usize] && oldk.binary_search(rk).is_err() {
                self.by_key.entry(rk.0).or_default().entry(rk.1.clone()).or_default().push(c);
            }
        }
        let mut all = read.clone();
        all.extend(keyed.iter().map(|(n, _)| *n));
        all.sort_unstable();
        all.dedup();
        self.deps.insert(c, all);
        self.read.insert(c, read);
        self.keyed.insert(c, keyed);
    }

    /// The unknown `x` was given `value`: it takes that in as a member that
    /// moved.
    fn gains(&mut self, x: N, value: N) {
        let held = self.read.entry(x).or_default();
        if let Err(at) = held.binary_search(&value) {
            held.insert(at, value);
            self.deps.insert(x, held.clone());
            self.whole.entry(value).or_default().push(x);
        }
        self.joins.tell(value, &[x]);
    }

    /// Tells the joins that read `c` that it moved, and answers the readers
    /// a change of it can change: every whole reader, and the
    /// key readers of the keys whose entries changed. Asked key by key read:
    /// a hash may have gained every key it holds, and few are read.
    fn moved(&mut self, c: N, old: &Val, new: &Val, maps: bool) -> Vec<N> {
        let mut out: Vec<N> = vec![];
        if let Some(rs) = self.whole.get(&c) {
            out.extend(rs);
        }
        if let Some(m) = self.by_key.get(&c) {
            match hashes_apart(old, new, maps) {
                None => m.values().for_each(|rs| out.extend(rs)),
                Some(hashes) => m.iter().filter(|(k, _)| hashes.iter().any(|(a, b)| a.get(k) != b.get(k))).for_each(|(_, rs)| out.extend(rs)),
            }
        }
        self.joins.tell(c, &out);
        out
    }
}

/// The hashes of two values of a cell, before and after, where their keys'
/// entries are all that differs between the two (at one place among the arms,
/// of one form and rest), or `None` when anything else differs, or a read of
/// one key may meet another: a read joins what a location names into the hash
/// beside it (`Core::opened`), and where a list is a map (`maps`) that can put
/// a position into the rest a key is read off (`Core::keys_beside_rest`).
fn hashes_apart<'v>(old: &'v Val, new: &'v Val, maps: bool) -> Option<Vec<(&'v Keys, &'v Keys)>> {
    if maps && new.arms.iter().any(|a| matches!(a, Arm::Loc { .. })) {
        return None;
    }
    if old.open != new.open || old.abs != new.abs || old.never != new.never || old.top != new.top || old.arms.len() != new.arms.len() {
        return None;
    }
    let mut out = vec![];
    for (a, b) in old.arms.iter().zip(&new.arms) {
        match (a, b) {
            (Arm::Hash { form: f1, keys: k1, rest: r1, made: m1 }, Arm::Hash { form: f2, keys: k2, rest: r2, made: m2 }) if f1 == f2 && r1 == r2 && m1 == m2 => out.push((k1, k2)),
            _ if a == b => {}
            _ => return None,
        }
    }
    Some(out)
}

impl Core {
    fn new(cfg: SolveConfig) -> Core {
        let mut s = Core {
            ops: vec![],
            spent: false,
            fresh: vec![],
            read_log: None,
            key_log: None,
            frozen: vec![],
            cell_evals: vec![],
            join_base: HashMap::default(),
            join_memo: HashMap::default(),
            part_memo: HashMap::default(),
            part_holders: HashMap::default(),
            part_steps: HashMap::default(),
            join2_memo: HashMap::default(),
            escaped_memo: HashMap::default(),
            passing: None,
            keys_met: Default::default(),
            read_memo: HashMap::default(),
            holds_itself: HashMap::default(),
            said_no: false,
            not_held: HashSet::default(),
            stays_open: false,
            holding_cycles: HashMap::default(),
            ext_memo: HashMap::default(),
            when_memo: HashMap::default(),
            settled_memo: HashMap::default(),
            invocant_in: HashMap::default(),
            atom_memo: HashMap::default(),
            opaque: HashMap::default(),
            lazy: HashSet::default(),
            lazy_written: HashMap::default(),
            lazy_seen: Default::default(),
            const_memo: HashMap::default(),
            #[cfg(test)]
            rec_memo: HashMap::default(),
            object_memo: HashMap::default(),
            ons: HashSet::default(),
            opaque_facts: HashMap::default(),
            placeholders: HashSet::default(),
            sites: Sites::default(),
            below_memo: HashMap::default(),
            viv_memo: HashMap::default(),
            settling: false,
            keys: HashSet::default(),
            l0: 0,
            stats: Stats::default(),
            widen_log: None,
            bottom: 0,
            never: 0,
            top: 0,
            novalue: 0,
            cfg,
            held: 0,
            unknown: 0,
            hope: 0,
            numeric: 0,
            undef: 0,
        };
        s.bottom = s.done(Val::default());
        s.never = s.done(Val { never: true, ..Val::default() });
        s.top = s.done(Val { open: Some(Beside::Anything), top: true, ..Val::default() });
        s.novalue = s.done(Val { open: Some(Beside::Anything), ..Val::default() });
        s.unknown = s.done(Val { open: Some(Beside::Anything), ..Val::default() });
        s.hope = s.done(Val { abs: Abs::Unproven, ..Val::default() });
        s.undef = s.done(Val { abs: Abs::MaybeUndef, ..Val::default() });
        s.numeric = s.atom("Numeric");
        s
    }

    pub fn done(&mut self, v: Val) -> N {
        if cfg!(any(test, debug_assertions)) {
            assert!(!self.settling, "a constant minted inside a settle: cells made there must be site-keyed (`done_keyed`)");
        }
        self.done_keyed(v)
    }

    /// `done` for a site-keyed constructor (`atom`, `class`, `vivify`): its
    /// memo names the cell by program names and cells, a finite alphabet.
    ///
    /// Constants are interned by value: a type a system spells in many
    /// equations (a frame's declared shape, once per writer) is one cell, so
    /// a join over its copies names one member, not one per copy (49_SSCam.pm:
    /// 120 copies of one hash type made every merged slot a new join set).
    fn done_keyed(&mut self, v: Val) -> N {
        let v = self.norm(v);
        if let Some(&n) = self.const_memo.get(&v) {
            return n;
        }
        let n = self.push(Op::Const, v.clone(), true);
        self.const_memo.insert(v, n);
        n
    }

    /// Charge the asker's query (`util::query_budget`) for work this store
    /// did and bytes it holds. Every store is charged, so none can forget
    /// to be; outside a query nothing is charged and nothing stops. Once
    /// the query is spent the store is, and its rounds stop where they are.
    /// What a unit of work is: a cell made, an evaluation and each cell it
    /// read, each cell a walk over the cells visits. All are counted, never
    /// timed, so a query is cut at the same place on every box.
    pub fn charge(&mut self, work: u64, bytes: u64) {
        self.held = self.held.saturating_add(bytes);
        crate::util::where_now::tell_if_asked(|| self.on_itself());
        if self.spent || (work == 0 && bytes == 0) || !self.cfg.metered {
            return;
        }
        crate::util::query_budget::charge(crate::util::query_budget::Cost { work, bytes });
        if crate::util::query_budget::spent().is_some() {
            self.spent = true;
            self.stats.spent = true;
        }
    }

    /// The step the cells take over and over on their own answer, in words,
    /// where one does.
    fn on_itself(&self) -> Option<String> {
        let what = |c: N| match &self.ops[c as usize] {
            Op::Read(_, step) => Some((false, std::slice::from_ref(step))),
            Op::Extend(_, path, _) => Some((true, &path[..])),
            _ => None,
        };
        let found = crate::util::where_now::most_on_itself(0..self.ops.len() as N, what, |c| self.ops[c as usize].operands(&self.sites))?;
        found.said(|c| {
            let (writes, path) = what(c)?;
            let at: String = path
                .iter()
                .filter_map(|step| match step {
                    Step::W(Hop::Hash(k) | Hop::Default(k)) | Step::P(PStep::HashKey(k)) | Step::UnderKey(k) => Some(format!("{{{k}}}")),
                    Step::W(Hop::Index(i)) | Step::P(PStep::ArrayIndex(i)) => Some(format!("[{i}]")),
                    Step::W(Hop::AnyKey | Hop::AnyEntry) => Some("{...}".into()),
                    Step::W(Hop::AnyIndex) => Some("[...]".into()),
                    _ => None,
                })
                .collect();
            // A step the source has no spelling for goes by the engine's name.
            Some(match (at.is_empty(), writes) {
                (false, true) => format!("a write to {at}"),
                (false, false) => format!("a read of {at}"),
                (true, _) => format!("{path:?}"),
            })
        })
    }

    fn push(&mut self, op: Op, v: Val, frozen: bool) -> N {
        let bytes = std::mem::size_of::<Op>() + std::mem::size_of::<Val>() + v.arms.newly_held() + 5;
        self.charge(1, bytes as u64);
        self.ops.push(op);
        self.cell_evals.push(0);
        self.fresh.push(v);
        self.frozen.push(frozen);
        (self.ops.len() - 1) as N
    }

    /// The slots and group of the list that repeats `rest` slots and then
    /// holds `suffix` more, for the operations that put values after a
    /// repeated part. L5: an open list is a prefix and a repeated part, and
    /// what follows folds into the part. Lists of that family are closed
    /// under intersection, so the list join is a closure on meanings (with
    /// a suffix, `[a, b*]` and `[c*, d]` have no least common layout).
    ///
    /// The least such list repeats a group as long as both the group and the
    /// suffix are whole numbers of (`suffix_period`), each slot with every
    /// position a lap apart: pairs before pairs are pairs. A shorter group
    /// forgets which value stood where, which a wider list folding none
    /// still says.
    fn folded(&mut self, mut slots: Vec<Slot>, rest: u32, suffix: u32) -> (Vec<Slot>, u32) {
        if rest == 0 || suffix == 0 {
            return (slots, rest);
        }
        let h = suffix_period(rest, suffix);
        let tail = slots.split_off(slots.len() - (rest + suffix) as usize);
        for k in 0..h as usize {
            let ns: Vec<N> = tail.iter().skip(k).step_by(h as usize).map(|s| s.n).collect();
            slots.push(Slot { n: self.join(&ns) });
        }
        (slots, h)
    }

    /// `v` in the form a value is read in.
    fn norm(&mut self, v: Val) -> Val {
        // width is a rule of every value, not only of a join's: an
        // evaluation that builds its own arms (a write's) is in the form
        // it prints in too, or a round compares a raw value with its join
        let v = self.form(v);
        self.widened(v)
    }

    /// `v` in the form cell `c` holds it in.
    fn cell_form(&mut self, c: N, v: Val) -> Val {
        let v = match self.is_part(c) {
            true => self.form(v),
            false => self.norm(v),
        };
        self.keep_lists(v)
    }

    /// Each arm of `v` in its one spelling; how many there are is not asked.
    fn form(&mut self, mut v: Val) -> Val {
        // an arm an evaluation built itself is spelled as a join spells it
        // (`joined`)
        let maps = self.cfg.rules.list_into_map;
        if v.arms.iter().any(|a| self.respelled(a).is_some() || Self::past_the_cut(a) || (maps && matches!(a, Arm::Hash { .. }))) {
            v.arms = self.joined(std::mem::take(&mut v.arms));
        }
        // anything swallows undef, never absence
        if v.open == Some(Beside::Anything) || v.top {
            v.abs = v.abs.without_undef();
        }
        v
    }

    fn thunk(&mut self, op: Op) -> N {
        self.push(op, Val::default(), false)
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// The id the next cell made gets: where a recursion's holes start,
    /// for `seal`.
    pub fn next_node(&self) -> N {
        self.ops.len() as N
    }

    pub fn hole(&mut self) -> N {
        self.push(Op::Hole, Val::default(), false)
    }

    pub fn fill_hole(&mut self, hole: N, to: N) {
        debug_assert!(matches!(self.ops[hole as usize], Op::Hole));
        let to = self.resolve(to);
        // A body that is its own hole (`μX. X`) is bottom.
        self.ops[hole as usize] = Op::Alias(if to == hole { self.bottom } else { to });
        self.frozen[hole as usize] = true;
    }

    /// After the holes made from `start` on are filled: every equation
    /// names cells, not holes, and every join is a set of members that are
    /// not joins, one cell per set. Joins that name each other are one (a
    /// join met again adds nothing, `X = X | B` being `B`). More than
    /// `MOST_SPELLED` members are one, their `Part`: of N joins, each of the
    /// one before and a value more, spelled out, the last lists N and all of
    /// them N squared.
    pub fn seal(&mut self, start: N) {
        let n = self.ops.len();
        let first_fresh = n - self.fresh.len();
        // a slot met is named otherwise from here on
        self.keys_met.forget_runs();
        self.invocant_in.values_mut().for_each(|told| told.truncate(start as usize));
        let mut walked = (n - start as usize) as u64;
        let joins: Vec<N> = (start..n as N).filter(|&c| !self.frozen[c as usize] && matches!(self.ops[c as usize], Op::Join(_))).collect();
        let place: HashMap<N, usize> = joins.iter().enumerate().map(|(i, &c)| (c, i)).collect();
        let members = |s: &Core, c: N| -> Vec<N> {
            let Op::Join(few) = &s.ops[c as usize] else { return vec![] };
            s.join_base.get(&c).unwrap_or(few).iter().map(|&m| s.resolve(m)).collect()
        };
        let named: Vec<Vec<usize>> = joins.iter().map(|&c| members(self, c).iter().filter_map(|m| place.get(m).copied()).collect()).collect();
        // Each after the joins it names, so what they are is settled.
        let circles = super::solve::components(&named);
        let mut circle_of = vec![0; joins.len()];
        for (k, circle) in circles.iter().enumerate() {
            circle.iter().for_each(|&i| circle_of[i] = k);
        }
        for (k, circle) in circles.iter().enumerate() {
            let c = circle.iter().map(|&i| joins[i]).min().expect("a component has a member");
            let mut out: Vec<N> = vec![];
            for &i in circle {
                for m in members(self, joins[i]) {
                    walked += 1;
                    if place.get(&m).is_some_and(|&at| circle_of[at] == k) {
                        continue;
                    }
                    match self.join_base.get(&m) {
                        Some(of) => {
                            walked += of.len() as u64;
                            out.extend(of.iter().map(|&m| self.resolve(m)));
                        }
                        None => out.push(m),
                    }
                }
            }
            out.retain(|&m| m != self.bottom);
            out.sort_unstable();
            out.dedup();
            if out.len() > MOST_SPELLED {
                // What a join is found by is what it holds: found by the
                // members one by one, a slot that gains its last one would
                // count fewer than it did (`rank`).
                circle.iter().for_each(|&i| self.forget(joins[i]));
            }
            let to = self.sealed(c, out);
            for &i in circle {
                if joins[i] != to {
                    self.ops[joins[i] as usize] = Op::Alias(to);
                }
            }
        }
        for c in start as usize..n {
            let r = |s: &Core, m: N| s.resolve(m);
            match self.ops[c].clone() {
                Op::Const if c >= first_fresh => {
                    let v = std::mem::take(&mut self.fresh[c - first_fresh]);
                    let arms = v.arms.renamed(|a| a.map_slots(&mut |sl| Slot { n: r(self, sl.n), ..sl }));
                    self.fresh[c - first_fresh] = Val { arms, ..v };
                }
                _ if self.frozen[c] => {}
                Op::Ctor(a) => self.ops[c] = Op::Ctor(a.map_slots(&mut |sl| Slot { n: r(self, sl.n), ..sl })),
                Op::Read(b, st) => self.ops[c] = Op::Read(r(self, b), st),
                Op::Extend(b, p, v) => {
                    let (b, v) = (r(self, b), r(self, v));
                    self.sites.insert(c as N, (b, p.clone(), v));
                    self.ops[c] = Op::Extend(b, p, v);
                }
                Op::When(x, g, t) => self.ops[c] = Op::When(r(self, x), g, r(self, t)),
                Op::Settled(x, own, o) => self.ops[c] = Op::Settled(r(self, x), own, r(self, o)),
                _ => {}
            }
        }
        self.charge(walked, 0);
    }

    /// The cell that is the join of `set`, which is `c` where none is yet.
    fn sealed(&mut self, c: N, mut set: Vec<N>) -> N {
        if set.len() > MOST_SPELLED {
            set = self.few(&set);
        }
        match set[..] {
            [] => return self.bottom,
            [one] if !self.is_part(one) => return one,
            _ => {}
        }
        if let Some(t) = self.join_memo.get(&set).map(|&t| self.resolve(t)).filter(|&t| t != c) {
            return t;
        }
        self.ops[c as usize] = Op::Join(set.clone());
        self.join_base.insert(c, set.clone());
        self.join_memo.insert(set, c);
        c
    }

    /// The members a join of `set` reads: its marks and, where it has more
    /// than `MOST_SPELLED`, one part for the others. All of them while one is
    /// a hole, or was: what it is comes with the seal, which counts them
    /// then, and a part of its old name would never hear it change.
    fn few(&mut self, set: &[N]) -> Vec<N> {
        if set.len() <= MOST_SPELLED || set.iter().any(|&m| matches!(self.ops[m as usize], Op::Hole | Op::Alias(_))) {
            return set.to_vec();
        }
        let (mut held, rest): (Vec<N>, Vec<N>) = set.iter().partition(|&&m| self.is_mark(m));
        held.push(self.part(rest));
        held.sort_unstable();
        held
    }

    /// `set` (sorted, each once, no bottom), held as one member: a part of
    /// parts, cut where the members themselves say (`ends_a_part`). So the
    /// parts of N sets, each a member more than the one before, are the same
    /// ones but for the last few, where N lists of members are N squared.
    fn part(&mut self, set: Vec<N>) -> N {
        /// Whether a part ends after `n`, `up` parts of parts up.
        fn ends_a_part(n: N, up: u32) -> bool {
            (u64::from(n) + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_right(8 * up % 56) >> 61 == 0
        }
        let (mut set, mut up) = (set, 0);
        // members none of which ends a part are one, however many
        while set.len() > 2 * MOST_SPELLED {
            let parts: Vec<N> = set.chunk_by(|&n, _| !ends_a_part(n, up)).map(|of| of.to_vec()).collect::<Vec<_>>().into_iter().map(|of| self.one_part(of)).collect();
            (set, up) = (parts, up + 1);
        }
        self.one_part(set)
    }

    fn one_part(&mut self, set: Vec<N>) -> N {
        if let [one] = set[..] {
            return one;
        }
        if let Some(&p) = self.part_memo.get(&set) {
            return p;
        }
        let p = self.thunk(Op::Part(set.clone()));
        for &m in &set {
            self.part_holders.entry(m).or_default().push(p);
        }
        self.part_memo.insert(set, p);
        p
    }

    /// Whether `n` is a part.
    fn is_part(&self, n: N) -> bool {
        matches!(self.ops[self.resolve(n) as usize], Op::Part(_))
    }

    /// `st` of the member `m` of a join: `each` of it, or the part of `st`
    /// of each of its own where it is one. A part is stepped over once.
    fn part_by_member(&mut self, m: N, st: &MemberStep, each: &mut dyn FnMut(&mut Core, N) -> N) -> N {
        let Op::Part(set) = &self.ops[m as usize] else { return each(self, m) };
        let set = set.clone();
        let key = (m, st.clone());
        if let Some(&p) = self.part_steps.get(&key) {
            // one forgotten since is found by no memo
            if matches!(&self.ops[p as usize], Op::Part(of) if self.part_memo.get(of) == Some(&p)) {
                return p;
            }
        }
        let mut of: Vec<N> = set.iter().map(|&m| crate::util::stack::with_stack_headroom(|| self.part_by_member(m, st, each))).collect();
        of.iter_mut().for_each(|m| *m = self.resolve(*m));
        of.retain(|&m| m != self.bottom);
        of.sort_unstable();
        of.dedup();
        if of.is_empty() {
            return self.bottom;
        }
        let p = self.part(of);
        self.part_steps.insert(key, p);
        p
    }

    /// Whether a reader asks a slot for `m` among its members (`is_hoped`,
    /// `rest_takes`): no join hides one.
    fn is_mark(&self, m: N) -> bool {
        m == self.hope || m == self.numeric
    }

    /// Whether the value `v`, in a slot or the write of cell `w`, holds `w`
    /// itself: it is `w` (through aliases, joins, narrowings and later
    /// writes onto the same container) or a literal with `w` in a slot. By
    /// the equations, never by values, so a constant of the system.
    /// One rule for every cycle (Veesh 2026-12-21): a value that holds
    /// itself is the μ, whether a write (`$n->{tail} = $n`), a literal
    /// (`{ next => $n }`) or a sub (`sub tree { [1, tree()] }`) made it,
    /// and it needs no base case. A widening of the least solution, which
    /// has no value for such a cycle.
    fn holds_itself_at(&mut self, vals: &[Val], w: N, v: N) -> bool {
        self.reaches_itself(vals, w, v, Hold::Anywhere)
    }

    /// Whether the value `v` holds the cell `w` as `hold` says.
    fn reaches_itself(&mut self, vals: &[Val], w: N, v: N, hold: Hold) -> bool {
        let w = self.resolve(w);
        if let Some(&b) = self.holds_itself.get(&(w, v, hold)) {
            self.said_no |= !b;
            return b;
        }
        let mut seen: HashSet<N> = HashSet::default();
        // each with whether its values were taken out of it: a reference
        // met whole is one value, whatever its list holds
        let mut stack = vec![(v, false)];
        let mut found = false;
        let mut unbuilt = false;
        while let Some((n, values)) = stack.pop() {
            let n = self.resolve(n);
            if n == w {
                found = true;
                break;
            }
            if seen.insert(n) {
                let op = &self.ops[n as usize];
                unbuilt |= matches!(op, Op::Hole);
                if let (Op::Read(b, Step::P(PStep::Entries(form, gives))), Hold::Spliced) = (op, hold) {
                    if let (Op::Ctor(entries), true) = (&self.ops[self.resolve(*b) as usize], values || *form == 1) {
                        stack.extend(entries.slots().iter().zip(gives).filter(|(_, g)| !g.is_one()).map(|(s, _)| (s.n, false)));
                    }
                    continue;
                }
                // `map` reads a pair, what it goes over and what a pass gives
                if let (Op::Read(b, Step::P(PStep::List(_))), Hold::Spliced) = (op, hold) {
                    if let Op::Ctor(pair) = &self.ops[self.resolve(*b) as usize] {
                        stack.extend(pair.slots().iter().map(|s| (s.n, false)));
                        continue;
                    }
                }
                let one_value = matches!(op, Op::Ctor(_)) || !values && self.edits_a_reference(vals, n);
                if hold == Hold::Anywhere || !one_value {
                    let values = values || matches!(op, Op::Read(_, Step::P(PStep::Values)));
                    stack.extend(self.held_in(n).into_iter().map(|h| (h, values)));
                }
            }
        }
        // a name whose equation is not built yet answers later, as built
        if found || !unbuilt {
            self.holds_itself.insert((w, v, hold), found);
        }
        self.said_no |= !found;
        found
    }

    /// Whether `n` is a list held by reference with writes laid on it
    /// (`[1, f()]`), read down to the literal they started from.
    fn edits_a_reference(&self, vals: &[Val], n: N) -> bool {
        let mut n = self.resolve(n);
        let mut seen: HashSet<N> = HashSet::default();
        while let Op::Extend(b, _, _) = &self.ops[n as usize] {
            // writes laid only on themselves (`X = X` with a write on it)
            // started from no literal
            if !seen.insert(n) {
                return false;
            }
            n = self.resolve(*b);
        }
        let form = |a: &Arm| matches!(a, Arm::Seq { form: 0, .. });
        match &self.ops[n as usize] {
            Op::Ctor(a) => form(a),
            Op::Const => !vals[n as usize].arms.is_empty() && vals[n as usize].arms.iter().all(form),
            _ => false,
        }
    }

    /// `holds_itself_at` for a slot `v` of the literal `w`: the literal
    /// holds the slot, so the slot holds the literal where the two are on
    /// one cycle. Read off the cycles found once for all the cells below,
    /// so a value nested `n` deep costs `n`, not a walk down per level.
    fn slot_holds(&mut self, vals: &[Val], w: N, v: N) -> bool {
        let (rw, rv) = (self.resolve(w), self.resolve(v));
        match self.holding_cycle(rv) {
            Some(cycle) => {
                let held = rw == rv || self.holding_cycles.get(&rw) == Some(&cycle);
                self.said_no |= !held;
                held
            }
            None => self.holds_itself_at(vals, w, v),
        }
    }

    /// The cells the value of `n` holds and is one container with: the
    /// members of a join, what a narrowing or a later write is laid on
    /// (which leaves the same container), what an answer settled is the answer
    /// of, the lists spliced into it, and the slots of a literal. A part read
    /// off a value is another value.
    fn held_in(&self, n: N) -> Vec<N> {
        match &self.ops[n as usize] {
            Op::Join(set) | Op::Part(set) | Op::Grows(set) => set.iter().copied().collect(),
            Op::Ctor(a) => a.slots().iter().map(|s| s.n).collect(),
            Op::Read(b, Step::P(ps)) if ps.keeps_its_base() => vec![*b],
            Op::Read(b, Step::Single | Step::P(PStep::Entries(..))) => vec![*b],
            // the values a list is given are its own, and a list operator's
            // are those of the list it reads
            Op::Extend(b, path, x) if matches!(path[..], [Step::W(Hop::Append | Hop::Prepend | Hop::Insert(_) | Hop::Extend)]) => vec![*b, *x],
            Op::Read(b, Step::P(PStep::Values | PStep::List(_))) => vec![*b],
            Op::Extend(b, _, _) => vec![*b],
            // the same container, about the object in place of the invocant
            Op::Settled(b, _, to) => vec![*b, *to],
            Op::Below(site) => vec![self.sites[&site.e].0],
            _ => vec![],
        }
    }

    /// The strongly connected part of the holdings (`held_in`) `v` is in, by
    /// number; `None` while something `v` holds is not built yet. Every cell
    /// read on the way is numbered with it, once (Tarjan, iterative).
    fn holding_cycle(&mut self, v: N) -> Option<u32> {
        if let Some(&c) = self.holding_cycles.get(&v) {
            return Some(c);
        }
        let mut next = self.holding_cycles.len() as u32;
        let mut done: Vec<(N, u32)> = Vec::new();
        let mut index: HashMap<N, usize> = HashMap::default();
        // each open cell: itself, what it holds, how many of those are read,
        // and the oldest open cell it reaches
        let mut path: Vec<(N, Vec<N>, usize, usize)> = Vec::new();
        let mut open: Vec<N> = Vec::new();
        let mut closed: HashSet<N> = HashSet::default();
        let mut enter = Some(v);
        loop {
            if let Some(n) = enter.take() {
                if matches!(self.ops[n as usize], Op::Hole) {
                    return None;
                }
                let at = index.len();
                index.insert(n, at);
                open.push(n);
                path.push((n, self.held_in(n), 0, at));
            }
            let Some((n, held, read, low)) = path.last_mut() else { break };
            if let Some(&m) = held.get(*read) {
                *read += 1;
                let m = self.resolve(m);
                match index.get(&m) {
                    _ if self.holding_cycles.contains_key(&m) || closed.contains(&m) => {}
                    Some(&i) => *low = (*low).min(i),
                    None => enter = Some(m),
                }
                continue;
            }
            let (n, low) = (*n, *low);
            path.pop();
            if low == index[&n] {
                while let Some(m) = open.pop() {
                    closed.insert(m);
                    done.push((m, next));
                    if m == n {
                        break;
                    }
                }
                next += 1;
            }
            if let Some(parent) = path.last_mut() {
                parent.3 = parent.3.min(low);
            }
        }
        self.holding_cycles.extend(done);
        self.holding_cycles.get(&v).copied()
    }

    pub fn resolve(&self, mut n: N) -> N {
        if is_passing(n) {
            return n;
        }
        while let Op::Alias(m) = self.ops[n as usize] {
            n = m;
        }
        n
    }

    /// `S[n]` for the values `vals` of the last commit (a cell made since
    /// reads its value in `fresh`).
    fn get<'a>(&'a self, vals: &'a [Val], n: N) -> &'a Val {
        let n = self.resolve(n) as usize;
        if n < vals.len() {
            &vals[n]
        } else {
            &self.fresh[n - vals.len()]
        }
    }

    fn val(&self, vals: &[Val], n: N) -> Val {
        self.get(vals, n).clone()
    }

    /// `n` as an equation reads it this round: a cell made this round is its
    /// own equation over `S`, the value the round gives it. Read as bottom
    /// instead, an equation that names a join made this round (a moved slot,
    /// a hash's values) would answer less than it did a round before.
    fn cur(&mut self, vals: &[Val], n: N) -> Val {
        let n = self.resolve(n);
        if let Some(log) = &mut self.read_log {
            log.push(n);
        }
        self.cur_unlogged(vals, n)
    }

    /// `cur` for a read of one key of `n` (`Step::key_read`): a change of
    /// `n` that leaves that key's entry and everything but other keys'
    /// entries as they were cannot change what the read gives.
    fn cur_key(&mut self, vals: &[Val], n: N, k: &str) -> Val {
        let n = self.resolve(n);
        if let Some(log) = &mut self.key_log {
            log.push((n, k.to_string()));
        }
        self.cur_unlogged(vals, n)
    }

    fn cur_unlogged(&mut self, vals: &[Val], n: N) -> Val {
        if (n as usize) < vals.len() || self.frozen[n as usize] || matches!(self.ops[n as usize], Op::Const | Op::Hole) {
            return self.val(vals, n);
        }
        self.eval(vals, n)
    }

    /// The open part of a value, by itself.
    pub fn beside(&mut self, by: Beside) -> N {
        match by {
            Beside::Overload => self.done_keyed(Val { open: Some(Beside::Overload), ..Val::default() }),
            Beside::Anything => self.unknown,
        }
    }

    pub fn atom(&mut self, a: &str) -> N {
        if let Some(n) = self.atom_memo.get(a) {
            return *n;
        }
        let n = match a {
            "Unknown" => self.unknown,
            // the absorbing top (too wide)
            "Top" => self.top,
            "Never" => self.never,
            "Undef" => self.undef,
            _ => {
                let arm = Arm::Atom(a.into());
                let arm = self.respelled(&arm).unwrap_or(arm);
                self.done_keyed(Val { arms: Arms::one(arm), ..Val::default() })
            }
        };
        self.atom_memo.insert(a.to_string(), n);
        n
    }

    /// `opaque`, the value made only where the spelling is not kept yet.
    pub fn opaque_with(&mut self, text: &str, value: impl FnOnce() -> super::ty::OpaqueValue) -> N {
        if !matches!(self.opaque.get(text), Some(Some(_))) {
            self.keep_opaque(&super::ty::Opaque::of(text.to_string(), value()));
        }
        self.atom(text)
    }

    fn keep_opaque(&mut self, o: &super::ty::Opaque) {
        // A spelling held with no value takes one when it comes.
        if matches!(self.opaque.get(o.text.as_str()), Some(Some(_))) || (o.value.is_none() && self.opaque.contains_key(o.text.as_str())) {
            return;
        }
        // A lab atom the rules cannot read is still held whole, by its
        // spelling alone: no rule answers anything of it.
        let v = o.value.clone().or_else(|| self.cfg.engine.read_spelled(&o.text));
        let name: Name = o.text.as_str().into();
        if v.as_ref().is_some_and(|v| self.cfg.engine.is_lazy(v)) {
            self.lazy.insert(name.clone());
        }
        if v.as_ref().is_some_and(|v| self.cfg.engine.is_placeholder(v)) {
            self.placeholders.insert(name.clone());
        }
        let engine = self.cfg.engine;
        let objects = v.as_ref().map(|v| engine.objects_of(v)).unwrap_or_default().iter().map(|o| o.named(|c| Name::from(c))).collect();
        let string = v.as_ref().is_some_and(|v| matches!(engine.kind(v), WholeKind::String));
        let tag = v.as_ref().and_then(|v| engine.tag(v));
        self.opaque_facts.insert(name.clone(), OpaqueFacts { objects, string, tag });
        self.opaque.insert(name, v);
    }

    /// Whether an arm is an object: a class by name, or a value held whole
    /// that is one (an invocant, a parametric type) or that no rule says is
    /// anything else. Under either spelling it is the same value, so every
    /// rule on what an object holds asks this and never the arm's shape.
    ///
    /// Nothing names an object's parts, so a part read off one is anything,
    /// or absent. Read as nothing, a call on the part has no value, and
    /// neither has any value the call is written into.
    fn is_object(&self, a: &Arm) -> bool {
        match a {
            Arm::Class(_) => true,
            Arm::Atom(x) => self.opaque.get(&**x).is_some_and(|v| match v.as_ref().map_or(WholeKind::Other, |v| self.cfg.engine.kind(v)) {
                WholeKind::Object | WholeKind::Other => true,
                // a read of a part dies on it
                WholeKind::Code | WholeKind::String => false,
            }),
            // what it holds answers for its parts (`Core::read_inside`)
            Arm::Hash { .. } | Arm::Seq { .. } | Arm::Loc { .. } | Arm::Object { .. } => false,
        }
    }

    /// Whether a value holds a right side nobody has typed yet.
    fn holds_lazy(&self, v: &Val) -> bool {
        v.arms.iter().any(|a| matches!(a, Arm::Atom(x) if self.lazy.contains(&**x)))
    }

    /// A lazy right side (`LazyRhs`, held as an opaque atom) is a value
    /// nobody has typed yet: carried as it is, but anything to whatever
    /// looks into it, so a value holding one reads, narrows and takes
    /// writes as an open one does. The term stays among the arms for the
    /// read that opens its slot to type, and who looked is noted
    /// (`lazy_seen`): which right sides are typed by now is the asker's
    /// order, so an answer that took one for anything is no final one.
    fn lazy_opened<'v>(&mut self, v: &'v Val) -> std::borrow::Cow<'v, Val> {
        self.see_lazy(v);
        match v.open.is_none() && self.holds_lazy(v) {
            true => std::borrow::Cow::Owned(Val { open: Some(Beside::Anything), ..v.clone() }),
            false => std::borrow::Cow::Borrowed(v),
        }
    }

    fn see_lazy(&mut self, v: &Val) {
        if self.lazy.is_empty() {
            return;
        }
        for a in &v.arms {
            if let Arm::Atom(x) = a {
                if self.lazy.contains(&**x) {
                    self.lazy_seen.insert(x.clone());
                }
            }
        }
    }

    /// The right sides nobody has typed that this store's evaluations
    /// looked into, by their spelling.
    pub fn lazy_seen(&self) -> Vec<String> {
        self.lazy_seen.iter().map(|x| x.0.to_string()).collect()
    }

    /// An object of the class, or of one below it.
    #[cfg(test)]
    pub fn class(&mut self, c: &str) -> N {
        self.object(&ObjectOf::from(c))
    }

    /// The object `on` holding `inside`.
    pub fn object_holding(&mut self, on: On, inside: Slot) -> N {
        self.ons.insert(on.clone());
        let arm = Arm::Object { on, inside: Slot { n: self.resolve(inside.n) } };
        let arm = self.respelled(&arm).unwrap_or(arm);
        self.done_keyed(Val { arms: Arms::one(arm), ..Val::default() })
    }

    /// An object of the program, whose inside may not have a value yet.
    pub fn lit_object(&mut self, on: On, inside: Slot) -> N {
        self.ons.insert(on.clone());
        let arm = Arm::Object { on, inside: Slot { n: self.resolve(inside.n) } };
        let arm = self.respelled(&arm).unwrap_or(arm);
        self.thunk(Op::Ctor(arm))
    }

    pub fn object(&mut self, of: &ObjectOf) -> N {
        if let Some(n) = self.object_memo.get(of) {
            return *n;
        }
        let n = self.done_keyed(Val { arms: Arms::one(Arm::Class(of.named(|c| Name::from(c)))), ..Val::default() });
        self.object_memo.insert(of.clone(), n);
        n
    }

    // ---------- cell constructors (never evaluate) ----------

    /// `n`, or nothing where it stands (a key not proven present): absence
    /// is the value's own flag, never the slot's.
    pub fn with_hope(&mut self, n: N) -> N {
        let h = self.hope;
        self.join(&[n, h])
    }

    pub fn join(&mut self, inputs: &[N]) -> N {
        if self.passing.is_some() {
            return inputs.iter().fold(self.bottom, |acc, &n| self.pass(acc, n));
        }
        if let [a, b] = inputs {
            return self.join2(*a, *b);
        }
        self.join_of(inputs)
    }

    /// The join of `inputs`, which may be parts.
    fn join_of(&mut self, inputs: &[N]) -> N {
        let mut set = Vec::new();
        for &i in inputs {
            let r = self.resolve(i);
            match self.join_base.get(&r) {
                Some(b) => set.extend(b.iter().copied()),
                None => set.push(r),
            }
        }
        set.retain(|&n| n != self.bottom);
        set.sort_unstable();
        set.dedup();
        match set.len() {
            0 => self.bottom,
            1 if !self.is_part(set[0]) => set[0],
            _ => {
                if let Some(n) = self.join_memo.get(&set) {
                    return self.resolve(*n);
                }
                let by = self.few(&set);
                let n = self.thunk(Op::Join(by));
                self.join_base.insert(n, set.clone());
                self.join_memo.insert(set, n);
                n
            }
        }
    }

    /// `join` of two: the hot one (every slot two arms merge). A side whose
    /// members the other already holds is the other, found by a merge of
    /// the two sorted member sets, with no sort and no memo probe.
    fn join2(&mut self, a: N, b: N) -> N {
        let (a, b) = (self.resolve(a), self.resolve(b));
        if a == b || b == self.bottom {
            return a;
        }
        if a == self.bottom {
            return b;
        }
        let key = if a < b { (a, b) } else { (b, a) };
        if let Some(&n) = self.join2_memo.get(&key) {
            return self.resolve(n);
        }
        let n = self.join2_fresh(a, b);
        self.join2_memo.insert(key, n);
        n
    }

    fn join2_fresh(&mut self, a: N, b: N) -> N {
        let (ua, ub) = ([a], [b]);
        let sa: &[N] = self.join_base.get(&a).map_or(&ua, |v| v.as_slice());
        let sb: &[N] = self.join_base.get(&b).map_or(&ub, |v| v.as_slice());
        // one walk says whether a side holds the other, before anything is built
        let (mut i, mut j) = (0, 0);
        let (mut a_has_b, mut b_has_a) = (true, true);
        while (a_has_b || b_has_a) && (i < sa.len() || j < sb.len()) {
            match (sa.get(i), sb.get(j)) {
                (Some(x), Some(y)) if x == y => (i, j) = (i + 1, j + 1),
                (Some(x), Some(y)) if x < y => (b_has_a, i) = (false, i + 1),
                (Some(_), None) => (b_has_a, i) = (false, i + 1),
                _ => (a_has_b, j) = (false, j + 1),
            }
        }
        if a_has_b {
            return a;
        }
        if b_has_a {
            return b;
        }
        let mut set = Vec::with_capacity(sa.len() + sb.len());
        let (mut i, mut j) = (0, 0);
        while i < sa.len() || j < sb.len() {
            match (sa.get(i), sb.get(j)) {
                (Some(x), Some(y)) if x == y => {
                    set.push(*x);
                    (i, j) = (i + 1, j + 1);
                }
                (Some(x), Some(y)) if x < y => {
                    set.push(*x);
                    i += 1;
                }
                (Some(x), None) => {
                    set.push(*x);
                    i += 1;
                }
                (_, Some(y)) => {
                    set.push(*y);
                    j += 1;
                }
                (None, None) => unreachable!(),
            }
        }
        set.retain(|&n| n != self.bottom);
        match set.len() {
            0 => self.bottom,
            1 => set[0],
            _ => {
                if let Some(n) = self.join_memo.get(&set) {
                    return self.resolve(*n);
                }
                let by = self.few(&set);
                let n = self.thunk(Op::Join(by));
                self.join_base.insert(n, set.clone());
                self.join_memo.insert(set, n);
                n
            }
        }
    }

    /// A key the program names: a position below it is not `Far`.
    pub fn note_key(&mut self, k: &str) {
        if !self.keys.contains(k) {
            self.keys.insert(k.to_string());
        }
    }

    /// A list length or index the program names (`lclamp` covers it).
    pub fn note_len(&mut self, n: usize) {
        self.l0 = self.l0.max(n);
    }

    pub fn note_step(&mut self, st: &Step) {
        let idx = |i: i64| i.unsigned_abs() as usize + 1;
        match st {
            Step::W(Hop::Keys(ks)) => ks.iter().for_each(|k| self.note_key(k)),
            Step::UnderKey(k) | Step::W(Hop::Hash(k) | Hop::Default(k)) | Step::P(PStep::HashKey(k)) => self.note_key(k),
            Step::W(Hop::Index(i)) | Step::P(PStep::ArrayIndex(i)) => self.note_len(idx(*i)),
            Step::P(PStep::Slot(k) | PStep::Tail(k)) => self.note_len(*k as usize + 1),
            Step::P(PStep::List(ListOp::Cut { at, len })) => self.note_len(idx(i64::from(*at)) + idx(i64::from(len.unwrap_or(0)))),
            Step::P(PStep::List(ListOp::Run { from, to })) => self.note_len(idx(i64::from(*from)).max(idx(i64::from(*to)))),
            _ => {}
        }
    }

    /// The least list index no position names: a store whose positions were
    /// named by a lower one has to start again.
    pub fn index_clamp(&self) -> usize {
        self.lclamp()
    }

    fn lclamp(&self) -> usize {
        self.l0.max(8)
    }

    pub fn read(&mut self, base: N, path: &[Step]) -> N {
        for st in path {
            self.note_step(st);
        }
        let mut n = base;
        for st in path {
            let b = self.resolve(n);
            if b == self.bottom {
                return self.bottom;
            }
            // read twice is read once: a loop's own copy of a copy is one node
            if matches!(&self.ops[b as usize], Op::Read(_, last) if st.adds_nothing_after(last)) {
                n = b;
                continue;
            }
            // Storing a join stores each of its members (`stored` is additive,
            // as is dropping what is absent), so a loop that copies what it
            // joins with its last copy makes no new cell each round.
            if let (Step::P(PStep::Stored | PStep::Present), Some(of)) = (st, self.join_base.get(&b).cloned()) {
                let step = MemberStep::Read(st.clone());
                let stored: Vec<N> = of.iter().map(|&m| self.part_by_member(m, &step, &mut |s, m| s.read(m, std::slice::from_ref(st)))).collect();
                n = self.join_of(&stored);
                continue;
            }
            n = match self.read_memo.get(&(b, st.clone())) {
                Some(m) => *m,
                None => {
                    let m = self.thunk(Op::Read(b, st.clone()));
                    self.read_memo.insert((b, st.clone()), m);
                    m
                }
            };
        }
        n
    }

    /// The right sides nobody has typed that the write `n` (an `extend`
    /// cell) looked into, by their spelling: a write through one is exact
    /// only once it is typed.
    pub fn lazy_written(&self, n: N) -> Vec<String> {
        self.lazy_written.get(&self.resolve(n)).map_or(vec![], |xs| xs.iter().map(|x| x.0.to_string()).collect())
    }

    pub fn extend(&mut self, base: N, path: Vec<Step>, v: N) -> N {
        if path.is_empty() {
            return v;
        }
        for st in &path {
            self.note_step(st);
        }
        let key = (self.resolve(base), path, self.resolve(v));
        if let Some(n) = self.ext_memo.get(&key) {
            return *n;
        }
        let n = self.thunk(Op::Extend(key.0, key.1.clone(), key.2));
        self.sites.insert(n, key.clone());
        self.ext_memo.insert(key, n);
        n
    }

    /// Takes `c` out of the memo its equation is found by, and what two lists
    /// came to, which may name it.
    fn forget(&mut self, c: N) {
        self.keys_met.forget_runs();
        fn drop_from<Q: std::hash::Hash + Eq>(memo: &mut HashMap<Q, N>, key: &Q, c: N) -> bool {
            let held = memo.get(key) == Some(&c);
            if held {
                memo.remove(key);
            }
            held
        }
        match &self.ops[c as usize] {
            // a join is found by all its members (`join_of`), of which it reads
            // few
            Op::Join(few) => {
                if drop_from(&mut self.join_memo, self.join_base.get(&c).unwrap_or(few), c) {
                    self.join2_memo.clear();
                    self.escaped_memo.clear();
                }
            }
            Op::Part(set) => {
                drop_from(&mut self.part_memo, set, c);
            }
            Op::Read(b, st) => {
                drop_from(&mut self.read_memo, &(*b, st.clone()), c);
            }
            Op::Extend(b, p, v) => {
                if drop_from(&mut self.ext_memo, &(*b, p.clone(), *v), c) {
                    self.escaped_memo.clear();
                }
            }
            Op::When(b, g, v) => {
                drop_from(&mut self.when_memo, &(*b, g.clone(), *v), c);
            }
            Op::Settled(b, own, v) => {
                drop_from(&mut self.settled_memo, &(*b, own.clone(), *v), c);
            }
            Op::Below(site) => {
                drop_from(&mut self.below_memo, site, c);
            }
            // found by no memo of their own
            Op::Const | Op::Hole | Op::Alias(_) | Op::Ctor(_) | Op::Grows(_) => {}
        }
    }

    /// Joins of cells made from `from` on are found by no later join, nor by
    /// what two lists came to.
    fn forget_joins_from(&mut self, from: N) {
        if (from as usize) == self.ops.len() {
            return;
        }
        self.keys_met.forget_runs();
        self.join_memo.retain(|_, n| *n < from);
        self.part_memo.retain(|_, n| *n < from);
        self.join2_memo.retain(|_, n| *n < from);
        self.escaped_memo.retain(|_, n| *n < from);
    }

    pub fn when(&mut self, subject: N, g: Guard, then: N) -> N {
        let key = (self.resolve(subject), g, self.resolve(then));
        if let Some(n) = self.when_memo.get(&key) {
            return *n;
        }
        // what stands above the atom is asked of its value (`name_under`)
        if let Guard::Atom(text) = &key.1 {
            if !self.opaque.contains_key(text.as_str()) {
                if let Some(v) = self.cfg.engine.read_spelled(text) {
                    self.keep_opaque(&super::ty::Opaque::of(text.clone(), v));
                }
            }
        }
        let n = self.thunk(Op::When(key.0, key.1.clone(), key.2));
        self.when_memo.insert(key, n);
        n
    }

    /// `n` with each invocant of `own` it holds the object `to` is.
    pub fn settle_invocants(&mut self, n: N, own: &Name, to: N) -> N {
        let key = (self.resolve(n), own.clone(), self.resolve(to));
        if let Some(n) = self.settled_memo.get(&key) {
            return *n;
        }
        let n = self.thunk(Op::Settled(key.0, key.1.clone(), key.2));
        self.settled_memo.insert(key, n);
        n
    }

    fn hash_arm(form: u8, mut keys: Vec<(Name, Slot)>, rest: Option<(Slot, Slot)>, made: bool) -> Arm {
        keys.sort_by(|a, b| <(Name, Slot)>::order(&a.0, &b.0));
        keys.dedup_by(|a, b| a.0 == b.0);
        Arm::Hash { form, keys: Keys::new(keys), rest, made }
    }

    /// A hash literal of the program, over terms that may not have a value.
    pub fn lit_hash(&mut self, form: u8, keys: Vec<(String, Slot)>, rest: Option<(Slot, Slot)>, made: bool) -> N {
        for (k, _) in &keys {
            self.note_key(k);
        }
        let arm = Self::hash_arm(form, keys.into_iter().map(|(k, s)| (k.into(), s)).collect(), rest, made).map_slots(&mut |s| Slot { n: self.resolve(s.n), ..s });
        self.thunk(Op::Ctor(arm))
    }

    /// A list literal of the program.
    pub fn lit_seq(&mut self, form: u8, slots: Vec<Slot>, rest: u32, made: bool) -> N {
        self.note_len(slots.len());
        let arm = Arm::seq(form, slots, rest, made).map_slots(&mut |s| Slot { n: self.resolve(s.n), ..s });
        self.thunk(Op::Ctor(arm))
    }

    /// The literal's value this round: bottom while a slot it needs is
    /// bottom; a maybe key or a repeated part whose value is bottom is not
    /// there (a repeated part then repeats zero times). Bottom never sits
    /// in a slot, but for one that holds the literal itself (`holds_itself_at`
    /// of the literal's own cell): a value that holds itself is a value,
    /// the μ, whether it was written or spelled.
    fn ctor_val(&mut self, vals: &[Val], c: N, arm: Arm) -> Val {
        let mut v = Self::built(arm, |n| {
            let v = self.cur(vals, n);
            match v.is_bottom() {
                true if self.slot_holds(vals, c, n) => Part::Itself,
                true => Part::Nothing,
                false if v.is_absent_only() => Part::Absent,
                false => Part::Value,
            }
        });
        // One spelling of a long open list, the one a join of it has.
        v.arms = v.arms.renamed(|a| self.cut_open(a.clone()));
        v
    }

    /// What a part handed in closed holds.
    fn closed_part(&self, vals: &[Val], n: N) -> Part {
        let n = self.resolve(n);
        // a part of a recursion still being laid is taken to have a value
        if !self.frozen[n as usize] {
            return Part::Value;
        }
        let v = self.get(vals, n);
        match v.is_bottom() {
            true => Part::Nothing,
            false if v.is_absent_only() => Part::Absent,
            false => Part::Value,
        }
    }

    /// The one constructor of a container over what each of its parts holds.
    fn built(arm: Arm, mut part: impl FnMut(N) -> Part) -> Val {
        let arm = match arm {
            Arm::Hash { form, keys, rest, made } => {
                let mut holds = |s: Slot| !matches!(part(s.n), Part::Nothing | Part::Itself);
                let rest = rest.filter(|(k, v)| holds(*k) && holds(*v));
                let mut gone = Vec::new();
                for (k, s) in &keys {
                    match part(s.n) {
                        Part::Nothing => return Val::default(),
                        // a key that can only be missing says nothing a hash
                        // without a rest does not; beside a rest it says the
                        // rest does not cover it, and stays
                        Part::Absent if rest.is_none() => gone.push(k),
                        Part::Absent | Part::Itself | Part::Value => {}
                    }
                }
                let kept = match gone.is_empty() {
                    true => keys,
                    false => keys.iter().filter(|(k, _)| gone.binary_search_by(|g| <(Name, Slot)>::order(g, k)).is_err()).cloned().collect(),
                };
                Arm::Hash { form, keys: kept, rest, made }
            }
            Arm::Seq { form, slots, rest, made, .. } => {
                let pfx = slots.len() - rest as usize;
                let mut group_ok = true;
                for (i, s) in slots.iter().enumerate() {
                    if part(s.n) != Part::Nothing {
                        continue;
                    }
                    if i >= pfx {
                        group_ok = false;
                    } else {
                        return Val::default();
                    }
                }
                if group_ok {
                    Arm::seq(form, slots, rest, made)
                } else {
                    Arm::seq(form, slots[..pfx].to_vec(), 0, made)
                }
            }
            a => a,
        };
        Val { arms: Arms::one(arm), ..Val::default() }
    }

    // ---------- evaluation ----------

    /// `op_c(S)`: the cell's equation over the table as it stands. It may
    /// make cells; one it made reads as its own equation over `S`
    /// (`cur`), whose operands are older than it, so the reading ends.
    /// `Op::Join` at `c` over just `members` (resolved), as `eval` would
    /// fold them; the reads go unlogged, the caller names the whole set. Not
    /// cut: a member that did not move may take in arms of those that did.
    fn join_members(&mut self, vals: &[Val], c: N, members: &[N]) -> Val {
        self.stats.evals += 1;
        self.cell_evals[c as usize] += 1;
        let held: Vec<Val> = members.iter().map(|&b| self.cur_unlogged(vals, b)).collect();
        let v = self.join_all(Val::default(), &held);
        self.form(v)
    }

    fn eval(&mut self, vals: &[Val], c: N) -> Val {
        crate::util::stack::with_stack_headroom(|| self.eval_cell(vals, c))
    }

    /// What the read `st` of `v` knows inline, joined with the slots it names.
    fn read_through(&mut self, vals: &[Val], v: &Val, st: &Step, base: N) -> Val {
        let (acc, mut ids) = self.read_val(v, st, base);
        ids.sort_unstable();
        ids.dedup();
        let held: Vec<Val> = ids.into_iter().map(|p| self.cur(vals, p)).collect();
        self.join_all(acc, &held)
    }

    /// `PStep::Lookup` of the pair `v`: each text the key may be reads the
    /// part it names, and a key that may be anything else reads any part, or
    /// one that is not there. The second is above the first for every text,
    /// so a key still growing never takes an answer back.
    fn looked_up(&mut self, vals: &[Val], v: &Val, by: LookupBy) -> Val {
        if v.is_bottom() {
            return Val::default();
        }
        let unnamed = Val { open: Some(Beside::Anything), abs: Abs::from_flags(true, false), ..Val::default() };
        let [Arm::Seq { form: 0, slots, .. }] = &v.arms[..] else { return self.norm(unnamed) };
        let [held, key] = slots[..] else { return self.norm(unnamed) };
        let key = self.cur(vals, key.n);
        let key = self.opened(vals, key);
        if key.is_bottom() {
            return Val::default();
        }
        let named = self.texts_of(&key).and_then(|texts| texts.iter().map(|t| by.at(t)).collect::<Option<Vec<PStep>>>());
        if let Some(steps) = named {
            let parts: Vec<Val> = steps
                .into_iter()
                .map(|s| {
                    let part = self.read(held.n, &[Step::P(s)]);
                    self.cur(vals, part)
                })
                .collect();
            return self.join_all(Val::default(), &parts);
        }
        let of = self.cur(vals, held.n);
        let mut of = self.opened(vals, of);
        if of.is_bottom() {
            return of;
        }
        // The other sort of container dies there.
        let lists_are_maps = self.cfg.rules.list_into_map;
        of.arms = of.arms.kept(|a| match a {
            Arm::Seq { .. } => by != LookupBy::Key || lists_are_maps,
            Arm::Hash { .. } => by != LookupBy::Index,
            _ => true,
        });
        let any = self.read_through(vals, &of, &Step::P(PStep::Element), held.n);
        let missing = Val { abs: Abs::from_flags(true, false), ..Val::default() };
        self.join_all(any, &[missing])
    }

    /// Every text `v` may be, where it is known by them: `undef` is `''`.
    fn texts_of(&self, v: &Val) -> Option<Vec<String>> {
        if v.top || v.open.is_some() || v.never {
            return None;
        }
        let said = v.arms.iter().map(|a| match a {
            Arm::Atom(x) => self.opaque.get(&**x)?.as_ref().and_then(|v| self.cfg.engine.text_of(v)),
            _ => None,
        });
        said.chain((v.abs != Abs::Proven).then(|| Some(String::new()))).collect()
    }

    fn eval_cell(&mut self, vals: &[Val], c: N) -> Val {
        self.stats.evals += 1;
        self.cell_evals[c as usize] += 1;
        let op = self.ops[c as usize].clone();
        let v = match op {
            Op::Const | Op::Hole | Op::Alias(_) => return self.val(vals, c),
            Op::Ctor(arm) => self.ctor_val(vals, c, arm),
            Op::Join(set) | Op::Part(set) | Op::Grows(set) => {
                let held: Vec<Val> = set.into_iter().map(|b| self.cur(vals, b)).collect();
                self.join_all(Val::default(), &held)
            }
            Op::Read(b, st) => {
                let v = match st.key_read() {
                    Some(k) => self.cur_key(vals, b, k),
                    None => self.cur(vals, b),
                };
                // a step on the marks alone leaves a location one: the
                // reference exists before anything is in what it names
                let v = match &st {
                    Step::Single | Step::P(PStep::Defined | PStep::Stored | PStep::Present | PStep::Unblessed) => v,
                    _ => self.opened(vals, v),
                };
                // idempotent projections answer their base
                let fixed = match &st {
                    Step::P(PStep::Defined) => v.abs == Abs::Proven,
                    Step::P(PStep::Stored | PStep::Present) => v.abs == Abs::Proven,
                    Step::P(PStep::Values) => v.abs == Abs::Proven && v.open.is_none() && !v.arms.is_empty() && v.arms.iter().all(|a| matches!(a, Arm::Seq { form: 1, made: true, .. })),
                    _ => false,
                };
                if fixed {
                    return v;
                }
                // a list op counts what its operand holds, so it looks at
                // the slots' own values
                if let Step::P(PStep::List(op)) = &st {
                    let v = self.lazy_opened(&v).into_owned();
                    let l = self.list_op(vals, &v, *op, b);
                    return self.norm(l);
                }
                if let Step::P(PStep::Lookup(by)) = &st {
                    return self.looked_up(vals, &v, *by);
                }
                if let Step::P(PStep::Every(passed)) = &st {
                    let v = self.lazy_opened(&v).into_owned();
                    let l = self.every_passed(vals, &v, *passed);
                    return self.norm(l);
                }
                if let Step::P(PStep::Entries(form, gives)) = &st {
                    let l = self.entries(vals, &v, c, *form, gives);
                    return self.norm(l);
                }
                self.read_through(vals, &v, &st, b)
            }
            Op::Extend(b, path, v) => {
                // a write happens once its value exists; a value that names
                // the write's own result is the container, which exists as
                // the base does (read before the write lands): laid at once,
                // and never without its base
                if v != self.novalue && self.cur(vals, v).is_bottom() && !self.holds_itself_at(vals, c, v) {
                    return Val::default();
                }
                let bv = self.cur(vals, b);
                if bv.is_bottom() && v != self.novalue && self.holds_itself_at(vals, c, v) {
                    return Val::default();
                }
                let bv = self.opened(vals, bv);
                self.lay(vals, bv, &path, v, &Site { e: c, pi: vec![] })
            }
            Op::Below(site) => {
                let (b, path, v) = self.sites[&site.e].clone();
                if v != self.novalue && self.cur(vals, v).is_bottom() && !self.holds_itself_at(vals, site.e, v) {
                    return Val::default();
                }
                let bv = self.at(vals, b, &site.pi);
                self.lay(vals, bv, &path, v, &site)
            }
            Op::Settled(b, own, to) => {
                let v = self.cur(vals, b);
                self.settled(vals, v, &own, to)
            }
            Op::When(s, Guard::Holds(own), t) => match self.holds_invocant(vals, s, &own.as_str().into()) {
                true => self.cur(vals, t),
                false => Val::default(),
            },
            Op::When(s, g, t) => {
                let sv = self.cur(vals, s);
                let sv = self.opened(vals, sv);
                if self.guard_may_hold(&sv, &g) {
                    self.cur(vals, t)
                } else {
                    Val::default()
                }
            }
        };
        self.cell_form(c, v)
    }

    /// `rank(v)` (design §3.2), compared lexicographically: top, then
    /// the names (`names_rank`; a join drops one only for a heavier one),
    /// then how many arms are maps (where a list is a map, one map takes in
    /// every list of its form, however long: `list_as_map`; no join turns a
    /// map back into a list), then the open lists' layout (a shorter prefix or group ranks higher: the join
    /// only shortens them, and the exact lists a layout takes in rank below
    /// one step of it), then every flag, arm, key, hoped mark and slot
    /// member. A join that changes a value raises it; a round asserts it.
    pub fn rank(&self, v: &Val) -> (u64, u64, u64, u64, u64) {
        const BIG: u64 = 1 << 32;
        if v.top {
            return (1, 0, 0, 0, v.abs.absent() as u64);
        }
        let mem = |s: &Slot| -> u64 {
            let n = self.resolve(s.n);
            if n == self.bottom {
                0
            } else {
                self.join_base.get(&n).map_or(1, |b| b.len() as u64)
            }
        };
        let b = |x: bool| x as u64;
        let mut layout = 0u64;
        let mut small = v.open.map_or(0, |b| 1 + b as u64) + b(v.abs.absent()) + b(v.never) + b(v.abs.undef() || v.open == Some(Beside::Anything));
        // `HashRef` is the any-hash's spelling (`insert_arm`): it counts as
        // that arm (hash, rest, any key, any value) and a half more, so the
        // any-hash spelled out rises to it and every hash above it, a hint
        // on its value included, rises from it
        let mut spellings = 0u64;
        for a in &v.arms {
            match a {
                Arm::Atom(x) if x == "HashRef" => {
                    small += 3 + 2 * mem(&Slot { n: self.unknown });
                    spellings += 1;
                }
                Arm::Atom(x) => small += if matches!(&**x, "Bool") { 1 } else { 2 },
                Arm::Class(_) => small += 2,
                Arm::Object { inside, .. } => small += 1 + mem(inside),
                // two of one sort join by their cells
                Arm::Loc { cell, made, .. } => small += 1 + mem(cell) + *made as u64,
                Arm::Hash { keys, rest, made, .. } => {
                    // how many keys are positions, and what all of them weigh:
                    // a list of keys is weighed once
                    const PLACE: u64 = 1 << 40;
                    let weighed = keys.printed(&|(k, s)| (place_in_list(k).is_some() as u64) * PLACE + 1 + mem(s));
                    small += 1 + weighed % PLACE + b(!made);
                    if let Some((k, x)) = rest {
                        small += 1 + mem(k) + mem(x);
                        // a position a join leaves unproven goes to the rest
                        if self.cfg.rules.list_into_map && self.rest_takes(k).0 {
                            layout += BIG - weighed / PLACE;
                        }
                    }
                }
                Arm::Seq { slots, rest, made, .. } => {
                    small += b(!made);
                    if *rest == 0 {
                        small += 1;
                    } else {
                        let p = (slots.len() - *rest as usize) as u64;
                        layout += 1 + (BIG - p) + (BIG - *rest as u64);
                    }
                    for s in slots {
                        small += mem(s);
                    }
                }
            }
        }
        let maps = v.arms.iter().filter(|a| is_map(a)).count() as u64;
        (0, self.names_rank(&v.arms), maps, layout, 2 * small + spellings)
    }

    /// What the names among the arms weigh (objects, strings): `String`
    /// weighs more than every string the join drops for it, however many
    /// there are; no join drops an object.
    fn names_rank(&self, arms: &[Arm]) -> u64 {
        // more than the strings a value can hold
        let many = (self.opaque.len() + 8) as u64 * TAG_RANKS;
        arms.iter()
            .map(|a| match self.is_string_arm(a) && !self.is_tag(a) {
                true => many,
                false => match self.opaque_facts(a).and_then(|f| f.tag.as_ref()) {
                    Some(tag) => tag.rank,
                    None => (self.is_tag(a) || !self.objects_of(a).is_empty()) as u64,
                },
            })
            .sum()
    }

    /// The site's write, laid on `bv` (the old value at the site's position):
    /// the hops below the position.
    fn lay(&mut self, vals: &[Val], bv: Val, path: &[Step], v: N, site: &Site) -> Val {
        if bv.top {
            return bv;
        }
        let d = site.pi.len();
        let WritePath { hops, mut how } = hops_of(path);
        // Below the place, what a write makes is held by reference.
        if d > 0 {
            how.form = 0;
        }
        let vt = (v != self.novalue).then_some(v);
        self.write_val(vals, &bv, &hops[d..], vt, how, site)
    }

    /// The old content at `pi` below `b`, read structurally (no absent or
    /// undef added): per position the slot of that arm class, or every slot
    /// the clamp folded (`Far`). Monotone
    /// in the base: a slot the join moved is read where it went. A position
    /// no arm holds reads bottom.
    fn at(&mut self, vals: &[Val], b: N, pi: &[Pos]) -> Val {
        let v = self.cur(vals, b);
        let mut v = self.opened(vals, v);
        for p in pi {
            // anything holds anything below it, and a write on it is anything
            if v.top {
                return v;
            }
            let slots: Vec<N> = match p {
                Pos::Far => {
                    let mut out = vec![];
                    for a in &self.read_arms(&v) {
                        match a {
                            // a key no program text names, listed or held
                            // by the rest
                            Arm::Hash { keys, rest, .. } => {
                                out.extend(keys.iter().filter(|(k, _)| !self.keys.contains(&**k)).map(|(_, s)| s.n));
                                out.extend(rest.iter().map(|(_, r)| r.n));
                            }
                            // every slot that may hold an index at or past the
                            // clamp: an open list's repeated part holds
                            // indexes without bound, so a layout the join
                            // coarsened still reads the content that moved there
                            Arm::Seq { slots, rest, .. } => {
                                let lc = self.lclamp();
                                let p = slots.len() - *rest as usize;
                                let open = *rest > 0;
                                out.extend(slots.iter().enumerate().filter(|(j, _)| *j >= lc || (open && *j >= p)).map(|(_, s)| s.n));
                            }
                            _ => {}
                        }
                    }
                    out
                }
                Pos::Key(c, _) | Pos::Slot(c, _) => {
                    let lc = self.lclamp();
                    let ra = self.read_arms(&v);
                    let mut hits: Vec<&Arm> = ra.iter().filter(|a| arm_class(a).map(|x| pos_class(x, lc)) == Some(*c)).collect();
                    if hits.len() > 1 {
                        self.stats.arm_class_dup += 1;
                    }
                    // an exact list the base no longer holds was taken in by
                    // the open list of its form (only a join merges lists);
                    // the long exact lists share one name, so the open list
                    // is read beside them whether or not one of them is left
                    if let ArmClass::SeqExact(f, n) = c {
                        if hits.is_empty() || *n as usize >= lc {
                            hits.extend(ra.iter().filter(|x| arm_class(x) == Some(ArmClass::SeqOpen(*f))));
                        }
                    }
                    let mut found = vec![];
                    for a in hits {
                    found.extend(match (Some(a), p) {
                        (Some(Arm::Hash { keys, rest, .. }), Pos::Key(_, k2)) => match keys.get(k2) {
                            Some((_, s)) => vec![s.n],
                            None => rest.iter().map(|(_, r)| r.n).collect(),
                        },
                        (Some(Arm::Seq { slots, rest: 0, .. }), Pos::Slot(_, j)) => slots.get(*j as usize).map(|s| s.n).into_iter().collect(),
                        // a slot is named by the first list index it holds, so a
                        // layout the join coarsened (shorter prefix, group
                        // dividing the old) reads the one slot that index now
                        // lies in: the old content, grown
                        (Some(Arm::Seq { slots, rest, .. }), Pos::Slot(_, j)) => {
                            let (j, r) = (*j as usize, *rest as usize);
                            let p = slots.len() - r;
                            vec![slots[if j < p { j } else { p + (j - p) % r }].n]
                        }
                        _ => vec![],
                    });
                    }
                    found
                }
            };
            let held: Vec<Val> = slots.into_iter().map(|n| self.cur(vals, n)).collect();
            let acc = self.join_all(Val::default(), &held);
            v = self.opened(vals, acc);
        }
        v
    }

    /// `v` with each location opened to its cell's arms held by reference
    /// (`referenced`): what a read, a write or a guard meets there. A join
    /// keeps the location, so a value that holds one stays inhabited while
    /// the cell it names is still being solved.
    fn opened(&mut self, vals: &[Val], v: Val) -> Val {
        if !v.arms.iter().any(|a| matches!(a, Arm::Loc { .. })) {
            return v;
        }
        let mut held = Vec::with_capacity(v.arms.len());
        for a in &v.arms {
            held.push(match a {
                Arm::Loc { hash, cell, made } => {
                    let cv = self.cur(vals, cell.n);
                    self.referenced(&cv, *hash, *made)
                }
                a => Val { arms: Arms::one(a.clone()), ..Val::default() },
            });
        }
        let out = self.join_all(Val { arms: Arms::default(), ..v }, &held);
        self.norm(out)
    }

    /// The position of a slot of arm `a` that a write lands below.
    fn pos_in(&mut self, a: &Arm, at: In) -> Pos {
        let c = pos_class(arm_class(a).expect("a write lands below a container arm"), self.lclamp());
        // a function of the index alone: the same index is named alike under
        // every value the base grows to (an exact list growing long, or
        // taken in by an open list)
        let far = match &at {
            In::Key(k) => !self.keys.contains(*k),
            In::Index(j) => *j >= self.lclamp(),
            In::Rest => true,
        };
        if far {
            self.stats.pos_clamped += 1;
            return Pos::Far;
        }
        match at {
            In::Key(k) => Pos::Key(c, k.to_string()),
            In::Index(j) => Pos::Slot(c, j as u32),
            In::Rest => Pos::Far,
        }
    }

    /// The cell of the write below `pos` of the site: one per (e, position
    /// path). Made in a round, it is evaluated in that round from the same
    /// values its parent read, so the slot naming it is never bottom (I1).
    fn below(&mut self, site: &Site, pos: Pos) -> N {
        let mut pi = site.pi.clone();
        pi.push(pos);
        let key = Site { e: site.e, pi };
        match self.below_memo.get(&key) {
            Some(n) => *n,
            None => {
                // the program grows as SCCs are built: the bound with it
                let cap = self.below_bound();
                // termination rests on this: the cells are finite (and each
                // cell's value climbs a lattice of finite height, `rank_bound`)
                assert!((self.below_memo.len() as u64) < cap, "write-below cells past the bound the positions allow ({cap}): a position name is not from the finite alphabet");
                let n = self.thunk(Op::Below(key.clone()));
                self.below_memo.insert(key, n);
                n
            }
        }
    }

    /// What a write that goes on by `rest` leaves in the slot `held` of arm
    /// `a`: the cell of the write there, or what the slot holds opened,
    /// where the write is an escape that ends on it.
    fn written_in(&mut self, vals: &[Val], site: &Site, a: &Arm, at: In, held: N, rest: &[Hop], vt: Option<N>) -> N {
        if vt.is_none() && *rest == [Hop::Unknown] {
            return self.escaped(vals, held);
        }
        let at = self.pos_in(a, at);
        self.below(site, at)
    }

    /// What a slot holds once an escape ended on it: each of its members
    /// opened, by one cell for the member wherever it is held. Opening is
    /// the same arm by arm and adds nothing the second time, so a member
    /// that stands opened stays, and an escape over every key of a hash
    /// (`$h{$k} =~ s/…//`) makes cells for the values nothing opened yet,
    /// not one for each key at each such write.
    ///
    /// The cells stay finite: one for each cell a slot may hold, and none for
    /// an opened one, stored again since or not.
    fn escaped(&mut self, vals: &[Val], slot: N) -> N {
        let slot = self.resolve(slot);
        if let Some(&n) = self.escaped_memo.get(&slot) {
            return self.resolve(n);
        }
        let members = self.join_base.get(&slot).cloned().unwrap_or_else(|| vec![slot]);
        let opened: Vec<N> = members
            .into_iter()
            .map(|m| {
                self.part_by_member(m, &MemberStep::Opened, &mut |s, m| match s.stands_opened(vals, m) {
                    true => m,
                    false => s.opening(m, Hop::Unknown),
                })
            })
            .collect();
        let n = self.join_of(&opened);
        self.escaped_memo.insert(slot, n);
        n
    }

    /// `n` once an escape ended on it.
    fn opening(&mut self, n: N, by: Hop) -> N {
        self.extend(n, vec![Step::W(by)], self.novalue)
    }

    /// Whether an escape of `m` adds nothing to it: it is one already, or
    /// its final value holds nothing to write to. A step on the marks alone
    /// leaves the arms, so an opened value stored is still opened: a loop
    /// that copies what it opens would name a new cell at each otherwise.
    fn stands_opened(&self, vals: &[Val], m: N) -> bool {
        let scalar = |a: &Arm| match a {
            Arm::Class(_) => true,
            Arm::Atom(x) => !self.lazy.contains(x) && !is_map(a) && !is_list(a),
            Arm::Hash { .. } | Arm::Seq { .. } | Arm::Loc { .. } | Arm::Object { .. } => false,
        };
        let mut m = self.resolve(m);
        let mut past: Vec<N> = Vec::new();
        while let (Op::Read(of, Step::P(PStep::Stored | PStep::Present)), false) = (&self.ops[m as usize], past.contains(&m)) {
            past.push(m);
            m = self.resolve(*of);
        }
        match &self.ops[m as usize] {
            Op::Extend(_, path, v) if *v == self.novalue && matches!(path[..], [Step::W(Hop::Unknown)]) => true,
            _ => self.frozen[m as usize] && self.get(vals, m).arms.iter().all(scalar),
        }
    }

    /// The write-below cells the program can name: per static write, one per
    /// position path no longer than its hops, each position from a finite
    /// alphabet (the program's keys in each hash form, `Far`, and a slot
    /// index under the clamp of each arm class, exact lengths past the clamp
    /// sharing one class). Saturating: a bound, not a count.
    fn below_bound(&self) -> u64 {
        let lc = self.lclamp() as u64;
        let forms = 2u64;
        let classes = forms * (1 + 1 + (lc + 1));
        let p = forms * self.keys.len() as u64 + 1 + classes * lc;
        let mut total = 0u64;
        let mut per = 0u64;
        let mut pk = 1u64;
        for n in self.sites.of_hops().iter().skip(1) {
            pk = pk.saturating_mul(p);
            per = per.saturating_add(pk);
            total = total.saturating_add(per.saturating_mul(*n));
        }
        total.max(1)
    }

    pub fn guard_may_hold(&mut self, v: &Val, g: &Guard) -> bool {
        if v.top {
            return true;
        }
        // a value nobody typed yet may be anything a guard asks for
        if self.holds_lazy(v) {
            self.see_lazy(v);
            return true;
        }
        match g {
            Guard::Is(c) => {
                let on = Arm::Class(c.named(|c| c.as_str().into()));
                v.arms.iter().any(|a| *a.bare() == on)
            }
            Guard::Object(class) => v.arms.iter().any(|a| self.objects_of(a).iter().any(|x| x.class == *class)),
            Guard::Atom(c) => {
                let on = Arm::Atom(c.as_str().into());
                v.arms.iter().any(|a| *a.bare() == on || self.name_under(&on, a))
            }
            Guard::Open => v.open.is_some(),
            Guard::Length(lengths) => {
                v.open.is_some()
                    || v.arms.iter().any(|a| match a {
                        Arm::Seq { form: 1, slots, rest, .. } => lengths.may_admit(slots.len() as u32 - rest, *rest > 0),
                        _ => true,
                    })
            }
            Guard::Text(texts) => {
                v.open.is_some()
                    || v.abs != Abs::Proven && texts.admits("")
                    || v.arms.iter().any(|a| match a {
                        Arm::Atom(x) => self
                            .opaque
                            .get(&**x)
                            .and_then(Option::as_ref)
                            .is_none_or(|v| self.cfg.engine.may_be_text(v, texts)),
                        _ => true,
                    })
            }
            Guard::Kind(test) => v.open.is_some() || v.abs != Abs::Proven && test.stands_of_null() || v.arms.iter().any(|a| test.may_stand(self.may_be(a))),
            Guard::Holds(own) => v.arms.iter().any(|a| self.is_invocant_of(a, &own.as_str().into())),
            Guard::Uncased => {
                v.open.is_some()
                    || v.arms.iter().any(|a| match &*a.bare() {
                        Arm::Class(_) => false,
                        Arm::Atom(x) => !self.opaque.get(&**x).and_then(Option::as_ref).is_some_and(|v| self.cfg.engine.says_its_class(v)),
                        _ => true,
                    })
            }
        }
    }

    // ---------- the join ----------

    /// The join of two values. Width is a rule of the join: the answer is
    /// in the form it prints in.
    pub fn join_vals_into(&mut self, acc: &mut Val, v: &Val) {
        *acc = self.join_all(std::mem::take(acc), std::slice::from_ref(v));
        if acc.arms.len() > self.cfg.width_cap {
            let w = self.widened(std::mem::take(acc));
            *acc = w;
        }
    }

    /// The join of `acc` and every one of `more`, in one step
    /// (`joining`).
    fn join_all(&mut self, acc: Val, more: &[Val]) -> Val {
        self.joining(acc, |core, under, acc| more.iter().for_each(|v| core.join_arms(under, acc, v)))
    }

    /// `arms` as a value holds them: joined with each other, in one step.
    fn joined(&mut self, arms: impl IntoIterator<Item = Arm>) -> Arms {
        self.joining(Val::default(), |core, under, _| arms.into_iter().for_each(|a| core.insert_arm(under, a))).arms
    }

    /// `acc` after everything `put` joins into it: a cell for each slot of
    /// the answer, and none for a slot of a value on the way. A cell on the
    /// way holds every member before it, so the cells n values would make
    /// name n^2 members, each evaluated every round. Arms join arms only
    /// here (`Underway`).
    fn joining(&mut self, mut acc: Val, put: impl FnOnce(&mut Core, &mut Underway, &mut Val)) -> Val {
        let passing = Passing::begin(self.hope, self.numeric);
        let mut under = Underway::over(std::mem::take(&mut acc.arms), &passing);
        assert!(self.passing.replace(passing).is_none(), "a join of many reads nothing");
        put(self, &mut under, &mut acc);
        acc.arms = under.done();
        let passing = self.passing.take().expect("the join under way");
        if !passing.is_empty() {
            self.name_passing(&mut acc, &passing);
        }
        self.keep_lists(acc)
    }

    /// `v`, its long hashes made of the lists the store keeps (`keys_met`).
    fn keep_lists(&mut self, mut v: Val) -> Val {
        if v.arms.iter().any(|a| matches!(a, Arm::Hash { keys, .. } if keys.is_long())) {
            let met = &mut self.keys_met;
            v.arms = v.arms.renamed(|a| match a {
                Arm::Hash { form, keys, rest, made } => Arm::Hash { form: *form, keys: met.one_of(keys), rest: *rest, made: *made },
                a => a.clone(),
            });
        }
        v
    }

    /// `acc` with a cell for each slot that names a join under way.
    fn name_passing(&mut self, acc: &mut Val, passing: &Passing) {
        acc.arms = acc.arms.renamed(|a| a.map_passing(&mut |s| {
            let Some(met) = passing.met(s.n) else { return s };
            self.charge(met.len() as u64, 0);
            let mut of: Vec<N> = met.into_iter().map(|(n, proven)| if proven { self.without_hope(n) } else { n }).collect();
            of.sort_unstable();
            of.dedup();
            Slot { n: self.join(&of) }
        }));
    }

    /// `join` of two inside a join of many.
    fn pass(&mut self, a: N, b: N) -> N {
        let (a, b) = (self.resolve(a), self.resolve(b));
        if a == b || b == self.bottom {
            return a;
        }
        if a == self.bottom {
            return b;
        }
        let join_base = &self.join_base;
        // a side that holds the other is the join, which it is a cell of
        // already; so is what an earlier join made of the two, and lists of
        // slots met before need no meeting again (`keys_met`)
        if !is_passing(a) && !is_passing(b) {
            if let Some(&n) = self.join2_memo.get(&(a.min(b), a.max(b))) {
                return self.resolve(n);
            }
            let of = |n: N| join_base.get(&n).map(|b| b.as_slice());
            for (all, some) in [(a, b), (b, a)] {
                if let Some(all_of) = of(all) {
                    let own = [some];
                    let some = of(some).unwrap_or(&own);
                    if some.len() <= all_of.len() && some.iter().all(|m| all_of.binary_search(m).is_ok()) {
                        return all;
                    }
                }
            }
        }
        let passing = self.passing.as_mut().expect("a join of many is under way");
        passing.join(a, b, |n| join_base.get(&n).map(|b| b.as_slice()))
    }

    /// The join of two values of cell `c`, in the form it holds them in.
    fn join_cell_into(&mut self, c: N, acc: &mut Val, v: &Val) {
        match self.is_part(c) {
            true => *acc = self.join_all(std::mem::take(acc), std::slice::from_ref(v)),
            false => self.join_vals_into(acc, v),
        }
    }

    /// One step of a join of many, which its caller widens once at the end
    /// (`norm`): a member yet to come may take in arms that would pass the
    /// cap before it, and members come in no order that means anything
    /// (Lean: `Afresh.end_cap_exact`, `fold_cap_wrong`).
    /// `acc` holds what the values say beside their arms, which are `under`.
    fn join_arms(&mut self, under: &mut Underway, acc: &mut Val, v: &Val) {
        // Top absorbs every shape, never absence
        if acc.top || v.top {
            let abs = acc.abs.join(v.abs).without_undef();
            *acc = Val { open: Some(Beside::Anything), abs, arms: Arms::default(), never: false, top: true };
            under.clear();
            return;
        }
        // the join's identity takes the other side whole where its arms are
        // a join's already: one arm, or arms in order (only a join sorts)
        if under.is_empty() && acc.is_bottom() && !acc.never && (v.arms.len() < 2 || v.arms.is_sorted_by(|a, b| a.key_cmp(b).is_lt())) {
            let mut w = v.clone();
            if w.open == Some(Beside::Anything) {
                w.abs = w.abs.without_undef();
            }
            under.take(std::mem::take(&mut w.arms));
            *acc = w;
        } else {
            acc.open = acc.open.max(v.open);
            acc.never |= v.never;
            acc.abs = acc.abs.join(v.abs);
            if acc.open == Some(Beside::Anything) {
                acc.abs = acc.abs.without_undef();
            }
            for a in &v.arms {
                self.insert_arm(under, a.clone());
            }
        }
    }

    fn insert_arm(&mut self, under: &mut Underway, t: Arm) {
        // one value, one spelling, one a merge made too
        let t = self.spelled(t);
        let t = match self.ons.is_empty() {
            true => t,
            false => self.with_its_twin(under, t),
        };
        // a shape is not looked up: its key is the text of all its keys, and
        // the join below finds an equal one anyway
        if self.stands_alone(&t) {
            let string = Arm::Atom("String".into());
            if t == string {
                under.take_out(|a| self.is_tag(a));
            } else if self.is_tag(&t) && under.holds(&string) {
                return;
            }
            if under.holds(&t) {
                return;
            }
            match self.opaque_facts(&t).is_some_and(|f| f.tag.is_some()) {
                true => under.join_in(t, |held, new| self.one_tag(held, new)),
                false => under.place(t),
            }
            return;
        }
        under.join_in(t, |held, new| {
            if self.stands_alone(held) {
                return None;
            }
            let made = self.precise(held, new)?;
            Some(self.spelled(made))
        });
    }

    /// Two `ref` strings of one place joined. A loop reads the operand as it
    /// grows and its answer keeps what every round said, so a string for each
    /// round would say how the rounds went.
    fn one_tag(&mut self, a: &Arm, b: &Arm) -> Option<Arm> {
        let (Arm::Atom(x), Arm::Atom(y)) = (a, b) else { return None };
        let at = |x: &Name| Some(self.opaque_facts.get(x)?.tag.as_ref()?.site.as_str());
        if at(x)? != at(y)? {
            return None;
        }
        let one = self.cfg.engine.tags_joined(self.opaque.get(x)?.as_ref()?, self.opaque.get(y)?.as_ref()?)?;
        self.keep_opaque(&one);
        Some(Arm::Atom(one.text.as_str().into()))
    }

    /// `t`, an object, joined with the arm `under` has for the same class,
    /// taken out: one object of a class, holding what either holds, and
    /// anything where one says nothing of its inside. No other class's
    /// object is joined, whichever stands above the other.
    fn with_its_twin(&mut self, under: &mut Underway, t: Arm) -> Arm {
        let any = Slot { n: self.unknown };
        let (on, inside) = match &t {
            Arm::Object { on, inside } => (on.clone(), *inside),
            Arm::Class(c) => (On::Class(c.clone()), any),
            Arm::Atom(x) if !self.objects_of(&t).is_empty() => (On::Whole(x.clone()), any),
            _ => return t,
        };
        let held = match (under.held_on(&on), &t) {
            (Some(held), _) => held,
            (None, Arm::Object { .. }) if under.holds(&on.bare()) => any,
            _ => return t,
        };
        under.take_out(|a| match a {
            Arm::Object { on: o, .. } => *o == on,
            a => *a == on.bare(),
        });
        let t = Arm::Object { inside: self.slot_join(held, inside), on };
        self.respelled(&t).unwrap_or(t)
    }

    /// `t` as a value holds it: in its one spelling, its lists cut and a
    /// map's keys settled against its rest.
    fn spelled(&mut self, t: Arm) -> Arm {
        let t = self.respelled(&t).unwrap_or(t);
        match t {
            Arm::Hash { form, keys, rest, made } if self.cfg.rules.list_into_map => {
                let t = self.keys_beside_rest(form, keys, rest, made);
                self.respelled(&t).unwrap_or(t)
            }
            t => self.cut_open(t),
        }
    }

    fn slot_join(&mut self, a: Slot, b: Slot) -> Slot {
        Slot { n: self.join(&[a.n, b.n]) }
    }

    /// What the engine says of the value `a` holds whole; `None` for any
    /// other arm.
    fn opaque_facts(&self, a: &Arm) -> Option<&OpaqueFacts> {
        match a {
            Arm::Atom(x) => self.opaque_facts.get(x),
            Arm::Class(_) | Arm::Hash { .. } | Arm::Seq { .. } | Arm::Loc { .. } | Arm::Object { .. } => None,
        }
    }

    /// Whether no shape joins `a`: an object, a string, or another value
    /// held whole (a pass's name, a code reference). A union may hold
    /// hundreds of these, one for each unsolved write to a slot, so a join
    /// must not weigh each against every other.
    fn stands_alone(&self, a: &Arm) -> bool {
        matches!(a, Arm::Class(_) | Arm::Object { .. }) || matches!(a, Arm::Atom(x) if x == "String") || self.opaque_facts(a).is_some()
    }

    /// The classes `a` is an object of, all at once: its own, or an opaque
    /// atom's; none where it is no object.
    fn objects_of<'a>(&'a self, a: &'a Arm) -> &'a [ObjectOf<Name>] {
        let facts = match a {
            Arm::Class(c) | Arm::Object { on: On::Class(c), .. } => return std::slice::from_ref(c),
            Arm::Object { on: On::Whole(x), .. } => self.opaque_facts.get(x),
            a => self.opaque_facts(a),
        };
        facts.map_or(&[], |f| &f.objects)
    }

    /// A string: `String`, or an atom the engine holds as one (a tag).
    fn is_string_arm(&self, a: &Arm) -> bool {
        matches!(a, Arm::Atom(x) if &**x == "String") || self.opaque_facts(a).is_some_and(|f| f.string)
    }

    /// A string that says what it names (`ref $x`), short of `String`.
    fn is_tag(&self, a: &Arm) -> bool {
        self.is_string_arm(a) && !matches!(a, Arm::Atom(x) if &**x == "String")
    }

    /// The one spelling of a container of anything, where `a` is the other:
    /// `HashRef` for the hash, the list with one unknown rest for the array
    /// (a list join's answers are lists, so `ArrayRef` reads back from it).
    fn respelled(&self, a: &Arm) -> Option<Arm> {
        match a {
            Arm::Atom(x) if x == "ArrayRef" => Some(Arm::seq(0, vec![Slot { n: self.unknown }], 1, false)),
            Arm::Object { on, inside } => (inside.n == self.unknown).then(|| on.bare()),
            a => self.is_any_hash_arm(a).then(|| Arm::Atom("HashRef".into())),
        }
    }

    /// What a read of a hash's keys gives where the hash says `k` of them. A
    /// key is a string wherever a hash is not also a list, whatever was
    /// written as one, so a hash of anything answers alike in both its
    /// spellings (`respelled`).
    fn key_read(&mut self, k: N) -> N {
        match self.cfg.rules.list_into_map {
            true => k,
            false => self.atom("String"),
        }
    }

    /// The hash with no keys whose rest takes anything to anything: the
    /// value `HashRef` spells (`Value::is_any_hash`).
    fn is_any_hash_arm(&self, a: &Arm) -> bool {
        matches!(a, Arm::Hash { form: 0, keys, rest: Some((k, v)), made: false } if keys.is_empty() && k.n == self.unknown && v.n == self.unknown)
    }

    /// Whether `y` takes `x` in, for two different arms with no parts: the
    /// one order the join absorbs by (`precise`) and values compare by
    /// (`arm_le`). No object takes another in, whichever class stands above
    /// the other, and none takes in a string that names its class: a join
    /// keeps every class it meets, so no answer hangs on what the asker
    /// knows of the class order (`docs/adr/exact-classes.md`).
    fn name_under(&self, x: &Arm, y: &Arm) -> bool {
        x != y
            && match y {
                Arm::Atom(q) if &**q == "String" => self.is_string_arm(x),
                Arm::Atom(q) if &**q == "Numeric" => self.cfg.rules.bool_into_numeric && matches!(x, Arm::Atom(p) if &**p == "Bool"),
                _ => false,
            }
    }

    /// The container of anything a bare atom spells: `HashRef` the hash with
    /// no keys whose rest takes anything to anything, `ArrayRef` the list of
    /// any length of anything. Joins, reads, writes and the order all see
    /// the atom as this, or an answer would hang on the spelling a value
    /// arrived in.
    ///
    /// TODO(list-any-positions): an exact list joined with this list loses its
    /// positions (`$s->{pair} = [1, 'a']; $s->{pair}[0]` is `Numeric|String|…`,
    /// because the read makes the slot an empty list where nothing set it).
    /// Rule: the list a read makes is the empty list, so `$s->{pair}[0]` is
    /// `Hopefully<Numeric>`.
    fn spelled_out(&self, a: &Arm) -> Option<Arm> {
        let any = Slot { n: self.unknown };
        match a {
            Arm::Atom(x) if x == "HashRef" => Some(Self::hash_arm(0, vec![], Some((any, any)), false)),
            Arm::Atom(x) if x == "ArrayRef" => Some(Arm::seq(0, vec![any], 1, false)),
            _ => None,
        }
    }

    /// The keys of the hash two hashes make: a key both have holds what either
    /// does, one only one has may be missing, or be there holding what the
    /// other's rest does.
    fn keys_met(&mut self, (ka, ra): (&Keys, &Option<(Slot, Slot)>), (kb, rb): (&Keys, &Option<(Slot, Slot)>)) -> Keys {
        // a rest that takes numbers alone holds no named key, and takes a
        // numbered one whole (`keys_beside_rest`)
        let held = |s: &Core, rest: &Option<(Slot, Slot)>| rest.filter(|(k, _)| !s.cfg.rules.list_into_map || s.rest_takes(k).1).map(|(_, r)| r);
        let (ha, hb) = (held(self, ra), held(self, rb));
        let named = |h: Option<Slot>| h.map_or([0, 0], |s| [1, s.n as usize]);
        let ([a, b], [c, d]) = (named(ha), named(hb));
        let mut runs = std::mem::take(&mut self.keys_met);
        let mut met = 0;
        let keys = ka.met(kb, [a, b, c, d], &mut runs, &mut |x, y| {
            met += 1;
            let (k, n) = match (x, y) {
                (Some((k, s)), Some((_, t))) => (k, self.pass(s.n, t.n)),
                (Some((k, s)), None) | (None, Some((k, s))) => {
                    let n = if x.is_some() { hb } else { ha }.map_or(s.n, |r| self.pass(s.n, r.n));
                    // a cell has one that is it or missing, which every join
                    // it is alone in names: made here, the lists that hold it
                    // come to the same ones in each
                    (k, if is_passing(n) { self.pass(n, self.hope) } else { self.join2(n, self.hope) })
                }
                (None, None) => unreachable!("a key one of them has"),
            };
            // the name of a join under way means nothing after it
            ((k.clone(), Slot { n }), !is_passing(n))
        });
        self.keys_met = runs;
        crate::util::ghost_stats::count_by("solver.keys_met", met);
        keys
    }

    /// The one shape two shapes make, by the language's rules
    /// (`LangRules`). An object and a string are never asked about here
    /// (`stands_alone`).
    fn precise(&mut self, a: &Arm, b: &Arm) -> Option<Arm> {
        use Arm::*;
        if a == b {
            return Some(a.clone());
        }
        for (x, y) in [(a, b), (b, a)] {
            if self.name_under(x, y) {
                return Some(y.clone());
            }
        }
        match (a, b) {
            // a location holds any value its cell may be, so two of one sort
            // are one, of either cell's: what a value's width counts is never
            // how many places it names
            (Loc { hash: ha, cell: ca, made: ma }, Loc { hash: hb, cell: cb, made: mb }) if ha == hb => Some(Loc { hash: *ha, cell: self.slot_join(*ca, *cb), made: (*ma).max(*mb) }),
            (Loc { .. }, _) | (_, Loc { .. }) => None,
            // an object and a hash overlap, neither holding the other: two arms
            (Class(_) | Object { .. }, _) | (_, Class(_) | Object { .. }) => None,
            (Hash { form: fa, .. }, Hash { form: fb, .. }) if fa != fb => None,
            (Hash { form, keys: ka, rest: ra, made: ma }, Hash { keys: kb, rest: rb, made: mb, .. }) => {
                let made = *ma && *mb;
                let form = *form;
                let keys = self.keys_met((ka, ra), (kb, rb));
                let rest = match (ra, rb) {
                    (Some((k1, v1)), Some((k2, v2))) => Some((self.slot_join(*k1, *k2), self.slot_join(*v1, *v2))),
                    (r, None) | (None, r) => *r,
                };
                Some(Hash { form, keys, rest, made })
            }
            // where a list is a map, a list meets every map as the map its
            // positions make
            _ if self.cfg.rules.list_into_map && ((is_list(a) && is_map(b)) || (is_map(a) && is_list(b))) => {
                for (list, map) in [(a, b), (b, a)] {
                    let Some(keyed) = self.list_as_map(list) else { continue };
                    match (&keyed, map) {
                        (_, Atom(m)) if m == "HashRef" => return self.precise(&keyed, map),
                        (Hash { form: fk, .. }, Hash { form: fm, .. }) if fk == fm => return self.precise(&keyed, map),
                        _ => {}
                    }
                }
                None
            }
            // the hash or list of anything joins as what it spells
            (Atom(x), Hash { form: 0, .. }) if x == "HashRef" => self.spelled_out(a).and_then(|any| self.precise(&any, b)),
            (Hash { form: 0, .. }, Atom(x)) if x == "HashRef" => self.spelled_out(b).and_then(|any| self.precise(a, &any)),
            (Atom(x), Seq { form: 0, .. }) if x == "ArrayRef" => self.spelled_out(a).and_then(|any| self.precise(&any, b)),
            (Seq { form: 0, .. }, Atom(x)) if x == "ArrayRef" => self.spelled_out(b).and_then(|any| self.precise(a, &any)),
            (Hash { .. }, Atom(_)) | (Atom(_), Hash { .. }) => None,
            (Seq { form: fa, .. }, Seq { form: fb, .. }) if fa != fb => None,
            (Seq { form, slots: sa, rest: ra, made: ma, .. }, Seq { slots: sb, rest: rb, made: mb, .. }) => {
                if *ra == 0 && *rb == 0 && sa.len() != sb.len() {
                    return None;
                }
                Some(self.merge_seqs(*form, &[(sa.clone(), *ra), (sb.clone(), *rb)], *ma && *mb))
            }
            _ => None,
        }
    }

    /// A list with a rest keeps `COMPUTED_SLOTS` positions wherever it comes
    /// from: cut only where lists join, `unshift` on a cut list is not
    /// monotone (it keeps one position more than the join does).
    fn cut_open(&mut self, a: Arm) -> Arm {
        match a {
            Arm::Seq { form, ref slots, rest, made, .. } if Self::past_the_cut(&a) => {
                let slots = slots.clone();
                self.merge_seqs(form, &[(slots, rest)], made)
            }
            a => a,
        }
    }

    /// Whether `a` is an open list keeping more positions than one may.
    fn past_the_cut(a: &Arm) -> bool {
        matches!(a, Arm::Seq { slots, rest, .. } if *rest > 0 && slots.len() - *rest as usize >= COMPUTED_SLOTS + *rest as usize)
    }

    /// Lists of one form as one (layout from the sides' layouts alone), `made`
    /// where every one of them is.
    fn merge_seqs(&mut self, form: u8, seqs: &[(Vec<Slot>, u32)], made: bool) -> Arm {
        let n0 = seqs[0].0.len();
        // one n-ary join: the pairwise fold made a join cell per prefix of
        // the list, the same final cell after k-1 more (the join flattens)
        let fold = |st: &mut Core, xs: Vec<Slot>| -> Slot {
            assert!(!xs.is_empty(), "a slot to fold");
            let ns: Vec<N> = xs.iter().map(|s| s.n).collect();
            Slot { n: st.join(&ns) }
        };
        if seqs.iter().all(|s| s.1 == 0 && s.0.len() == n0) {
            let slots = (0..n0).map(|i| fold(self, seqs.iter().map(|s| s.0[i]).collect())).collect();
            return Arm::seq(form, slots, 0, made);
        }
        // L7, the least join of L5 lists (Lean Lists5.lean, lj_least): the
        // prefix is the shortest prefix; the group length is the gcd of every
        // group length and every prefix overhang past it; group slot s takes
        // every position i >= p with (i - p) mod g = s. An open side repeats
        // with period G and g divides G, so one lap past its prefix covers it.
        // (slots, prefix, group)
        let sides: Vec<(&[Slot], usize, usize)> = seqs.iter().map(|(sl, r)| (&sl[..], sl.len() - *r as usize, *r as usize)).collect();
        // A computed list keeps `COMPUTED_SLOTS` by position: a loop taking a
        // value off a long list each time round shortens the prefix by one,
        // so what it keeps is how many rounds that takes. Past that, whole
        // groups leave the prefix and the group stays: a cut at one fixed
        // position has no least answer (Lean Rules.lean, cut_at_wrong,
        // cut_mono).
        let least = sides.iter().map(|s| s.1).min().unwrap_or(0);
        let g = sides.iter().fold(0, |acc, s| gcd(gcd(acc, s.2), s.1 - least));
        let p = kept_before_group(least, g);
        let prefix: Vec<Slot> = (0..p).map(|i| fold(self, sides.iter().map(|s| s.0[i]).collect())).collect();
        if g == 0 {
            return Arm::seq(form, prefix, 0, made);
        }
        let mut rest: Vec<Slot> = Vec::new();
        for k in 0..g {
            let mut parts = Vec::new();
            for (sl, sp, sg) in &sides {
                let end = if *sg == 0 { sl.len() } else { sp + sg };
                for i in (p..end).filter(|i| (i - p) % g == k) {
                    parts.push(sl[i]);
                }
            }
            rest.push(if parts.is_empty() { Slot { n: self.bottom } } else { fold(self, parts) });
        }
        let r = rest.len() as u32;
        Arm::seq(form, prefix.into_iter().chain(rest).collect(), r, made)
    }

    // ---------- reads ----------

    /// Where `st` gives a container and some of `v` names no contents for it:
    /// the container of anything, and the rest of `v`, still to be read. An
    /// object holds what its class says; a string names a package variable
    /// (`%{"Foo::"}`), whose contents are out of sight.
    fn any_container(&mut self, v: &Val, st: &Step) -> Option<(Arm, Val)> {
        let (hash, unnamed): (bool, fn(&mut Self, &Arm) -> bool) = match st {
            Step::P(PStep::Deref(hash)) => (*hash, |core, a| !core.objects_of(a).is_empty() || core.names_a_variable(a)),
            Step::P(PStep::Values | PStep::Tail(_)) => (false, |_, _| false),
            _ => return None,
        };
        let arms = v.arms.kept(|a| !unnamed(self, a));
        if v.open.is_none() && arms.len() == v.arms.len() {
            return None;
        }
        let any = Slot { n: self.unknown };
        let any = match hash {
            true => Arm::Hash { form: 1, keys: Keys::default(), rest: Some((any, any)), made: false },
            false => Arm::seq(1, vec![any], 1, false),
        };
        Some((any, Val { open: None, top: false, arms, ..v.clone() }))
    }

    /// Whether a dereference reads `a` as a variable's name.
    fn names_a_variable(&self, a: &Arm) -> bool {
        self.is_string_arm(a) || matches!(a, Arm::Atom(x) if matches!(&**x, "Numeric" | "Bool"))
    }

    /// A read that looks into what an object holds: the same read of each
    /// object's inside, joined with the read of what else `v` is.
    fn read_inside(&mut self, v: &Val, st: &Step, base: N) -> (Val, Vec<N>) {
        let inside: Vec<N> = v.arms.iter().filter_map(|a| if let Arm::Object { inside, .. } = a { Some(inside.n) } else { None }).collect();
        let rest = Val { arms: v.arms.kept(|a| !matches!(a, Arm::Object { .. })), ..v.clone() };
        let (known, mut ids) = match rest.is_bottom() {
            true => (Val::default(), vec![]),
            false => self.read_val(&rest, st, base),
        };
        ids.extend(inside.into_iter().map(|n| self.read(n, &[Step::P(PStep::Kept), st.clone()])));
        (known, ids)
    }

    /// The parts a read of `v` at `st` joins: what it knows inline (flags,
    /// arms it builds) and the slot cells it names, never forced and never
    /// minted.
    ///
    /// `v` is the value of cell `base`: a `Values` read names the
    /// references of `base` by their site (`Step::Refs`), never by a cell
    /// made for the value read.
    fn read_val(&mut self, v: &Val, st: &Step, base: N) -> (Val, Vec<N>) {
        if st.looks_inside() && v.arms.iter().any(|a| matches!(a, Arm::Object { .. })) {
            return self.read_inside(v, st, base);
        }
        if let Step::Refs = st {
            let arms = v.arms.kept(|a| is_reference(a));
            return (self.norm(Val { arms, ..Val::default() }), vec![]);
        }
        if let Step::Single = st {
            let arms = v.arms.kept(|a| !matches!(a, Arm::Seq { form: 1, .. }));
            return (self.norm(Val { arms, ..v.clone() }), vec![]);
        }
        let v = &*self.lazy_opened(v);
        let mut out = Parts::default();
        if let Step::UnderKey(k) = st {
            for a in &self.keyed_arms(v) {
                if let Arm::Hash { keys, rest, .. } = a {
                    keys.get(k).map(|(_, s)| *s).or(rest.map(|(_, held)| held)).into_iter().for_each(|s| out.slot(s));
                }
            }
            return out.done(self);
        }
        // what `@{..}`, `%{..}` and `my @a = ..` give is a list, or a hash,
        // whatever they read: of a base nothing names, the one of anything
        if let Some((any, known)) = self.any_container(v, st) {
            let Step::P(ps) = st else { unreachable!("any_container answers a PStep") };
            let (pv, ns) = self.project_val(&known, ps, base);
            out.arm(any);
            let (dv, _) = out.done(self);
            return (self.join_all(pv, &[dv]), ns);
        }
        // `ref` gives a string of any value, as one read where it stands does
        if let (true, Step::P(PStep::RefTag(step))) = (v.top, st) {
            return (self.ref_tag(v, step), vec![]);
        }
        // what a test or a store says of a value being there, it says of one
        // nothing names too
        if let Step::P(ps @ (PStep::Stored | PStep::Present | PStep::Defined)) = st {
            return self.project_val(v, ps, base);
        }
        if v.top {
            out.top();
            // top stands above every arm, so its read stands above every
            // arm's read: a part read off top may be absent (a key an arm
            // lacks, an index past its end, a slot that holds absence)
            if v.abs.absent() || st.reads_part() {
                out.hope();
            }
            return out.done(self);
        }
        // a value whose parts nothing names (open, a class) stands above
        // shapes whose parts may be absent, so a part read off it may be
        // absent too. `ArrayRef` and `HashRef` name their parts: the list and
        // the hash of anything (`part_arms`), read as those. A list assignment's target reads the values of a list,
        // where an object or a reference is one value, all of it there.
        let of_a_list = matches!(st, Step::P(PStep::Slot(_) | PStep::ListElement { .. }));
        if st.reads_part() && (v.open.is_some() || (!of_a_list && v.arms.iter().any(|a| self.is_object(a)))) {
            out.hope();
        }
        let Step::P(ps) = st else { unreachable!("{st:?} is laid by write_val") };
        let (pv, ns) = self.project_val(v, ps, base);
        if !out.absent {
            return (pv, ns);
        }
        let (hv, _) = out.done(self);
        (self.join_all(pv, &[hv]), ns)
    }

    /// The engine's projection (`registry.rs`, the `Projected` arm): per
    /// arm; an open base reads open.
    /// The arms a read or a write meets: a bare container is the one of
    /// anything the join takes it for (`spelled_out`). Met apart, it would
    /// read more before a join took it in than after.
    fn read_arms(&self, v: &Val) -> Vec<Arm> {
        v.arms.iter().map(|a| self.spelled_out(a).unwrap_or_else(|| a.clone())).collect()
    }

    /// `read_arms` where a key is named: a list is the map it is, where the
    /// language has it one (`LangRules::list_into_map`).
    fn keyed_arms(&mut self, v: &Val) -> Vec<Arm> {
        let mut out = self.read_arms(v);
        if self.cfg.rules.list_into_map {
            for a in out.iter_mut() {
                if let Some(m) = self.list_as_map(a) {
                    *a = m;
                }
            }
        }
        out
    }

    /// The arms a READ of a part meets: as `read_arms`, and an object reads
    /// as the blessed hash of anything too, so every read off it is at
    /// least what the hashes it may be read.
    /// `keyed`: the read names a key (`keyed_arms`).
    fn part_arms(&mut self, v: &Val, keyed: bool) -> Vec<Arm> {
        let mut out = if keyed { self.keyed_arms(v) } else { self.read_arms(v) };
        if v.arms.iter().any(|a| self.is_object(a)) {
            let (k, u) = (self.atom("String"), self.unknown);
            out.push(Arm::Hash { form: 0, keys: Keys::default(), rest: Some((Slot { n: k }, Slot { n: u })), made: false });
        }
        out
    }

    fn project_val(&mut self, v: &Val, ps: &PStep, base: N) -> (Val, Vec<N>) {
        let v = &*self.lazy_opened(v);
        let mut out = Parts::default();
        // a part of undef is undef
        if matches!(ps, PStep::HashKey(_) | PStep::ArrayIndex(_)) {
            if v.abs.undef() {
                out.undef();
            }
            if v.abs.absent() {
                out.hope();
            }
        }
        if let PStep::Values | PStep::ListElement { .. } | PStep::Slot(_) | PStep::Tail(_) = ps {
            self.project_given(v, ps, base, &mut out);
            return out.done(self);
        }
        // an rvalue deref of no reference (undef, or nothing there) is the
        // empty list or hash; a write vivifies instead and never reads this
        if let PStep::Deref(hash) = ps {
            if v.abs.undef() || v.abs.absent() {
                out.arm(match hash {
                    true => Arm::Hash { form: 1, keys: Keys::default(), rest: None, made: true },
                    false => Arm::seq(1, vec![], 0, true),
                });
            }
        }
        if let PStep::Defined = ps {
            let d = Val { abs: Abs::Proven, never: false, ..v.clone() };
            return (self.norm(d), vec![]);
        }
        if let PStep::Stored = ps {
            let undef = v.abs.undef() || v.abs.absent();
            let kept = Val { abs: Abs::from_flags(false, undef), ..v.clone() };
            return (self.norm(kept), vec![]);
        }
        if let PStep::Present = ps {
            let kept = Val { abs: Abs::from_flags(false, v.abs.undef()), ..v.clone() };
            return (self.norm(kept), vec![]);
        }
        if let PStep::Named = ps {
            let arms = v.arms.kept(|a| !self.names_a_variable(a));
            if arms.len() == v.arms.len() {
                return (v.clone(), vec![]);
            }
            return (self.norm(Val { arms, open: Some(Beside::Anything), ..v.clone() }), vec![]);
        }
        if let PStep::Unblessed = ps {
            if v.top {
                return (v.clone(), vec![]);
            }
            let rest = Val { arms: v.arms.kept(|a| self.objects_of(a).is_empty()), ..v.clone() };
            let held = v.arms.iter().filter_map(|a| if let Arm::Object { inside, .. } = a { Some(inside.n) } else { None }).collect::<Vec<_>>();
            let held = held.into_iter().map(|n| self.read(n, &[Step::P(PStep::Kept)])).collect();
            return (self.norm(rest), held);
        }
        // What an object holds is blessed.
        if let PStep::Kept = ps {
            let any = Slot { n: self.unknown };
            let arms = v.arms.iter().map(|a| match a {
                Arm::Hash { form: 0, keys, rest, .. } => Arm::Hash { form: 0, keys: keys.clone(), rest: rest.or(Some((any, any))), made: false },
                Arm::Seq { form: 0, slots, rest: 0, .. } => Arm::seq(0, slots.iter().copied().chain([any]).collect(), 1, false),
                Arm::Seq { form: 0, slots, rest, .. } => Arm::seq(0, slots.clone(), *rest, false),
                a => a.clone(),
            });
            let arms: Vec<Arm> = arms.collect();
            return (Val { arms: self.joined(arms), ..v.clone() }, vec![]);
        }
        if let PStep::Untold(part) = ps {
            let arms = v.arms.kept(|a| !self.objects_of(a).is_empty() && !matches!(a, Arm::Object { .. }));
            let held: Vec<(On, N)> = v.arms.iter().filter_map(|a| if let Arm::Object { on, inside } = a { Some((on.clone(), inside.n)) } else { None }).collect();
            let unsure = held.into_iter().map(|(on, n)| self.read(n, &[Step::P(PStep::Kept), Step::P((**part).clone()), Step::P(PStep::Unsure(on.named(Name::to_string)))])).collect();
            return (self.norm(Val { arms, open: v.open, top: v.top, ..Val::default() }), unsure);
        }
        if let PStep::Unsure(on) = ps {
            let arms = if v.top || v.open.is_some() || v.abs.absent() { Arms::one(on.named(|n| Name::from(n.as_str())).bare()) } else { Arms::default() };
            return (self.norm(Val { arms, ..Val::default() }), vec![]);
        }
        if let PStep::Admits(needs) = ps {
            let a = self.admitted(v, *needs);
            return (self.norm(a), vec![]);
        }
        if let PStep::Refuses(test) = ps {
            if v.top {
                return (v.clone(), vec![]);
            }
            let mut rest = Val { arms: v.arms.kept(|a| self.refers(a, *test) != Some(true)), ..v.clone() };
            // Past a test every reference passes, what nothing types is a
            // plain scalar: by itself, so an arm still to come adds what it
            // alone would.
            if v.open.is_some() && test.every {
                let plain = ["Numeric", "String"].map(|t| Arm::Atom(t.into()));
                rest.arms = self.joined(rest.arms.into_iter().chain(plain));
                rest.abs = Abs::from_flags(v.abs.absent(), v.abs.undef() || v.open == Some(Beside::Anything));
                rest.open = None;
            }
            return (self.norm(rest), vec![]);
        }
        if let PStep::Numbers { plain } = ps {
            if v.top {
                return (v.clone(), vec![]);
            }
            let n = self.numbers(v, *plain);
            return (self.norm(n), vec![]);
        }
        if let PStep::Referring = ps {
            if v.top {
                return (v.clone(), vec![]);
            }
            let rest = Val { arms: v.arms.kept(|a| self.refers(a, NeedTest::ANY) != Some(false)), abs: Abs::Proven, ..v.clone() };
            return (self.norm(rest), vec![]);
        }
        if let PStep::Kind(test) = ps {
            if v.top {
                return (v.clone(), vec![]);
            }
            let bare = test.bare().filter(|_| v.open.is_some()).map(|t| Arm::Atom(t.into()));
            let kept = v.arms.kept(|a| test.stands(self.may_be(a)));
            let arms = match &bare {
                Some(_) => self.joined(kept.into_iter().chain(bare.clone())),
                None => kept,
            };
            let abs = if test.held { Abs::Proven } else { v.abs };
            return (self.norm(Val { arms, open: v.open.filter(|_| bare.is_none()), abs, ..v.clone() }), vec![]);
        }
        if let PStep::Scalar(made) = ps {
            // Every arm stands; only an open value's untyped part is named.
            // The top absorbs the arm.
            if v.open != Some(Beside::Anything) || v.top {
                return (v.clone(), vec![]);
            }
            // The arm may take in one that stands (a string naming a class
            // under `String`), as a join of the two does.
            let mut u = v.clone();
            u.arms = self.joined(u.arms.into_iter().chain([Arm::Atom(made.as_ref().into())]));
            return (self.norm(u), vec![]);
        }
        if let PStep::Compared(texts) = ps {
            let c = self.compared(v, texts);
            return (self.norm(c), vec![]);
        }
        if let PStep::Constructed = ps {
            let c = self.constructed(v);
            return (self.norm(c), vec![]);
        }
        if let PStep::Invocant = ps {
            let i = self.invocants(v);
            return (self.norm(i), vec![]);
        }
        if let PStep::RefTag(step) = ps {
            let r = self.ref_tag(v, step);
            return (self.norm(r), vec![]);
        }
        if let PStep::Reference { hash, made } = ps {
            let r = Val { arms: Arms::one(Arm::Loc { hash: *hash, cell: Slot { n: base }, made: *made }), ..Val::default() };
            return (self.norm(r), vec![]);
        }
        if v.open.is_some() {
            out.unknown();
        }
        // a written position is a key where a list is a map
        let letters = self.cfg.rules.string_into_letters;
        for a in &self.part_arms(v, matches!(ps, PStep::HashKey(_))) {
            match (a, ps) {
                // as the key read: a key the hash does not prove is absent
                // or the rest's value (absent included)
                (Arm::Hash { keys, rest, .. }, PStep::HashKey(k)) => match keys.get(k) {
                    Some((_, s)) => self.part_of(a, *s, &mut out),
                    None => {
                        if let Some((_, r)) = rest {
                            out.slot(*r)
                        }
                        out.hope()
                    }
                },
                (Arm::Seq { slots, rest, .. }, PStep::ArrayIndex(i)) => {
                    if !stands(slots.len(), *rest, *i) {
                        out.hope();
                    }
                    for s in reached(slots.len(), *rest, *i) {
                        self.part_of(a, slots[s], &mut out);
                    }
                }
                (Arm::Seq { slots, .. }, PStep::Element) => {
                    for s in slots {
                        self.part_of(a, *s, &mut out);
                    }
                }
                (a, PStep::ArrayIndex(_) | PStep::Element) if letters && self.is_string_arm(a) => out.arm(Arm::Atom("String".into())),
                (a, PStep::HashKey(k)) if letters && place_in_list(k).is_some() && self.is_string_arm(a) => out.arm(Arm::Atom("String".into())),
                // a loop over a map binds its values
                (Arm::Hash { keys, rest, .. }, PStep::Element) => {
                    for s in keys.iter().map(|(_, s)| s).chain(rest.iter().map(|(_, r)| r)) {
                        // a key a pass is given is there
                        let there = Slot { n: self.read(s.n, &[Step::P(PStep::Present)]) };
                        self.part_of(a, there, &mut out);
                    }
                }
                // a reference of the other sort dies there
                (Arm::Hash { form: 0, keys, rest, made }, PStep::Deref(hash)) if *hash || self.cfg.rules.list_into_map => out.arm(Arm::Hash { form: 1, keys: keys.clone(), rest: *rest, made: *made }),
                (Arm::Seq { form: 0, slots, rest, made, .. }, PStep::Deref(hash)) if !*hash || self.cfg.rules.list_into_map => out.arm(Arm::seq(1, slots.clone(), *rest, *made)),
                // An object's part is what its member holds: the lab has no
                // member table for values (counted); reads as what nothing names.
                (a, _) if matches!((a, ps), (Arm::Atom(_), PStep::Other(_))) || self.is_object(a) => {
                    self.stats.project_unmodelled += 1;
                    out.unknown()
                }
                _ => {}
            }
        }
        out.done(self)
    }

    /// The reads of a value as the list it gives (`my @a = $x`,
    /// `my ($p, @rest) = $x`, `for ($x)`), each off the one list
    /// `given_lists` says it is.
    fn project_given(&mut self, v: &Val, ps: &PStep, base: N, out: &mut Parts) {
        // one value of a list read alone may be missing still, as the value
        // is (`my ($id) = $h->{id}`)
        let one_value = matches!(ps, PStep::ListElement { .. } | PStep::Slot(0));
        if one_value && v.abs.absent() {
            out.hope();
        }
        let undef = v.abs.undef() || (v.abs.absent() && !one_value);
        if v.open.is_some() {
            out.unknown();
        }
        for list in self.given_lists(v, undef, base) {
            let Arm::Seq { slots, rest, .. } = &list else { continue };
            let (n, rest) = (slots.len(), *rest);
            match ps {
                PStep::ListElement { at, every } => {
                    let stride = Stride { at: *at as usize, every: *every as usize };
                    if stride.runs_out(n, rest as usize) {
                        out.hope();
                    }
                    for (i, s) in slots.iter().enumerate() {
                        if stride.takes(n, rest as usize, i) {
                            self.part_of(&list, *s, out);
                        }
                    }
                }
                PStep::Slot(k) => {
                    let k = i64::from(*k);
                    if !stands(n, rest, k) {
                        out.hope();
                    }
                    for s in reached(n, rest, k) {
                        out.slot(slots[s]);
                    }
                }
                PStep::Tail(k) => {
                    let tail = self.list_from(slots, rest, *k as usize);
                    out.arm(tail)
                }
                _ => out.arm(list),
            }
        }
    }

    /// Every list of values `v` gives where a list is read: a list's own, a
    /// hash's pairs, and any other value, undef included (`undef`), the list
    /// of that one.
    fn given_lists(&mut self, v: &Val, undef: bool, base: N) -> Vec<Arm> {
        let arms = self.part_arms(v, false);
        let mut lists: Vec<Arm> = arms.iter().map(|a| self.values_arm(a, base)).collect();
        if undef {
            lists.push(Arm::seq(1, vec![Slot { n: self.undef }], 0, true));
        }
        // a list that may be missing gives no values there
        if v.abs.absent() && v.arms.iter().any(|a| matches!(a, Arm::Seq { form: 1, .. } | Arm::Hash { form: 1, .. })) {
            lists.push(Arm::seq(1, vec![], 0, true));
        }
        lists
    }

    /// The values of a list from its `k`-th on.
    fn list_from(&mut self, slots: &[Slot], rest: u32, k: usize) -> Arm {
        let (n, r) = (slots.len(), rest as usize);
        let p = n - r;
        let (slots, rest) = match r {
            _ if k <= p => (slots[k..].to_vec(), rest),
            0 => (vec![], 0),
            // whole groups are left out: the same groups follow
            _ if (k - p) % r == 0 => (slots[p..].to_vec(), rest),
            // it starts somewhere in the rest, how far in unknown
            _ => {
                let past: Vec<N> = slots[p..].iter().map(|s| s.n).collect();
                (vec![Slot { n: self.join(&past) }], 1)
            }
        };
        Arm::seq(1, slots, rest, true)
    }

    /// Slot `s` of the shape `a`, as a read gives it. Code out of sight may
    /// write to a shape whose rest nothing types (an escape, a read out of a
    /// stored place), and through it to what its slots hold: the part is
    /// opened where it is read, so a shape held many times stays shared
    /// (`docs/adr/sequence-types.md` §Reads). Who wrote to it may have blessed
    /// a part only where they may have blessed the whole.
    fn part_of(&mut self, a: &Arm, s: Slot, out: &mut Parts) {
        out.slot(s);
        let (rest, made) = match a {
            Arm::Hash { rest: Some((k, v)), made, .. } => (vec![k.n, v.n], *made),
            Arm::Seq { slots, rest: 1, made, .. } => (vec![slots[slots.len() - 1].n], *made),
            _ => return,
        };
        if self.resolve(s.n) == self.unknown {
            return;
        }
        let mut opened = self.opening(s.n, if made { Hop::Opened } else { Hop::Unknown });
        for r in rest {
            if self.resolve(r) != self.unknown {
                opened = self.when(r, Guard::Open, opened);
            }
        }
        out.ids.push(opened);
    }

    /// What a location to a container holding `v` opens to: `v`'s
    /// containers of the kind taken held by reference, their slots the
    /// container's own cells, and a bare reference of that kind for anything
    /// else `v` may be, joined as any arms are. Never undef: the reference
    /// always exists. Nothing for a `v` that holds nothing.
    /// `made`: as [`Arm::Loc`]'s.
    fn referenced(&mut self, v: &Val, hash: bool, by: Maker) -> Val {
        let any = Slot { n: self.unknown };
        let made = by == Maker::Own;
        let bare = || match (hash, made) {
            (true, false) => Arm::Atom("HashRef".into()),
            (false, false) => Arm::Atom("ArrayRef".into()),
            (true, true) => Self::hash_arm(0, vec![], Some((any, any)), true),
            (false, true) => Arm::seq(0, vec![any], 1, true),
        };
        let beside = (v.open.is_some() || v.abs != Abs::Proven).then(bare);
        // the arms stand as a join holds them (a bare `ArrayRef` beside a
        // list merges into it), so one more evaluation moves nothing
        let held = v.arms.iter().map(|a| match a {
            Arm::Hash { keys, rest, made: held, .. } if hash => Arm::Hash { form: 0, keys: keys.clone(), rest: *rest, made: by.says(*held) },
            Arm::Seq { slots, rest, made: held, .. } if !hash => Arm::seq(0, slots.clone(), *rest, by.says(*held)),
            _ => bare(),
        });
        Val { arms: self.joined(beside.into_iter().chain(held)), never: v.never, ..Val::default() }
    }

    /// `ProjectionStep::Constructed`: each arm's new object, one rule with
    /// the engine (`EngineRules::new_object`, asked of the value an opaque
    /// atom holds); an arm naming no class, undef included, opens the value.
    fn constructed(&mut self, v: &Val) -> Val {
        if v.top {
            return v.clone();
        }
        let mut out = Val { open: if v.abs.undef() || v.abs.absent() { Some(Beside::Anything) } else { v.open }, abs: Abs::Proven, arms: Arms::default(), never: false, top: false };
        let mut arms = Vec::new();
        for a in &v.arms {
            let made = match &*a.bare() {
                Arm::Class(c) => Some((vec![Made::Class(c.named(Name::to_string))], false)),
                Arm::Atom(x) => self.opaque.get(&**x).and_then(Option::as_ref).and_then(|value| self.cfg.engine.new_object(value)),
                _ => None,
            };
            let Some((made, open)) = made else {
                out.open = Some(Beside::Anything);
                continue;
            };
            out.open = out.open.max(open.then_some(Beside::Anything));
            arms.extend(made.into_iter().map(|m| self.made_arm(m)));
        }
        out.arms = self.joined(arms);
        if out.arms.len() > self.cfg.width_cap {
            out = self.widened(out);
        }
        out.never = out.open.is_none() && out.arms.is_empty();
        out
    }

    fn made_arm(&mut self, made: Made) -> Arm {
        match made {
            Made::Class(c) => Arm::Class(c.named(|c| Name::from(c))),
            Made::Whole(o) => {
                self.keep_opaque(&o);
                Arm::Atom(o.text.as_str().into())
            }
        }
    }

    /// Whether the arm is an invocant of `own`, whatever it is known to hold.
    fn is_invocant_of(&self, a: &Arm, own: &Name) -> bool {
        let Arm::Atom(x) = &*a.bare() else { return false };
        let class = self.opaque.get(&**x).and_then(Option::as_ref).and_then(|v| self.cfg.engine.invocant_class(v));
        class.is_some_and(|c| c.as_str() == &**own)
    }

    /// Whether an invocant of `own` can come of the atom: it is one, or what
    /// it stands for holds one.
    fn names_invocant_of(&self, a: &Arm, own: &Name) -> bool {
        let Arm::Atom(x) = &*a.bare() else { return false };
        self.opaque.get(&**x).and_then(Option::as_ref).is_some_and(|v| self.cfg.engine.names_invocant_of(v, own))
    }

    /// Whether an invocant of `own` can come of the step itself, whatever it
    /// reads.
    fn step_names_invocant_of(&self, st: &PStep, own: &Name) -> bool {
        match st {
            PStep::Unsure(on) => self.names_invocant_of(&on.named(|n| Name::from(n.as_str())).bare(), own),
            PStep::RefTag(tag) => self.names_invocant_of(&Arm::Atom(tag.text.as_str().into()), own),
            PStep::Untold(part) => self.step_names_invocant_of(part, own),
            PStep::HashKey(_) | PStep::ArrayIndex(_) | PStep::Element | PStep::ListElement { .. } | PStep::Values | PStep::Deref(_) | PStep::Defined | PStep::Unblessed | PStep::Stored | PStep::Present | PStep::Slot(_) | PStep::Tail(_) => false,
            PStep::Admits(_) | PStep::Refuses(_) | PStep::Numbers { .. } | PStep::Referring | PStep::Kind(_) | PStep::Scalar(_) | PStep::Reference { .. } | PStep::Constructed | PStep::Invocant | PStep::List(_) | PStep::Lookup(_) | PStep::Entries(..) | PStep::Every(_) | PStep::Named | PStep::Compared(_) | PStep::Kept | PStep::Other(_) => false,
        }
    }

    /// Whether the value of `n` is an invocant of `own` or holds one.
    fn holds_invocant(&mut self, vals: &[Val], n: N, own: &Name) -> bool {
        let mut seen: HashSet<N> = HashSet::default();
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            let n = self.resolve(n);
            if !seen.insert(n) {
                continue;
            }
            for a in &self.cur(vals, n).arms {
                if self.is_invocant_of(a, own) {
                    return true;
                }
                stack.extend(a.slots().iter().map(|s| s.n));
            }
        }
        false
    }

    /// What a slot of a settled answer holds: each of its members settled, by
    /// one cell for the member wherever it is held, as an escape opens them
    /// (`escaped`).
    ///
    /// The cells stay finite: an answer that holds itself
    /// (`sub node { { next => R->new->node } }`) meets the member it settled
    /// again, which stays (`stands_settled`).
    fn settled_slot(&mut self, vals: &[Val], slot: N, own: &Name, to: N) -> N {
        let (slot, to) = (self.resolve(slot), self.resolve(to));
        let members = self.join_base.get(&slot).cloned().unwrap_or_else(|| vec![slot]);
        let step = MemberStep::Settled(own.clone(), to);
        let settled: Vec<N> = members
            .into_iter()
            .map(|m| {
                self.part_by_member(m, &step, &mut |s, m| match s.stands_settled(vals, m, own, to) {
                    true => m,
                    false => s.settle_invocants(m, own, to),
                })
            })
            .collect();
        self.join_of(&settled)
    }

    /// Whether the value of `n` may ever hold an invocant of `own`, by the
    /// equations: a leaf of some equation under it names one, or the object
    /// an invocant of `own` was replaced by does. What a method answers holds
    /// invocants of its own class alone, as each call in it put its own
    /// object in the place of the callee's, so this keeps an answer that goes
    /// round a circle of methods from being settled for each way round.
    ///
    /// A cell is made after the ones it reads, so what was told of the cells
    /// before it stays.
    fn may_hold_invocant(&mut self, vals: &[Val], n: N, own: &Name) -> bool {
        let mut told = self.invocant_in.remove(own).unwrap_or_default();
        let from = told.len();
        if from < self.ops.len() {
            told.resize(self.ops.len(), false);
            let mut readers: HashMap<N, Vec<N>> = HashMap::default();
            let mut found: Vec<N> = Vec::new();
            for c in from as N..self.ops.len() as N {
                let (leaf, reads) = match &self.ops[c as usize] {
                    Op::Settled(_, of, to) if of == own => (false, vec![*to]),
                    // what it is asked of is none of what it gives
                    Op::When(_, _, v) => (false, vec![*v]),
                    Op::Read(b, Step::P(st)) => (self.step_names_invocant_of(st, own), vec![*b]),
                    Op::Ctor(a) => (self.names_invocant_of(a, own), a.slots().iter().map(|s| s.n).collect()),
                    Op::Const => {
                        let v = self.cur_unlogged(vals, c);
                        (v.arms.iter().any(|a| self.names_invocant_of(a, own)), v.arms.iter().flat_map(|a| a.slots().iter().map(|s| s.n).collect::<Vec<_>>()).collect())
                    }
                    // It may be given one yet, and a cell that was kept as
                    // holding none is not settled again (`stands_settled`).
                    Op::Grows(_) => (true, vec![]),
                    op => (false, op.operands(&self.sites)),
                };
                if leaf || reads.iter().any(|&m| (m as usize) < from && told[m as usize]) {
                    found.push(c);
                }
                for m in reads.into_iter().filter(|&m| m as usize >= from) {
                    readers.entry(m).or_default().push(c);
                }
            }
            self.charge((self.ops.len() - from) as u64, 0);
            while let Some(c) = found.pop() {
                if !std::mem::replace(&mut told[c as usize], true) {
                    found.extend(readers.remove(&c).unwrap_or_default());
                }
            }
        }
        let may = told[n as usize];
        self.invocant_in.insert(own.clone(), told);
        may
    }

    /// Whether `m` stays as it is when each invocant of `own` in it is to be
    /// the object `to`: it can hold none (`may_hold_invocant`), its value is
    /// final and holds none, or it was settled on that object before. A
    /// member settled on `MOST_SETTLED` objects, one inside the other, stays
    /// too, and an invocant left in it reads as any object of its class.
    ///
    /// It goes by equations and final values alone, never by a value still
    /// growing: a slot settled only once an invocant was seen in it would
    /// keep what it held before as well.
    fn stands_settled(&mut self, vals: &[Val], m: N, own: &Name, to: N) -> bool {
        let mut on: Vec<(Name, N)> = Vec::new();
        let mut past: Vec<N> = Vec::new();
        let mut of = self.resolve(m);
        while !past.contains(&of) {
            past.push(of);
            of = match &self.ops[of as usize] {
                Op::Settled(b, own, to) => {
                    on.push((own.clone(), self.resolve(*to)));
                    self.resolve(*b)
                }
                Op::Read(b, Step::P(PStep::Stored | PStep::Present)) => self.resolve(*b),
                Op::Extend(b, path, v) if *v == self.novalue && matches!(path[..], [Step::W(Hop::Unknown | Hop::Opened)]) => self.resolve(*b),
                _ => break,
            };
        }
        if on.len() >= MOST_SETTLED || on.iter().any(|(o, t)| o == own && *t == to) {
            return true;
        }
        !self.may_hold_invocant(vals, m, own) || (self.frozen[m as usize] && !self.holds_invocant(vals, m, own))
    }

    /// `v`, the answer of a method that ran under its own invocant of `own`,
    /// with the object `to` in the place of each one it holds
    /// (`Value::settle_self`). Its slots are settled in their turn
    /// (`settled_slot`).
    fn settled(&mut self, vals: &[Val], v: Val, own: &Name, to: N) -> Val {
        if v.top {
            return v;
        }
        let mut objects: Option<Val> = None;
        let mut arms = Vec::with_capacity(v.arms.len());
        let mut on: Vec<Val> = Vec::new();
        for a in &v.arms {
            let a = a.map_slots(&mut |s| Slot { n: self.settled_slot(vals, s.n, own, to) });
            if !self.is_invocant_of(&a, own) {
                arms.push(a);
                continue;
            }
            let object = match &objects {
                Some(o) => o.clone(),
                None => objects.insert(self.cur(vals, to)).clone(),
            };
            on.push(match &a {
                Arm::Object { inside, .. } => {
                    let held = object.arms.iter().map(|o| match &*o.bare() {
                        Arm::Class(c) => Arm::Object { on: On::Class(c.clone()), inside: *inside },
                        Arm::Atom(x) => Arm::Object { on: On::Whole(x.clone()), inside: *inside },
                        o => o.clone(),
                    });
                    let held: Vec<Arm> = held.collect();
                    Val { arms: self.joined(held), ..object }
                }
                _ => object,
            });
        }
        let arms = self.joined(arms);
        let out = self.join_all(Val { arms, ..v }, &on);
        self.norm(out)
    }

    /// `PStep::Invocant`: each string arm as the classes it names.
    fn invocants(&mut self, v: &Val) -> Val {
        let mut out = Val { arms: Arms::default(), ..v.clone() };
        let mut arms = Vec::new();
        for a in &v.arms {
            let named = match a {
                Arm::Atom(x) => self.opaque.get(&**x).and_then(Option::as_ref).and_then(|value| self.cfg.engine.invocants(value)),
                _ => None,
            };
            match named {
                Some((made, open)) => {
                    out.open = out.open.max(open.then_some(Beside::Anything));
                    arms.extend(made.into_iter().map(|m| self.made_arm(m)));
                }
                None => arms.push(a.clone()),
            }
        }
        out.arms = self.joined(arms);
        if out.arms.len() > self.cfg.width_cap {
            out = self.widened(out);
        }
        out
    }

    /// `ProjectionStep::Compared`: each arm that may be a text `texts` lets
    /// through, by itself, so an arm still to come adds what it alone would
    /// (Lean: `yes_join`, `no_join`). Where the test names its texts, a string
    /// is those of them it may be, and so is the part nothing types. An object
    /// may overload `eq`, so it stands, as does a number. A value past its cap
    /// stays the top: a smaller one kept its objects (Lean: `top_must_stay`).
    fn compared(&mut self, v: &Val, texts: &super::value::join::Texts) -> Val {
        use super::value::join::Texts;
        if v.top {
            return v.clone();
        }
        let may_be = |a: &Arm, texts: &Texts| match a {
            Arm::Atom(x) => self.opaque.get(&**x).and_then(Option::as_ref).is_none_or(|v| self.cfg.engine.may_be_text(v, texts)),
            _ => true,
        };
        let string = |a: &Arm| texts.named().is_some() && self.is_string_arm(a);
        let mut arms: Vec<Arm> = v.arms.iter().filter(|a| !string(a) && may_be(a, texts)).cloned().collect();
        let equal = |said: &&String| v.open.is_some() || v.arms.iter().any(|a| string(a) && may_be(a, &Texts::compared(said.as_str(), true)));
        let said: Vec<&String> = texts.named().unwrap_or_default().iter().filter(equal).collect();
        for said in said {
            let text = self.cfg.engine.text(said);
            if let Some(text) = &text {
                self.keep_opaque(text);
            }
            arms.push(Arm::Atom(text.map_or("String".into(), |t| t.text.as_str().into())));
        }
        // `undef` compares as `''`.
        let named = texts.named().is_some();
        let undef = v.abs.undef() || v.open.is_some() && named;
        let empty = texts.admits("");
        Val { arms: self.joined(arms), abs: Abs::from_flags(v.abs.absent() && empty, undef && empty), open: v.open.filter(|_| !named), ..v.clone() }
    }

    /// `ProjectionStep::Admits(Use::Number)`, as `InferredType::numbers_by`
    /// reads it: each arm by itself.
    fn numbers(&mut self, v: &Val, plain: bool) -> Val {
        let number = || Arm::Atom("Numeric".into());
        let mut arms: Vec<Arm> = Vec::new();
        for a in &v.arms {
            let read = match a {
                Arm::Hash { form: 0, .. } | Arm::Seq { form: 0, .. } | Arm::Loc { .. } => None,
                Arm::Hash { .. } | Arm::Seq { .. } => Some(a.clone()),
                Arm::Class(_) | Arm::Object { .. } => (!plain).then(|| a.clone()),
                _ if self.is_string_arm(a) => Some(number()),
                Arm::Atom(x) => match self.opaque.get(&**x) {
                    Some(value) => match value.as_ref().map_or(WholeKind::Other, |v| self.cfg.engine.kind(v)) {
                        WholeKind::Code => None,
                        WholeKind::String => Some(number()),
                        WholeKind::Object => (!plain).then(|| a.clone()),
                        WholeKind::Other => Some(a.clone()),
                    },
                    None => (!matches!(&**x, "HashRef" | "ArrayRef")).then(|| a.clone()),
                },
            };
            arms.extend(read);
        }
        if v.open == Some(Beside::Anything) {
            arms.push(number());
        }
        Val { arms: self.joined(arms), abs: Abs::Proven, open: v.open.filter(|_| !plain), ..v.clone() }
    }

    /// `ProjectionStep::RefTag`: the string `ref` makes of the value, one
    /// rule with the engine (`EngineRules::ref_tag`) — the class of each
    /// arm that says one, open where another says none; no value where the
    /// base has none. Absence and undef are not the defined part, as in
    /// `receiver_arms`; the open mark keeps the classes open.
    fn ref_tag(&mut self, v: &Val, step: &super::ty::Opaque) -> Val {
        if v.is_bottom() {
            return v.clone();
        }
        let tag = {
            let bare: Vec<_> = v.arms.iter().map(Arm::bare).collect();
            let arms: Vec<TagArm<'_>> = bare
                .iter()
                .map(|a| match &**a {
                    Arm::Class(c) => TagArm::Class(c),
                    Arm::Atom(x) => match self.opaque.get(&**x).and_then(Option::as_ref) {
                        Some(whole) => TagArm::Whole(whole),
                        None if matches!(&**x, "Undef" | "String" | "Numeric" | "Bool") => TagArm::Unblessed(None),
                        None => TagArm::NoObject,
                    },
                    Arm::Hash { form: 0, made: true, .. } => TagArm::Unblessed(Some("HASH")),
                    Arm::Seq { form: 0, made: true, .. } => TagArm::Unblessed(Some("ARRAY")),
                    _ => TagArm::NoObject,
                })
                .collect();
            self.cfg.engine.ref_tag(&arms, v.top, v.open.is_some(), v.abs != Abs::Proven, step)
        };
        match tag {
            Some(o) => {
                self.keep_opaque(&o);
                Val { arms: Arms::one(Arm::Atom(o.text.as_str().into())), ..Val::default() }
            }
            None => Val { top: true, ..Val::default() },
        }
    }

    /// `ProjectionStep::List`: a list op makes a list whatever it is given.
    /// Of a value nothing names, or of the unnamed part of an open one, it
    /// makes any list; `each` makes a key and a value whatever it is given.
    /// A count is said only where every entry is proven.
    fn list_op(&mut self, vals: &[Val], v: &Val, op: ListOp, base: N) -> Val {
        use ListOp as L;
        if v.is_bottom() {
            return v.clone();
        }
        if let L::Run { from, to } = op {
            let slots = (from..=to).map(|i| Slot { n: self.read(base, &[Step::P(PStep::ArrayIndex(i64::from(i))), Step::P(PStep::Stored)]) }).collect();
            return Val { open: None, abs: Abs::Proven, arms: Arms::one(Arm::seq(1, slots, 0, true)), never: false, top: false };
        }
        // an operator reads its operand as a list assignment does; a view
        // reads the container itself
        let values;
        let v = match op {
            L::Keys | L::Values | L::Each | L::EachPair | L::Map | L::IfAny | L::Pick | L::Run { .. } => v,
            L::Grep | L::Sort | L::Reverse | L::Repeat(_) | L::Cut { .. } => {
                let n = self.read(base, &[Step::P(PStep::Values)]);
                values = self.cur(vals, n);
                &values
            }
        };
        if v.is_bottom() {
            return v.clone();
        }
        let any_list = |elem: N| Arm::seq(1, vec![Slot { n: elem }], 1, true);
        let exact = |slots: Vec<Slot>| Arm::seq(1, slots, 0, true);
        let known = |st: &Core, n: N| if n == st.bottom { st.unknown } else { n };
        let arms = match v.top {
            true => vec![],
            false => self.read_arms(v),
        };
        let mut out = Val { open: None, abs: Abs::Proven, arms: Arms::default(), never: false, top: false };
        let mut lists = Vec::new();
        let nothing = v.abs.undef() || v.abs.absent();
        let each = matches!(op, L::Each | L::EachPair);
        // something nothing here names is iterated
        let unnamed = v.open.is_some() || v.top || (arms.is_empty() && !nothing);
        if nothing && op == L::Pick {
            lists.push(any_list(self.undef));
        } else if (nothing && op != L::EachPair) || (unnamed && op == L::Each) {
            // nothing to iterate
            lists.push(exact(vec![]));
        }
        // `each` is read as the pair of an entry, one nothing says where there is none
        if unnamed || (nothing && each) {
            let u = self.unknown;
            let any = match op {
                L::Each | L::EachPair => exact(vec![Slot { n: u }, Slot { n: u }]),
                _ => any_list(u),
            };
            lists.push(any);
        }
        for a in &arms {
            let made = match op {
                L::Keys | L::Values | L::Each | L::EachPair | L::Pick => {
                    let (n, key, value) = match a {
                        Arm::Hash { keys, rest, .. } => {
                            let mut ks = vec![self.atom("String")];
                            ks.extend(rest.map(|(k, _)| self.key_read(k.n)));
                            let mut vs: Vec<N> = keys.iter().map(|(_, s)| s.n).collect();
                            vs.extend(rest.map(|(_, v)| v.n));
                            let proven = rest.is_none() && keys.iter().all(|(_, s)| !self.cur(vals, s.n).abs.absent());
                            (proven.then_some(keys.len()), self.join(&ks), self.join(&vs))
                        }
                        Arm::Seq { slots, rest, .. } => {
                            let ns: Vec<N> = slots.iter().map(|s| s.n).collect();
                            ((*rest == 0).then_some(slots.len()), self.numeric, self.join(&ns))
                        }
                        _ => (None, self.unknown, self.unknown),
                    };
                    // with no entry proven there may be none, and no pair
                    if op == L::Each && n.is_none_or(|n| n == 0) {
                        lists.push(exact(vec![]));
                    }
                    if each && n == Some(0) {
                        continue;
                    }
                    if op == L::Pick {
                        let value = self.join(&[value, self.undef]);
                        lists.push(any_list(value));
                        continue;
                    }
                    let (key, value) = (known(self, key), known(self, value));
                    match (op, n) {
                        (L::Each | L::EachPair, _) => exact(vec![Slot { n: key }, Slot { n: value }]),
                        (_, Some(n)) if n <= COMPUTED_SLOTS => exact(vec![Slot { n: if op == L::Keys { key } else { value } }; n]),
                        _ => any_list(if op == L::Keys { key } else { value }),
                    }
                }
                L::Map | L::IfAny => {
                    // the pass is the repeated part: a map over no values
                    // runs none, so a pass with no value yet leaves the list
                    let (list, pass) = match a {
                        Arm::Seq { form: 0, slots, .. } => match slots[..] {
                            [list, pass] => (list, pass),
                            [list] => (list, Slot { n: self.bottom }),
                            _ => {
                                lists.push(any_list(self.unknown));
                                continue;
                            }
                        },
                        _ => {
                            lists.push(any_list(self.unknown));
                            continue;
                        }
                    };
                    self.mapped(vals, list.n, pass.n, op == L::IfAny, &mut lists);
                    continue;
                }
                _ => {
                    let Arm::Seq { slots, rest, .. } = a.clone() else { continue };
                    let (n, r) = (slots.len(), rest as usize);
                    let ns: Vec<N> = slots.iter().map(|s| s.n).collect();
                    match op {
                        _ if n == 0 => exact(vec![]),
                        L::Sort => {
                            let e = self.join(&ns);
                            Arm::seq(1, vec![Slot { n: e }; n], rest, true)
                        }
                        L::Reverse => {
                            let (slots, rest) = self.folded(slots.iter().rev().copied().collect(), rest, (n - r) as u32);
                            Arm::seq(1, slots, rest, true)
                        }
                        L::Cut { at, len } => cut(&slots, r, at, len).unwrap_or_else(|| {
                            let e = self.join(&ns);
                            any_list(e)
                        }),
                        L::Repeat(Some(0)) => exact(vec![]),
                        L::Repeat(Some(k)) if r == 0 && n.saturating_mul(k as usize) <= COMPUTED_SLOTS => {
                            exact((0..k).flat_map(|_| slots.iter().copied()).collect())
                        }
                        _ => {
                            let e = self.join(&ns);
                            any_list(e)
                        }
                    }
                }
            };
            lists.push(made);
        }
        // an operator copies the elements out: one that may be missing is
        // copied as an undef
        let mut lists = self.joined(lists).to_vec();
        for a in &mut lists {
            if let Arm::Seq { slots, .. } = a {
                for s in slots {
                    s.n = self.read(s.n, &[Step::P(PStep::Stored)]);
                }
            }
        }
        out.arms = self.joined(lists);
        if out.arms.len() > self.cfg.width_cap {
            out = self.widened(out);
        }
        out.never = out.arms.is_empty();
        out
    }

    /// `map` of a pass giving `pass` over `list`: each element gives what one
    /// pass does, so a pass of k values over n elements makes k×n, and over a
    /// list of unknown length a repeated group of k. Passes that may differ in
    /// length make a repeated group too (`passes_mixed`). With `at_most_once`,
    /// one pass stands for them all: a list with any value runs one.
    fn mapped(&mut self, vals: &[Val], list: N, pass: N, at_most_once: bool, out: &mut Vec<Arm>) {
        let (lists, passes) = (self.read(list, &[Step::P(PStep::Values)]), self.read(pass, &[Step::P(PStep::Values)]));
        let (lists, passes) = (self.cur(vals, lists), self.cur(vals, passes));
        // (positions counted, more after them)
        let over: Vec<(usize, bool)> = (lists.open.is_some() || lists.top)
            .then_some((0, true))
            .into_iter()
            .chain(lists.arms.iter().filter_map(|a| match a {
                Arm::Seq { slots, rest, .. } => Some((slots.len() - *rest as usize, *rest > 0)),
                _ => None,
            }))
            .flat_map(|(n, more)| match (at_most_once, n) {
                (false, _) => vec![(n, more)],
                (true, 0) if more => vec![(0, false), (1, false)],
                (true, _) => vec![(n.min(1), false)],
            })
            .collect();
        let any = Arm::seq(1, vec![Slot { n: self.unknown }], 1, true);
        let gives: Vec<Arm> = (passes.open.is_some() || passes.top).then_some(any).into_iter().chain(passes.arms.iter().cloned()).collect();
        let fixed = |a: &Arm| match a {
            Arm::Seq { slots, rest: 0, .. } => Some(slots.len()),
            _ => None,
        };
        let one_length = gives.first().and_then(fixed).is_some_and(|k| gives.iter().all(|g| fixed(g) == Some(k)));
        let mixed = match one_length || gives.is_empty() {
            true => vec![],
            false => vec![self.passes_mixed(&gives)],
        };
        for (n, more) in over {
            // a list that may be empty runs no pass, whatever the pass gives
            if n == 0 {
                out.push(Arm::seq(1, vec![], 0, true));
                if !more {
                    continue;
                }
            }
            let once = n == 1 && !more;
            for g in if once || one_length { &gives[..] } else { &mixed[..] } {
                let Arm::Seq { slots, rest, .. } = g else { continue };
                let made = match (*rest == 0, slots.len()) {
                    (true, 0) => Arm::seq(1, vec![], 0, true),
                    (true, k) => {
                        let counted = n.saturating_mul(k);
                        let exact = !more && counted <= COMPUTED_SLOTS;
                        let kept = if exact { counted } else { kept_before_group(counted, k) + k };
                        let slots = slots.iter().copied().cycle().take(kept).collect();
                        Arm::seq(1, slots, if exact { 0 } else { k as u32 }, true)
                    }
                    (false, _) if once && !at_most_once => {
                        let ns: Vec<N> = slots.iter().map(|s| s.n).collect();
                        let e = self.join(&ns);
                        Arm::seq(1, vec![Slot { n: e }], 1, true)
                    }
                    (false, _) => g.clone(),
                };
                out.push(made);
            }
        }
    }

    /// What several passes give where a pass may give any of `gives`, lists
    /// of different lengths: each pass picks its own, so what they make is a
    /// repeated group as long as every length is a multiple of
    /// (`cond ? ($k => $v) : ()` keeps its pairs), one value where a length
    /// is not known.
    fn passes_mixed(&mut self, gives: &[Arm]) -> Arm {
        let lists: Vec<(&[Slot], bool)> = gives
            .iter()
            .filter_map(|a| match a {
                Arm::Seq { slots, rest, .. } => Some((&slots[..], *rest > 0)),
                _ => None,
            })
            .collect();
        let group = match lists.iter().any(|(_, open)| *open) {
            true => 1,
            false => lists.iter().fold(0, |g, (slots, _)| gcd(g, slots.len())),
        };
        let slots = (0..group)
            .map(|at| {
                let ns: Vec<N> = lists.iter().flat_map(|(slots, _)| slots.iter().skip(at).step_by(group)).map(|s| s.n).collect();
                Slot { n: self.join(&ns) }
            })
            .collect();
        Arm::seq(1, slots, group as u32, true)
    }

    /// `ProjectionStep::Entries`: the list the entries `v` holds, one per
    /// slot, give where they are written. A list of values splices, a hash
    /// gives its pairs, anything else is one value. An entry that may be one
    /// of several lists gives their join, and the lists follow one another.
    ///
    /// An entry gives the join of what its known part gives and what an
    /// unknown gives (`EntryGives`), so a value that opens only adds to the
    /// list: an array's unknown is any number of values, a call's one,
    /// guessed ([`Core::laid_out`]).
    fn entries(&mut self, vals: &[Val], v: &Val, c: N, form: u8, gives: &[EntryGives]) -> Val {
        if v.is_bottom() {
            return v.clone();
        }
        let one = |a: Arm| Val { arms: Arms::one(a), ..Val::default() };
        let any = (vec![Slot { n: self.unknown }], 1);
        let [Arm::Seq { slots, rest: 0, .. }] = &v.arms[..] else {
            return one(Arm::seq(form, any.0, 1, true));
        };
        assert_eq!(slots.len(), gives.len(), "one slot per entry");
        let mut computed = false;
        let mut entries: Vec<Entry> = Vec::with_capacity(slots.len());
        for (slot, gives) in slots.iter().zip(gives) {
            if gives.is_one() {
                let n = self.read(slot.n, &[Step::P(PStep::Stored)]);
                entries.push(Entry { known: Some((vec![Slot { n }], 0)), guess: None });
                continue;
            }
            let x = self.cur(vals, slot.n);
            // A list of values given itself (`(1, f())` in `f`) is that list
            // over and over, needing no base case like every value that
            // holds itself (`holds_itself_at`): while the list inside is
            // nothing yet, what stands round it is the first round. A
            // reference to the list is one value (`[1, f()]`), held in a slot.
            if x.is_bottom() && form == 1 && self.reaches_itself(vals, c, slot.n, Hold::Spliced) {
                computed = true;
                continue;
            }
            if x.is_bottom() && !self.holds_itself_at(vals, c, slot.n) {
                return Val { never: x.never, ..Val::default() };
            }
            if x.is_bottom() {
                let n = self.read(slot.n, &[Step::Single]);
                entries.push(Entry { known: Some((vec![Slot { n }], 0)), guess: None });
                continue;
            }
            // a location is a reference, one value whatever its cell holds yet
            let x = self.lazy_opened(&x).into_owned();
            let open = x.open.is_some() || x.top;
            let arms = self.read_arms(&x);
            let mut lists: Vec<(Vec<Slot>, u32)> = Vec::new();
            for a in arms.iter().filter(|a| matches!(a, Arm::Seq { form: 1, .. } | Arm::Hash { form: 1, .. })) {
                if let Arm::Seq { slots, rest, .. } = self.values_arm(a, slot.n) {
                    lists.push((slots, rest));
                }
            }
            computed |= open || !lists.is_empty();
            // every arm that is one value is one slot, a site of the entry
            let single = self.read(slot.n, &[Step::Single]);
            let single = Slot { n: self.read(single, &[Step::P(PStep::Stored)]) };
            if x.abs != Abs::Proven || arms.len() > lists.len() {
                lists.push((vec![single], 0));
            }
            if open && *gives == EntryGives::List {
                lists.push(any.clone());
            }
            let known = (!lists.is_empty()).then(|| match self.merge_seqs(1, &lists, true) {
                Arm::Seq { slots, rest, .. } => (slots, rest as usize),
                _ => unreachable!("lists merge to a list"),
            });
            entries.push(Entry { known, guess: (open && *gives == EntryGives::Call).then_some(single) });
        }
        // a written list keeps every slot; one made of other lists is
        // computed, and keeps `COMPUTED_SLOTS` by position
        let (mut slots, rest) = self.laid_out(&entries, if computed { COMPUTED_SLOTS } else { usize::MAX });
        let r = rest.len() as u32;
        slots.extend(rest);
        // copied out of the entries: a value that may be missing is an undef
        for s in &mut slots {
            s.n = self.read(s.n, &[Step::P(PStep::Stored)]);
        }
        one(Arm::seq(form, slots, r, true))
    }

    /// The entries' lists one after the other, as (prefix, rest), keeping
    /// `room` positions: the join over every way to read each entry, its
    /// known list or its guess. An entry that grows widens a list or adds a
    /// way and takes none away, so the list only grows.
    ///
    /// Past a list of unknown length anything that follows may stand
    /// anywhere, but each entry still adds as many positions as it gives at
    /// least: `(@a, 3)` has a first value. A guess gives none for sure, so
    /// `(f(), 3)` is one position that is certain and `(f(), 3, 'a')` two;
    /// from the first guess on every position is open, never proof.
    fn laid_out(&mut self, entries: &[Entry], room: usize) -> (Vec<Slot>, Vec<Slot>) {
        // what stands at each position by some reading, and what may stand
        // at any position from `placed` on
        let mut at: Vec<Vec<N>> = Vec::new();
        let mut anywhere: Vec<N> = Vec::new();
        let mut placed = usize::MAX;
        // where the entry may start, by the readings that say
        let mut starts = std::collections::BTreeSet::from([0usize]);
        // how many positions the entries so far give at least, and where the
        // first guess may stand
        let mut certain = 0usize;
        let mut guessed = usize::MAX;
        // the repeated group the list ends in, while nothing follows it
        let mut group: Option<Vec<Slot>> = None;
        for e in entries {
            let guess = e.guess.map(|s| (vec![s], 0));
            if e.known.as_ref().is_some_and(|(slots, ..)| slots.is_empty()) && guess.is_none() {
                continue;
            }
            if guess.is_some() {
                guessed = guessed.min(starts.first().map_or(placed, |f| placed.min(*f)));
            }
            let loose = placed < usize::MAX;
            group = None;
            let mut next = std::collections::BTreeSet::new();
            for (slots, r) in e.known.iter().chain(&guess) {
                let p = slots.len() - r;
                if loose {
                    anywhere.extend(slots.iter().map(|s| s.n));
                }
                for &from in &starts {
                    for (i, s) in slots[..p].iter().enumerate() {
                        if at.len() <= from + i {
                            at.resize(from + i + 1, Vec::new());
                        }
                        at[from + i].push(s.n);
                    }
                    match *r {
                        0 => _ = next.insert(from + p),
                        _ => placed = placed.min(from + p),
                    }
                }
                if *r > 0 {
                    anywhere.extend(slots[p..].iter().map(|s| s.n));
                    if !loose && guess.is_none() && starts.len() == 1 {
                        group = Some(slots[p..].to_vec());
                    }
                }
            }
            if guess.is_none() {
                certain += e.known.as_ref().map_or(0, |(slots, r)| slots.len() - r);
            }
            starts = next;
        }
        if let Some(group) = group.filter(|_| guessed == usize::MAX) {
            let g = group.len();
            let mut group: Vec<Vec<N>> = group.into_iter().map(|s| vec![s.n]).collect();
            let kept = if room == usize::MAX { certain } else { kept_before_group(certain, g) };
            for (i, ns) in at.split_off(kept).into_iter().enumerate() {
                group[i % g].extend(ns);
            }
            let slots = |s: &mut Self, of: Vec<Vec<N>>| of.into_iter().map(|ns| Slot { n: s.join(&ns) }).collect();
            return (slots(self, at), slots(self, group));
        }
        let p = certain.min(room);
        at.resize(at.len().max(p), Vec::new());
        let mut past: Vec<N> = at.split_off(p).into_iter().flatten().collect();
        let anywhere = (!anywhere.is_empty()).then(|| self.join(&anywhere));
        past.extend(anywhere);
        if guessed < usize::MAX {
            past.push(self.unknown);
        }
        let prefix = at
            .into_iter()
            .enumerate()
            .map(|(i, mut ns)| {
                if i >= placed {
                    ns.extend(anywhere);
                }
                if i >= guessed {
                    ns.push(self.unknown);
                }
                Slot { n: self.join(&ns) }
            })
            .collect();
        let rest = if past.is_empty() { Vec::new() } else { vec![Slot { n: self.join(&past) }] };
        (prefix, rest)
    }

    /// `ProjectionStep::Admits`, as `InferredType::admitted` reads it: the
    /// arms a use as a reference leaves standing, an undef or absent value
    /// as the use makes it, what nothing names as the reference the use
    /// takes; `Never` when the use dies on every arm.
    fn admitted(&mut self, v: &Val, n: Needs) -> Val {
        if v.top {
            return v.clone();
        }
        let bare = match n.rep {
            NeedRep::Hash => Arm::Atom("HashRef".into()),
            NeedRep::Array => Arm::Atom("ArrayRef".into()),
            NeedRep::Code => {
                let code = self.cfg.engine.code_ref();
                self.keep_opaque(&code);
                Arm::Atom(code.text.as_str().into())
            }
        };
        let mut out = Val { open: None, abs: Abs::Proven, arms: Arms::default(), never: false, top: false };
        let mut arms = Vec::new();
        if v.abs.undef() || v.abs.absent() {
            match (n.undef, n.rep) {
                (NeedUndef::Vivifies, NeedRep::Hash) => arms.push(Arm::Hash { form: 0, keys: Keys::default(), rest: None, made: true }),
                (NeedUndef::Vivifies, NeedRep::Array) => arms.push(Arm::seq(0, vec![], 0, true)),
                (NeedUndef::Vivifies, NeedRep::Code) | (NeedUndef::Fails, _) => {}
                (NeedUndef::Stays, _) => out.abs = v.abs,
            }
        }
        if v.open.is_some() {
            match n.strings {
                true => out.open = v.open,
                false => arms.push(bare),
            }
        }
        for a in &v.arms {
            let kept = match a {
                Arm::Hash { form: 0, .. } => n.rep == NeedRep::Hash,
                Arm::Seq { form: 0, .. } => n.rep == NeedRep::Array,
                // a container by value is no scalar a use could hold
                Arm::Hash { .. } | Arm::Seq { .. } => true,
                Arm::Loc { hash, .. } => n.rep == if *hash { NeedRep::Hash } else { NeedRep::Array },
                Arm::Class(_) | Arm::Object { .. } => n.objects,
                Arm::Atom(x) => match self.opaque.get(&**x) {
                    Some(value) => match value.as_ref().map_or(WholeKind::Other, |v| self.cfg.engine.kind(v)) {
                        WholeKind::Code => n.rep == NeedRep::Code,
                        WholeKind::String => n.strings,
                        WholeKind::Object => n.objects,
                        WholeKind::Other => true,
                    },
                    None => match &**x {
                        "HashRef" => n.rep == NeedRep::Hash,
                        "ArrayRef" => n.rep == NeedRep::Array,
                        "String" | "Numeric" | "Bool" => n.strings,
                        "Regexp" => false,
                        _ => true,
                    },
                },
            };
            if kept {
                arms.push(a.clone());
            }
        }
        out.arms = self.joined(arms);
        if out.arms.len() > self.cfg.width_cap {
            out = self.widened(out);
        }
        out.never = out.open.is_none() && out.arms.is_empty() && out.abs == Abs::Proven;
        out
    }

    /// `ProjectionStep::Every`: each slot read through what its value passed,
    /// so the list keeps its length and which value stands where. A repeated
    /// part no value of which could pass runs no times; a list with any other
    /// such slot is none (Lean: `each_sound`, `each_mono`, `each_join` in
    /// `Solver/Each.lean`). An arm that is no list stands.
    fn every_passed(&mut self, vals: &[Val], v: &Val, passed: EveryPassed) -> Val {
        if v.top {
            return v.clone();
        }
        let EveryPassed { defined, refers, admits, refuses, number } = passed;
        let steps: Vec<Step> = [
            defined.then_some(PStep::Defined),
            refers.then_some(PStep::Referring),
            admits.map(PStep::Admits),
            refuses.map(PStep::Refuses),
            number.then_some(PStep::Numbers { plain: refuses.is_some_and(|t| t.every) }),
        ]
        .into_iter()
        .flatten()
        .map(Step::P)
        .collect();
        let mut arms = Vec::new();
        for a in &v.arms {
            let Arm::Seq { form, slots, rest, made, .. } = a else {
                arms.push(a.clone());
                continue;
            };
            let mut slots: Vec<Slot> = slots.iter().map(|s| Slot { n: self.read(s.n, &steps) }).collect();
            let mut rest = *rest;
            let repeated = slots.len() - rest as usize..;
            let mut empty = |s: &Slot| self.cur(vals, s.n).is_bottom();
            if slots[repeated.clone()].iter().any(&mut empty) {
                slots.drain(repeated);
                rest = 0;
            }
            if !slots.iter().any(empty) {
                arms.push(Arm::seq(*form, slots, rest, *made));
            }
        }
        let arms = self.joined(arms);
        let never = v.never || (v.open.is_none() && arms.is_empty() && v.abs == Abs::Proven);
        Val { arms, never, ..v.clone() }
    }

    /// The kinds a value of `a` may be of. A class type is its objects and
    /// its name alike, and a callable may be a name or a pair of them.
    fn may_be(&self, a: &Arm) -> Kinds {
        match a {
            Arm::Hash { .. } | Arm::Seq { .. } | Arm::Loc { .. } => Kinds::ARRAY,
            Arm::Class(_) | Arm::Object { .. } => Kinds::OBJECT | Kinds::STRING,
            Arm::Atom(x) => match self.opaque.get(&**x) {
                Some(value) => match value.as_ref().map_or(WholeKind::Other, |v| self.cfg.engine.kind(v)) {
                    WholeKind::Code => Kinds::OBJECT | Kinds::STRING | Kinds::ARRAY,
                    WholeKind::String => Kinds::STRING,
                    WholeKind::Object => Kinds::OBJECT | Kinds::STRING,
                    WholeKind::Other => Kinds::all(),
                },
                None => match &**x {
                    "HashRef" | "ArrayRef" => Kinds::ARRAY,
                    "String" => Kinds::STRING,
                    "Numeric" => Kinds::NUMBER,
                    "Bool" => Kinds::BOOL,
                    _ => Kinds::all(),
                },
            },
        }
    }

    /// Whether `test` passes on the values `a` stands for: on each, on
    /// none, or not known (a class, whose value may be its name; a container
    /// by value).
    fn refers(&self, a: &Arm, test: NeedTest) -> Option<bool> {
        match a {
            Arm::Hash { form: 0, .. } => Some(test.hash),
            Arm::Seq { form: 0, .. } => Some(test.array),
            Arm::Hash { .. } | Arm::Seq { .. } => None,
            Arm::Loc { hash, .. } => Some(if *hash { test.hash } else { test.array }),
            Arm::Object { .. } => test.every.then_some(true),
            Arm::Class(_) => None,
            Arm::Atom(x) => match self.opaque.get(&**x) {
                Some(value) => match value.as_ref().map_or(WholeKind::Other, |v| self.cfg.engine.kind(v)) {
                    WholeKind::Code => Some(test.code),
                    WholeKind::String => Some(false),
                    WholeKind::Object | WholeKind::Other => None,
                },
                None => match &**x {
                    "HashRef" => Some(test.hash),
                    "ArrayRef" => Some(test.array),
                    "String" | "Numeric" | "Bool" => Some(false),
                    "Regexp" => test.every.then_some(true),
                    _ => None,
                },
            },
        }
    }

    /// `ProjectionStep::Values` of one arm: a list's values, a hash's pairs,
    /// any other value as the one value it is.
    fn values_arm(&mut self, a: &Arm, base: N) -> Arm {
        match a {
            // a reference (a list or hash by reference) is the one value it
            // is: every reference of the base is one cell, the base's
            // `Refs` read (a one-value list of A or B is the values of [A]
            // and of [B], exactly), so the cell is a site and a list that
            // holds its own values closes as a cycle through it
            Arm::Seq { form: 0, .. } | Arm::Hash { form: 0, .. } | Arm::Loc { .. } | Arm::Object { .. } => {
                let n = self.read(base, &[Step::Refs]);
                Arm::seq(1, vec![Slot { n }], 0, true)
            }
            Arm::Seq { slots, rest, .. } => Arm::seq(1, slots.clone(), *rest, true),
            // Perl's hash order is random, so every pair is one repeated
            // (key, value) group, whatever keys are proven
            Arm::Hash { keys, rest, .. } => {
                if keys.is_empty() && rest.is_none() {
                    return Arm::seq(1, vec![], 0, true);
                }
                let string = self.atom("String");
                let mut ks = vec![string];
                let mut vs: Vec<N> = keys.iter().map(|(_, s)| s.n).collect();
                if let Some((rk, rv)) = rest {
                    ks.push(rk.n);
                    vs.push(rv.n);
                }
                let (k, v) = (self.join(&ks), self.join(&vs));
                Arm::seq(1, vec![Slot { n: k }, Slot { n: v }], 2, true)
            }
            Arm::Atom(x) => {
                let n = match is_reference(a) {
                    true => self.read(base, &[Step::Refs]),
                    false => self.atom(x),
                };
                Arm::seq(1, vec![Slot { n }], 0, true)
            }
            Arm::Class(c) => {
                let n = self.object(&c.named(Name::to_string));
                Arm::seq(1, vec![Slot { n }], 0, true)
            }
        }
    }

    // ---------- writes ----------

    // ---------- writes ----------

    fn lslot(n: N) -> Slot {
        Slot { n }
    }

    /// What a write that may land on `old` leaves there: the old content
    /// or the value. A value nothing is known of absorbs every arm of the
    /// old, but not its absence (the write may land elsewhere).
    fn any_on(&mut self, old: N, vt: Option<N>) -> N {
        let v = vt.unwrap_or(self.unknown);
        self.join(&[old, v])
    }

    /// `vivify` below the top: the container a write makes below a missing
    /// key, one constant per site, hops, value and openness.
    fn vivify(&mut self, vals: &[Val], e: N, hops: &[Hop], vt: Option<N>, open: bool) -> Option<N> {
        if hops.is_empty() {
            return vt;
        }
        if let (Some(h @ (Hop::Append | Hop::Prepend)), false) = (hops.first(), escapes(hops, vt) || removes(hops)) {
            return Some(self.pushed_on_nothing(h, vt));
        }
        let key = (e, hops.to_vec(), vt, open);
        if let Some(n) = self.viv_memo.get(&key) {
            return Some(*n);
        }
        let v = self.vivify_val(vals, e, hops, vt, open)?;
        let n = self.done_keyed(v);
        self.viv_memo.insert(key, n);
        Some(n)
    }

    /// The list a push or unshift makes where nothing was
    /// (`push @{$h->{k}}, f(), 3`): its write onto the empty list, so what
    /// it adds splices as it does into any other. A cell of its own, as how
    /// many slots that is turns on the value pushed.
    fn pushed_on_nothing(&mut self, h: &Hop, vt: Option<N>) -> N {
        let empty = self.done_keyed(Val { arms: Arms::one(Arm::seq(0, vec![], 0, true)), ..Val::default() });
        self.extend(empty, vec![Step::W(h.clone())], vt.unwrap_or(self.unknown))
    }

    /// The value a write makes where nothing was (`my $h; $h->{k} = 1`): its
    /// slots below are `vivify` constants. `None`: the hops make nothing.
    fn vivify_val(&mut self, vals: &[Val], e: N, hops: &[Hop], vt: Option<N>, open: bool) -> Option<Val> {
        let one = |a: Arm| Some(Val { arms: Arms::one(a), ..Val::default() });
        if escapes(hops, vt) || removes(hops) || edits(hops) {
            return None;
        }
        let Some((first, rest)) = hops.split_first() else {
            return vt.map(|n| self.cur(vals, n));
        };
        let unk = Slot { n: self.unknown };
        // Beside a value that may be anything, the write may have landed on a
        // container that stood.
        let made = !open;
        if let (Hop::Merge, Some(x)) = (first, vt) {
            let empty = Val { arms: Arms::one(Self::hash_arm(0, vec![], None, made)), ..Val::default() };
            return Some(self.write_merged(vals, &empty, x, 0));
        }
        match first {
            Hop::Hash(k) => {
                let inner = self.vivify(vals, e, rest, vt, open).unwrap_or(self.unknown);
                one(Self::hash_arm(0, vec![(k.as_str().into(), Self::lslot(inner))], open.then_some((unk, unk)), made))
            }
            // every key goes on alike, so one value stands under them all
            Hop::Keys(ks) => {
                let inner = Self::lslot(self.vivify(vals, e, rest, vt, open).unwrap_or(self.unknown));
                one(Self::hash_arm(0, ks.iter().map(|k| (k.as_str().into(), inner)).collect(), open.then_some((unk, unk)), made))
            }
            Hop::Index(0) => {
                let inner = self.vivify(vals, e, rest, vt, open).unwrap_or(self.unknown);
                one(Arm::seq(0, vec![Self::lslot(inner)], 0, made))
            }
            Hop::Index(i) if *i > 0 => {
                let x = self.vivify(vals, e, rest, vt, open);
                one(self.list_holding(x, made))
            }
            Hop::AnyIndex => {
                let x = self.vivify(vals, e, rest, vt, open);
                one(self.list_holding(x, made))
            }
            // what a computed-key write leaves on an empty hash, so a second
            // write changes nothing
            Hop::AnyKey if rest.is_empty() => {
                let string = self.atom("String");
                one(Self::hash_arm(0, vec![], Some((Slot { n: string }, Self::lslot(vt.unwrap_or(self.unknown)))), made))
            }
            Hop::AnyKey => one(Self::hash_arm(0, vec![], Some((unk, unk)), made)),
            Hop::Append | Hop::Prepend => {
                let n = self.pushed_on_nothing(first, vt);
                Some(self.cur(vals, n))
            }
            // a list op on nothing makes the list it works on (`pop @{$h->{a}}`)
            Hop::Pop | Hop::Shift | Hop::Clear => one(Arm::seq(0, vec![], 0, made)),
            // a computed subscript makes a container, and says not which kind
            Hop::AnyEntry => Some(Val { open: Some(Beside::Anything), ..Val::default() }),
            // nothing there is what the use makes of undef
            Hop::Admits(n) if rest.is_empty() => {
                let made = self.admitted(&Val { abs: Abs::MaybeUndef, ..Val::default() }, *n);
                (!made.arms.is_empty()).then_some(made)
            }
            _ => None,
        }
    }

    fn list_holding(&mut self, e: Option<N>, made: bool) -> Arm {
        let e = e.filter(|e| *e != self.novalue).unwrap_or(self.unknown);
        Arm::seq(0, vec![Self::lslot(e)], 1, made)
    }

    /// `v` with its lazy right sides noted as past the use `by`, which ends on
    /// it: typing them can wait for a read. `None` where it holds none.
    fn lazy_past(&mut self, v: &Val, by: LazyUse) -> Option<Val> {
        if !self.holds_lazy(v) {
            return None;
        }
        let mut arms = Vec::with_capacity(v.arms.len());
        for a in &v.arms {
            let Arm::Atom(x) = a else {
                arms.push(a.clone());
                continue;
            };
            let opened = match self.lazy.contains(&**x) {
                true => Some(self.opaque.get(&**x)?.as_ref().and_then(|v| self.cfg.engine.lazy_past(v, by))?),
                false => None,
            };
            if let Some(o) = &opened {
                self.keep_opaque(o);
            }
            arms.push(opened.map_or_else(|| a.clone(), |o| Arm::Atom(o.text.as_str().into())));
        }
        Some(Val { arms: self.joined(arms), ..v.clone() })
    }

    fn write_val(&mut self, vals: &[Val], v: &Val, hops: &[Hop], vt: Option<N>, how: How, site: &Site) -> Val {
        if let ([Hop::Unknown | Hop::Opened], None) = (hops, vt) {
            if let Some(v) = self.lazy_past(v, LazyUse::Escape) {
                return self.write_one(vals, &v, hops, vt, how, site);
            }
        }
        // A closed value is typed here, as the use may die on all of it. An
        // open one leaves something whatever its right sides type as, and is
        // written through at every step of a big object, so they wait.
        match (hops, v.open.is_some()) {
            ([Hop::Admits(n)], true) => {
                if let Some(v) = self.lazy_past(v, LazyUse::Admits(*n)) {
                    return self.admitted(&v, *n);
                }
            }
            (_, true) => {}
            (_, false) => {
                for a in &v.arms {
                    if let Arm::Atom(x) = a {
                        if self.lazy.contains(&**x) {
                            self.lazy_written.entry(site.e).or_default().insert(x.clone());
                        }
                    }
                }
            }
        }
        let v = &*self.lazy_opened(v);
        // the place is what a use of it as a reference leaves: what stands
        // when it is that container, the empty one where nothing does
        if let [Hop::Admits(n)] = hops {
            return self.admitted(v, *n);
        }
        if let (Some(x), [h @ (Hop::Append | Hop::Prepend | Hop::Insert(_))]) = (vt, hops) {
            return self.write_spliced(vals, v, h, x, how, site);
        }
        if let [Hop::Merge] = hops {
            return self.write_merged(vals, v, vt.unwrap_or(self.unknown), how.form);
        }
        if let [Hop::Extend] = hops {
            return self.write_extended(vals, v, vt.unwrap_or(self.unknown));
        }
        self.write_one(vals, v, hops, vt, how, site)
    }

    /// The text of the string `n` is, where it is one string that says it.
    fn text_at(&mut self, vals: &[Val], n: N) -> Option<String> {
        let v = self.cur(vals, n);
        if v.open.is_some() || v.top || v.abs != Abs::Proven {
            return None;
        }
        match self.read_arms(&v).as_slice() {
            [Arm::Atom(x)] => self.opaque.get(&**x).and_then(Option::as_ref).and_then(|v| self.cfg.engine.text_of(v)),
            _ => None,
        }
    }

    /// A merge lays the keys of what it is given over each map arm: one key
    /// set for each value it may be (a map its keys, a list its pairs, or
    /// its positions where a list is a map, nothing for undef), any keys for
    /// one that says nothing of them. A value that is nothing merges
    /// nothing: the write is nothing.
    fn write_merged(&mut self, vals: &[Val], v: &Val, x: N, form: u8) -> Val {
        type Keyed = (Keys, Option<(Slot, Slot)>);
        let xv = self.cur(vals, x);
        if xv.is_bottom() {
            return xv.clone();
        }
        let any = Slot { n: self.unknown };
        let mut given: Vec<Keyed> = Vec::new();
        if xv.open.is_some() || xv.top {
            given.push((Keys::default(), Some((any, any))));
        }
        if xv.abs != Abs::Proven {
            given.push((Keys::default(), None));
        }
        for a in if xv.top { vec![] } else { self.read_arms(&xv) } {
            let a = match self.cfg.rules.list_into_map {
                true => self.list_as_map(&a).unwrap_or(a),
                false => a,
            };
            given.push(match a {
                Arm::Hash { keys, rest, .. } => (keys, rest),
                Arm::Seq { slots, rest, .. } if slots.is_empty() && rest == 0 => (Keys::default(), None),
                Arm::Seq { slots, rest, .. } => {
                    let rest = rest as usize;
                    // A key with no value yet names nothing yet, and may name
                    // one key still.
                    if Pairs::counted(slots.len(), rest).any(|k| self.cur(vals, slots[k].n).is_bottom()) {
                        continue;
                    }
                    let Pairs { named, keys, values } = Pairs::of(slots.len(), rest, |k| self.text_at(vals, slots[k].n));
                    let every = |at: Vec<usize>| at.into_iter().map(|i| slots[i].n).collect::<Vec<N>>();
                    let named = named.into_iter().map(|(k, at)| (Name::from(k.as_str()), slots[at].n));
                    match keys.is_empty() {
                        true => (named.map(|(k, n)| (k, Self::lslot(n))).collect(), None),
                        // A key nothing names may be any of the named ones.
                        false => {
                            let (k, unnamed) = (self.join(&every(keys)), self.join(&every(values)));
                            let named = named.map(|(k, n)| (k, Self::lslot(self.join(&[n, unnamed])))).collect();
                            (named, Some((Self::lslot(k), Self::lslot(unnamed))))
                        }
                    }
                }
                _ => (Keys::default(), Some((any, any))),
            });
        }
        let mut out = Val { open: v.open, abs: v.abs, arms: Arms::default(), never: v.never, top: false };
        let (mut bases, mut arms) = (Vec::new(), Vec::new());
        for a in self.read_arms(v) {
            let a = match self.cfg.rules.list_into_map {
                true => self.list_as_map(&a).unwrap_or(a),
                false => a,
            };
            match a {
                Arm::Atom(x) if x == "HashRef" => bases.push((0, Keys::default(), Some((any, any)), false)),
                Arm::Hash { form, keys, rest, made } => bases.push((form, keys, rest, made)),
                // a merge into anything else dies, the arm goes on as it was
                a => arms.push(a),
            }
        }
        // what may not be a map yet becomes one
        if v.open.is_some() || v.abs != Abs::Proven {
            bases.push((form, Keys::default(), v.open.map(|_| (any, any)), v.open.is_none()));
            out.abs = Abs::Proven;
        }
        for (form, keys, rest, made) in &bases {
            for more in &given {
                let (keys, rest) = self.merged(vals, keys, *rest, more);
                arms.push(Arm::Hash { form: *form, keys, rest, made: *made });
            }
        }
        out.arms = self.joined(arms);
        out
    }

    /// The map of `keys` and `rest` with `more` laid over it. A key it only
    /// hopes for may not land, and one it does not name may land on any:
    /// what stood there may still stand.
    fn merged(&mut self, vals: &[Val], keys: &Keys, rest: Option<(Slot, Slot)>, more: &(Keys, Option<(Slot, Slot)>)) -> (Keys, Option<(Slot, Slot)>) {
        let there = |core: &mut Core, n: N| core.read(n, &[Step::P(PStep::Present)]);
        let (named, unnamed) = more;
        let mut out = match unnamed {
            Some((_, held)) => {
                let held = there(self, held.n);
                slots_of(keys, &mut |k, s| match named.get(k) {
                    Some(_) => s,
                    None => Slot { n: self.join(&[s.n, held]) },
                })
            }
            None => keys.clone(),
        };
        let mut laid = Vec::with_capacity(named.len());
        for (k, s) in named {
            let stood = keys.get(k).map(|(_, s)| s.n);
            let new = there(self, s.n);
            let n = match self.cur(vals, s.n).abs.absent() {
                false => new,
                true => match (stood, rest) {
                    (Some(old), _) => self.join(&[old, new]),
                    (None, Some((_, held))) => self.join(&[new, self.hope, held.n]),
                    (None, None) => self.join(&[new, self.hope]),
                },
            };
            laid.push((k.clone(), Slot { n }));
        }
        out.put_all(laid);
        let rest = match (rest, *unnamed) {
            (Some((k, a)), Some((l, b))) => Some((self.slot_join(k, l), self.slot_join(a, b))),
            (a, b) => a.or(b),
        };
        (out, rest)
    }

    /// A push, unshift or splice adds the values it is given: a list of
    /// values (form 1) among them splices, every other arm is one value, as
    /// `Core::entries` reads an entry of one value. The write distributes over
    /// the value's arms: the one-value arms are one slot (`Step::Single`, a
    /// site), each list is its slots. A value that is nothing adds nothing: the write is
    /// nothing (strict, as a read of nothing).
    fn write_spliced(&mut self, vals: &[Val], v: &Val, h: &Hop, x: N, how: How, site: &Site) -> Val {
        let xv = self.cur(vals, x);
        // A list of values given itself (`(1, f())` in `f`) is that list
        // over and over, needing no base case like every value that holds
        // itself (`holds_itself_at`): while the list inside is nothing yet,
        // what stands round it is the first round. A reference is one value,
        // so `[1, f()]` holds itself in a slot instead.
        let given_itself = xv.is_bottom() && self.reaches_itself(vals, site.e, x, Hold::Spliced);
        let kept;
        let v = match given_itself {
            true => {
                kept = Val { arms: v.arms.kept(|a| !matches!(a, Arm::Seq { form: 1, .. })), ..v.clone() };
                if kept.arms.is_empty() {
                    return v.clone();
                }
                &kept
            }
            false => v,
        };
        let mut lists: Vec<Listed> = xv
            .arms
            .iter()
            .filter_map(|a| match a {
                Arm::Seq { form: 1, slots, rest, .. } => Some((slots.clone(), *rest as usize)),
                _ => None,
            })
            .collect();
        // anything may be a list of any length
        if xv.top {
            lists.push((vec![Slot { n: self.unknown }], 1));
        }
        if lists.is_empty() {
            // Not a list yet: its slot is the part that is one value, so a
            // list that comes later is spliced and never lies in the slot.
            let one = match self.frozen[self.resolve(x) as usize] {
                true => x,
                false => self.read(x, &[Step::Single]),
            };
            return self.write_one(vals, v, &[h.clone()], Some(one), how, site);
        }
        let bare = Val { open: v.open, abs: v.abs, arms: Arms::default(), never: v.never, top: false };
        // an open value counts as one value beside its lists, as an entry
        // that says nothing does (docs/adr/sequence-types.md, "Measuring")
        let ones = xv.top || xv.open.is_some() || xv.never || xv.abs.undef() || xv.arms.iter().any(|a| !matches!(a, Arm::Seq { form: 1, .. }));
        // absence or undef beside lists: `@{undef}` gives no values (or
        // dies, under strict), so the write may leave the list as it was
        // (Lean: a hoped slot would claim a position, and never covers it)
        let mut ways = Vec::new();
        if xv.abs.absent() {
            ways.push(v.clone());
        }
        if ones {
            let one = self.read(x, &[Step::Single]);
            ways.push(self.write_one(vals, v, &[h.clone()], Some(one), how, site));
        }
        for list in lists {
            let (mut arms, mut abs) = (self.spliced(v, h, &list), v.abs);
            // what may not be a list yet becomes the list of these values
            if v.open.is_some() || v.abs != Abs::Proven {
                let (ls, lr) = &list;
                let empty = Arm::seq(how.form, vec![], 0, true);
                arms.extend(self.splice_arm(&empty, h, ls, *lr));
                abs = Abs::Proven;
            }
            ways.push(Val { arms: self.joined(arms), abs, ..bare.clone() });
        }
        self.join_all(bare, &ways)
    }

    /// Each arm of `v` with `list` added by `h`.
    fn spliced(&mut self, v: &Val, h: &Hop, (ls, lr): &Listed) -> Vec<Arm> {
        let mut arms = Vec::new();
        for a in &self.read_arms(v) {
            arms.extend(self.splice_arm(a, h, ls, *lr));
        }
        arms
    }

    /// The values of `x` added at the end of each list `v` may be: a list's
    /// own, and any number of anything from a value whose values nothing
    /// names (an iterator, a map's keys). It makes no list where none was
    /// (python's `None.extend(xs)` dies). A value that is nothing adds
    /// nothing: the write is nothing.
    fn write_extended(&mut self, vals: &[Val], v: &Val, x: N) -> Val {
        let xv = self.cur(vals, x);
        if xv.is_bottom() {
            return xv.clone();
        }
        let mut lists: Vec<Listed> = Vec::new();
        let mut untold = xv.top || xv.open.is_some() || xv.never || xv.abs.undef();
        for a in if xv.top { vec![] } else { self.read_arms(&xv) } {
            match a {
                Arm::Seq { slots, rest, .. } => lists.push((slots, rest as usize)),
                _ => untold = true,
            }
        }
        if untold {
            lists.push((vec![Slot { n: self.unknown }], 1));
        }
        let bare = Val { open: v.open, abs: v.abs, arms: Arms::default(), never: v.never, top: false };
        let mut ways = Vec::new();
        if xv.abs.absent() {
            ways.push(v.clone());
        }
        for list in &lists {
            let arms = self.spliced(v, &Hop::Append, list);
            ways.push(Val { arms: self.joined(arms), ..bare.clone() });
        }
        self.join_all(bare, &ways)
    }

    /// `a` with the list (`slots`, `r` repeated) added by `h`.
    /// A layout the result cannot keep exactly joins into one repeated
    /// slot, as a one-value push onto a list with a rest does.
    fn splice_arm(&mut self, a: &Arm, h: &Hop, ls: &[Slot], lr: usize) -> Vec<Arm> {
        let Arm::Seq { form, slots, rest, made, .. } = a else {
            // a list write on anything else dies, the arm goes on as it was
            return vec![a.clone()];
        };
        let (form, r, made) = (*form, *rest as usize, *made);
        let exact = r == 0;
        let p = slots.len() - r;
        let none_added = lr == 0 && ls.is_empty();
        let seq = |slots: Vec<Slot>, r: usize| Arm::seq(form, slots, r as u32, made);
        let all_of = |xs: &[Slot]| xs.iter().map(|s| s.n).collect::<Vec<N>>();
        match h {
            Hop::Append if exact => {
                let mut s2 = slots.clone();
                s2.extend_from_slice(ls);
                vec![seq(s2, lr)]
            }
            // a list of known length only moves the positions after it, as a
            // one-value unshift does
            Hop::Prepend if lr == 0 => {
                let mut s2 = ls.to_vec();
                s2.extend_from_slice(slots);
                vec![seq(s2, r)]
            }
            Hop::Prepend if exact => {
                let mut s2 = ls.to_vec();
                s2.extend_from_slice(slots);
                let (s2, r) = self.folded(s2, lr as u32, slots.len() as u32);
                vec![seq(s2, r as usize)]
            }
            _ if none_added && !matches!(h, Hop::Insert(_)) => vec![a.clone()],
            Hop::Append => {
                let mut all = all_of(&slots[p..]);
                all.extend(all_of(ls));
                let one = self.join(&all);
                let mut s2 = slots[..p].to_vec();
                s2.push(Self::lslot(one));
                vec![seq(s2, 1)]
            }
            Hop::Prepend => {
                let lp = ls.len() - lr;
                let mut all = all_of(&ls[lp..]);
                all.extend(all_of(slots));
                let one = self.join(&all);
                let mut s2 = ls[..lp].to_vec();
                s2.push(Self::lslot(one));
                vec![seq(s2, 1)]
            }
            Hop::Insert(at) => {
                let stays = p.min(*at as usize);
                let mut after = all_of(&slots[stays..]);
                after.extend(all_of(ls));
                if after.is_empty() {
                    return vec![a.clone()];
                }
                let one = self.join(&after);
                let mut s2 = slots[..stays].to_vec();
                s2.push(Self::lslot(one));
                vec![seq(s2, 1)]
            }
            _ => vec![a.clone()],
        }
    }

    fn write_one(&mut self, vals: &[Val], v: &Val, hops: &[Hop], vt: Option<N>, how: How, site: &Site) -> Val {
        let mut out = Val { open: v.open, abs: v.abs, arms: Arms::default(), never: v.never, top: false };
        let mut arms = Vec::new();
        // a write meets the arms a read does
        for a in &self.read_arms(v) {
            arms.extend(self.write_arm(vals, a, hops, vt, how.replaces, site));
        }
        // what may not be a container yet (anything, undef, absent) becomes
        // one: a write autovivifies, so the written shape is there too and
        // the value is no longer undef
        if v.open.is_some() || v.abs != Abs::Proven {
            if let Some(nv) = self.vivify_val(vals, site.e, hops, vt, v.open.is_some()) {
                match how.form {
                    0 => arms.extend(nv.arms),
                    form => arms.extend(nv.arms.iter().map(|a| self.held_as(form, a))),
                }
                out.open = out.open.max(nv.open);
                out.abs = Abs::Proven;
            }
        }
        out.arms = self.joined(arms);
        out
    }

    /// The container `a` a write made, held as `form` says.
    fn held_as(&self, form: u8, a: &Arm) -> Arm {
        let any = Slot { n: self.unknown };
        match a {
            Arm::Hash { keys, rest, made, .. } => Arm::Hash { form, keys: keys.clone(), rest: *rest, made: *made },
            Arm::Seq { slots, rest, made, .. } => Arm::seq(form, slots.clone(), *rest, *made),
            // a container nothing is known of, by reference
            a if is_map(a) => Self::hash_arm(form, vec![], Some((any, any)), false),
            a if is_list(a) => Arm::seq(form, vec![any], 1, false),
            a => a.clone(),
        }
    }

    /// A list as the map it is where a list is a map
    /// (`LangRules::list_into_map`): each prefix slot under its position,
    /// and past an open prefix a rest keyed by a number holding every slot
    /// that may stand there (`Seq::as_keyed`).
    fn as_keyed(&mut self, form: u8, slots: &[Slot], r: usize, made: bool) -> Arm {
        let p = slots.len() - r;
        let keys = slots[..p].iter().enumerate().map(|(i, s)| (Name::from(i.to_string()), *s)).collect();
        let rest = (r > 0).then(|| {
            let held: Vec<N> = slots[p..].iter().map(|s| self.without_hope(s.n)).collect();
            let v = self.join(&held);
            (Self::lslot(self.numeric), Self::lslot(v))
        });
        Arm::Hash { form, keys: Keys::new(keys), rest, made }
    }

    /// A map where a list is one, its keys that may be missing settled
    /// against a rest that takes numbers: a position goes into the rest, and
    /// where the rest takes other keys too, each of them may hold what it
    /// does. A list forgets a position past its proven ones when it meets an
    /// open list, and any past the ones a computed list keeps
    /// (`merge_seqs`); a map that kept it, or a key that knew the rest from
    /// before the position went in, would answer by whether the lists it
    /// holds met each other before they met it. Read off the join's own rest
    /// and not each side's, so lists and maps join alike in any grouping.
    // TODO(one-rest-per-map): `$h[$k] = 1; $h['a'] = 1;` in one loop reads
    // `$h['a']` as whatever `$k` stored too. Rule: a map keeps two rests,
    // one for numbers and one for other keys, and a named key joins only the
    // second.
    fn keys_beside_rest(&mut self, form: u8, mut keys: Keys, rest: Option<(Slot, Slot)>, made: bool) -> Arm {
        let Some((k, v)) = rest else {
            return Arm::Hash { form, keys, rest, made };
        };
        let (numbers, others) = self.rest_takes(&k);
        if !numbers {
            return Arm::Hash { form, keys, rest, made };
        }
        let loose: Vec<(Name, Slot)> = keys.iter().filter(|(name, s)| place_in_list(name).is_some_and(|at| at >= COMPUTED_SLOTS as u64 || self.is_hoped(s))).cloned().collect();
        match loose.len() * 8 < keys.len() {
            true => loose.iter().for_each(|(name, _)| _ = keys.remove(name)),
            false => keys = keys.iter().filter(|(name, _)| loose.binary_search_by(|(x, _)| <(Name, Slot)>::order(x, name)).is_err()).cloned().collect(),
        }
        let v = match loose.is_empty() {
            true => v,
            false => {
                let held: Vec<N> = [v.n].into_iter().chain(loose.iter().map(|(_, s)| self.without_hope(s.n))).collect();
                Slot { n: self.join(&held), ..v }
            }
        };
        if others {
            keys = slots_of(&keys, &mut |_, s| if self.is_hoped(&s) { self.slot_join(s, v) } else { s });
        }
        Arm::Hash { form, keys, rest: Some((k, v)), made }
    }

    /// Whether a rest under `k` takes numbered keys, and any others.
    fn rest_takes(&self, k: &Slot) -> (bool, bool) {
        let n = self.resolve(k.n);
        let members = self.join_base.get(&n).map_or(std::slice::from_ref(&n), |b| b.as_slice());
        if let Some(p) = self.passing.as_ref().filter(|_| is_passing(n)) {
            return p.rest_takes(n);
        }
        (members.iter().any(|m| self.resolve(*m) == self.numeric), members.iter().any(|m| self.resolve(*m) != self.numeric && *m != self.hope))
    }

    fn is_hoped(&self, s: &Slot) -> bool {
        self.has_member(s.n, self.hope)
    }

    /// Whether `n` is `m`, or a join with `m` among its members.
    fn has_member(&self, n: N, m: N) -> bool {
        if let Some(p) = self.passing.as_ref().filter(|_| is_passing(n)) {
            debug_assert_eq!(m, self.hope, "a passing join answers for the mark alone");
            return p.is_hoped(n);
        }
        let (n, m) = (self.resolve(n), self.resolve(m));
        n == m || self.join_base.get(&n).is_some_and(|b| b.contains(&m))
    }

    /// `n` proven present: the join of what it is without the mark.
    fn without_hope(&mut self, n: N) -> N {
        if let Some(p) = self.passing.as_mut().filter(|_| is_passing(n)) {
            return p.without_hope(n).unwrap_or(self.bottom);
        }
        let n = self.resolve(n);
        match self.join_base.get(&n) {
            Some(b) if b.contains(&self.hope) => {
                let held: Vec<N> = b.iter().copied().filter(|m| *m != self.hope).collect();
                self.join(&held)
            }
            _ if n == self.hope => self.bottom,
            _ => n,
        }
    }

    /// A list arm as a map (`as_keyed`; `ArrayRef` is the map of anything
    /// by number), for the rules where a list is one. `None`: no list.
    fn list_as_map(&mut self, a: &Arm) -> Option<Arm> {
        match a {
            Arm::Seq { form, slots, rest, made, .. } => Some(self.as_keyed(*form, slots, *rest as usize, *made)),
            Arm::Atom(x) if &**x == "ArrayRef" => {
                let k = self.numeric;
                Some(Arm::Hash { form: 0, keys: Keys::default(), rest: Some((Self::lslot(k), Self::lslot(self.unknown))), made: false })
            }
            _ => None,
        }
    }

    fn open_rest(&mut self, rest: Option<(Slot, Slot)>) -> Option<(Slot, Slot)> {
        Some(match rest {
            Some((k, v)) => (self.slot_join(k, Slot { n: self.unknown }), Slot { n: self.join(&[v.n, self.unknown]), ..v }),
            None => (Slot { n: self.unknown }, Slot { n: self.unknown }),
        })
    }

    /// Whether the cell `n` holds any value: the one cell of that, or another
    /// that came to it. Which of them a system holds turns on what was solved
    /// before it.
    fn says_nothing(&mut self, vals: &[Val], n: N) -> bool {
        let v = self.cur(vals, n);
        n == self.unknown || v.open.is_some() && !v.top && v.arms.is_empty() && !v.abs.absent()
    }

    /// The write `rest` of `vt` under the key `k` of the map arm `a`, whose
    /// keys and rest are `on` as the writes before this one left them. In
    /// place: a write under each of N keys walks the map once (`Hop::Keys`).
    #[allow(clippy::too_many_arguments)]
    fn write_key(&mut self, vals: &[Val], site: &Site, a: &Arm, on: (&mut Keys, Option<(Slot, Slot)>), k: &str, rest: &[Hop], vt: Option<N>, replaces: bool) {
        let unk = self.unknown;
        let (keys, krest) = on;
        match keys.get(k).map(|(_, s)| s.n) {
            None if removes(rest) => {}
            // an escape the rest does not cover makes no key,
            // and neither does an edit of what is there
            None if (escapes(rest, vt) || edits(rest)) && krest.is_none() => {}
            // and one whose rest already gives anything is told
            // nothing by it
            None if escapes(rest, vt) && rest.len() == 1 && krest.is_some_and(|(_, v)| self.says_nothing(vals, v.n)) => {}
            None => {
                let made = self.vivify(vals, site.e, rest, vt, false);
                // an unlisted key the rest covers may be there
                // already: written below, or made. An escape
                // makes no key, so one that was missing still is
                let n = match (made, krest, rest.is_empty()) {
                    (made, Some((_, v)), false) => {
                        let m = self.written_in(vals, site, a, In::Key(k), v.n, rest, vt);
                        match made {
                            Some(v) => self.join(&[v, m]),
                            None => self.with_hope(m),
                        }
                    }
                    (made, _, _) => made.unwrap_or(unk),
                };
                keys.put((k.into(), Self::lslot(n)));
            }
            Some(_) if rest == [Hop::Remove] => {
                keys.remove(k);
            }
            Some(_) if rest.is_empty() => {
                if vt.is_some() || replaces {
                    keys.put((k.into(), Self::lslot(vt.unwrap_or(unk))));
                }
            }
            Some(held) => {
                let mut n = self.written_in(vals, site, a, In::Key(k), held, rest, vt);
                // a hoped key may be missing: the write makes it
                // (made as an absent key is made, so the two agree)
                if self.cur(vals, held).abs.absent() {
                    if let Some(m) = self.vivify(vals, site.e, rest, vt, false) {
                        n = self.join(&[n, m]);
                    }
                }
                keys.put((k.into(), Slot { n }));
            }
        }
    }

    fn write_arm(&mut self, vals: &[Val], a: &Arm, hops: &[Hop], vt: Option<N>, replaces: bool, site: &Site) -> Vec<Arm> {
        let Some((first, rest)) = hops.split_first() else { return vec![a.clone()] };
        if let (Hop::Keys(ks), false) = (first, matches!(a, Arm::Hash { .. })) {
            let mut arms = vec![a.clone()];
            let mut one = hops.to_vec();
            for k in ks.iter() {
                one[0] = Hop::Hash(k.clone());
                arms = arms.iter().flat_map(|a| self.write_arm(vals, a, &one, vt, replaces, site)).collect();
            }
            return arms;
        }
        // a hop the lab does not know (a splice, a merge) may change
        // anything below it: an escape, never "nothing new"
        if hops.iter().any(|h| matches!(h, Hop::Other(_))) {
            let i = hops.iter().position(|h| matches!(h, Hop::Other(_))).unwrap();
            let mut h2 = hops[..i].to_vec();
            h2.push(Hop::Opened);
            return self.write_arm(vals, a, &h2, None, replaces, site);
        }
        // a computed subscript is the kind of the container it meets, and a
        // default with hops below writes under the key it names
        let met = match (first, a) {
            (Hop::AnyEntry, Arm::Hash { .. }) => Some(Hop::AnyKey),
            (Hop::AnyEntry, Arm::Seq { .. }) => Some(Hop::AnyIndex),
            (Hop::Default(k), _) if !rest.is_empty() => Some(Hop::Hash(k.clone())),
            _ => None,
        };
        if let Some(met) = met {
            let mut h2 = hops.to_vec();
            h2[0] = met;
            return self.write_arm(vals, a, &h2, vt, replaces, site);
        }
        let unk = self.unknown;
        match a {
            Arm::Hash { form, keys, rest: krest, made } => {
                let (form, mut made) = (*form, *made);
                let mut keys = keys.clone();
                let mut krest = *krest;
                match first {
                    Hop::Keys(ks) => {
                        for k in ks.iter() {
                            self.write_key(vals, site, a, (&mut keys, krest), k, rest, vt, replaces);
                        }
                    }
                    Hop::Hash(k) => self.write_key(vals, site, a, (&mut keys, krest), k, rest, vt, replaces),
                    // any key may be the one taken out
                    Hop::AnyKey if rest == [Hop::Remove] => {
                        keys = slots_of(&keys, &mut |_, s| Slot { n: self.with_hope(s.n) });
                    }
                    Hop::AnyKey if rest.is_empty() => {
                        keys = slots_of(&keys, &mut |_, s| Slot { n: self.any_on(s.n, vt) });
                        let string = self.atom("String");
                        krest = Some(match krest {
                            Some((k, v)) => (self.slot_join(k, Slot { n: string }), Self::lslot(self.any_on(v.n, vt))),
                            None => (Slot { n: string }, Self::lslot(vt.unwrap_or(unk))),
                        });
                    }
                    Hop::Clear if rest.is_empty() => {
                        keys = Keys::default();
                        krest = None;
                    }
                    // what is there stays, and a key that may be missing
                    // holds that or the default
                    Hop::Default(k) => {
                        let v = vt.unwrap_or(unk);
                        let there = match (keys.get(k), krest) {
                            (Some((_, s)), _) if !self.cur(vals, s.n).abs.absent() => return vec![a.clone()],
                            (Some((_, s)), _) => Some(s.n),
                            (None, krest) => krest.map(|(_, held)| held.n),
                        };
                        let n = match there {
                            Some(old) => {
                                let old = self.read(old, &[Step::P(PStep::Present)]);
                                self.join(&[old, v])
                            }
                            None => v,
                        };
                        keys.put((k.as_str().into(), Slot { n }));
                    }
                    // the order of a map's keys is no part of its shape
                    Hop::Reorder => return vec![a.clone()],
                    Hop::Unknown | Hop::Opened => {
                        // whoever holds the container may bless it
                        made &= *first == Hop::Opened;
                        // an unknown operation may take the key away
                        let h = self.hope;
                        keys = slots_of(&keys, &mut |_, s| Slot { n: self.join(&[s.n, unk, h]) });
                        krest = self.open_rest(krest);
                    }
                    // an escape through a computed key: each key it may be
                    // opens what it holds, and so does the rest, if there is
                    // one
                    Hop::AnyKey if escapes(rest, vt) || edits(rest) => {
                        keys = slots_of(&keys, &mut |k, s| {
                            let m = self.written_in(vals, site, a, In::Key(k), s.n, rest, vt);
                            Slot { n: self.join(&[s.n, m]) }
                        });
                        if let Some((_, v)) = &mut krest {
                            let m = self.written_in(vals, site, a, In::Rest, v.n, rest, vt);
                            *v = Slot { n: self.join(&[v.n, m]) };
                        }
                    }
                    // a computed key with hops below (NamedKeys::Computed): each named key may hold anything
                    Hop::AnyKey => {
                        keys = slots_of(&keys, &mut |_, s| Slot { n: self.join(&[s.n, unk]) });
                        krest = self.open_rest(krest);
                    }
                    // where a list is a map, a list write on a map lands on
                    // some key, as a computed key does
                    Hop::Index(_) | Hop::AnyIndex | Hop::Append | Hop::Prepend | Hop::Insert(_) if self.cfg.rules.list_into_map => {
                        let mut h2 = hops.to_vec();
                        h2[0] = Hop::AnyKey;
                        return self.write_arm(vals, a, &h2, vt, replaces, site);
                    }
                    // and one taken off either end may be any entry: what
                    // the rest may hold is no longer known
                    Hop::Shift | Hop::Pop if self.cfg.rules.list_into_map => {
                        if krest.is_none() {
                            krest = self.open_rest(None);
                        }
                    }
                    // a list write on a hash dies on this arm (`Not an ARRAY
                    // reference`): the arm goes on as it was, as a list arm
                    // does under a key write
                    Hop::Index(_) | Hop::AnyIndex | Hop::Append | Hop::Prepend | Hop::Shift | Hop::Pop | Hop::Insert(_) | Hop::Extend => return vec![a.clone()],
                    // nothing names a place to take out
                    Hop::Remove => return vec![a.clone()],
                    // anything else (a clear with hops below, a hop the lab does
                    // not lay) may change every key
                    // `write_val` lays an `Admits` before it reaches an arm
                    Hop::Clear | Hop::Replaces | Hop::ByValue | Hop::Merge | Hop::Other(_) | Hop::Admits(_) | Hop::AnyEntry => {
                        let h = self.hope;
                        keys = slots_of(&keys, &mut |_, s| Slot { n: self.join(&[s.n, unk, h]) });
                        krest = self.open_rest(krest);
                    }
                }
                vec![Arm::Hash { form, keys, rest: krest, made }]
            }
            Arm::Seq { form, slots, rest: r, made, .. } => {
                let (form, r, made) = (*form, *r as usize, *made);
                let exact = r == 0;
                let n = slots.len();
                let p = n - r;
                let mut slots = slots.clone();
                let seq = |slots: Vec<Slot>, r: usize| Arm::seq(form, slots, r as u32, made);
                // where a list is a map, a key names one of its positions or
                // makes it the map holding that key
                if let (Hop::Default(_), true) = (first, self.cfg.rules.list_into_map) {
                    let keyed = self.as_keyed(form, &slots, r, made);
                    return self.write_arm(vals, &keyed, hops, vt, replaces, site);
                }
                if let (Hop::Hash(k), true) = (first, self.cfg.rules.list_into_map) {
                    return match k.parse::<i64>() {
                        Ok(i) if i >= 0 => {
                            let mut h2 = hops.to_vec();
                            h2[0] = Hop::Index(i);
                            self.write_arm(vals, a, &h2, vt, replaces, site)
                        }
                        _ => {
                            let keyed = self.as_keyed(form, &slots, r, made);
                            self.write_arm(vals, &keyed, hops, vt, replaces, site)
                        }
                    };
                }
                // a slot taken out: what is left holds the others at
                // positions and a length no longer known, and undef where
                // one was (perl's `delete $a[1]` leaves undef, php's `unset`
                // a hole, python's `del` shifts the rest down)
                if rest == [Hop::Remove] && matches!(first, Hop::Index(_) | Hop::AnyIndex) {
                    let u = self.undef;
                    let at = match first {
                        Hop::Index(i) => u32::try_from(*i).unwrap_or(0),
                        _ => 0,
                    };
                    return self.write_arm(vals, a, &[Hop::Insert(at)], Some(u), false, site);
                }
                if !rest.is_empty() {
                    let i = match first {
                        Hop::Keys(_) => unreachable!("taken one by one above"),
                        Hop::Index(i) => i,
                        // a position nothing names, with hops below: every slot
                        // may be the one written below (each at its own site),
                        // or the write lands past the end and makes an element
                        Hop::AnyIndex => {
                            for j in 0..n {
                                let m = self.written_in(vals, site, a, In::Index(j), slots[j].n, rest, vt);
                                slots[j] = Slot { n: self.join(&[slots[j].n, m]) };
                            }
                            // an escape makes no element
                            return match self.vivify(vals, site.e, rest, vt, false) {
                                Some(e) => vec![self.join_unknown_positions(slots, r, e, true, form, made)],
                                None => vec![seq(slots, r)],
                            };
                        }
                        // push/unshift of a container made by the hops below
                        Hop::Append | Hop::Prepend => {
                            let e = self.vivify(vals, site.e, rest, vt, false).unwrap_or(unk);
                            return self.write_arm(vals, a, &[first.clone()], Some(e), false, site);
                        }
                        // a key write on a list dies (`Not a HASH reference`): the
                        // arm goes on as it was, as a hash arm under a list write
                        Hop::Hash(_) | Hop::AnyKey | Hop::Remove | Hop::Merge | Hop::Default(_) => return vec![a.clone()],
                        // anything else with hops below may change any position
                        Hop::Unknown | Hop::Opened | Hop::Other(_) | Hop::Admits(_) | Hop::Shift | Hop::Pop | Hop::Insert(_) | Hop::Clear | Hop::Replaces | Hop::ByValue | Hop::Extend | Hop::Reorder | Hop::AnyEntry => {
                            return vec![self.join_unknown_positions(slots, r, unk, true, form, made)];
                        }
                    };
                    return match usize::try_from(*i) {
                        Ok(i) if i < p => {
                            let m = self.written_in(vals, site, a, In::Index(i), slots[i].n, rest, vt);
                            slots[i] = Slot { n: m };
                            vec![seq(slots, r)]
                        }
                        // past what the list surely holds, an escape finds
                        // nothing, or what the slots it may be hold
                        Ok(_) if (escapes(rest, vt) || removes(rest) || edits(rest)) && exact => vec![a.clone()],
                        Ok(i) if exact && i == p => {
                            let m = self.vivify(vals, site.e, rest, vt, false).unwrap_or(unk);
                            slots.push(Self::lslot(m));
                            vec![seq(slots, 0)]
                        }
                        // past the end: the known elements stay, the tail repeats the
                        // new element and the undef padding (as a write of a value)
                        Ok(_) if exact => {
                            let m = self.vivify(vals, site.e, rest, vt, false).unwrap_or(unk);
                            let u = self.undef;
                            let g = self.join(&[m, u]);
                            slots.push(Self::lslot(g));
                            vec![seq(slots, 1)]
                        }
                        Err(_) if exact && (i.unsigned_abs() as usize) <= n => {
                            let j = n - i.unsigned_abs() as usize;
                            let m = self.written_in(vals, site, a, In::Index(j), slots[j].n, rest, vt);
                            slots[j] = Slot { n: m };
                            vec![seq(slots, 0)]
                        }
                        // from the end, past the start of an exact list: Perl dies
                        // (`Modification of non-creatable array value`), and the arm
                        // goes on as it was, as under a list write on a hash (made
                        // anything else, the shorter list would write more than a
                        // longer one it sits under: not monotone)
                        Err(_) if exact => vec![a.clone()],
                        // a position the layout does not pin: each slot it may
                        // be is written or kept, and past the end the write
                        // makes a new element
                        _ => {
                            let from = if *i >= 0 { p } else { 0 };
                            for j in from..n {
                                let m = self.written_in(vals, site, a, In::Index(j), slots[j].n, rest, vt);
                                slots[j] = Slot { n: self.join(&[slots[j].n, m]) };
                            }
                            let Some(mut e) = self.vivify(vals, site.e, rest, vt, false) else {
                                return vec![seq(slots, r)];
                            };
                            if *i > p as i64 {
                                let u = self.undef;
                                e = self.join(&[e, u]);
                            }
                            vec![self.join_unknown_positions(slots, r, e, false, form, made)]
                        }
                    };
                }
                let v = vt.unwrap_or(unk);
                match first {
                    Hop::Keys(_) => unreachable!("taken one by one above"),
                    Hop::Prepend => {
                        slots.insert(0, Self::lslot(v));
                        vec![seq(slots, r)]
                    }
                    Hop::Append if exact => {
                        slots.push(Self::lslot(v));
                        vec![seq(slots, 0)]
                    }
                    Hop::Append => {
                        let mut all: Vec<N> = slots[p..].iter().map(|s| s.n).collect();
                        all.push(v);
                        let one = self.join(&all);
                        slots.truncate(p);
                        slots.push(Self::lslot(one));
                        vec![seq(slots, 1)]
                    }
                    Hop::Insert(at) => {
                        let stays = p.min(*at as usize);
                        let after: Vec<N> = slots[stays..].iter().map(|s| s.n).chain(vt).collect();
                        if after.is_empty() {
                            return vec![a.clone()];
                        }
                        let one = self.join(&after);
                        slots.truncate(stays);
                        slots.push(Self::lslot(one));
                        vec![seq(slots, 1)]
                    }
                    Hop::Clear => vec![seq(vec![], 0)],
                    // as long as it was, any of its values in each slot
                    Hop::Reorder => {
                        let all: Vec<N> = slots.iter().map(|s| s.n).collect();
                        let one = self.join(&all);
                        vec![seq(vec![Self::lslot(one); n], r)]
                    }
                    // with no prefix, a shift takes the group's first slot, and
                    // what is left is the group rotated: (b c)* less its head is
                    // [c, (b c)*] (Lean BridgeOps.shift); when the group is empty
                    // it leaves the empty list
                    Hop::Shift if p == 0 && r > 0 => {
                        vec![seq(rotate_group_front(&slots, r), r), seq(vec![], 0)]
                    }
                    Hop::Shift => {
                        if slots.is_empty() {
                            return vec![a.clone()];
                        }
                        slots.remove(0);
                        vec![seq(slots, r)]
                    }
                    Hop::Pop if exact && n > 0 => {
                        slots.pop();
                        vec![seq(slots, 0)]
                    }
                    // a pop takes the group's last slot, and what
                    // is left is the group rotated: (b c)* less its last is
                    // [b, (c b)*] (Lean BridgeOps.pop); when the group is empty
                    // it takes the prefix's last slot, or leaves the empty list
                    Hop::Pop if r > 0 => {
                        let rot = rotate_group_back(&slots, r);
                        vec![seq(rot, r), seq(slots[..p.saturating_sub(1)].to_vec(), 0)]
                    }
                    Hop::Pop => vec![a.clone()],
                    Hop::Index(i) => {
                        let set = |s: &mut Slot| match vt {
                            Some(v) => *s = Self::lslot(v),
                            None if replaces => *s = Self::lslot(unk),
                            None => {}
                        };
                        match usize::try_from(*i) {
                            Ok(i) if i < p => {
                                set(&mut slots[i]);
                                vec![seq(slots, r)]
                            }
                            Ok(i) if exact && i == n => {
                                slots.push(Self::lslot(v));
                                vec![seq(slots, 0)]
                            }
                            // past the end (Veesh 2026-12-13, Lean 39dd162): every known
                            // element stays, the tail is a repeated part over the value
                            // and the undef padding: `my @a = (1, 'x'); $a[5] = 'z'` is
                            // [Numeric, String, (Undef|String)*]
                            Ok(_) if exact => {
                                let u = self.undef;
                                let g = self.join(&[v, u]);
                                slots.push(Self::lslot(g));
                                vec![seq(slots, 1)]
                            }
                            Err(_) if exact && (i.unsigned_abs() as usize) <= n => {
                                set(&mut slots[n - i.unsigned_abs() as usize]);
                                vec![seq(slots, 0)]
                            }
                            // from the end of a list with a rest: a rest slot or
                            // (the rest empty) a prefix slot
                            Err(_) if !exact => {
                                let m = i.unsigned_abs() as usize;
                                for s in &mut slots[p.saturating_sub(m)..] {
                                    *s = Slot { n: self.join(&[s.n, v]) };
                                }
                                vec![seq(slots, r)]
                            }
                            // past the prefix of an open list: a list shorter
                            // than the index is padded with undef up to it
                            Ok(i) => {
                                let pad = if i > p { let u = self.undef; self.join(&[v, u]) } else { v };
                                vec![self.join_unknown_positions(slots, r, pad, false, form, made)]
                            }
                            // from the end, past the start of an exact list: dies (as above)
                            _ => vec![a.clone()],
                        }
                    }
                    Hop::AnyIndex => vec![self.join_unknown_positions(slots, r, v, true, form, made)],
                    // a write nothing names may change any position, or
                    // land past the end (as on a hash: every key may change)
                    Hop::Unknown => vec![self.join_unknown_positions(slots, r, unk, true, form, false)],
                    Hop::Opened | Hop::Other(_) | Hop::Admits(_) | Hop::Replaces | Hop::ByValue | Hop::Extend | Hop::AnyEntry => vec![self.join_unknown_positions(slots, r, unk, true, form, made)],
                    // a key write on a list dies: the arm goes on as it was
                    Hop::Hash(_) | Hop::AnyKey | Hop::Remove | Hop::Merge | Hop::Default(_) => vec![a.clone()],
                }
            }
            _ => vec![a.clone()],
        }
    }

    fn join_unknown_positions(&mut self, slots: Vec<Slot>, r: usize, v: N, anywhere: bool, form: u8, made: bool) -> Arm {
        let n = slots.len();
        let p = if anywhere { 0 } else { n - r };
        let mut slots: Vec<Slot> = slots
            .into_iter()
            .enumerate()
            .map(|(i, s)| if i < p { s } else { Slot { n: self.join(&[s.n, v]) } })
            .collect();
        if r == 0 {
            slots.push(Self::lslot(v));
            Arm::seq(form, slots, 1, made)
        } else {
            // the index may lie past the end of a short instance, which then
            // grows to a length the repeated part may not divide: the
            // repeated part becomes one repeated slot (as an exact list's
            // tail does)
            let tail = slots.split_off(n - r);
            let one: Vec<N> = tail.iter().map(|s| s.n).collect();
            slots.push(Slot { n: self.join(&one) });
            Arm::seq(form, slots, 1, made)
        }
    }

    // ---------- from / to TYPE ----------

    /// Past the union cap: sequence arms of one form merge structurally;
    /// past it still, the value is `Unknown` (the engine's cut on an
    /// answer, `cut_wide`). A function of the value alone.
    /// L8: width widening that only grows with the value. The lists of one
    /// form merge (least join) only once there are more than the cap of them,
    /// and only those: exact lists of different lengths sit under nothing
    /// but lists of their length or an open list, so a bigger value has at
    /// least as many or is already merged. Strings known by what they say
    /// (`is_tag`) become `String` past `SolveConfig::object_cap` of them. The
    /// value goes Top only when its kinds (`kinds_of`) pass the cap.
    fn widened(&mut self, v: Val) -> Val {
        if v.arms.len() <= self.cfg.width_cap {
            return v;
        }
        let kinds = self.kinds_of(&v.arms);
        let mut arms = Vec::new();
        for form in [0u8, 1] {
            let seqs: Vec<(Vec<Slot>, u32, bool)> = v
                .arms
                .iter()
                .filter_map(|a| match a {
                    Arm::Seq { form: f, slots, rest, made, .. } if *f == form => Some((slots.clone(), *rest, *made)),
                    _ => None,
                })
                .collect();
            if seqs.len() > self.cfg.width_cap {
                self.stats.widened_seqs += 1;
                let made = seqs.iter().all(|s| s.2);
                let lists: Vec<(Vec<Slot>, u32)> = seqs.iter().map(|(slots, rest, _)| (slots.clone(), *rest)).collect();
                let merged = self.merge_seqs(form, &lists, made);
                if let Some(log) = &mut self.widen_log {
                    let members = seqs.iter().map(|(slots, rest, made)| Arm::seq(form, slots.clone(), *rest, *made)).collect();
                    let step = Widened::Merged(members, merged.clone());
                    if !log.contains(&step) {
                        log.push(step);
                    }
                }
                arms.push(merged);
            } else {
                arms.extend(seqs.into_iter().map(|(slots, rest, made)| Arm::seq(form, slots, rest, made)));
            }
        }
        let (tags, mut others): (Vec<Arm>, Vec<Arm>) = v.arms.iter().filter(|a| !matches!(a, Arm::Seq { .. })).cloned().partition(|a| self.is_tag(a));
        // strings go the lists' way: the one form above them
        if tags.len() > self.cfg.object_cap() {
            let string = Arm::Atom("String".into());
            if let Some(log) = &mut self.widen_log {
                let step = Widened::Merged(tags, string.clone());
                if !log.contains(&step) {
                    log.push(step);
                }
            }
            others.push(string);
        } else {
            others.extend(tags);
        }
        // every class met counts, one another covers too: what is covered is
        // the class order's to say, and leaving those out of the count makes
        // the answer hang on which join met them (Lean: `cap_drop_wrong`)
        let objects = v.arms.iter().filter(|a| !self.objects_of(a).is_empty()).count();
        if kinds > self.cfg.width_cap || objects > self.cfg.object_cap() {
            self.stats.widened_top += 1;
            if let Some(log) = &mut self.widen_log {
                let step = Widened::Top(v.arms.to_vec());
                if !log.contains(&step) {
                    log.push(step);
                }
            }
            return Val { open: Some(Beside::Anything), abs: v.abs.without_undef(), arms: Arms::default(), never: false, top: true };
        }
        arms.extend(others);
        Val { open: v.open, abs: v.abs, arms: self.joined(arms), never: v.never, top: v.top }
    }
}


impl Store {
    /// The values of `roots`, everything they reach forced, widened and
    /// minimised (`minimised`): `None` for nothing. A node met again is one
    /// value, its lists shared, so a shape held in many places is read once.
    /// Each recursion's defs are named by `names`, from the roots, and from
    /// `held`, the cells laid from a named recursion. Both go by their value,
    /// reached or not: what the roots hold of a held one may be a cell of its
    /// own (its maybe-missing twin, a copy the solve made).
    pub fn read_back<K: super::value::Kinds>(&mut self, roots: &[N], held: &[(N, super::value::DefName<K>)], names: &super::value::named::Names<K>) -> Vec<Option<super::value::Value<K>>> {
        let all: Vec<N> = roots.iter().copied().chain(held.iter().map(|(n, _)| *n)).collect();
        let (rep, cls, never_roots) = self.minimised(&all, true);
        let w = Writer::new(&rep, self.cfg.print_budget, &self.opaque);
        let mut nodes = cls.iter().map(|&c| w.base[c]);
        let of_roots: Vec<usize> = nodes.by_ref().take(roots.len()).collect();
        let named = super::value::named::Nodes::new(of_roots, nodes.zip(held).map(|(c, (_, n))| (c, n.clone())));
        let reader = super::value::readback::Reader::new(&w, names, named);
        let mut cut = vec![];
        let mut out = vec![None; roots.len()];
        let mut order: Vec<usize> = (0..roots.len()).collect();
        if w.cyclic.contains(&true) {
            order.sort_by_key(|&i| names.asker(i));
        }
        for i in order {
            if w.cyclic.contains(&true) {
                reader.asked_by(names.asker(i));
            }
            out[i] = reader.top(cls[i]).unwrap_or_else(|| never_roots[i].then_some(super::value::Value::Never));
            if w.cut.get() {
                cut.push(i);
            }
        }
        cut.sort_unstable();
        self.stats.print_cut += cut.len() as u64;
        self.stats.cut_roots.extend(cut);
        out
    }

    /// The minimal graph (one node per bisimulation class) reachable from
    /// `roots`, and each root's class. Two roots in one class are the same
    /// value, whatever a printer would make of them.
    pub fn minimised(&mut self, roots: &[N], want_graph: bool) -> (Vec<Val>, Vec<usize>, Vec<bool>) {
        self.settle();
        self.minimised_now(roots, want_graph)
    }

    fn minimised_now(&mut self, roots: &[N], want_graph: bool) -> (Vec<Val>, Vec<usize>, Vec<bool>) {
        // A hash's keys are lists of lists (`KeyedList`) that hashes share,
        // cut by the keys alone: each list is a node here beside the values,
        // so N hashes a key apart are gone over as far as they differ.
        let mut lists: ListTable<(Name, Slot)> = ListTable::default();
        // 1. every value reachable from the roots
        let mut vals: HashMap<N, Val> = HashMap::default();
        let mut todo: Vec<N> = roots.iter().map(|&r| self.resolve(r)).collect();
        let mut met = HashSet::default();
        while let Some(n) = todo.pop() {
            let n = self.resolve(n);
            if vals.contains_key(&n) {
                continue;
            }
            // A location is written as what it opens to, joined as a read
            // of it joins it: a slot that joining makes is read here first.
            let v = self.core.cur_unlogged(&self.vals, n);
            let v = self.core.opened(&self.vals, v);
            for a in &v.arms {
                match a {
                    Arm::Hash { keys, rest, .. } => {
                        lists.add(keys);
                        keys.each_unseen(&mut met, &mut |(_, s), _| todo.push(s.n));
                        todo.extend(rest.iter().flat_map(|(k, v)| [k.n, v.n]));
                    }
                    a => todo.extend(a.slots().iter().map(|s| s.n)),
                }
            }
            vals.insert(n, v);
        }
        let never_roots: Vec<bool> = roots.iter().map(|&r| vals.get(&self.resolve(r)).is_some_and(|v| v.is_bottom() && v.never)).collect();
        let mut nodes: Vec<(N, Val)> = vals.into_iter().collect();
        nodes.sort_unstable_by_key(|(n, _)| *n);
        let ids: HashMap<N, usize> = nodes.iter().enumerate().map(|(i, (n, _))| (*n, i)).collect();
        let at = |s: &Store, n: N| ids[&s.resolve(n)];
        let n = nodes.len();
        // 2. emptiness: a value that holds itself is a value (a μ), so a
        // node is empty only where every way down it reaches a value that is
        // empty on its own: no arm, not open, never absent or undef. The
        // greatest solution of "inhabited if open, may be absent or undef, or
        // has an arm whose strict slots are all inhabited", by counting
        // (Horn propagation of emptiness over the finite graph). A list of
        // keys is inhabited where every key is.
        let mut inhabited = vec![true; n + lists.len()];
        // per arm, then per list: the node, and its strict slots known empty
        let mut waiting: Vec<(usize, usize)> = Vec::new();
        let mut watchers: Vec<Vec<usize>> = vec![vec![]; n + lists.len()];
        // per node: its arms with no slot known empty
        let mut live: Vec<usize> = Vec::with_capacity(n + lists.len());
        let mut queue: Vec<usize> = Vec::new();
        // node i's arms are waiting[arm_base[i]..]
        let mut arm_base: Vec<usize> = Vec::with_capacity(n);
        let mut holds_itself = vec![false; n + lists.len()];
        for (i, (_, v)) in nodes.iter().enumerate() {
            holds_itself[i] = v.open.is_some() || v.abs != Abs::Proven;
            arm_base.push(waiting.len());
            live.push(v.arms.len());
            for a in &v.arms {
                let w = waiting.len();
                match a {
                    Arm::Hash { keys, .. } => watchers[n + lists.at(keys)].push(w),
                    // a rest group may hold no elements: only the prefix must
                    // be inhabited
                    Arm::Seq { slots, rest, .. } => slots[..slots.len() - *rest as usize].iter().for_each(|s| watchers[at(self, s.n)].push(w)),
                    _ => {}
                }
                waiting.push((i, 0));
            }
            if !holds_itself[i] && v.arms.is_empty() {
                inhabited[i] = false;
                queue.push(i);
            }
        }
        for (l, list) in lists.iter().enumerate() {
            let w = waiting.len();
            match list {
                ListOf::Items(keys) => keys.iter().for_each(|(_, s)| watchers[at(self, s.n)].push(w)),
                ListOf::Lists(kids) => kids.iter().for_each(|k| watchers[n + k].push(w)),
            }
            waiting.push((n + l, 0));
            live.push(1);
        }
        while let Some(d) = queue.pop() {
            for w in std::mem::take(&mut watchers[d]) {
                waiting[w].1 += 1;
                if waiting[w].1 == 1 {
                    let i = waiting[w].0;
                    live[i] -= 1;
                    if live[i] == 0 && !holds_itself[i] && inhabited[i] {
                        inhabited[i] = false;
                        queue.push(i);
                    }
                }
            }
        }
        // 3. prune. A key that is never there says nothing a hash without a
        // rest does not; an arm that stands has every key inhabited.
        let absent_only = |s: &Store, k: &Slot| nodes[at(s, k.n)].1.is_absent_only();
        let mut has_gone: Vec<bool> = Vec::with_capacity(lists.len());
        for list in lists.iter() {
            has_gone.push(match list {
                ListOf::Items(keys) => keys.iter().any(|(_, s)| absent_only(self, s)),
                ListOf::Lists(kids) => kids.iter().any(|k| has_gone[*k]),
            });
        }
        let mut pruned: Vec<Val> = Vec::with_capacity(n);
        for (i, (_, v)) in nodes.iter().enumerate() {
            let mut arms = Vec::with_capacity(v.arms.len());
            for (ai, a) in v.arms.iter().enumerate() {
                if waiting[arm_base[i] + ai].1 != 0 {
                    if want_graph {
                        self.stats.empty_pruned += 1;
                    }
                    continue;
                }
                arms.push(match a {
                    Arm::Hash { form, keys, rest, made } => {
                        let rest = rest.filter(|(k, x)| inhabited[at(self, k.n)] && inhabited[at(self, x.n)]);
                        let keys = match rest.is_none() && has_gone[lists.at(keys)] {
                            true => keys.iter().filter(|(_, s)| !absent_only(self, s)).cloned().collect(),
                            false => keys.clone(),
                        };
                        lists.add(&keys);
                        Arm::Hash { form: *form, keys, rest, made: *made }
                    }
                    // an inside with no value, or with one nothing says
                    // anything of, says nothing of the object
                    Arm::Object { on, inside } => {
                        let i = at(self, inside.n);
                        let held = &nodes[i].1;
                        match inhabited[i] && !held.top && !(held.open.is_some() && held.arms.is_empty()) {
                            true => a.clone(),
                            false => on.bare(),
                        }
                    }
                    a => a.clone(),
                });
            }
            pruned.push(Val { open: v.open, abs: v.abs, arms: Arms::of_answer(arms), never: false, top: v.top });
        }
        // 4. minimise (Moore refinement over the finite graph). Absence is
        // read as a mark on the edge, as the engine keeps it on the slot
        // (`Hopefully<T>` holds `T`): a node and its maybe-missing twin are
        // one class, so a hoped back-edge closes the cycle it names. Lists of
        // the same keys are cut alike, so two hashes are one value just where
        // their lists are, list by list.
        #[derive(PartialEq, Eq, Hash)]
        enum Sig<'a> {
            Value(Option<Beside>, bool, Abs, Vec<Shape<'a>>),
            Keys(Vec<&'a str>),
            Lists(usize),
        }
        let absent: Vec<bool> = pruned.iter().map(|v| v.abs.absent()).collect();
        // successors in arm-key order, computed once
        let mut succs: Vec<Vec<usize>> = Vec::with_capacity(n + lists.len());
        let mut sigs: Vec<Sig> = Vec::with_capacity(n + lists.len());
        for v in &pruned {
            let mut arms: Vec<(Shape, &Arm)> = v.arms.iter().map(|a| (a.shape(), a)).collect();
            arms.sort_by(|a, b| a.0.cmp(&b.0));
            let mut to = Vec::new();
            for (_, a) in &arms {
                match a {
                    Arm::Hash { keys, rest, .. } => {
                        to.push(n + lists.at(keys));
                        to.extend(rest.iter().flat_map(|(k, v)| [at(self, k.n), at(self, v.n)]));
                    }
                    a => to.extend(a.slots().iter().map(|s| at(self, s.n))),
                }
            }
            succs.push(to);
            sigs.push(Sig::Value(v.open, v.top, v.abs.without_absent(), arms.into_iter().map(|(k, _)| k).collect()));
        }
        for list in lists.iter() {
            let (to, sig) = match list {
                ListOf::Items(keys) => (keys.iter().map(|(_, s)| at(self, s.n)).collect(), Sig::Keys(keys.iter().map(|(k, _)| &**k).collect())),
                ListOf::Lists(kids) => (kids.iter().map(|k| n + k).collect::<Vec<_>>(), Sig::Lists(kids.len())),
            };
            succs.push(to);
            sigs.push(sig);
        }
        // the mark on an edge never moves: it is part of the first labels
        let mut labels: HashMap<(Sig, Vec<bool>), usize> = HashMap::default();
        let first = sigs.into_iter().zip(&succs).map(|(sig, s)| {
            let marks: Vec<bool> = s.iter().map(|&j| j < n && absent[j]).collect();
            let l = labels.len();
            *labels.entry((sig, marks)).or_insert(l)
        });
        let first = first.collect();
        let class = super::classes::coarsest(first, &succs);
        // Classes are numbered as they are met, the values' before the lists'.
        // A class is node `class`; its maybe-missing twin a node past them.
        let ncls = class[..n].iter().max().map_or(0, |m| m + 1);
        let mut twin: HashMap<usize, usize> = HashMap::default();
        let node_of = |i: usize, twin: &mut HashMap<usize, usize>| -> usize {
            match absent[i] {
                false => class[i],
                true => {
                    let l = ncls + twin.len();
                    *twin.entry(class[i]).or_insert(l)
                }
            }
        };
        let cls: Vec<usize> = roots.iter().map(|r| node_of(at(self, *r), &mut twin)).collect();
        if !want_graph {
            return (Vec::new(), cls, never_roots);
        }
        // each class of lists over the graph's own nodes, those it is made of
        // before it
        let mut made: HashMap<usize, Keys> = HashMap::default();
        for (l, list) in lists.iter().enumerate() {
            if made.contains_key(&class[n + l]) {
                continue;
            }
            let node = match list {
                ListOf::Items(keys) => Node::Items(Shared::new(keys.iter().map(|(k, s)| (k.clone(), Slot { n: node_of(at(self, s.n), &mut twin) as N })).collect())),
                ListOf::Lists(kids) => Node::below(kids.iter().map(|k| made[&class[n + k]].node().clone()).collect()),
            };
            made.insert(class[n + l], Keys::like(node));
        }
        let mut rep: Vec<Option<Val>> = vec![None; ncls];
        let mut twins: Vec<(usize, usize)> = Vec::new();
        for (i, v) in pruned.iter().enumerate() {
            let c = class[i];
            if rep[c].is_none() {
                let mut to = |s: Slot| Slot { n: node_of(at(self, s.n), &mut twin) as N };
                let arms = v.arms.iter().map(|a| match a {
                    Arm::Hash { form, keys, rest, made: plain } => Arm::Hash { form: *form, keys: made[&class[n + lists.at(keys)]].clone(), rest: rest.map(|(k, v)| (to(k), to(v))), made: *plain },
                    a => a.map_slots(&mut to),
                });
                let arms = Arms::of_answer(arms.collect());
                rep[c] = Some(Val { open: v.open, abs: v.abs.without_absent(), arms, never: false, top: v.top });
            }
        }
        for (&c, &t) in twin.iter() {
            twins.push((t, c));
        }
        twins.sort_unstable();
        let mut rep: Vec<Val> = rep.into_iter().map(|v| v.unwrap_or_default()).collect();
        for (t, c) in twins {
            debug_assert_eq!(t, rep.len());
            let mut v = rep[c].clone();
            v.abs = v.abs.join(Abs::Unproven);
            rep.push(v);
        }
        (rep, cls, never_roots)
    }
}

/// Reads a minimised graph out (`value::readback::Reader`): a slot whose node lies on a cycle
/// holds `Rec { defs: its strongly connected nodes, root }`, as the engine
/// spells a recursion (only a slot holds one).
/// Type nodes one answer may print, counted as `value::lower::printed_size`
/// counts them. A graph prints as a tree, so a DAG of n nodes can print as
/// 2^n: past the budget the rest prints as `…`.
pub const PRINT_BUDGET: usize = 128;

/// The nodes an answer to a question holding `held` nodes may print: its own
/// size and room for what the solve adds. A list operator copies what it is
/// given, up to `COMPUTED_SLOTS` times (`map` of twenty passes of three), and
/// each copy prints.
pub fn print_room(held: usize, lists: bool) -> usize {
    held.saturating_mul(if lists { COMPUTED_SLOTS } else { 1 }).saturating_add(PRINT_BUDGET)
}

/// Whether `path` runs a list operator.
pub fn runs_list_op(path: &[Step]) -> bool {
    path.iter().any(|s| matches!(s, Step::P(PStep::List(_))))
}

/// The defs of a recursion in the order they are written, and where each
/// stands in it.
pub(crate) struct DefOrder {
    pub(crate) at: Vec<usize>,
    pub(crate) of: HashMap<usize, u32>,
}

impl DefOrder {
    fn new(at: Vec<usize>) -> Self {
        let of = at.iter().enumerate().map(|(i, &d)| (d, i as u32)).collect();
        DefOrder { at, of }
    }
}

pub(crate) struct Writer<'a> {
    pub(crate) left: std::cell::Cell<usize>,
    pub(crate) cut: std::cell::Cell<bool>,
    pub(crate) budget: usize,
    pub(crate) g: &'a [Val],
    /// Per node, its class's node: itself, or for a maybe-missing twin the
    /// node it is the twin of.
    pub(crate) base: Vec<usize>,
    /// The lists the nodes' hashes are made of.
    pub(crate) lists: ListTable<(Name, Slot)>,
    /// Per node, then per list, the strongly connected class it is in.
    pub(crate) scc: Vec<usize>,
    pub(crate) cyclic: Vec<bool>,
    members: Vec<Vec<usize>>,
    /// Per recursion (strongly connected class), the defs it was first
    /// written with (the lab's printer).
    #[cfg(test)]
    entered: std::cell::RefCell<HashMap<usize, std::rc::Rc<DefOrder>>>,
    /// The values the opaque atoms hold, by spelling.
    pub(crate) opaque: &'a HashMap<Name, Option<super::ty::OpaqueValue>>,
}

impl<'a> Writer<'a> {
    fn new(g: &'a [Val], budget: usize, opaque: &'a HashMap<Name, Option<super::ty::OpaqueValue>>) -> Writer<'a> {
        let n = g.len();
        // a maybe-missing node is its class's twin (`minimised_now`): a slot
        // naming it holds the class, hoped for, so cycles run through the class
        let base: Vec<usize> = {
            let present: HashMap<&Val, usize> = g.iter().enumerate().filter(|(_, v)| !v.abs.absent()).map(|(i, v)| (v, i)).collect();
            g.iter()
                .enumerate()
                .map(|(i, v)| match v.abs.absent() {
                    true => present.get(&Val { abs: v.abs.without_absent(), ..v.clone() }).copied().unwrap_or(i),
                    false => i,
                })
                .collect()
        };
        // Laid once: the walk below comes back to a node once per child.
        // A hash's keys are lists of their own, past the nodes: hashes made of
        // the same lists are walked as far as they differ.
        let mut lists = ListTable::default();
        let mut succ: Vec<Vec<usize>> = g
            .iter()
            .map(|v| {
                let mut to = Vec::new();
                for a in &v.arms {
                    match a {
                        Arm::Hash { keys, rest, .. } => {
                            to.push(n + lists.add(keys));
                            to.extend(rest.iter().flat_map(|(k, v)| [base[k.n as usize], base[v.n as usize]]));
                        }
                        a => to.extend(a.slots().iter().map(|s| base[s.n as usize])),
                    }
                }
                to
            })
            .collect();
        succ.extend(lists.iter().map(|l| match l {
            ListOf::Items(keys) => keys.iter().map(|(_, s)| base[s.n as usize]).collect(),
            ListOf::Lists(kids) => kids.iter().map(|k| n + k).collect::<Vec<_>>(),
        }));
        let units = succ.len();
        // Tarjan, iterative.
        let mut index = vec![usize::MAX; units];
        let mut low = vec![0; units];
        let mut on = vec![false; units];
        let mut st: Vec<usize> = vec![];
        let mut scc = vec![usize::MAX; units];
        let mut nscc = 0;
        let mut counter = 0;
        for s in 0..units {
            if index[s] != usize::MAX {
                continue;
            }
            let mut call: Vec<(usize, usize)> = vec![(s, 0)];
            index[s] = counter;
            low[s] = counter;
            counter += 1;
            st.push(s);
            on[s] = true;
            while let Some(&mut (v, ref mut i)) = call.last_mut() {
                let ss = &succ[v];
                if *i < ss.len() {
                    let w = ss[*i];
                    *i += 1;
                    if index[w] == usize::MAX {
                        index[w] = counter;
                        low[w] = counter;
                        counter += 1;
                        st.push(w);
                        on[w] = true;
                        call.push((w, 0));
                    } else if on[w] {
                        low[v] = low[v].min(index[w]);
                    }
                } else {
                    call.pop();
                    if let Some(&(p, _)) = call.last() {
                        low[p] = low[p].min(low[v]);
                    }
                    if low[v] == index[v] {
                        loop {
                            let w = st.pop().unwrap();
                            on[w] = false;
                            scc[w] = nscc;
                            if w == v {
                                break;
                            }
                        }
                        nscc += 1;
                    }
                }
            }
        }
        let mut members = vec![vec![]; nscc];
        let mut held = vec![0usize; nscc];
        for (v, &c) in scc.iter().enumerate() {
            held[c] += 1;
            if v < n {
                members[c].push(v);
            }
        }
        let cyclic = (0..n).map(|v| held[scc[base[v]]] > 1 || succ[base[v]].contains(&base[v])).collect();
        Writer { left: std::cell::Cell::new(0), cut: std::cell::Cell::new(false), budget, g, base, lists, scc, cyclic, members, #[cfg(test)] entered: Default::default(), opaque }
    }

    /// Defs of the recursion through `c`, in DFS order from `c` (slot order),
    /// so they depend on the graph alone.
    pub(crate) fn defs_from(&self, c: usize) -> DefOrder {
        let comp = self.scc[c];
        let mut seen = vec![c];
        let mut met: HashSet<usize> = [c].into_iter().collect();
        let mut i = 0;
        while i < seen.len() {
            let v = seen[i];
            i += 1;
            let mut meet = |s: Slot| {
                let w = self.base[s.n as usize];
                if self.scc[w] == comp && met.insert(w) {
                    seen.push(w);
                }
            };
            for a in &self.g[v].arms {
                match a {
                    Arm::Hash { keys, rest, .. } => {
                        self.each_within(keys, comp, &mut meet);
                        rest.iter().for_each(|(k, v)| [*k, *v].into_iter().for_each(&mut meet));
                    }
                    a => a.slots().into_iter().for_each(&mut meet),
                }
            }
        }
        DefOrder::new(seen)
    }

    /// Whether the list `keys` leads back into the recursion `comp`.
    pub(crate) fn leads_into(&self, keys: &Keys, comp: usize) -> bool {
        self.scc[self.g.len() + self.lists.at(keys)] == comp
    }

    /// The slots of `keys`, but of no list that leads back to nothing of the
    /// recursion `comp`.
    fn each_within(&self, keys: &Keys, comp: usize, f: &mut dyn FnMut(Slot)) {
        if !self.leads_into(keys, comp) {
            return;
        }
        match keys.node() {
            Node::Items(l) => l.iter().for_each(|(_, s)| f(*s)),
            Node::Below(l) => l.iter().for_each(|k| self.each_within(&Keys::like(k.clone()), comp, f)),
        }
    }

    /// The members of `w`'s recursion, in one order.
    pub(crate) fn members_of(&self, w: usize) -> DefOrder {
        let comp = self.scc[w];
        let mut members: Vec<usize> = self.members[comp].iter().map(|&m| self.base[m]).filter(|&m| self.scc[m] == comp).collect();
        members.sort_unstable();
        members.dedup();
        DefOrder::new(members)
    }

    pub(crate) fn may_be_missing(&self, c: usize) -> bool {
        self.g[c].abs.absent()
    }

    pub(crate) fn is_unknown(&self, s: Slot) -> bool {
        let v = &self.g[s.n as usize];
        v.open.is_some() && !v.top && v.arms.is_empty() && !v.abs.absent()
    }

}

fn arm_class(a: &Arm) -> Option<ArmClass> {
    match a {
        Arm::Hash { form, .. } => Some(ArmClass::Hash(*form)),
        Arm::Seq { form, slots, rest: 0, .. } => Some(ArmClass::SeqExact(*form, slots.len() as u32)),
        Arm::Seq { form, .. } => Some(ArmClass::SeqOpen(*form)),
        _ => None,
    }
}

/// A widening a round made (`Core::widen_log`): the arms past the cap, and
/// for lists the one they merged to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Widened {
    Top(Vec<Arm>),
    Merged(Vec<Arm>, Arm),
}

/// What a read joins: flags and arms it knows inline, and the cells it names.
#[derive(Default)]
struct Parts {
    open: bool,
    top: bool,
    absent: bool,
    undef: bool,
    arms: Vec<Arm>,
    ids: Vec<N>,
}

impl Parts {
    fn unknown(&mut self) {
        self.open = true;
    }
    fn top(&mut self) {
        self.open = true;
        self.top = true;
    }
    fn hope(&mut self) {
        self.absent = true;
    }
    fn undef(&mut self) {
        self.undef = true;
    }
    fn arm(&mut self, a: Arm) {
        self.arms.push(a);
    }
    /// a slot's cell (its absence is the cell's own)
    fn slot(&mut self, s: Slot) {
        self.ids.push(s.n);
    }
    fn done(self, st: &mut Core) -> (Val, Vec<N>) {
        let v = Val { open: self.open.then_some(Beside::Anything), top: self.top, abs: Abs::from_flags(self.absent, self.undef), ..Val::default() };
        let acc = st.norm(v);
        let more: Vec<Val> = self.arms.into_iter().map(|a| Val { arms: Arms::one(a), ..Val::default() }).collect();
        (st.join_all(acc, &more), self.ids)
    }
}

/// The slots after one shift off a list with no prefix and a group of `r`:
/// the group's tail as a prefix, then the group.
fn rotate_group_front(slots: &[Slot], r: usize) -> Vec<Slot> {
    let mut out = slots[1..r].to_vec();
    out.extend_from_slice(slots);
    out
}

/// The slots after one pop off a list with a group of `r`: the prefix and the group's first `r - 1`
/// slots, then the group rotated to start at its last slot.
fn rotate_group_back(slots: &[Slot], r: usize) -> Vec<Slot> {
    let n = slots.len();
    let g = &slots[n - r..];
    let mut out = slots[..n - 1].to_vec();
    out.push(g[r - 1].clone());
    out.extend_from_slice(&g[..r - 1]);
    out
}

/// Which places of a list hold a hash's keys and values, once the list is
/// read as pairs: `slots` places, the last `rest` of them a group that
/// repeats.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pairs {
    /// Each key whose text is known, with the place of its value: of two
    /// alike the last stands.
    pub named: Vec<(String, usize)>,
    /// Every other place a key may stand at, and every other one a value may.
    pub keys: Vec<usize>,
    pub values: Vec<usize>,
}

impl Pairs {
    /// `text` says the text of the key at a place, where it is one text.
    pub fn of(slots: usize, rest: usize, mut text: impl FnMut(usize) -> Option<String>) -> Pairs {
        let mut out = Pairs::default();
        let mut at: HashMap<String, usize> = HashMap::default();
        let counted = Pairs::counted(slots, rest);
        for key in counted.clone() {
            match text(key) {
                Some(t) => match at.get(&t) {
                    Some(&i) => out.named[i].1 = key + 1,
                    None => {
                        at.insert(t.clone(), out.named.len());
                        out.named.push((t, key + 1));
                    }
                },
                None => {
                    out.keys.push(key);
                    out.values.push(key + 1);
                }
            }
        }
        for place in counted.len() * 2..slots {
            // A place that stands once is a key or a value by where it stands,
            // and so is one of a group of an even length. In a group of an odd
            // length it is each in turn. A key left last has no value.
            let either = place >= slots - rest && rest % 2 == 1;
            if either || place % 2 == 0 {
                out.keys.push(place);
            }
            if either || place % 2 == 1 {
                out.values.push(place);
            }
        }
        out
    }

    /// The places of the keys that stand before anything repeats, a value
    /// after each.
    pub fn counted(slots: usize, rest: usize) -> std::iter::StepBy<std::ops::Range<usize>> {
        let before = slots - rest;
        (0..before - before % 2).step_by(2)
    }
}

pub fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// How long a group stands for `rest` slots repeated and `suffix` after them
/// (`Core::folded`).
pub fn suffix_period(rest: u32, suffix: u32) -> u32 {
    gcd(rest as usize, suffix as usize) as u32
}

/// The positions `at`, `at + every`, … of a list, `at` below `every`: what
/// one of `every` names binds as a loop takes that many elements a pass. The
/// list is `n` slots, the last of them a group of `rest` that repeats.
#[derive(Clone, Copy)]
pub struct Stride {
    pub at: usize,
    pub every: usize,
}

impl Stride {
    /// Whether slot `i` may stand at one of the positions. Past the prefix a
    /// slot moves by whole groups, so it meets every position a multiple of
    /// `gcd(every, rest)` away.
    pub fn takes(self, n: usize, rest: usize, i: usize) -> bool {
        let step = if i < n - rest { self.every } else { gcd(self.every, rest) };
        i % step == self.at % step
    }

    /// Whether the last pass may find the list at its end already.
    pub fn runs_out(self, n: usize, rest: usize) -> bool {
        let step = gcd(self.every, rest);
        match (n - rest) % step {
            // whole passes, or short by a multiple of the step
            0 => step < self.every && step <= self.at,
            over => over <= self.at,
        }
    }
}

/// The place in a list the key `k` names: a number, spelled the one way.
pub fn place_in_list(k: &str) -> Option<u64> {
    (k == "0" || k.starts_with(|c: char| matches!(c, '1'..='9'))).then(|| k.parse().ok()).flatten()
}

/// Whether a list of this layout has an element `i` however often its rest
/// repeats, and that element is one slot of the layout.
fn stands(n: usize, rest: u32, i: i64) -> bool {
    let m = i.unsigned_abs() as usize;
    match (i >= 0, rest) {
        (true, _) => m < n - rest as usize,
        (false, 0) => m <= n,
        (false, _) => false,
    }
}

/// The slots element `i` of a list of this layout may be: the rest repeats
/// as a whole group, however often, so an index past the prefix lands on one
/// place of the group.
fn reached(n: usize, rest: u32, i: i64) -> Vec<usize> {
    let r = rest as usize;
    let p = n - r;
    let m = i.unsigned_abs() as usize;
    match i {
        0.. if m < p => vec![m],
        0.. if r == 0 => (m < n).then_some(m).into_iter().collect(),
        0.. => vec![p + (m - p) % r],
        _ if r == 0 => (m <= n).then(|| n - m).into_iter().collect(),
        _ => {
            let d = m - 1;
            std::iter::once(p + r - 1 - d % r).chain((d % r..p.min(m)).step_by(r).map(|j| p - 1 - j)).collect()
        }
    }
}

/// The static writes by cell, and how many there are of each hop count:
/// `below_bound` is asked at every new write-below cell, so it reads the
/// counts, never the writes.
#[derive(Default)]
struct Sites {
    map: HashMap<N, (N, Vec<Step>, N)>,
    of_hops: Vec<u64>,
}

impl Sites {
    fn insert(&mut self, n: N, site: (N, Vec<Step>, N)) {
        let d = hop_count(&site.1);
        if self.of_hops.len() <= d {
            self.of_hops.resize(d + 1, 0);
        }
        self.of_hops[d] += 1;
        if let Some(old) = self.map.insert(n, site) {
            self.of_hops[hop_count(&old.1)] -= 1;
        }
    }
    /// The writes of `d` hops, at index `d`.
    fn of_hops(&self) -> &[u64] {
        &self.of_hops
    }
}

impl std::ops::Index<&N> for Sites {
    type Output = (N, Vec<Step>, N);
    fn index(&self, n: &N) -> &Self::Output {
        &self.map[n]
    }
}

/// The escapes `paths` as fewer: those that differ in one hash key, at any
/// depth, are one (`Hop::Keys`). A run of N keys handed out is then one write
/// of the map, and not N copies of it.
pub fn one_write_each(mut paths: Vec<Vec<Step>>) -> Vec<Vec<Step>> {
    let deepest = paths.iter().map(Vec::len).max().unwrap_or(0);
    for at in (0..deepest).rev() {
        paths = one_at(paths, at);
    }
    paths
}

/// `paths`, those alike but for the key at `at` made one, each where the
/// first of them stood.
fn one_at(paths: Vec<Vec<Step>>, at: usize) -> Vec<Vec<Step>> {
    // the keys met at `at`, and the path that carries them
    let mut out: Vec<(Vec<String>, Vec<Step>)> = Vec::new();
    let mut of: HashMap<Vec<Step>, usize> = HashMap::default();
    for mut path in paths {
        let Some(Step::W(Hop::Hash(k))) = path.get_mut(at) else {
            out.push((Vec::new(), path));
            continue;
        };
        let k = std::mem::take(k);
        match of.get(&path) {
            Some(i) => out[*i].0.push(k),
            None => {
                of.insert(path.clone(), out.len());
                out.push((vec![k], path));
            }
        }
    }
    out.into_iter()
        .map(|(mut keys, mut path)| {
            keys.sort_unstable();
            keys.dedup();
            match keys.len() {
                0 => {}
                1 => path[at] = Step::W(Hop::Hash(keys.remove(0))),
                _ => path[at] = Step::W(Hop::Keys(keys.into())),
            }
            path
        })
        .collect()
}

/// How many hops `hops_of` gives for the path.
fn hop_count(path: &[Step]) -> usize {
    path.iter().filter(|s| !matches!(s, Step::W(Hop::Replaces | Hop::ByValue))).count()
}

/// How a write lands, whatever hops it goes through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct How {
    /// It leaves the place holding the value it stores (`Hop::Replaces`).
    pub replaces: bool,
    /// The form of a container it makes where nothing stands: 0 a reference,
    /// 1 the values themselves (`Hop::ByValue`).
    pub form: u8,
}

/// A write path taken apart: its hops, and how the write lands.
pub struct WritePath {
    pub hops: Vec<Hop>,
    pub how: How,
}

pub fn hops_of(path: &[Step]) -> WritePath {
    let mut hops = vec![];
    let mut how = How::default();
    for s in path {
        match s {
            Step::W(Hop::Replaces) => how.replaces = true,
            Step::W(Hop::ByValue) => how.form = 1,
            Step::W(h) => hops.push(h.clone()),
            _ => hops.push(Hop::Other(format!("{s:?}"))),
        }
    }
    WritePath { hops, how }
}

// ---------- meaning order (check tool) ----------

impl Store {
}

/// Whether a write is an escape: it writes nothing named at its end, so it
/// only opens what it finds, making no key, element or container on its way
/// (`mutation_extension::escapes`, the engine's twin).
fn escapes(hops: &[Hop], vt: Option<N>) -> bool {
    vt.is_none() && matches!(hops.last(), Some(Hop::Unknown | Hop::Opened))
}

/// A list arm: a shaped list or `ArrayRef` (`Core::list_as_map`).
fn is_list(a: &Arm) -> bool {
    matches!(a, Arm::Seq { .. }) || matches!(a, Arm::Atom(x) if &**x == "ArrayRef")
}

/// A map arm: a shaped hash or `HashRef`.
fn is_map(a: &Arm) -> bool {
    matches!(a, Arm::Hash { .. }) || matches!(a, Arm::Atom(x) if &**x == "HashRef")
}

/// The write takes its place out of its container, making no level.
fn removes(hops: &[Hop]) -> bool {
    hops.last() == Some(&Hop::Remove)
}

/// The write edits the container it finds and makes none where there is
/// none (python's `None.extend(xs)` dies).
fn edits(hops: &[Hop]) -> bool {
    matches!(hops.last(), Some(Hop::Extend | Hop::Reorder | Hop::Default(_)))
}

/// `x` in decimal, in the tail of `buf`.
fn dec(mut x: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut i = 20;
    loop {
        i -= 1;
        buf[i] = b'0' + (x % 10) as u8;
        x /= 10;
        if x == 0 {
            break;
        }
    }
    &buf[i..]
}

/// The bytes a hash arm's `Arm::key` prints after its tag: the form, `{`,
/// each key as `{:?}` prints it, and `..` for a rest.
fn hash_key_bytes<'a>(form: &'a [u8], keys: &'a Keys, rest: bool) -> impl Iterator<Item = u8> + 'a {
    form.iter()
        .copied()
        .chain(std::iter::once(b'{'))
        .chain(keys.iter().flat_map(|(k, _)| std::iter::once(b'"').chain(debug_str_bytes(k)).chain(std::iter::once(b'"'))))
        .chain(if rest { &b".."[..] } else { &b""[..] }.iter().copied())
}

/// The UTF-8 bytes `<str as Debug>` prints between the quotes: each char's
/// `escape_debug`, except that a single quote is not escaped in a string.
fn debug_str_bytes(k: &str) -> impl Iterator<Item = u8> + '_ {
    k.chars().flat_map(|c| {
        let mut buf = [0u8; 16];
        let mut n = 0;
        let mut put = |e: char| n += e.encode_utf8(&mut buf[n..]).len();
        match c {
            '\'' => put('\''),
            c => c.escape_debug().for_each(&mut put),
        }
        buf.into_iter().take(n)
    })
}

#[cfg(test)]
mod open_tests;

#[cfg(test)]
mod part_tests;

#[cfg(test)]
mod walk_tests;

#[cfg(test)]
mod sites_tests {
    use super::*;

    fn path(hops: usize, replaces: bool) -> Vec<Step> {
        let mut p: Vec<Step> = (0..hops).map(|i| Step::W(Hop::Hash(i.to_string()))).collect();
        if replaces {
            p.push(Step::W(Hop::Replaces));
        }
        p
    }

    #[test]
    fn a_site_written_again_is_counted_once_under_its_new_hops() {
        let mut sites = Sites::default();
        sites.insert(1, (0, path(2, true), 0));
        sites.insert(2, (0, path(2, false), 0));
        sites.insert(3, (0, path(0, true), 0));
        assert_eq!(sites.of_hops(), &[1, 0, 2]);
        sites.insert(1, (0, path(3, false), 0));
        assert_eq!(sites.of_hops(), &[1, 0, 1, 1]);
    }

    #[test]
    fn the_counts_follow_what_hops_of_gives() {
        for (p, hops) in [(path(0, false), 0), (path(1, true), 1), (path(4, false), 4)] {
            assert_eq!(hop_count(&p), hops);
            assert_eq!(hops_of(&p).hops.len(), hops);
        }
    }
}

#[cfg(test)]
mod one_write_each_tests {
    use super::*;

    fn key(k: &str) -> Step {
        Step::W(Hop::Hash(k.to_string()))
    }

    fn any_of(ks: &[&str]) -> Step {
        Step::W(Hop::Keys(ks.iter().map(|k| k.to_string()).collect()))
    }

    const AFTER: Step = Step::W(Hop::Unknown);

    #[test]
    fn paths_that_differ_in_one_key_at_any_depth_are_one_write() {
        let two_deep = vec![vec![key("a"), key("y"), AFTER], vec![key("a"), key("x"), AFTER], vec![key("a"), key("z"), AFTER]];
        assert_eq!(one_write_each(two_deep), vec![vec![key("a"), any_of(&["x", "y", "z"]), AFTER]]);
        let every_pair = ["a", "b"].iter().flat_map(|a| ["x", "y"].map(|b| vec![key(a), key(b), AFTER])).collect();
        assert_eq!(one_write_each(every_pair), vec![vec![any_of(&["a", "b"]), any_of(&["x", "y"]), AFTER]]);
    }

    #[test]
    fn paths_that_differ_in_two_keys_stay_apart() {
        let apart = vec![vec![key("a"), key("x"), AFTER], vec![key("b"), key("y"), AFTER], vec![AFTER]];
        assert_eq!(one_write_each(apart.clone()), apart);
    }
}
