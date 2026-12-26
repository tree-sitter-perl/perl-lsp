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
    /// A string is read by position like a list, its letters strings
    /// (`$s[0]`, `s[0]`, `for c in s`).
    StringIntoLetters,
}

/// What a join reads beyond the types themselves: the class order and the
/// language's subsumption rules. The lattice knows neither inheritance nor
/// languages; it asks.
pub trait TypeOrder {
    /// `class` with every class it inherits from. The order answers about
    /// one class at a time, and [`Ancestry`] about two: a question about a
    /// pair, asked here, is asked of every pair in a value.
    fn ancestry(&self, class: &str) -> Ancestry;
    /// The language whose values are joined declares `rule`.
    fn holds(&self, rule: Subsumption) -> bool;
    /// Does the order see every class `class` inherits from, so that a
    /// class its ancestry leaves out is no ancestor? An order that holds no declarations
    /// sees none.
    fn ancestry_closed(&self, _class: &str) -> bool {
        false
    }
    /// Does this order leave out what other files declare, for a reader to
    /// fill in? Its joins then may keep two classes apart that the reader's
    /// makes one.
    fn withholds(&self) -> bool;
    /// A union was cut that an order seeing more classes might have kept
    /// whole ([`cut_early`]): where the order withholds, no answer made
    /// from here on stands for what a reader gets (Lean: `cut_early_wrong`).
    fn note_early_cut(&self);
}

/// A class and every class it inherits from, as an order answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ancestry {
    class: String,
    /// In order, each once, `class` itself left out.
    above: Vec<String>,
}

impl Ancestry {
    /// Each class told of is a unit of the query's work, so an ask is paid
    /// for by whoever makes it.
    pub fn of(class: &str, above: impl IntoIterator<Item = String>) -> Ancestry {
        let mut above: Vec<String> = above.into_iter().filter(|a| a != class).collect();
        above.sort_unstable();
        above.dedup();
        crate::util::query_budget::charge_work(1 + above.len() as u64);
        Ancestry { class: class.to_string(), above }
    }

    pub fn class(&self) -> &str {
        &self.class
    }

    /// The classes it inherits from, in order of their names.
    pub fn above(&self) -> &[String] {
        &self.above
    }

    /// The class is `ancestor` or inherits from it.
    pub fn isa(&self, ancestor: &str) -> bool {
        self.class == ancestor || self.above.binary_search_by(|a| a.as_str().cmp(ancestor)).is_ok()
    }

    /// An object of this class joins into one of `other`: it inherits from
    /// it, and not the other way round too. Two classes that inherit from
    /// each other (Perl refuses them at the first method call) are two
    /// values, or the answer would be whichever was met last.
    pub fn is_under(&self, other: &Ancestry) -> bool {
        self.class != other.class && self.isa(&other.class) && !other.isa(&self.class)
    }

    /// Two orders' answers about one class that no join of `classes` can
    /// tell apart: each of them stands above it in both or in neither.
    pub(crate) fn same_among(&self, other: &Ancestry, classes: &super::HashSet<&str>) -> bool {
        self == other || {
            let only = |a: &Ancestry, b: &Ancestry| a.above.iter().any(|c| classes.contains(c.as_str()) && !b.isa(c));
            !only(self, other) && !only(other, self)
        }
    }
}

/// Would a union of `kinds` kinds be within `cap` under some other class
/// order, `classes` of them being objects of classes? At the most, one class
/// takes in all the others.
pub fn cut_early(kinds: usize, classes: usize, cap: usize) -> bool {
    kinds > cap && kinds - classes.saturating_sub(1) <= cap
}

/// No inheritance and no language rules in hand: a class is an instance
/// only of itself, and no family absorbs another.
pub struct Unordered;

impl TypeOrder for Unordered {
    fn ancestry(&self, class: &str) -> Ancestry {
        Ancestry::of(class, [])
    }

    fn holds(&self, _: Subsumption) -> bool {
        false
    }

    fn withholds(&self) -> bool {
        false
    }

    fn note_early_cut(&self) {}
}
