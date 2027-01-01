//! The value the engine reads and writes, generic over what only the engine
//! has rules for (`Kinds`): the lattice's own kinds (units, classes, keyed
//! shapes, sequences, unions, recursions, the absence marks) are here, and
//! an engine kind carries its payload as `K`'s types.

pub use super::graph::Beside;
use super::keyed::KeyedList;
pub use super::object::ObjectOf;
pub use all_of::AllOf;
use super::shared::{HoldsShared, Shared};
use serde::{Deserialize, Serialize};

/// What a value names that only the engine knows: where a callable's
/// return is read (`Attachment`), a right side left lazy (`Lazy`), and a
/// source site (`Site`).
pub trait Kinds: Serialize + Clone + std::fmt::Debug + PartialEq + Eq + std::hash::Hash + PartialOrd + Ord + Send + Sync + 'static {
    type Attachment: Clone + std::fmt::Debug + PartialEq + Eq + std::hash::Hash + PartialOrd + Ord + Serialize + for<'de> Deserialize<'de> + Send + Sync + 'static;
    type Lazy: Clone + std::fmt::Debug + PartialEq + Eq + std::hash::Hash + PartialOrd + Ord + Serialize + for<'de> Deserialize<'de> + Send + Sync + 'static;

    /// The right sides one slot may hold: those of `a` and of `b`, one value.
    fn either_lazy(a: &Self::Lazy, b: &Self::Lazy) -> Self::Lazy;

    type Site: Clone + Copy + std::fmt::Debug + PartialEq + Eq + std::hash::Hash + PartialOrd + Ord + Serialize + for<'de> Deserialize<'de> + Send + Sync + 'static;

    /// A site a value holds beside no file: only the file it is in reads it.
    type LocalSite: Clone + Copy + std::fmt::Debug + PartialEq + Eq + std::hash::Hash + PartialOrd + Ord + Serialize + for<'de> Deserialize<'de> + Send + Sync + 'static;

    /// What opens a [`questions::stated::Stated`]: a value of it can be made
    /// only where the engine's bag is kept, so the compiler refuses every
    /// other opener.
    type Opener;

    /// Whether the system under way solves `name`: a pending read of it is
    /// an unknown the solver settles, not a cycle a recursion closes.
    fn solver_holds(name: u32) -> bool;

    /// Whether `name` is a free unknown: one a caller supplies at the
    /// system's edge.
    fn is_free(name: u32) -> bool;

    /// The rules the solver reads off the values of these kinds it holds
    /// whole (opaque atoms).
    fn engine() -> &'static dyn crate::solver::graph::EngineRules;

    /// `f` on the value stores the asker's scope keeps: a join or a write
    /// lowers into them, so what a scope's questions share is lowered and
    /// joined once.
    fn with_value_stores<R>(f: impl FnOnce(&mut store::ValueStores<Self>) -> R) -> R;
}

/// Values as written, past the canonical constructors: tests build them to
/// check that a read or a join canonicalises what it is handed.
#[cfg(test)]
impl<K: Kinds> UnionArms<K> {
    pub(crate) fn unjoined(arms: Vec<Value<K>>) -> Self {
        Self::of(arms)
    }
}

#[cfg(test)]
impl<K: Kinds> Held<K> {
    pub(crate) fn unfolded(term: Value<K>) -> Self {
        Self::raw(term)
    }
}

pub mod all_of;
pub mod fit;
pub mod focus;
pub mod questions;
pub mod join;
pub mod list;
pub mod lower;
pub mod named;
pub mod nested;
pub mod readback;
pub mod recursion;
pub mod store;

pub type SharedKeys<K> = KeyedList<(String, Option<Held<K>>)>;
pub type SharedSeq<K> = Shared<Held<K>>;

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
/// number of times (`docs/adr/sequence-types.md`). The slots are one shared
/// list, prefix then rest group, so a walk over a sequence's slots is one walk
/// over one list. No rest group means the length is exact.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "SeqWire<K>", from = "SeqWire<K>")]
pub struct Seq<K: Kinds> {
    slots: SharedSeq<K>,
    rest: u32,
    pub form: ListForm,
    /// As [`Value::HashWithKeys`]'s.
    pub made: bool,
}

/// [`Seq`] on the wire: an exact tuple, the common one, spends one byte on
/// its layout.
#[derive(Serialize, Deserialize)]
struct SeqWire<K: Kinds> {
    slots: SharedSeq<K>,
    rest: Option<u32>,
    form: ListForm,
    made: bool,
}

impl<K: Kinds> From<Seq<K>> for SeqWire<K> {
    fn from(s: Seq<K>) -> Self {
        SeqWire { slots: s.slots, rest: (s.rest != 0).then_some(s.rest), form: s.form, made: s.made }
    }
}

impl<K: Kinds> From<SeqWire<K>> for Seq<K> {
    fn from(w: SeqWire<K>) -> Self {
        Seq::from_wire_parts(w.slots, w.rest.unwrap_or(0), w.form, w.made)
    }
}

impl<K: Kinds> Seq<K> {
    /// A sequence as its wire form spells it (`SeqWire`): built as it
    /// stands, no slot read.
    fn from_wire_parts(slots: SharedSeq<K>, rest: u32, form: ListForm, made: bool) -> Self {
        // A rest group past its slots is no layout this code wrote: read it exact
        // rather than slice out of bounds.
        let rest = if rest as usize <= slots.len() { rest } else { 0 };
        Seq { slots, rest, form, made }
    }
}

/// What a keyed shape holds at a key it does not name: a key type and a
/// value type (`HashRef[Int]` is a rest of (Str, Int); a spread or a computed
/// key leaves one of (unknown, unknown)).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct KeyRest<K: Kinds> {
    pub key: Held<K>,
    pub value: Held<K>,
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
#[serde(into = "HeldWire<K>", from = "HeldWire<K>")]
pub struct Held<K: Kinds> {
    term: Box<Value<K>>,
    hoped: bool,
}

/// [`Held`] on the wire: its term, a hoped-for one wrapped as `Hopefully`.
/// No term is ever `Hopefully` (`Held::new` takes the mark off), so the
/// spelling is unambiguous and a proven slot spends no byte on its mark.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct HeldWire<K: Kinds>(Value<K>);

impl<K: Kinds> From<Held<K>> for HeldWire<K> {
    fn from(h: Held<K>) -> Self {
        HeldWire(match h.hoped {
            true => Value::Hopefully(h.term),
            false => *h.term,
        })
    }
}

impl<K: Kinds> From<HeldWire<K>> for Held<K> {
    fn from(w: HeldWire<K>) -> Self {
        Held::from_wire(w.0)
    }
}

impl<K: Kinds> Held<K> {
    /// A slot as its wire form spells it (`HeldWire`): a `Hopefully` term
    /// is the mark, anything else the term as it stands.
    fn from_wire(t: Value<K>) -> Self {
        match t {
            Value::Hopefully(term) => Held { term, hoped: true },
            t => Held { term: Box::new(t), hoped: false },
        }
    }
}

impl<K: Kinds> std::fmt::Debug for Held<K> {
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

impl<K: Kinds> HoldsShared for Value<K> {
    type Joined = Value<K>;
    fn holds_shared(&self) -> bool {
        !matches!(
            self,
            Value::ClassName(_)
                | Value::FirstParam { .. }
                | Value::HashRef
                | Value::ArrayRef
                | Value::CodeRef { .. }
                | Value::Regexp
                | Value::Numeric
                | Value::String
                | Value::Text(_)
                | Value::Undef
                | Value::Bool
                | Value::Unknown
                | Value::Never
                | Value::RecVar(_)
                | Value::Pending { .. }
        )
    }
}

impl<K: Kinds> HoldsShared for Held<K> {
    type Joined = Value<K>;
    fn holds_shared(&self) -> bool {
        self.term.holds_shared()
    }
}

impl<K: Kinds> HoldsShared for (String, Option<Held<K>>) {
    type Joined = Value<K>;
    fn holds_shared(&self) -> bool {
        self.1.as_ref().is_some_and(HoldsShared::holds_shared)
    }
}

impl<K: Kinds> crate::solver::keyed::Keyed for (String, Option<Held<K>>) {
    fn key(&self) -> &str {
        &self.0
    }
    fn order(a: &str, b: &str) -> std::cmp::Ordering {
        join::key_order(a, b)
    }
}

/// One plugin-owned fact on a [`Value::Branded`] value. `ns` is the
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
pub enum Value<K: Kinds> {
    /// An object of a class: of exactly it (`Point->new`), or of it or any
    /// class below it (`$p->isa('Point')`), which an unmarked name says.
    ClassName(ObjectOf),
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
    ///   - Anonymous-sub literals (`sub { ... }`) → `HeldSub`, the
    ///     anon sub's symbol with the file it is a symbol of. That
    ///     file's bag folds its return arms like any named sub's; any
    ///     other has no answer for it.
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
    CodeRef { return_edge: Option<Returns<K>> },
    /// `$x = qr/.../` — compiled regular expression.
    Regexp,
    /// Used in numeric context (`+`, `-`, `==`, etc.).
    Numeric,
    /// Used in string context (`.`, `eq`, `=~`, etc.).
    String,
    /// Parametric type — a sealed enum where each variant carries
    /// its own data shape (concrete flavors) or wraps an operand
    /// for type-level projections. Per-axis methods on
    /// `ParametricType` (`class_name`) carry per-flavor policy. **Match
    /// invariant: never `_ => …`** — compiler exhaustiveness is
    /// the safety net for the future `Plugin` escape hatch variant.
    /// See `docs/adr/parametric-types.md`.
    Parametric(ParametricType<K>),
    /// Positional container — `my @arr = (...)`, `[1, 'x']`, a call's
    /// passed arguments: a prefix, a rest group and a suffix ([`Seq`]).
    ///
    /// Placed at the END of the enum so bincode-serialized cache
    /// blobs keep their existing variant indices stable. Inserting
    /// new variants in the middle would shift every subsequent
    /// variant's wire-format index and silently misread old blobs.
    Sequence(Seq<K>),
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
    TypeConstraintOf(Option<Box<Value<K>>>),
    /// A value carrying plugin-owned **marks**: facts a plugin minted on
    /// it (a Mojo route's inherited controller) that ride the value
    /// through assignment, chaining and receiver-returning calls. `base`
    /// is what the value IS — dispatch, hover and completion project
    /// through it — and `marks` are opaque to core, which only carries,
    /// overlays and joins them (`docs/adr/brands.md`). Built through
    /// [`Value::branded`], so `marks` is never empty and `base` is
    /// never itself branded. Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    Branded {
        base: Box<Value<K>>,
        marks: Vec<Mark>,
    },
    /// `{ host => 'x', port => 5432 }` — a hash literal with literal
    /// keys, each carrying its value's type when inferable (`None` =
    /// key present, value type unknown). `rest` types the keys it does not
    /// name: a spread (`%$other`) or a dynamic key leaves a rest nothing
    /// types, so an unknown key is not a claimable miss. `->{key}` narrows via
    /// [`Value::key_value_type`]; nesting recurses naturally
    /// (the value's own `HashWithKeys` rides in the box). Kept at the
    /// END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    HashWithKeys {
        keys: SharedKeys<K>,
        rest: Option<KeyRest<K>>,
        form: ListForm,
        /// Whether the code made this container and nobody who held the whole
        /// of it may have blessed it, so it is an object of no class. Said of
        /// what the value refers to, or of the container a list of values was
        /// read out of. It goes with the value through every call, join and
        /// stored answer; a container known by its uses alone, which an
        /// object may be, has it unset (`docs/adr/made-containers.md`).
        made: bool,
    },
    /// `Optional(Box<T>)` — value-or-undef (Type::Tiny `Maybe[T]` /
    /// `Optional[T]`). Produced when an arm/branch fold sees `{T, undef}`:
    /// the join of a concrete arm with an undef arm. `defined $x` /
    /// `blessed $x` narrowing strips it back to `T`. NOT a class itself —
    /// `class_name()` returns `None` (an optional is not *definitely* an
    /// instance), so it cannot dispatch until narrowed. See
    /// `docs/adr/optional-types.md`. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    Optional(Box<Value<K>>),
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
    /// (`docs/adr/flow-narrowing.md`). `of` is where the operand is, for a
    /// function whose string can name a class; the registry lowers it into
    /// `names`, the class the string spells. A `String` to
    /// every other consumer; it means nothing outside the sub that computed
    /// it, so the Surface sees `String`. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    RefTagOf {
        subject: Option<String>,
        site: K::LocalSite,
        via: RefTagFn,
        of: Option<K::LocalSite>,
        /// The class the string spells, as a class value: its class marks
        /// ride along, so `(ref $self)->new` builds on the class the call
        /// was made on, `Self` included. Of an operand known to be no
        /// object, the text it is instead (`'HASH'`, `''`), which names no
        /// class to any reader ([`Value::spelled_class`]).
        names: Option<Box<Value<K>>>,
    },
    /// `A|B`: a value that is one of several types the join could not
    /// put a single type above. Built only by [`join`], so the arms are
    /// canonical: two or more, sorted, deduped, none a union, an
    /// `Optional`, `Undef` or `Unknown` (a maybe-undef union is
    /// `Optional(Union)`), at most [`UNION_WIDTH_CAP`] kinds, and every class
    /// met, one beside its ancestor too ([`Value::uncovered`]). NOT a class (`class_name()` → `None`):
    /// a union is not definitely any one class. Kept at the END for
    /// bincode variant-index stability (bump `EXTRACT_VERSION`).
    Union(UnionArms<K>),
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
    Open(Box<Value<K>>, Beside),
    /// A value that holds itself (a parser node holding the node below it,
    /// a list's tail): the shapes of its cycle, read from one of them. Only
    /// ever what a [`Held`] holds, so nothing reads one without opening it,
    /// and built only by the settlement in `recursion`, so equal recursions
    /// are equal values. `docs/adr/structural-shapes.md`. Kept at the END
    /// for bincode variant-index stability.
    Rec(Recursion<K>),
    /// Inside a [`Recursion`]'s shape, the slot that holds another shape of
    /// the same recursion.
    RecVar(DefIndex),
    /// The value of a pass the registry is still solving, by the pass's
    /// name: an operation on it is a term of the pass's system. The pass
    /// closes over every hold when it ends, so no answer that leaves a query
    /// has one.
    Pending { pass: u32 },
    /// A slot not proven present: an index into a list's rest, a key only
    /// some of a join's arms name. It dispatches, completes and hovers as
    /// the inner (`class_name`, `receiver_arms`), a `defined` guard strips it
    /// (`defined_part`), and only the opt-in `unchecked-index` /
    /// `unchecked-key` lints read the mark. Absence is a fact beside the
    /// value, so the mark sits outermost over any inner, `Open`, `Optional`
    /// and `Unknown` included, and no join takes it off ([`Value::hoped`];
    /// `docs/adr/order-free-solver.md` §The lattice). The inner is never
    /// `Never` or another `Hopefully`
    /// (`docs/adr/sequence-types.md` §Proven and hoped-for slots). Kept at
    /// the END for bincode variant-index stability.
    Hopefully(Box<Value<K>>),
    /// The right side of a slot write, typed only when a read opens the
    /// slot (`docs/adr/lazy-right-sides.md`): the write's expression under
    /// the binders of the query that laid it. Never leaves the registry:
    /// every answer it hands out is forced (`ReducerRegistry::query`). Kept
    /// at the END for bincode variant-index stability.
    Lazy(K::Lazy),
    /// A string whose text the source says (`'Row'`, the `mode` of `mode =>
    /// 1`): `String` to a reader that asks for a string, and the class of
    /// that name to a call made on it ([`Value::into_invocant`]). Unlike a
    /// `ref` string, an object of the class it spells does not take it in:
    /// `$x ? 'Foo' : Foo->new` may be the word. Kept at the END for bincode
    /// variant-index stability.
    Text(String),
    /// An object and what it holds: `on` is the class it is of, `inside` what
    /// its slots hold for good (`docs/adr/object-insides.md`). A class
    /// alone (`ClassName`) is an object nothing is known of inside, so this
    /// stands only where something is: built through [`Value::object_with`],
    /// `on` is never a choice of classes nor an `Object`, and `inside` never
    /// `Unknown` nor an `Object`. Who asks for a class reads `on`; who reads a
    /// slot, `inside`. Kept at the END for bincode variant-index stability.
    Object { on: Box<Value<K>>, inside: Held<K> },
    /// `A&B`: one object that is of several classes at once, as two class
    /// tests that both passed say (`$x->isa('A') && $x->isa('B')`). Built
    /// through [`Value::all_of`]. NOT a class (`class_name()` → `None`), as
    /// no one class answers for it: who asks for its classes reads
    /// [`Value::facts`], all of which hold. Kept at the END for bincode
    /// variant-index stability (`docs/adr/both-classes.md`).
    AllOf(AllOf<K>),
}

/// Which builtin minted a [`Value::RefTagOf`] — what its string can
/// say: `ref` a reftype token or a class, `reftype` only a token, `blessed`
/// only a class.
#[derive(Debug, Clone, Copy, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RefTagFn {
    Ref,
    RefType,
    Blessed,
}

impl RefTagFn {
    /// The string made of a value blessed into nothing, a reference to a
    /// `kind` (`HASH`) or no reference at all. `blessed` and `reftype` give
    /// `undef` where they name nothing, which compares as `''`.
    fn of_unblessed(self, kind: Option<&'static str>) -> &'static str {
        match self {
            RefTagFn::Ref | RefTagFn::RefType => kind.unwrap_or(""),
            RefTagFn::Blessed => "",
        }
    }

    /// Whether `text` is what a reference blessed into nothing says it is:
    /// a fixed constant of Perl, never a class's name.
    pub fn is_reftype(text: &str) -> bool {
        matches!(text, "HASH" | "ARRAY" | "CODE" | "SCALAR" | "REF" | "GLOB" | "LVALUE" | "FORMAT" | "IO" | "VSTRING")
    }

    /// Can the string name a class? `reftype`'s never does.
    pub fn can_name_a_class(self) -> bool {
        match self {
            RefTagFn::Ref | RefTagFn::Blessed => true,
            RefTagFn::RefType => false,
        }
    }
}

/// The arms of an [`Value::Union`]. The field is private so the
/// canonical form is the constructor's job, not every caller's: the one
/// way in is [`join`].
#[derive(Debug, Clone, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnionArms<K: Kinds>(Vec<Value<K>>);

impl<K: Kinds> UnionArms<K> {
    /// Arms already joined with one another, put in the one order a union
    /// is spelled in: a union the engine's own join made, one read out of
    /// the solver and one a rewrite passed over are then one value.
    fn of(mut arms: Vec<Value<K>>) -> Self {
        let order = |a: &Value<K>, b: &Value<K>| readback::arm_order(a, b).then_with(|| a.cmp(b));
        if !arms.is_sorted_by(|a, b| order(a, b).is_le()) {
            arms.sort_by(order);
        }
        UnionArms(arms)
    }
}

impl<K: Kinds> Value<K> {
    /// The value of these arms, already joined with one another: a union, or
    /// the one arm they come to. The right sides still to be typed among them
    /// are one arm, however many, so what a slot carries never grows by an
    /// arm a write.
    pub(super) fn union_of(mut arms: Vec<Value<K>>) -> Self {
        if arms.iter().filter(|a| matches!(a, Value::Lazy(_))).nth(1).is_some() {
            let mut lazy: Option<K::Lazy> = None;
            arms.retain(|a| match a {
                Value::Lazy(l) => {
                    lazy = Some(lazy.take().map_or_else(|| l.clone(), |so_far| K::either_lazy(&so_far, l)));
                    false
                }
                _ => true,
            });
            arms.extend(lazy.map(Value::Lazy));
        }
        match arms.len() {
            1 => arms.pop().expect("one arm"),
            _ => Value::Union(UnionArms::of(arms)),
        }
    }
}

impl<K: Kinds> std::ops::Deref for UnionArms<K> {
    type Target = [Value<K>];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Where what a callable returns is read.
#[derive(Debug, Clone, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Returns<K: Kinds> {
    /// Its body.
    At(K::Attachment),
    /// The type that names it (`Closure(int): Foo`), with no body behind it.
    Stated(Signature<K>),
}

/// What the type of a callable says beside its parts.
#[derive(Debug, Clone, Default, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CallableForm {
    /// The class it is an object of, where the type names one (php's
    /// `Closure(int): Foo`, not `callable(int): Foo`).
    pub on: Option<String>,
    /// Whether it may take more than the type lists.
    pub open: bool,
}

/// What a callable takes, in order, and then what it returns, a part nothing
/// says `Unknown`.
#[derive(Debug, Clone, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Signature<K: Kinds> {
    pub(super) parts: Vec<Value<K>>,
    pub(super) form: CallableForm,
}

impl<K: Kinds> Signature<K> {
    pub fn takes(&self) -> &[Value<K>] {
        self.parts.split_last().map_or(&[], |(_, takes)| takes)
    }

    pub fn form(&self) -> &CallableForm {
        &self.form
    }

    pub fn returns(&self) -> &Value<K> {
        self.parts.last().unwrap_or(&Value::Unknown)
    }
}

/// Concrete parametric flavors: each carries the data its semantics need.
/// Type-level operators over one are the deferred side's (`ParametricOp`).
///
/// **Match invariant: never `_ => …` arms.** Every consumer
/// explicitly handles every variant. The compiler enforces this
/// when the (deferred) `Plugin` escape hatch lands.
#[derive(Debug, Clone, PartialEq, Hash, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ParametricType<K: Kinds> {
    /// A template/generic instance — `Box<Widget> b;` peeled from its
    /// declared-type spelling. `base` is the unqualified template name
    /// (`Box`) — the dispatch axis, so member gd / completion / refs
    /// resolve through the SAME `Member`/ancestor machinery a
    /// plain class uses. `args` ride along un-consumed (each is a
    /// `ClassName(canonical spelling)` leaf or a nested `Instance`):
    /// they are the substitution witness instantiation-aware typing
    /// consumes, and what finds a specialization
    /// (`Value::dispatch_ladder`); nothing here interprets them.
    Instance { base: String, args: Vec<Value<K>> },
}

/// The shapes of one cycle (`defs`), read from `root`. A slot of a def that
/// holds another shape of the cycle holds its [`DefIndex`]; any other slot
/// holds a value complete in itself. Built only by [`Graph`], so the defs
/// are minimal and in canonical order, and the fields stay private: nothing
/// outside this module can make one, or read into one without opening it.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Recursion<K: Kinds> {
    defs: Shared<Value<K>>,
    root: u32,
    names: DefNames<K>,
}

impl<K: Kinds> Recursion<K> {
    /// The recursion of `defs`, read from the first, by the names `names`
    /// gives them for the digest they have.
    fn named(defs: Vec<Value<K>>, names: impl FnOnce(u64) -> Vec<Option<DefName<K>>>) -> Self {
        let defs = Shared::new(defs);
        let names = DefNames::of(names(defs.digest()));
        Recursion { defs, root: 0, names }
    }
}

impl<K: Kinds> std::fmt::Debug for Recursion<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recursion<K>").field("defs", &self.defs).field("root", &self.root).finish()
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
pub struct DeclSite<K: Kinds> {
    pub file: std::path::PathBuf,
    pub span: K::Site,
}

/// A [`RecName`] with the site of its declaration, where the pass that
/// minted it knew one. Of several a shape may go by it takes the least
/// (`named`), so the order is one the source fixes: a sub before a variable,
/// then by where each is first filled, and one that is nowhere by its text.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DefName<K: Kinds> {
    pub name: RecName,
    pub site: Option<DeclSite<K>>,
    /// Where it is first given something: the declaration, unless that only
    /// declares it, as `my ($was, $node)` says nothing of which comes first.
    #[serde(default)]
    pub filled: Option<K::Site>,
}

impl<K: Kinds> DefName<K> {
    pub fn new(name: RecName, site: Option<DeclSite<K>>) -> Self {
        DefName { name, site, filled: None }
    }
}

impl<K: Kinds> Ord for DefName<K> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        fn place<K: Kinds>(n: &DefName<K>) -> impl Ord + '_ {
            let file = n.site.as_ref().map(|s| &s.file);
            (matches!(n.name, RecName::Variable(_)), file.is_none(), file, n.filled.is_none(), n.filled, &n.name, &n.site)
        }
        place(self).cmp(&place(other))
    }
}

impl<K: Kinds> PartialOrd for DefName<K> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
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
struct DefNames<K: Kinds>(Option<Shared<Option<DefName<K>>>>);

impl<K: Kinds> HoldsShared for Option<DefName<K>> {
    type Joined = ();
    fn holds_shared(&self) -> bool {
        false
    }
}

impl<K: Kinds> DefNames<K> {
    fn of(names: Vec<Option<DefName<K>>>) -> Self {
        DefNames(names.iter().any(Option::is_some).then(|| Shared::new(names)))
    }

    fn get(&self, i: u32) -> Option<&DefName<K>> {
        self.0.as_ref()?.get(i as usize)?.as_ref()
    }
}

impl<K: Kinds> PartialEq for DefNames<K> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl<K: Kinds> Eq for DefNames<K> {}

impl<K: Kinds> PartialOrd for DefNames<K> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<K: Kinds> Ord for DefNames<K> {
    fn cmp(&self, _: &Self) -> std::cmp::Ordering {
        std::cmp::Ordering::Equal
    }
}

impl<K: Kinds> std::hash::Hash for DefNames<K> {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

/// A shape of the enclosing [`Recursion`], by its place in `defs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DefIndex(u32);

impl DefIndex {
    /// The index as its wire form spells it.
    fn from_wire(i: u32) -> DefIndex {
        DefIndex(i)
    }

    pub fn get(self) -> u32 {
        self.0
    }
}

