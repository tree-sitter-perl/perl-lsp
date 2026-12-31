//! One entry of a value's classes: an object of exactly a class, or of the
//! class or any below it.
//!
//! A join keeps every entry it meets, but one supposed beside the same one
//! stated ([`ObjectOf::states`]). `Kid|Lib` is never folded to `Lib`:
//! what is made as a `Lib` is no `Kid`, and what one entry covers of another
//! is the class order's to say, so it is left out where a value is asked or
//! shown and not where it is stored (`docs/adr/exact-classes.md`; Lean
//! `Entries.lean`).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The class an object is of, `N` being how the holder keeps a name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectOf<N = String> {
    pub class: N,
    /// Of this class and none below it. What nobody marks may be of a child,
    /// so a mark left out makes an answer wider, never wrong.
    pub exact: bool,
    /// The class a constructor was called on, put beside an answer nothing
    /// types the rest of (`ReducerRegistry::constructed_on`): the likeliest
    /// class, stated by no code. A warning is raised on what the code states
    /// alone.
    pub supposed: bool,
}

impl<N> ObjectOf<N> {
    pub fn exactly(class: impl Into<N>) -> Self {
        ObjectOf { class: class.into(), exact: true, supposed: false }
    }

    pub fn or_below(class: impl Into<N>) -> Self {
        ObjectOf { class: class.into(), exact: false, supposed: false }
    }

    /// The same entry of another class, or the class kept another way.
    pub fn named<M>(&self, f: impl FnOnce(&N) -> M) -> ObjectOf<M> {
        ObjectOf { class: f(&self.class), exact: self.exact, supposed: self.supposed }
    }

    /// The same entry stated where this one is supposed, and the other way
    /// round.
    pub fn told_otherwise(&self) -> Self
    where
        N: Clone,
    {
        ObjectOf { supposed: !self.supposed, ..self.clone() }
    }

    /// Whether this entry says all `other` does and more: the same entry,
    /// stated where `other` is supposed. It is the one entry a join drops
    /// (Lean `Entries.lean`: `drop_same`).
    pub fn states(&self, other: &Self) -> bool
    where
        N: PartialEq,
    {
        !self.supposed && other.supposed && self.class == other.class && self.exact == other.exact
    }
}

impl From<&str> for ObjectOf {
    fn from(class: &str) -> Self {
        ObjectOf::or_below(class)
    }
}

impl From<String> for ObjectOf {
    fn from(class: String) -> Self {
        ObjectOf::or_below(class)
    }
}

/// What a text form writes: a bare name for a class or any below it, as a
/// plugin spells one.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Spelled {
    OrBelow(String),
    Exactly { exactly: String },
    Supposed { supposed: String, exact: bool },
}

impl Serialize for ObjectOf {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if !s.is_human_readable() {
            return (&self.class, self.exact, self.supposed).serialize(s);
        }
        match self.exact {
            exact if self.supposed => Spelled::Supposed { supposed: self.class.clone(), exact }.serialize(s),
            true => Spelled::Exactly { exactly: self.class.clone() }.serialize(s),
            false => self.class.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for ObjectOf {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if !d.is_human_readable() {
            return <(String, bool, bool)>::deserialize(d).map(|(class, exact, supposed)| ObjectOf { class, exact, supposed });
        }
        Ok(match Spelled::deserialize(d)? {
            Spelled::OrBelow(class) => ObjectOf::or_below(class),
            Spelled::Exactly { exactly } => ObjectOf::exactly(exactly),
            Spelled::Supposed { supposed, exact } => ObjectOf { class: supposed, exact, supposed: true },
        })
    }
}
