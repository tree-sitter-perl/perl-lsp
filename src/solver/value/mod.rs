//! The value the engine reads and writes, generic over what only the engine
//! has rules for (`Kinds`): the lattice's own kinds (units, classes, keyed
//! shapes, sequences, unions, recursions, the absence marks) are here, and
//! an engine kind carries its payload as `K`'s types.

use super::keyed::KeyedList;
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

pub mod fit;
pub mod focus;
pub mod questions;
pub mod join;
pub mod list;
pub mod lower;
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
/// number of times, then a suffix (`docs/adr/sequence-types.md`). The slots
/// are one shared list, prefix then rest group then suffix, so a walk over a
/// sequence's slots is one walk over one list. No rest group means the length
/// is exact.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "SeqWire<K>", from = "SeqWire<K>")]
pub struct Seq<K: Kinds> {
    slots: SharedSeq<K>,
    rest: u32,
    suffix: u32,
    pub form: ListForm,
}

/// [`Seq`] on the wire: an exact tuple, the common one, spends one byte on
/// its layout.
#[derive(Serialize, Deserialize)]
struct SeqWire<K: Kinds> {
    slots: SharedSeq<K>,
    layout: Option<(u32, u32)>,
    form: ListForm,
}

impl<K: Kinds> From<Seq<K>> for SeqWire<K> {
    fn from(s: Seq<K>) -> Self {
        let layout = (s.rest != 0 || s.suffix != 0).then_some((s.rest, s.suffix));
        SeqWire { slots: s.slots, layout, form: s.form }
    }
}

impl<K: Kinds> From<SeqWire<K>> for Seq<K> {
    fn from(w: SeqWire<K>) -> Self {
        Seq::from_wire_parts(w.slots, w.layout, w.form)
    }
}

impl<K: Kinds> Seq<K> {
    /// A sequence as its wire form spells it (`SeqWire`): built as it
    /// stands, no slot read.
    fn from_wire_parts(slots: SharedSeq<K>, layout: Option<(u32, u32)>, form: ListForm) -> Self {
        // A layout past its slots is no layout this code wrote: read it exact
        // rather than slice out of bounds.
        let (rest, suffix) = layout.filter(|(r, s)| *r > 0 && (*r as usize) + (*s as usize) <= slots.len()).unwrap_or((0, 0));
        Seq { slots, rest, suffix, form }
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
                | Value::Pending { so_far: None, .. }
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
    CodeRef { return_edge: Option<K::Attachment> },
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
    /// (`docs/adr/flow-narrowing.md`). `of` is the operand's value, for a
    /// function whose string can name a class; the registry lowers it into
    /// `names`, the class the string spells, and a class name meets its
    /// class in the join (`Subsumption::ClassNameIsClass`). A `String` to
    /// every other consumer; it means nothing outside the sub that computed
    /// it, so the Surface sees `String`. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    RefTagOf {
        subject: Option<String>,
        site: K::Site,
        via: RefTagFn,
        of: Option<K::Attachment>,
        /// The class the string spells, as a class value: its class marks
        /// ride along, so `(ref $self)->new` builds on the class the call
        /// was made on, `Self` included.
        names: Option<Box<Value<K>>>,
    },
    /// `A|B`: a value that is one of several types the join could not
    /// put a single type above. Built only by [`join`], so the arms are
    /// canonical: two or more, sorted, deduped, none a union, an
    /// `Optional`, `Undef` or `Unknown` (a maybe-undef union is
    /// `Optional(Union)`), no class beside one of its ancestors, and at
    /// most [`UNION_WIDTH_CAP`]. NOT a class (`class_name()` → `None`):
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
    Open(Box<Value<K>>),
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
        so_far: Option<Box<Value<K>>>,
        part: Vec<Read>,
    },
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
pub enum ParametricType<K: Kinds> {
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
    Instance { base: String, args: Vec<Value<K>> },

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
    /// A recursion as its wire form spells it: built as it stands, as its
    /// serde form is.
    fn from_wire_parts(defs: Vec<Value<K>>, root: u32, names: Vec<Option<DefName<K>>>) -> Self {
        Recursion { defs: Shared::new(defs), root, names: DefNames::of(names) }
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
/// minted it knew one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DefName<K: Kinds> {
    pub name: RecName,
    pub site: Option<DeclSite<K>>,
}

impl<K: Kinds> DefName<K> {
    pub fn new(name: RecName, site: Option<DeclSite<K>>) -> Self {
        DefName { name, site }
    }

    /// The one name of a value all of `names` name, whichever is met first:
    /// one text keeps a site only while they all give it, and two texts
    /// name nothing.
    pub fn agreed(names: impl IntoIterator<Item = DefName<K>>) -> Option<Self> {
        let mut names = names.into_iter();
        let mut kept = names.next()?;
        for n in names {
            if n.name != kept.name {
                return None;
            }
            if n.site != kept.site {
                kept.site = None;
            }
        }
        Some(kept)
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

/// One slot of a value's head, by its place there: the part of a pass a
/// read into the pass holds (`Value::Pending::part`). The pass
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

/// This thread's one `T`, made on first ask: what a static would be if a
/// static could be generic (a walk's guard set over `Value<K>` is one per
/// `K`).
pub(crate) fn thread_scratch<T: Default + 'static>() -> std::rc::Rc<T> {
    use std::any::{Any, TypeId};
    thread_local! {
        static SCRATCH: std::cell::RefCell<crate::solver::HashMap<TypeId, std::rc::Rc<dyn Any>>> = Default::default();
    }
    let any = SCRATCH.with(|s| s.borrow_mut().entry(TypeId::of::<T>()).or_insert_with(|| std::rc::Rc::new(T::default())).clone());
    any.downcast::<T>().unwrap_or_else(|_| unreachable!("keyed by its own type"))
}
