//! What a join reads beyond the values themselves: the class order and the
//! language's subsumption rules. The lattice knows neither inheritance nor
//! languages; it asks, and the model answers (its ancestry walk, a pack's
//! declared lattice).

/// A language's claim that one family of types sits above another in a
/// join. The lattice's core (equality, unions, undef, the cap, structural
/// shape merges) is the same in every language; these are what differ.
/// Closed so a new rule makes every language decide whether it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

/// What a join reads beyond the types themselves: the class order and the
/// language's subsumption rules. The lattice knows neither inheritance nor
/// languages; it asks.
pub trait TypeOrder {
    /// `child` is `ancestor` or inherits from it.
    fn isa(&self, child: &str, ancestor: &str) -> bool;
    /// `ancestor` takes in an object of `child` where they join: `child` is
    /// it or inherits from it, and not the other way round too. Two classes
    /// that inherit from each other (Perl refuses them at the first method
    /// call) are two values, or the answer would be whichever was met last.
    fn takes_in(&self, ancestor: &str, child: &str) -> bool {
        child == ancestor || (self.isa(child, ancestor) && !self.isa(ancestor, child))
    }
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
    /// Two lists join as their structural merge (the engine's `merge_seqs`) rather
    /// than staying arms: a loop head's join, where each pass's list is one
    /// value seen at another length.
    fn merges_lists(&self) -> bool {
        false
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
