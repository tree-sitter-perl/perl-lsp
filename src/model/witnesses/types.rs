//! The witness vocabulary: attachments, sources, payloads, return
//! expressions, observations, and the framework-fact mirror.

use super::*;

// ---- Core witness types ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Witness {
    pub attachment: WitnessAttachment,
    pub source: WitnessSource,
    pub payload: WitnessPayload,
    /// Source location the witness was emitted at — used by the fold for
    /// narrowing (narrowest containing span wins) and temporal ordering
    /// (witnesses past the query point are skipped). Zero-extent span
    /// means a core-synthesized seed with no single source location.
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WitnessAttachment {
    /// Variable-in-scope facts — what `TypeConstraint` indexes
    /// by.
    Variable { name: String, scope: ScopeId },
    /// Result type of a method call, keyed by its index into
    /// `FileAnalysis::refs`. Only `RefKind::MethodCall` refs get
    /// witnesses here (function calls resolve via `Symbol` edges; the
    /// general rvalue axis is `Expr` below). Chain aggregation
    /// (`X->m()->n()`) folds across this axis.
    Expression(RefIdx),
    /// A symbol property ("this sub is a dispatcher").
    Symbol(SymbolId),
    /// Hash key metadata (writes, mutations, derivations).
    HashKey { owner: HashKeyOwner, name: String },
    /// The value of an expression at this span — the one attachment
    /// shape for every rvalue (literals, variable reads, calls,
    /// ternaries, return-arm bodies, implicit-last statements).
    /// Witnesses here are either a direct `InferredType(t)` (literals,
    /// constructors, builtin returns) or an `Edge` to the resolution
    /// target (`Variable` for `$foo`, `Symbol` for a resolved local sub
    /// call, `Expression` for a method call's resolved type, or another
    /// `Expr` for compound expressions). The per-sub fold reads
    /// `Edge(Expr(span))` arms via `Symbol(sub_id)`.
    Expr(Span),
    /// Per-arm return collector for a sub. Each `return EXPR` arm pushes
    /// one `Edge(Expr(body_span))` here; the parent `Symbol(sub_id)`
    /// carries one `Edge(SymbolReturnArm(_))` so consumers querying the
    /// symbol still see arm-fold answers via edge materialization.
    /// Distinct from `Symbol(_)` so `SymbolReturnArmFold` claims by
    /// attachment shape, not source-tag exclusion.
    SymbolReturnArm(SymbolId),
    /// The ways out of a sub that run only where a condition that tests a
    /// value came out as `holds`: together one arm of the sub's, or of the set
    /// under the condition around it (`docs/adr/return-expr.md` §Tests).
    ReturnArmsUnder { sub: SymbolId, cond: Span, holds: bool },
    /// `cond` coming out as `holds`: a value where the values it tests let
    /// it, `Never` where they do not, so that a longer condition names it
    /// instead of repeating its tests (`docs/adr/return-expr.md` §Tests).
    Outcome { cond: Span, holds: bool },
    /// Per-arm collector for a ternary `$c ? A : B`, keyed by the
    /// conditional expression's span. Each arm pushes one
    /// `Edge(Expr(arm_span))` here; the ternary's own `Expr(span)`
    /// carries a single `Edge(BranchArm(span))` so consumers querying
    /// the expression materialize the agreed arm type. Distinct shape
    /// (like `SymbolReturnArm`) so `BranchArmFold` claims by attachment
    /// and the shared `Expr` / `Variable` reducers never see arm
    /// witnesses.
    BranchArm(Span),
    /// A named type alias — a C `typedef`/C++ `using`. "What does the type
    /// spelling `name` resolve to?" A `typedef unsigned short U16` pushes
    /// `TypeName("U16") → InferredType(ClassName("unsigned short"))`; a
    /// `typedef U16 U16b` pushes `TypeName("U16b") → Edge(TypeName("U16"))`,
    /// so the registry chases the alias graph like any other edge (cycles
    /// broken by the shared visited set — `typedef struct sv SV` is
    /// self-referential and must not loop). A declared type at a USE site
    /// (`U16 x;`, `OP* p;`) edges here instead of committing a
    /// `ClassName` value, so struct/primitive aliases resolve through the
    /// same one graph. An unresolved `TypeName(n)` is terminal: it IS a
    /// type named `n` (the `ClassName(n)` fallback in `query_rec_body`),
    /// which keeps a plain struct tag or unknown class resolving to itself.
    /// Cross-file: the alias name is a Class symbol in its defining file,
    /// so `get_cached(name)` recurses into the header's bag (same shape as
    /// the `Member` bridge).
    TypeName(String),
    /// A part of a variable's value (`$self->{a}`, `$h{k}[0]`), named by
    /// what its root binds, so every spelling of the place shares one
    /// attachment and no scope walk is needed. Temporal like `Variable`:
    /// its facts hold over the regions their spans cover. Boxed: a place
    /// is wider than every other attachment, and every witness (and every
    /// payload that names an attachment) is as wide as the widest.
    Place(Box<crate::model::file_analysis::Place>),
    /// A member of an owner: a class's member, or an entry in a package's
    /// or namespace's symbol table (plenty of packages that own one are not
    /// classes). Its identity is `(owner, space, name)`: the owner, the
    /// language's member namespace it lives in (`MemberSpaces`), and its
    /// name. The namespace is part of the identity because a member is
    /// addressed across files by it, where no `SymbolId` reaches: php's
    /// `const X`, `$X` and `X()` on one class are three members.
    ///
    /// `aspect` is the question asked of it. `Returns` is what calling it
    /// yields: the writeback's `Member{C, m} → Edge(Symbol(sid))`, the
    /// arity-keyed arms, plugin bridges. `Holds` is the value stored in it:
    /// a declaration's `Edge` to its declared value, and each write to a
    /// slot no declaration in the writing file owns, arms
    /// `FieldValueReducer` agrees. A read asks `Holds` (`ValueHop`), a call
    /// `Returns`, so python's `obj.m` reads a bound method, never its
    /// return.
    ///
    /// Inheritance composes through `Edge(Member{parent, ..})` witnesses
    /// the builder emits per parent, and the registry's class ladder walks
    /// the owner's candidate files and parents for either aspect.
    ///
    /// A `Holds` member is also where a slot's DOMAIN is voted:
    /// `DomainCompare` witnesses carry the enum a use compares or assigns
    /// it against, and `DomainCoherenceFold` folds them (`op_type:
    /// uint16_t` storage → `opcode` domain), a refinement for human
    /// surfaces that never changes the storage type that flows. The
    /// identity is project-wide; the domain fold gathers per querying file
    /// (`FileAnalysis::field_domain_for_owner`).
    ///
    /// **Plugin-facing.** Rhai manifests build this variant by NAME through
    /// serde: `#{ Member: #{ owner: cls, name: m } }`. A manifest names no
    /// namespace or aspect: it states what a call returns, in the namespace
    /// calls land in untagged (`NamespaceId::CALLABLES`). The old spellings
    /// (`PackageSymbol` / `MethodOnClass`, owner as `package` / `class` /
    /// `pkg`) stay aliased, so a manifest written against them still reads.
    ///
    /// **`package` is a Rhai reserved keyword**: an old manifest that writes
    /// it unquoted (`#{ PackageSymbol: #{ package: cls, name: m } }`) fails
    /// to COMPILE, so the plugin loads not at all — every emission it owns
    /// disappears, not just this edge. `owner` cannot be got wrong.
    #[serde(alias = "PackageSymbol", alias = "MethodOnClass")]
    Member {
        #[serde(alias = "package", alias = "class", alias = "pkg")]
        owner: String,
        #[serde(default)]
        space: crate::model::file_analysis::NamespaceId,
        name: String,
        #[serde(default)]
        aspect: MemberAspect,
    },
    /// The writes to member `name` (in `space`) whose owner the writing
    /// file could not name when it was built: `$self->{k} = …` where
    /// `$self` holds whatever a constructor in another file returned. Each
    /// witness is a `SlotWrite` payload carrying its receiver, and a read
    /// of `Member{X, name, Holds}` takes the writes whose receiver turns
    /// out to be an `X` (`ReducerRegistry::owned_slot_writes`), so the
    /// owner is decided where the index is.
    SlotWrites { space: crate::model::file_analysis::NamespaceId, name: String },
    /// The values of `place` that meet where control paths rejoin: a
    /// collector, like `BranchArm`. `of` is the construct the join belongs
    /// to and `role` which of its meeting points this is, so two joins never
    /// share a key. Each arm is one witness sited where its value leaves the
    /// arm, and an `Edge(Place)` arm reads the place AT that site; the place
    /// itself carries a `Reset` and an `Edge` here at the join point, so a
    /// read past the join folds the arms (`JoinFold`, `docs/adr/cfg-tier.md`).
    /// New variants go at the END for bincode variant-index stability.
    Join { place: Box<crate::model::file_analysis::Place>, of: Span, role: JoinRole },
    /// How running this callable ends: the collector for its `Effect` arms
    /// (a declaration, a plugin's statement, the body's inferred arms).
    /// `Symbol(sid)` asks what calling it yields; this asks whether it comes
    /// back (`docs/adr/cfg-tier.md` §Effects). Kept at the END for bincode
    /// variant-index stability.
    SymbolEffects(SymbolId),
    /// The writes through `place` (`$v->{k} = …`), as `Extend` deltas. Kept
    /// beside the place rather than on it: a write grows only a shape, so a
    /// read of the place lays them over its value only when that value is
    /// one (`ReducerRegistry::materialize`), and a place that holds an
    /// object (`$self`) is read as if they were not there. Kept at the END
    /// for bincode variant-index stability.
    PlaceWrites(Box<crate::model::file_analysis::Place>),
    /// The value written under the key spelled at this span: a literal's
    /// pair (`{ next => $n }`), an element assignment (`$h->{next} = $n`).
    /// One `Edge(Expr(value))` per site, so whose keys the stored value
    /// carries is read off the value where the key's owner is asked
    /// (`FileAnalysis::key_owner`). Kept at the END for bincode
    /// variant-index stability.
    KeyValue(Span),
    /// The arguments this file's calls pass in a slot a plugin's callback
    /// contract names, each a `PassedIn` payload. Filed under the callable
    /// an argument is where it is written as one (`sub {...}`), else under
    /// `None`: what a variable or a `\&name` holds is the value's to say,
    /// asked where a parameter is read (`ReducerRegistry::received`). The
    /// key only narrows the read; every site is checked the same way. Kept
    /// at the END for bincode variant-index stability.
    CallableArgs { callable: Option<SymbolId> },
    /// The uses of the value an attachment reads (a place, a pack's
    /// variable), each a `Used` region: past it the value holds what the
    /// use admits. Kept beside the attachment, as a place's writes are,
    /// since only the meet after the fold reads them (`registry::meet_uses`)
    /// and a read of the attachment never folds them. Kept at the END for
    /// bincode variant-index stability.
    Uses(Box<WitnessAttachment>),
    /// Whether control comes out by any of some of a file's ways out of its
    /// constructs: how the calls on them end, for every place that reads one
    /// value on all of them (`docs/adr/cfg-tier.md` §Ways out). Kept at the
    /// END for bincode variant-index stability.
    ComesOut(crate::model::file_analysis::WayPart),
    /// The right sides one slot may hold, not typed yet: what the slot holds
    /// once each is (`docs/adr/lazy-right-sides.md`). Only the registry asks
    /// it, and no witness is filed under it. Kept at the END for bincode
    /// variant-index stability.
    RightSides(super::RightSides),
    /// What calling a sub written as a value returns, as the value names the
    /// sub wherever it goes. Only a value holds one: the file that wrote the
    /// sub asks its `Symbol` (`WitnessBag::called`). Kept at the END for
    /// bincode variant-index stability.
    HeldSub(HeldSub),
    /// What the callable a stored row is made of writes to `slot` out of what
    /// it is passed, or with `every` all it writes there: what an object the
    /// body makes holds (`docs/adr/object-insides.md`). A question of its
    /// own, so every read of the slot in the body holds one name for it. Only
    /// the registry asks it, and no witness is filed under it. Kept at the
    /// END for bincode variant-index stability.
    WrittenAsCalled { slot: Box<WitnessAttachment>, callable: SymbolId, every: bool },
}

/// Which source text a file's facts were read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SourceMark(u64);

impl SourceMark {
    pub fn of(source: &[u8]) -> Self {
        use std::hash::Hasher;
        // Fixed-key, so a stored value names the same file in every process.
        let mut h = std::collections::hash_map::DefaultHasher::new();
        h.write(source);
        SourceMark(h.finish())
    }
}

/// A name that means something only in the file that wrote it (a sub's
/// number, a place in the text), as a value holds it. A value travels to
/// other files, so the name comes with its file and is handed out only there
/// (`WitnessBag::here`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Local<T> {
    file: SourceMark,
    name: T,
}

/// A sub a value holds.
pub type HeldSub = Local<SymbolId>;

/// A place in the source a value was made at.
pub type HeldSite = Local<crate::model::file_analysis::Span>;

impl<T> Local<T> {
    pub fn new(file: SourceMark, name: T) -> Self {
        Local { file, name }
    }

    /// The source of the file that wrote it.
    pub fn file(&self) -> SourceMark {
        self.file
    }

    pub(super) fn within(self, file: SourceMark) -> Option<T> {
        (self.file == file).then_some(self.name)
    }
}

impl WitnessAttachment {
    /// The variant's name: what a per-kind counter is tagged with.
    pub fn kind_name(&self) -> &'static str {
        match self {
            WitnessAttachment::Variable { .. } => "Variable",
            WitnessAttachment::Expression(_) => "Expression",
            WitnessAttachment::Symbol(_) => "Symbol",
            WitnessAttachment::HashKey { .. } => "HashKey",
            WitnessAttachment::Expr(_) => "Expr",
            WitnessAttachment::SymbolReturnArm(_) => "SymbolReturnArm",
            WitnessAttachment::ReturnArmsUnder { .. } => "ReturnArmsUnder",
            WitnessAttachment::Outcome { .. } => "Outcome",
            WitnessAttachment::BranchArm(_) => "BranchArm",
            WitnessAttachment::TypeName(_) => "TypeName",
            WitnessAttachment::Place(_) => "Place",
            WitnessAttachment::Member { .. } => "Member",
            WitnessAttachment::SlotWrites { .. } => "SlotWrites",
            WitnessAttachment::Join { .. } => "Join",
            WitnessAttachment::SymbolEffects(_) => "SymbolEffects",
            WitnessAttachment::PlaceWrites(_) => "PlaceWrites",
            WitnessAttachment::KeyValue(_) => "KeyValue",
            WitnessAttachment::CallableArgs { .. } => "CallableArgs",
            WitnessAttachment::Uses(_) => "Uses",
            WitnessAttachment::ComesOut(_) => "ComesOut",
            WitnessAttachment::RightSides(_) => "RightSides",
            WitnessAttachment::HeldSub(_) => "HeldSub",
            WitnessAttachment::WrittenAsCalled { .. } => "WrittenAsCalled",
        }
    }
}

/// Which of a construct's meeting points a `Join` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum JoinRole {
    /// Past a branching construct: the arms that fall through.
    After,
    /// The value entering a construct, where an arm written after another
    /// begins and at a test written after the code it guards (`… if $c`),
    /// which runs first.
    ArmStart,
    /// Where a loop tests: the value entering it, and each pass's end.
    Head,
    /// Past a loop: where its test fails, and each `break` aimed at it.
    Exit,
    /// Where a body that runs later starts: the value where the body was
    /// made, and after each write from then on.
    Entry,
    /// What a later-running body may leave a place holding, as seen from
    /// outside it: the place after each write the body makes.
    Writes,
    /// An `Entry` whose place a later-running body writes parts of: what
    /// it holds there was made where nothing says when that body runs, so
    /// the place reads open, as past an escape. Kept at the END for bincode
    /// variant-index stability.
    EntryOpen,
    /// A `Writes` join whose body writes parts of the place: past the body
    /// the place holds what it held where the body was made, its parts
    /// open. Kept at the END for bincode variant-index stability.
    WritesOpen,
    /// A loop head read where a guard proves another loop-carried variable
    /// defined: only the head's arms on which that variable may be defined
    /// (each a `WitnessPayload::KeyedArm`), trace partitioning on the key's
    /// definedness (formalisms `Solver/Partition.lean`). Kept at the END
    /// for bincode variant-index stability.
    HeadDefined,
    /// The ways out of a construct that sits in another: part of the joins
    /// that name it, not a value anything reads. It answers uncapped
    /// (`join_part`), so what a read past them finds does not depend on how
    /// the constructs nest, and `Never` where no path comes out of it. Kept
    /// at the END for bincode variant-index stability.
    Shared,
    /// Where an arm starts whose construct's test writes the place: the
    /// ways out of the test that send control there. Its own role, since an
    /// arm that is wholly a branch has that branch's `ArmStart` on the same
    /// span. Kept at the END for bincode variant-index stability.
    Tested,
    /// A run of writes several `Entry` joins have as arms: part of their
    /// joins, uncapped as `Shared` is. Kept at the END for bincode
    /// variant-index stability.
    Run,
    /// The ways out of a construct on which none of its arms run: part of
    /// the joins that name them, as `Shared` is. `A && B && C` that fails
    /// names how `A && B` fails, so a chain of tests lists each once. Kept
    /// at the END for bincode variant-index stability.
    Unrun,
    /// What a callable leaves in a parameter that is its caller's own
    /// variable: the place at each way out of the body. Kept at the END for
    /// bincode variant-index stability.
    Left,
}

impl JoinRole {
    /// Whether it is ways out of a construct that other joins name, never a
    /// value anything reads.
    pub fn names_ways(self) -> bool {
        matches!(self, JoinRole::Shared | JoinRole::Unrun)
    }


    /// Whether its arms say what the place holds after each write some body
    /// makes, whichever runs last.
    pub fn joins_writes(self) -> bool {
        matches!(self, JoinRole::Entry | JoinRole::EntryOpen | JoinRole::Writes | JoinRole::WritesOpen | JoinRole::Run)
    }
}

/// The question a `Member` attachment asks of its member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub enum MemberAspect {
    /// What calling it yields.
    #[default]
    Returns,
    /// The value stored in it.
    Holds,
    /// How calling it ends (`Ends`): the class-keyed twin of
    /// `SymbolEffects`. Kept at the END for bincode variant-index stability.
    Effects,
    /// What calling it yields with this many of the callables that run in
    /// its place (`around`) taken off, outermost first: at 0 what a call of
    /// a wrapped method runs, past the last one the method as declared
    /// (`Returns`). Which they are is the read's to say, for the class
    /// asked: a role's differ by the class that composes it. Kept at the END
    /// for bincode variant-index stability.
    Beneath(u32),
}

bitflags::bitflags! {
    /// The ways evaluating something can end. A set, joined by union: a
    /// callee that may return or may throw has two bits. The empty set is
    /// the BOTTOM — no way of ending derived, which is what a callee on a
    /// cycle is assumed to be while its answer is computed — and is never
    /// "unknown": no evidence is `Ends::all()`, the top, spelled out
    /// (`docs/adr/cfg-tier.md` §Effects).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
    pub struct Ends: u8 {
        /// Control continues after it: a call comes back to its call site.
        const COMPLETES = 1 << 0;
        /// It leaves by something an enclosing handler can catch (`die`, `throw`, `raise`).
        const UNWINDS = 1 << 1;
        /// It leaves and nothing catches it (`exit`, `abort`, `exec`).
        const EXITS = 1 << 2;
        /// It may assign the scalars it was handed: Perl passes a sub its
        /// arguments by alias (`$_[0] = …`, `for (@_) { s/x// }`). Not a
        /// way of ending; carried here so one effect lane answers both.
        const WRITES_ARGS = 1 << 3;
    }
}

impl Ends {
    /// Does control come back? The one question v1 answers precisely: a
    /// set holding `COMPLETES` reads as the top, because nothing yet
    /// carries "may throw" out of a nested call.
    pub fn completes(self) -> bool {
        self.contains(Ends::COMPLETES)
    }
}

/// The wire form is the bare bit set, so a bit added at the tail reads old
/// blobs unchanged.
impl Serialize for Ends {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.bits().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Ends {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        u8::deserialize(d).map(Ends::from_bits_retain)
    }
}

/// What running something does besides yielding a value. Closed and
/// unconditional; each variant joins its own way (`EffectFold`), so a
/// later variant (a write through a parameter) brings its own join rather
/// than borrowing `Ends`' union.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Effect {
    /// How it ends.
    Ends(Ends),
    /// How a declaration says it ends (`never`, `NoReturn`, `[[noreturn]]`):
    /// at equal source priority it stands over the inferred arms.
    Declared(Ends),
}

impl WitnessAttachment {
    /// What calling `name` on `owner` yields, in the namespace calls land
    /// in untagged.
    pub fn returns_of(owner: impl Into<String>, name: impl Into<String>) -> WitnessAttachment {
        WitnessAttachment::Member {
            owner: owner.into(),
            space: crate::model::file_analysis::NamespaceId::CALLABLES,
            name: name.into(),
            aspect: MemberAspect::Returns,
        }
    }

    /// `MemberAspect::Beneath` of `name` on `owner`.
    pub fn beneath(owner: impl Into<String>, name: impl Into<String>, off: u32) -> WitnessAttachment {
        WitnessAttachment::Member {
            owner: owner.into(),
            space: crate::model::file_analysis::NamespaceId::CALLABLES,
            name: name.into(),
            aspect: MemberAspect::Beneath(off),
        }
    }

    /// How calling `name` on `owner` ends, in the namespace calls land in
    /// untagged.
    pub fn effects_of(owner: impl Into<String>, name: impl Into<String>) -> WitnessAttachment {
        WitnessAttachment::Member {
            owner: owner.into(),
            space: crate::model::file_analysis::NamespaceId::CALLABLES,
            name: name.into(),
            aspect: MemberAspect::Effects,
        }
    }

    /// The value stored in member `name` of `owner`, living in `space`.
    pub fn holds_of(
        owner: impl Into<String>,
        space: crate::model::file_analysis::NamespaceId,
        name: impl Into<String>,
    ) -> WitnessAttachment {
        WitnessAttachment::Member { owner: owner.into(), space, name: name.into(), aspect: MemberAspect::Holds }
    }

    /// What an object of `owner` is as one of `class`, above it: that class
    /// under the type arguments `owner` states (`@extends C<User>`). A
    /// member no source can name, so it is inherited, and found in the file
    /// that declares `owner`, as one is.
    pub fn seen_as(owner: impl Into<String>, class: &str, spaces: &crate::model::file_analysis::MemberSpaces) -> Self {
        WitnessAttachment::holds_of(owner, spaces.values, Self::seen_as_member(class))
    }

    /// What constructing `class` itself gives, under the type arguments its
    /// constructor's decide. A member no source can name, and named for the
    /// class, so a child that says nothing of its own inherits no answer.
    pub fn made_of(class: &str) -> Self {
        WitnessAttachment::returns_of(class, format!("@new {class}"))
    }

    /// The name of the [`seen_as`](WitnessAttachment::seen_as) member.
    pub fn seen_as_member(class: &str) -> String {
        format!("@{class}")
    }
}

impl WitnessAttachment {
    /// A storage location whose facts hold over regions of its lifetime:
    /// a query at a point reads only what reaches that point.
    pub fn is_temporal(&self) -> bool {
        matches!(self, WitnessAttachment::Variable { .. } | WitnessAttachment::Place(_))
    }

    /// Does the bag keep this attachment's witnesses in source order once it
    /// has enough of them? A temporal read windows by it; a place's part
    /// writes are read from a floor to the read by it.
    pub fn is_ordered(&self) -> bool {
        self.is_temporal() || matches!(self, WitnessAttachment::PlaceWrites(_))
    }

    /// A place code outside the reader's sight may write: an object's
    /// slot, a package variable. What a read takes out of it is open
    /// (`read_from_store`). A member of a namespace its language fixes
    /// (`MemberSpaces::fixed`) is written by its declaration alone, and a
    /// variable of the language's own that holds one kind of value
    /// (`BagContext::variable_holds`) is taken to hold it whoever writes it.
    pub fn is_stored_place(&self, spaces: &crate::model::file_analysis::MemberSpaces, holds: fn(&str) -> Option<crate::model::builtins::Holds>) -> bool {
        use crate::model::file_analysis::Binding;
        match self {
            WitnessAttachment::Member { aspect: MemberAspect::Holds, space, .. } => !spaces.fixed.contains(*space),
            WitnessAttachment::Place(place) => {
                matches!(place.root, Binding::Package(..)) && place.root.runtime_name().and_then(holds).is_none()
            }
            _ => false,
        }
    }

    /// Is the value here the join of EVERY arm on it, so an arm that cannot
    /// be typed leaves the whole untyped? (A return-arm or ternary
    /// collector instead counts the arms it could not type itself.)
    pub fn folds_every_arm(&self) -> bool {
        matches!(self, WitnessAttachment::Join { .. })
    }

    /// Does the fold here join the arms it could type, and so need to know
    /// that an arm came back untyped (`tags::FACT_UNTYPED_ARM`)? An `Undef`
    /// arm says only that the value may be absent: beside an untyped arm it
    /// says nothing of what the value is. A place's live writes are its arms.
    pub fn counts_untyped_arms(&self) -> bool {
        self.is_temporal()
            || matches!(
                self,
                WitnessAttachment::SymbolReturnArm(_) | WitnessAttachment::ReturnArmsUnder { .. } | WitnessAttachment::BranchArm(_) | WitnessAttachment::Member { aspect: MemberAspect::Holds, .. }
            )
    }
    /// Whether this names the evaluation of an expression (its value as it
    /// is computed) rather than a slot that holds values: only an
    /// evaluation can be `Never`.
    pub fn is_evaluation(&self) -> bool {
        matches!(
            self,
            WitnessAttachment::Expr(_)
                | WitnessAttachment::Expression(_)
                | WitnessAttachment::BranchArm(_)
                | WitnessAttachment::SymbolReturnArm(_)
                | WitnessAttachment::ReturnArmsUnder { .. }
                | WitnessAttachment::Outcome { .. }
        )
    }

    /// Does this ask what an expression or a place holds, where a value is
    /// there by the asking, rather than whether anything is there at all (a
    /// member, a parameter)?
    pub fn reads_a_value(&self) -> bool {
        matches!(self, WitnessAttachment::Expr(_) | WitnessAttachment::Expression(_) | WitnessAttachment::Join { .. }) || self.is_temporal()
    }

    /// Does this attachment ask how something ends rather than what it
    /// holds? Its answer is `ReducedValue::Effects`, and an edge to it
    /// carries an effect, never a type.
    pub fn asks_effects(&self) -> bool {
        matches!(
            self,
            WitnessAttachment::SymbolEffects(_) | WitnessAttachment::ComesOut(_) | WitnessAttachment::Member { aspect: MemberAspect::Effects, .. }
        )
    }

    /// Does this attachment state a callable's contract (what it returns,
    /// how it ends), which a declaration can answer in place of its body?
    pub fn states_a_contract(&self) -> bool {
        self.asks_effects()
            || matches!(
                self,
                WitnessAttachment::Symbol(_) | WitnessAttachment::Member { aspect: MemberAspect::Returns, .. }
            )
    }

    /// Does this attachment answer what a callable returns? A cross-file
    /// fan-out asking it, reached again on its own path, answers its name
    /// (`fan_out_node`): the callable calling itself across files.
    pub fn answers_a_return(&self) -> bool {
        matches!(
            self,
            WitnessAttachment::Symbol(_)
                | WitnessAttachment::SymbolReturnArm(_)
                | WitnessAttachment::ReturnArmsUnder { .. }
                | WitnessAttachment::Member { aspect: MemberAspect::Returns | MemberAspect::Beneath(_), .. }
        )
    }

    /// What a value this attachment answers is the value of, for a
    /// recursion closed on it to be written by (`RecName`): a variable, or
    /// what a callable returns — with the declaration's site in `file`,
    /// where the attachment names one declaration. `symbols` are those of
    /// the attachment's own bag (`file`'s); a symbol not among them names
    /// nothing. `bag` says where a variable is first filled.
    pub fn recursion_name(
        &self,
        bag: Option<&WitnessBag>,
        symbols: &crate::model::file_analysis::SymbolTable,
        file: Option<&std::path::Path>,
    ) -> Option<crate::model::file_analysis::DefName> {
        use crate::model::file_analysis::{Binding, DeclSite, DefName, RecName, SymKind, Symbol};
        let symbol = |sid: &SymbolId| symbols.get(sid.0 as usize).filter(|s| s.id == *sid);
        let at = |s: &Symbol| file.map(|f| DeclSite { file: f.to_path_buf(), span: s.selection_span });
        let declared = |s: &Symbol, name: RecName| {
            let filled = bag.filter(|_| s.kind == SymKind::Variable).and_then(|b| b.first_filled(s.id));
            DefName { filled: Some(filled.unwrap_or(s.selection_span)), ..DefName::new(name, at(s)) }
        };
        match self {
            WitnessAttachment::Variable { name, scope } => {
                // The one variable of this name the scope declares; a
                // redeclaration leaves the name without a site.
                let mut decls = symbols.variables_named_in(name, *scope).filter(|s| s.kind == SymKind::Variable);
                let named = RecName::Variable(name.clone());
                Some(match (decls.next(), decls.next()) {
                    (Some(s), None) => declared(s, named),
                    _ => DefName::new(named, None),
                })
            }
            WitnessAttachment::Place(place) | WitnessAttachment::Join { place, .. } if place.path.is_empty() => {
                match &place.root {
                    Binding::Lexical(sid) => symbol(sid).map(|s| declared(s, RecName::Variable(s.name.clone()))),
                    Binding::Package(_, name) => Some(DefName::new(RecName::Variable(name.clone()), None)),
                    Binding::Receiver(_) | Binding::Arguments(_) => None,
                }
            }
            WitnessAttachment::Symbol(sid) | WitnessAttachment::SymbolReturnArm(sid) | WitnessAttachment::ReturnArmsUnder { sub: sid, .. } => {
                symbol(sid).and_then(|s| match s.kind {
                    SymKind::Sub | SymKind::Method => Some(declared(s, RecName::Returns(s.name.clone()))),
                    SymKind::Variable => Some(declared(s, RecName::Variable(s.name.clone()))),
                    _ => None,
                })
            }
            WitnessAttachment::Member { name, aspect: MemberAspect::Returns | MemberAspect::Beneath(_), .. } => {
                Some(DefName::new(RecName::Returns(name.clone()), None))
            }
            _ => None,
        }
    }

    /// Is this the argument array of a callable, or the writes of one?
    pub fn names_arguments(&self) -> bool {
        matches!(self, WitnessAttachment::Place(p) | WitnessAttachment::PlaceWrites(p) if p.is_variable() && matches!(p.root, crate::model::file_analysis::Binding::Arguments(_)))
    }

    /// The binding whose whole value this attachment states facts about.
    pub fn variable_binding(&self) -> Option<&crate::model::file_analysis::Binding> {
        match self {
            WitnessAttachment::Place(p) if p.is_variable() => Some(&p.root),
            _ => None,
        }
    }
}

/// Index into `FileAnalysis::refs`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Ord, Eq, Hash, Serialize, Deserialize)]
pub struct RefIdx(pub u32);

/// Source tag of the builder's write markers (`WitnessPayload::Reset`) —
/// provenance only; the payload carries the meaning.
pub const RESET_SOURCE: &str = "reset";

/// Source tag of the joins `assemble_joins` mints, the point's and the arms'.
pub const JOIN_SOURCE: &str = "join";
/// Provenance of an arm of how a callable ends, inferred from its body.
pub const EFFECT_ARM_SOURCE: &str = "effect_arm";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WitnessSource {
    /// Named builder pass — "signature_extraction", "narrowing", …
    Builder(String),
    /// Plugin id.
    Plugin(String),
    /// Post-build enrichment source.
    Enrichment(String),
    /// Derived from another ref — rename transport chases these as a DAG.
    DerivedFrom(RefIdx),
}

/// What a guard's proof says of the value it tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Proves {
    /// A type, whatever the value was (`isa`, `instanceof`): true together
    /// with what other guards state of it.
    States,
    /// What the test left of the value it read (`defined`, `ref $x eq
    /// 'HASH'`). The read already stood under every guard around it, and may
    /// rest on a guess, so it adds nothing to another guard.
    Narrows,
}

impl WitnessPayload {
    /// What a site that leaves a variable what it held, or something more,
    /// adds alone (`Extraction::HeldOr`): what the call it is handed to
    /// leaves in it, or the type a comment says.
    pub(crate) fn added(&self) -> Option<WitnessPayload> {
        match self {
            WitnessPayload::Invoke { .. } => Some(self.clone()),
            WitnessPayload::Composite(c) => match &**c {
                Composite::Claimed { says, .. } => Some(WitnessPayload::Composite(Box::new(Composite::Claimed { says: says.clone(), of: None }))),
                _ => None,
            },
            _ => None,
        }
    }

    /// The proof beside a guard's region that holds this payload.
    pub fn proof(&self) -> WitnessPayload {
        WitnessPayload::Proof(match self {
            WitnessPayload::Projected { step: ProjectionStep::ConstrainedInner, .. } => Proves::States,
            WitnessPayload::Projected { .. } => Proves::Narrows,
            _ => Proves::States,
        })
    }

    /// This, where the same test proves `other` too: the types both state
    /// hold together, and one that states a type says more than one that
    /// only narrows the value it read.
    pub fn prove_too(&mut self, other: &WitnessPayload) {
        match (&mut *self, other) {
            (WitnessPayload::InferredType(t), WitnessPayload::InferredType(u)) => {
                if let Some(both) = t.handed_on().both(u.handed_on(), &crate::solver::order::Unordered) {
                    *t = BagType::of(both);
                }
            }
            (held, other) => {
                if held.proof() == WitnessPayload::Proof(Proves::Narrows) && other.proof() == WitnessPayload::Proof(Proves::States) {
                    *held = other.clone();
                }
            }
        }
    }
}

impl WitnessPayload {
    /// Where the arm of a join this is leads, past the gates it stands behind.
    pub(super) fn arm_target(&self) -> Option<&WitnessAttachment> {
        match self {
            WitnessPayload::Edge(to) => Some(to),
            WitnessPayload::Gated { arm: Some(arm), .. } => arm.arm_target(),
            WitnessPayload::Tested(c) => c.arm.arm_target(),
            _ => None,
        }
    }

    /// Does this witness BIND the variable's value — a type, a class
    /// assertion, a first-param or bless witness — as opposed to observing
    /// its use (a deref, a numeric context)? The reset rule and the
    /// scope-binding walk ask this one question.
    pub fn binds_value(&self) -> bool {
        match self {
            // A declared binding holds a value from its declaration on,
            // though the bound is not that value.
            WitnessPayload::InferredType(_) | WitnessPayload::OverInvocant(_) | WitnessPayload::Bound { .. } | WitnessPayload::Composite(_) | WitnessPayload::Blessed { .. } | WitnessPayload::Kept(_) => true,
            _ => false,
        }
    }
}

impl WitnessPayload {
    /// Does a temporal read decide this witness by position alone? The live
    /// window (`LiveWindow`) admits it at or after the latest write before
    /// the read and retires it otherwise; no reducer reads it past that, and
    /// an edge it does not admit is never chased. `WitnessBag::live_at`
    /// skips the ones the window retires, so a payload a reducer reads
    /// outside the window — or that the chase lowers wherever it sits — is
    /// not windowed. Exhaustive, so a new payload has to answer.
    pub fn is_windowed(&self) -> bool {
        match self {
            WitnessPayload::Edge(_)
            | WitnessPayload::Reset
            | WitnessPayload::Unbind
            | WitnessPayload::InferredType(_)
            | WitnessPayload::OverInvocant(_)
            | WitnessPayload::Composite(_)
            | WitnessPayload::Blessed { .. }
            | WitnessPayload::Starts { .. }
            | WitnessPayload::Kept(_)
            | WitnessPayload::Projected { .. } => true,
            WitnessPayload::ReturnExpr(_)
            | WitnessPayload::Used { .. }
            | WitnessPayload::Invoke { .. }
            | WitnessPayload::Tuple(_)
            | WitnessPayload::Extend(_)
            | WitnessPayload::Fact { .. }
            | WitnessPayload::Derivation
            | WitnessPayload::Custom { .. }
            | WitnessPayload::DomainCompare { .. }
            | WitnessPayload::BrandOverlay { .. }
            | WitnessPayload::MarksFrom { .. }
            | WitnessPayload::FreeValue { .. }
            | WitnessPayload::Effect(_)
            | WitnessPayload::EvaluatedBefore(_)
            | WitnessPayload::EvaluatedAfter(_)
            | WitnessPayload::Bound { .. }
            | WitnessPayload::Proof(_)
            | WitnessPayload::SlotWrite { .. }
            | WitnessPayload::TagGuard(_)
            | WitnessPayload::PassedIn(_)
            | WitnessPayload::RunsWith(_)
            | WitnessPayload::Receives { .. }
            | WitnessPayload::Code(_)
            | WitnessPayload::Parameter(_)
            | WitnessPayload::Constructs(_)
            | WitnessPayload::MayBe(_) => false,
            WitnessPayload::Gated { arm, .. } => arm.as_ref().is_some_and(|a| a.is_windowed()),
            WitnessPayload::Where { then, otherwise, .. } => then.is_windowed() || otherwise.as_ref().is_some_and(|a| a.is_windowed()),
            WitnessPayload::ArgWritten { arm, .. } | WitnessPayload::KeyedArm { arm, .. } => arm.is_windowed(),
            WitnessPayload::Demanded(d) => d.arm.is_windowed(),
            WitnessPayload::Tested(c) => c.arm.is_windowed(),
            WitnessPayload::ScalarOf { .. } => true,
        }
    }

    /// Whether an undef passes the test that proves this. A use that makes a
    /// container of an undef leaves a value the test never read.
    pub fn holds_of_undef(&self) -> bool {
        match self {
            WitnessPayload::InferredType(ty) => ty.may_be_undef(),
            WitnessPayload::Projected { step: ProjectionStep::Admits(Use::Failed(_)), .. } => true,
            WitnessPayload::Projected { step: ProjectionStep::Compared(texts), .. } => texts.admits(""),
            _ => false,
        }
    }

    /// Whether this, what a test proves of `place`, only rules values out of
    /// a part of a variable. That is a use of it: what the part holds is its
    /// container's to say, and the container goes on learning of it past the
    /// test (`$h->{x}{k}`), which the value the test read does not show.
    pub fn is_use_of(&self, place: &crate::model::file_analysis::Place) -> bool {
        let narrows = matches!(self, WitnessPayload::Projected { base: WitnessAttachment::Expr(_), step: ProjectionStep::Admits(_) });
        narrows && !place.is_variable()
    }
}

impl Witness {
    /// What a test leaves of `place` over `region`, as the fact that says it.
    pub fn tested(place: &crate::model::file_analysis::Place, payload: WitnessPayload, region: crate::model::file_analysis::Span, source: WitnessSource) -> Witness {
        let of = WitnessAttachment::Place(Box::new(place.clone()));
        let is_use = payload.is_use_of(place);
        match payload {
            WitnessPayload::Projected { step: ProjectionStep::Admits(needs), .. } if is_use => {
                let operand = crate::model::file_analysis::Span { start: region.start, end: region.start };
                Witness { attachment: WitnessAttachment::Uses(Box::new(of)), source, payload: WitnessPayload::Used { needs, operand }, span: region }
            }
            payload => Witness { attachment: of, source, payload, span: region },
        }
    }

    /// The place a fact says something of: the one it stands on, or the one a
    /// test proves a use of (`tested`). What a use of its own leaves (a deref
    /// says it derefs) is no word on what the place holds.
    pub fn place_told(&self) -> Option<&crate::model::file_analysis::Place> {
        let on = match (&self.attachment, &self.payload) {
            (WitnessAttachment::Uses(of), WitnessPayload::Used { operand, .. }) if operand.start == operand.end => of,
            (on, payload) if payload.is_stated() || matches!(payload, WitnessPayload::Projected { .. } | WitnessPayload::Blessed { .. } | WitnessPayload::Edge(WitnessAttachment::Join { .. })) => on,
            _ => return None,
        };
        match on {
            WitnessAttachment::Place(place) => Some(place),
            _ => None,
        }
    }

    /// Where the guard this is the fact of read its subject, when that guard
    /// narrows what it read (`Proves::Narrows`) and this answers
    /// all that read knew: a fact holding there from before this one says
    /// nothing this one does not. `None` for one that states a type of its own
    /// or may answer nothing (`Unstripped`), whose neighbours still speak, and
    /// for a guard written after what it guards (`… if ref and $_->isa('A')`),
    /// whose facts all hold from one place and speak side by side.
    pub fn restates_from(&self) -> Option<Point> {
        use ProjectionStep as P;
        let from = match &self.payload {
            WitnessPayload::Projected { base: WitnessAttachment::Expr(read), step: P::Compared(_) | P::Admits(_) | P::Every(_) | P::Defined(Unstripped::Itself) } => Some(read.start),
            WitnessPayload::Edge(WitnessAttachment::Join { of, role: JoinRole::After, .. }) => Some(of.start),
            _ => None,
        };
        from.filter(|&from| from < self.span.start)
    }
}

impl WitnessPayload {
    /// Every attachment this payload reaches, mutably — edge targets, call
    /// operands, and the attachments inside a carried type. Exhaustive so a
    /// new attachment-bearing shape can't be skipped by a span rewrite.
    #[cfg(feature = "pack-langs")]
    pub fn for_each_attachment_mut(&mut self, f: &mut dyn FnMut(&mut WitnessAttachment)) {
        match self {
            WitnessPayload::Edge(t)
            | WitnessPayload::Projected { base: t, .. }
            | WitnessPayload::ScalarOf { of: t, .. }
            | WitnessPayload::Starts { from: t, .. }
            | WitnessPayload::Kept(t)
            | WitnessPayload::MayBe(t) => f(t),
            WitnessPayload::Constructs(c) => c.fills.iter_mut().for_each(|fill| {
                if let Some(Otherwise { from: FillFrom::Value(t), .. }) = &mut fill.otherwise {
                    f(t);
                }
            }),
            WitnessPayload::Bound { ty, .. } => ty.for_each_attachment_mut(f),
            WitnessPayload::Used { .. } => {}
            WitnessPayload::Tuple(ts) => ts.iter_mut().for_each(|t| f(&mut t.value)),
            WitnessPayload::SlotWrite { receiver, value } => {
                f(receiver);
                value.for_each_attachment_mut(f);
            }
            WitnessPayload::MarksFrom { from, .. } => f(from),
            WitnessPayload::TagGuard(g) => {
                f(&mut g.tag);
                g.proves.for_each_attachment_mut(f);
            }
            WitnessPayload::Composite(c) => c.for_each_attachment_mut(f),
            WitnessPayload::Blessed { held, class } => {
                f(held);
                class.for_each_attachment_mut(f);
            }
            WitnessPayload::Extend(x) => x.for_each_attachment_mut(f),
            WitnessPayload::Invoke { callee, receiver, args, .. } => {
                match callee {
                    Callee::Value(t) | Callee::Held { method: t, .. } | Callee::Runs(t) => f(t),
                    Callee::Method { .. } | Callee::Function { .. } | Callee::Construct { .. } | Callee::Package { .. } | Callee::Bare { .. } | Callee::Code(_) | Callee::Overload { .. } => {}
                }
                if let Some(t) = receiver {
                    f(t);
                }
                for arg in args.iter_mut().flatten() {
                    f(arg.value_mut());
                }
            }
            WitnessPayload::InferredType(t) | WitnessPayload::OverInvocant(t) => t.handed_on_mut().for_each_attachment_mut(f),
            WitnessPayload::ReturnExpr(r) => r.for_each_attachment_mut(f),
            WitnessPayload::Gated { gates, arm } => {
                gates.iter_mut().for_each(|g| f(g));
                if let Some(a) = arm {
                    a.for_each_attachment_mut(f);
                }
            }
            WitnessPayload::Where { then, otherwise, .. } => {
                then.for_each_attachment_mut(f);
                if let Some(a) = otherwise {
                    a.for_each_attachment_mut(f);
                }
            }
            WitnessPayload::ArgWritten { call: key, arm } | WitnessPayload::KeyedArm { key, arm } => {
                f(key);
                arm.for_each_attachment_mut(f);
            }
            WitnessPayload::Demanded(d) => d.arm.for_each_attachment_mut(f),
            WitnessPayload::Tested(c) => {
                c.tests.iter_mut().for_each(|(value, _)| f(value));
                c.arm.for_each_attachment_mut(f)
            }
            WitnessPayload::PassedIn(p) => {
                f(&mut p.value);
                if let Some((receiver, _)) = &mut p.receiver {
                    f(receiver);
                }
                p.args.iter_mut().for_each(|a| f(a.value_mut()));
            }
            WitnessPayload::RunsWith(r) => f(&mut r.value),
            WitnessPayload::Parameter(p) => {
                if let Some(default) = &mut p.default {
                    f(default);
                }
                if let Some(handed) = &mut p.handed {
                    handed.for_each_attachment_mut(f);
                }
            }
            WitnessPayload::Receives { .. }
            | WitnessPayload::Code(_)
            | WitnessPayload::Fact { .. }
            | WitnessPayload::Derivation
            | WitnessPayload::Custom { .. }
            | WitnessPayload::DomainCompare { .. }
            | WitnessPayload::Reset
            | WitnessPayload::Unbind
            | WitnessPayload::BrandOverlay { .. }
            | WitnessPayload::FreeValue { .. }
            | WitnessPayload::Effect(_)
            | WitnessPayload::EvaluatedBefore(_)
            | WitnessPayload::EvaluatedAfter(_)
            | WitnessPayload::Proof(_) => {}
        }
    }
}

impl WitnessPayload {
    /// Every class the value or the return this payload states names. A
    /// payload that routes to a value elsewhere names none: the fact it
    /// routes to does.
    pub fn for_each_class_name(&self, f: &mut dyn FnMut(&str)) {
        match self {
            WitnessPayload::InferredType(t) | WitnessPayload::OverInvocant(t) => t.handed_on().for_each_class_name(f),
            WitnessPayload::ReturnExpr(re) => re.for_each_class_name(f),
            _ => {}
        }
    }

    /// The payload as written, whatever demand or count it runs under: a
    /// guarded arm is still that arm to a reader that asks what the sub or
    /// the choice can hand back (key owners, dumps).
    pub fn written(&self) -> &WitnessPayload {
        match self {
            WitnessPayload::Demanded(d) => d.arm.written(),
            WitnessPayload::Tested(c) => c.arm.written(),
            other => other,
        }
    }
}

impl WitnessPayload {
    /// Every source span this payload carries outside its attachments
    /// (`for_each_attachment_mut` reaches theirs). Exhaustive, so a span a
    /// new payload carries can't be skipped by a span rewrite.
    #[cfg(feature = "pack-langs")]
    pub fn for_each_span_mut(&mut self, f: &mut dyn FnMut(&mut crate::model::file_analysis::Span)) {
        match self {
            WitnessPayload::Used { operand, .. } => f(operand),
            WitnessPayload::EvaluatedBefore(s) | WitnessPayload::EvaluatedAfter(s) => f(s),
            WitnessPayload::TagGuard(g) => {
                f(&mut g.site);
                g.proves.for_each_span_mut(f);
            }
            WitnessPayload::Gated { arm, .. } => {
                if let Some(arm) = arm {
                    arm.for_each_span_mut(f)
                }
            }
            WitnessPayload::Where { then, otherwise, .. } => {
                then.for_each_span_mut(f);
                if let Some(a) = otherwise {
                    a.for_each_span_mut(f);
                }
            }
            WitnessPayload::ArgWritten { arm, .. } | WitnessPayload::KeyedArm { arm, .. } | WitnessPayload::Blessed { class: arm, .. } => arm.for_each_span_mut(f),
            WitnessPayload::Demanded(d) => {
                if let ScalarReads::Of(s) = &mut d.reads {
                    f(s);
                }
                d.arm.for_each_span_mut(f)
            }
            WitnessPayload::Tested(c) => c.arm.for_each_span_mut(f),
            WitnessPayload::ScalarOf { reads: ScalarReads::Of(s), .. } => f(s),
            WitnessPayload::ScalarOf { .. } => {}
            WitnessPayload::Parameter(p) => {
                if let Some(handed) = &mut p.handed {
                    handed.for_each_span_mut(f)
                }
            }
            WitnessPayload::PassedIn(p) => p.place.as_one.iter_mut().for_each(|c| f(&mut c.span)),
            WitnessPayload::RunsWith(_)
            | WitnessPayload::Receives { .. }
            | WitnessPayload::Code(_)
            | WitnessPayload::InferredType(_)
            | WitnessPayload::OverInvocant(_)
            | WitnessPayload::Edge(_)
            | WitnessPayload::ReturnExpr(_)
            | WitnessPayload::Fact { .. }
            | WitnessPayload::Derivation
            | WitnessPayload::Custom { .. }
            | WitnessPayload::Projected { .. }
            | WitnessPayload::DomainCompare { .. }
            | WitnessPayload::Tuple(_)
            | WitnessPayload::Reset
            | WitnessPayload::Invoke { .. }
            | WitnessPayload::BrandOverlay { .. }
            | WitnessPayload::MarksFrom { .. }
            | WitnessPayload::Extend(_)
            | WitnessPayload::FreeValue { .. }
            | WitnessPayload::Bound { .. }
            | WitnessPayload::Proof(_)
            | WitnessPayload::Effect(_)
            | WitnessPayload::SlotWrite { .. }
            | WitnessPayload::Composite(_)
            | WitnessPayload::MayBe(_)
            | WitnessPayload::Starts { .. }
            | WitnessPayload::Kept(_)
            | WitnessPayload::Constructs(_)
            | WitnessPayload::Unbind => {}
        }
    }
}

impl ReturnExpr {
    /// The expressions it is written over, whichever of them a call reads.
    pub fn parts(&self) -> Vec<&ReturnExpr> {
        match self {
            ReturnExpr::Concrete(_) | ReturnExpr::ReceiverOr(_) | ReturnExpr::Receiver | ReturnExpr::Arg(_) => Vec::new(),
            ReturnExpr::Of(_) | ReturnExpr::Passed { .. } => Vec::new(),
            ReturnExpr::Operator(op) => match op {
                ParametricOp::ParamOf { of, .. } | ParametricOp::ListOf(of) => vec![of],
                ParametricOp::InstanceOf { of, args } => std::iter::once(&**of).chain(args).collect(),
                ParametricOp::CallableOf { parts, .. } => parts.iter().collect(),
                ParametricOp::MapOf(of) => vec![&of.0, &of.1],
            },
            ReturnExpr::UnionOnArgs { branches } => branches.iter().map(|(_, r)| r).collect(),
            ReturnExpr::New(of) | ReturnExpr::Called(of) | ReturnExpr::StoredDefault(of) | ReturnExpr::Constrained(of) | ReturnExpr::Read(_, of) | ReturnExpr::As { of, .. } => vec![of],
            ReturnExpr::Run { of, with } => std::iter::once(&**of).chain(with).collect(),
            ReturnExpr::AnyOf(arms) | ReturnExpr::AllOf(arms) => arms.iter().collect(),
            ReturnExpr::Refined { says, under } | ReturnExpr::Filled { says, body: under } | ReturnExpr::Under { of: says, bound: under, .. } => vec![says, under],
            ReturnExpr::Given { default, .. } => default.as_deref().into_iter().collect(),
            ReturnExpr::Picked { picks, otherwise } => picks.iter().chain([&**otherwise]).collect(),
            ReturnExpr::When { of, then, otherwise, is: _ } => vec![of, then, otherwise],
        }
    }

    /// Each parameter it reads from the call, with whether that has a
    /// default.
    pub fn for_each_given(&self, f: &mut dyn FnMut(&Takes, bool)) {
        if let ReturnExpr::Given { takes, default } = self {
            f(takes, default.is_some());
        }
        self.parts().into_iter().for_each(|p| p.for_each_given(f));
    }

    /// The attachments inside the types this expression names.
    #[cfg(feature = "pack-langs")]
    pub fn for_each_attachment_mut(&mut self, f: &mut dyn FnMut(&mut WitnessAttachment)) {
        match self {
            ReturnExpr::Concrete(t) | ReturnExpr::ReceiverOr(t) => t.handed_on_mut().for_each_attachment_mut(f),
            ReturnExpr::Operator(op) => match op {
                ParametricOp::ParamOf { of, .. } | ParametricOp::ListOf(of) => of.for_each_attachment_mut(f),
                ParametricOp::InstanceOf { of, args } => {
                    of.for_each_attachment_mut(f);
                    args.iter_mut().for_each(|r| r.for_each_attachment_mut(f));
                }
                ParametricOp::CallableOf { parts, .. } => parts.iter_mut().for_each(|r| r.for_each_attachment_mut(f)),
                ParametricOp::MapOf(of) => {
                    of.0.for_each_attachment_mut(f);
                    of.1.for_each_attachment_mut(f);
                }
            },
            ReturnExpr::UnionOnArgs { branches } => {
                branches.iter_mut().for_each(|(_, r)| r.for_each_attachment_mut(f))
            }
            ReturnExpr::Of(a) => f(a),
            ReturnExpr::New(of) | ReturnExpr::Called(of) | ReturnExpr::StoredDefault(of) | ReturnExpr::Constrained(of) | ReturnExpr::Read(_, of) | ReturnExpr::As { of, .. } => {
                of.for_each_attachment_mut(f)
            }
            ReturnExpr::Run { of, with } => {
                of.for_each_attachment_mut(f);
                with.iter_mut().for_each(|w| w.for_each_attachment_mut(f));
            }
            ReturnExpr::AnyOf(arms) | ReturnExpr::AllOf(arms) => arms.iter_mut().for_each(|a| a.for_each_attachment_mut(f)),
            ReturnExpr::Passed { known, .. } => known.iter_mut().for_each(|t| t.handed_on_mut().for_each_attachment_mut(f)),
            ReturnExpr::Refined { says, under } | ReturnExpr::Filled { says, body: under } | ReturnExpr::Under { of: says, bound: under, .. } => {
                says.for_each_attachment_mut(f);
                under.for_each_attachment_mut(f);
            }
            ReturnExpr::Given { default, .. } => default.iter_mut().for_each(|d| d.for_each_attachment_mut(f)),
            ReturnExpr::Picked { picks, otherwise } => {
                picks.iter_mut().for_each(|p| p.for_each_attachment_mut(f));
                otherwise.for_each_attachment_mut(f);
            }
            ReturnExpr::When { of, is, then, otherwise } => {
                if let ArgTest::Is(t) | ArgTest::Among(t) = is {
                    t.handed_on_mut().for_each_attachment_mut(f);
                }
                [of, then, otherwise].into_iter().for_each(|e| e.for_each_attachment_mut(f));
            }
            ReturnExpr::Receiver | ReturnExpr::Arg(_) => {}
        }
    }

    /// Every class name the expression states: in the types it names and the
    /// classes its operators build.
    pub fn for_each_class_name(&self, f: &mut dyn FnMut(&str)) {
        match self {
            ReturnExpr::Concrete(t) | ReturnExpr::ReceiverOr(t) | ReturnExpr::When { is: ArgTest::Is(t) | ArgTest::Among(t), .. } => t.handed_on().for_each_class_name(f),
            ReturnExpr::As { class, .. } => f(class),
            ReturnExpr::Passed { known, .. } => known.iter().for_each(|t| t.handed_on().for_each_class_name(f)),
            _ => {}
        }
        self.parts().into_iter().for_each(|p| p.for_each_class_name(f));
    }
}

impl WitnessSource {
    /// Priority for "highest-priority source wins" tie-breaking in
    /// reducers. Plugin overrides dominate everything else (the whole
    /// point of an override is "inference reaches the wrong answer
    /// here"). A declared type is no source: it is a `Bound` payload the
    /// registry caps by.
    pub fn priority(&self) -> u8 {
        match self {
            WitnessSource::Plugin(_) => Self::OVERRIDE_PRIORITY,
            WitnessSource::Builder(_)
            | WitnessSource::Enrichment(_)
            | WitnessSource::DerivedFrom(_) => Self::INFERENCE_PRIORITY,
        }
    }

    /// The priority every inferred (builder / enrichment / derived) source
    /// carries — the floor a source must clear to outrank inference.
    pub const INFERENCE_PRIORITY: u8 = 10;
    /// The priority of a declared override (a plugin manifest's answer):
    /// "inference reaches the wrong answer here", so it short-circuits
    /// every reducer beneath it.
    pub const OVERRIDE_PRIORITY: u8 = 100;

    /// Does this source outrank an inferred answer on the same attachment?
    /// (An override; never a flow guess.)
    pub fn outranks_inference(&self) -> bool {
        self.priority() > Self::INFERENCE_PRIORITY
    }

    /// Is this source a declared override — one that dominates every
    /// other answer on its attachment, whatever else is there?
    pub fn is_override(&self) -> bool {
        self.priority() >= Self::OVERRIDE_PRIORITY
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WitnessPayload {
    /// Final-form type belief — what legacy `TypeConstraint` carries.
    InferredType(BagType),
    /// A type the sub at the site states over the object it is called on:
    /// the invocant it names (`FirstParam`) is the object the call reading
    /// it passes (`registry::bind_invocant`), itself where no call does. The
    /// only invocant a read may rebind; one inside any other value is some
    /// other call's object, handed on as it is.
    OverInvocant(BagType),
    /// Edge fact: "the value at my attachment is whatever resolves at
    /// `target`." The registry materializes these at query time — chase
    /// the target via recursive query, replace the edge with a synthetic
    /// `InferredType` witness preserving source + span, then run reducers
    /// against the materialized list. A cycle guard breaks `A → B → A`.
    Edge(WitnessAttachment),
    /// **Symbol-declarative return type.** A receiver-relative /
    /// arity-relative expression that `ReturnExprReducer` substitutes at
    /// query time using `q.receiver` and `q.arity_hint`. Subsumes both
    /// call-site projection (`T get()` on a `Box<int>` is an `int`) and
    /// arity dispatch (Mojo `has`'s getter/writer
    /// collapse to a single `UnionOnArgs`).
    ///
    /// Attached to `Symbol(_)` (per-sub) and `Member{...}`
    /// (class-keyed). Latest wins, so a plugin override re-publishes over
    /// a build-time inference.
    ReturnExpr(ReturnExpr),
    /// Keyed fact. Family + key + value schema is the reducer's
    /// responsibility.
    Fact { family: String, key: String, value: FactValue },
    /// "This witness's subject derives from another ref." Rename
    /// transport walks these.
    Derivation,
    /// Escape hatch for plugin-defined payloads that don't fit above.
    Custom { family: String, json: String },
    /// Edge fact with a projection: "the value at my attachment is the
    /// `step`-projection of whatever resolves at `base`." Emitted for
    /// `expr->{key}` / `expr->[N]` expressions so the drill participates
    /// in the edge graph — the chase materializes `base` at QUERY time
    /// (when cross-file knowledge like an imported literal's
    /// `HashWithKeys` is in hand) and narrows through the step. Kept at
    /// the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    Projected {
        base: WitnessAttachment,
        step: ProjectionStep,
    },
    /// **Domain evidence** for a `Holds` member: a single use-site where the
    /// slot interacts with a value operand (a comparison `slot == E`, an
    /// assignment `slot = E`, a `switch(slot){case E}`, a typed-arg
    /// position). `Some(enum)` when the operand resolves to an enumerator
    /// (its enum, resolved cross-file before the witness is pushed);
    /// `None` when it does not — an integer literal, arithmetic, a call —
    /// which is COUNTER-evidence: the site still counts in the coherence
    /// vote's denominator, so a slot that is dominantly a plain integer
    /// with a minority enum idiom refuses a domain instead of reporting
    /// 100% confidence. `DomainCoherenceFold` folds every site:
    /// mostly-agree → that domain, truly-mixed → none. Kept at the END for
    /// bincode variant-index stability (bump `EXTRACT_VERSION`).
    DomainCompare { enum_type: Option<String> },
    /// A list written out (`(e1, e2, …)`): the `Values`-form list its
    /// entries give, laid out where it is read (`InferredType::listed`). Entry
    /// types are query-time values (reads, calls, hops), so the list stays
    /// edges, never a baked `Sequence`. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    Tuple(Vec<ListEntry>),
    /// A WRITE to the attachment's variable at this (zero-width) site —
    /// a declaration or a plain assignment alike. `FrameworkAwareTypeFold`
    /// reads it as the cutoff every earlier belief dies at, and as the
    /// value (`Unknown`) only when something was bound before it and
    /// nothing typed lands at or after it: a first binding resets nothing.
    /// The site is the write's own token, and every fact about the
    /// variable that must survive the write — a parameter assertion, a
    /// declared type — is anchored AT its binding site, never before it
    /// (rule #14). Kept at the END for bincode variant-index stability
    /// (bump `EXTRACT_VERSION`).
    Reset,
    /// A CALL: "the value at my attachment is what `callee` returns when
    /// invoked on `receiver` with `args`". Every operand is an attachment
    /// the chase materializes under the query that holds the index, so a
    /// chain is one witness per hop, each naming the previous hop's `Expr`
    /// by key. The receiver's FULL type is substituted (a `Box<int>`
    /// stays one for `ParamOf(Receiver)`); its class only picks the lookup.
    /// `args: None` = not walked (a plugin-emitted ref): no arity, no arg
    /// types. Kept at the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    Invoke { callee: Callee, receiver: Option<WitnessAttachment>, args: Option<Vec<CallArg>>, demand: Option<SiteDemand> },
    /// A plugin's marks on the value at this attachment: whatever the
    /// attachment answers, with `set` laid over namespace `ns`'s marks and
    /// the `drop` keys removed (`InferredType::overlay`). Applies only when
    /// the value is an `on_class` instance, so a plugin that parsed a call
    /// by its method name alone never marks an unrelated class's value.
    /// The registry applies it after reduction, so no reducer claims it
    /// (`docs/adr/brands.md`). Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    BrandOverlay { ns: String, on_class: String, set: Vec<(String, String)>, drop: Vec<String> },
    /// A WRITE THROUGH the attachment's value at this (zero-width) site:
    /// the shape it lands in grows by one key or slot. A delta, never the
    /// grown shape: the registry folds a place's extensions onto the value
    /// standing at each one when the place is read (`docs/adr/structural-shapes.md`
    /// §Mutation is modeled on the shape), so N writes are N witnesses of one
    /// key each, not N copies of a shape that grows to N keys. No reducer
    /// claims it. Kept at the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    Extend(KeyExtension),
    /// A READ of a free name the writing file does not declare: "the value
    /// at my attachment is what the declaration of `name` in `table`
    /// holds", looked up across files by the ladder an unresolved
    /// `Callee::Function` walks (`ReducerRegistry::free_name_cross_file`),
    /// `fallback` as there. A read the file's own declaration answers is an
    /// `Edge` to that declaration's place instead. Kept at the END for
    /// bincode variant-index stability (bump `EXTRACT_VERSION`).
    FreeValue { table: crate::model::file_analysis::NameTable, name: String, fallback: Option<String> },
    /// The expression at this attachment is evaluated before the statement
    /// at `Span`, which comes first in the source: a statement modifier's
    /// condition (`STMT if G`) or loop list (`STMT for LIST`) runs before
    /// `STMT`. A read here asks at its own site, but no fact made inside
    /// that statement reaches it (`ReadPoint::skips`). A sibling of the
    /// read's own payload; no reducer claims it. Kept at the END for bincode
    /// variant-index stability.
    EvaluatedBefore(crate::model::file_analysis::Span),
    /// A BOUND on the attachment's value: what a declaration (`x: int`,
    /// `Foo $p`, `T x;`) says every value it holds is. The type fold reads
    /// it only as "something was bound before"; what the attachment reads
    /// as is the registry's one rule over the bound in force
    /// (`ReducerRegistry::cap_by_bound`, `docs/adr/declared-bounds.md`).
    /// Its evidence and extent are facts about the declaration, minted with
    /// it, so a consumer asks the bound and never the language or the
    /// source. Kept at the END for bincode variant-index stability.
    Bound { ty: BoundType, evidence: Evidence, extent: Extent },
    /// The region witness beside it, at the same attachment and span, is a
    /// guard's PROOF of the value there (`isinstance`, `instanceof`, an
    /// engaged optional): a run-time test, not a write, so a bound reads
    /// it by the guard rule (`ReducerRegistry::cap_by_bound`), and one that
    /// states a type holds with whatever a test inside the region proves
    /// (`FrameworkAwareTypeFold`). Made from the region's payload
    /// ([`WitnessPayload::proof`]). A sibling of the region's own payload, cut with it. Kept at the END
    /// for bincode variant-index stability.
    Proof(Proves),
    /// One write on a `SlotWrites` bucket: the value at `receiver` is the
    /// object written, `value` what the write does to the slot. No reducer
    /// claims it; the `Member` read that adopts it takes `value` as the
    /// member's own witness. Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    SlotWrite { receiver: WitnessAttachment, value: SlotValue },
    /// An effect of evaluating the thing at my attachment: a leaving
    /// expression's own (`Expr(span)`), or one arm of how a callable ends
    /// (`SymbolEffects`, `Member{.., Effects}`). `EffectFold` joins them.
    /// Kept at the END for bincode variant-index stability.
    Effect(Effect),
    /// One path into a join or one arm of how a callable ends, reached only
    /// where control comes back from each call in `gates` (statement-position
    /// calls, each its `Expr`, which says how it ends). The registry drops
    /// it when one does not come back, and otherwise reads it as `arm`; with
    /// no `arm` the path is one its join speaks for nothing on, and the join
    /// answers nothing (`docs/adr/cfg-tier.md` §Effects). Kept at the END for
    /// bincode variant-index stability.
    Gated { gates: Vec<WitnessAttachment>, arm: Option<Box<WitnessPayload>> },
    /// From this site on the place may also hold what the target holds,
    /// whatever is written after: a later-running body's writes, which
    /// reach the place wherever the body is called. Not windowed, so a
    /// later write never retires it; it does not hold inside the body the
    /// target's `Join` is of, where the body's own writes stand in order
    /// (`docs/adr/cfg-tier.md` §Later-running bodies). Kept at the END for
    /// bincode variant-index stability.
    MayBe(WitnessAttachment),
    /// A WRITE that leaves the attachment's variable bound to nothing
    /// (Python's `del x`, the `as` name of an `except` past its handler):
    /// a read of it with this the latest write before it raises, so the
    /// read answers `Never` and every join it reaches drops that path
    /// (`docs/adr/cfg-tier.md` §Unbinding). Kept at the END for bincode
    /// variant-index stability.
    Unbind,
    /// `then` where `question` holds as the reader's context decides it,
    /// else `otherwise` (no witness when there is none): a fact whose
    /// meaning turns on files the builder cannot see (a role contract's
    /// ancestry, an indirect-object site's reading). The registry opens it
    /// per query, so an index reader and an index-free one each get their
    /// own verdict. Kept at the END for bincode variant-index stability.
    Where {
        question: Box<crate::model::file_analysis::Question>,
        then: Box<WitnessPayload>,
        otherwise: Option<Box<WitnessPayload>>,
    },
    /// The plugin `ns`'s marks the value at `from` carries, laid over this
    /// attachment's value when it is an `on_class` instance: the value
    /// inherits them as a `BrandOverlay` would set them. An edge for marks
    /// alone, so the build records where they come from and the query
    /// reads them (`docs/adr/brands.md`). Kept at the END for bincode
    /// variant-index stability.
    MarksFrom { ns: String, on_class: String, from: WitnessAttachment },
    /// `ty`, holding over this region only if the value at `tag`, read at
    /// the region's start, is the tag `ref`/`blessed`/`reftype` computed at
    /// `site` of this attachment's variable: a comparison of a tag to a
    /// literal (`if ($t eq 'HASH')`) narrows the variable it was asked of,
    /// and which tag the comparison reads is the reader's to decide, with
    /// the index (`docs/adr/flow-narrowing.md`). Kept at the END for bincode
    /// variant-index stability.
    TagGuard(Box<TagGuard>),
    /// A value built by a closed rule from other expressions' values, read
    /// at query time: a hash or array literal over its elements, a bitwise
    /// operator over its operands. Stands where an `InferredType` would,
    /// so it binds the value and windows like one. Kept at the END for
    /// bincode variant-index stability.
    Composite(Box<Composite>),
    /// One argument on a `CallableArgs` bucket: what its call passes to
    /// the callable the argument holds. No reducer claims it; a parameter's
    /// `Receives` reads it. Kept at the END for bincode variant-index
    /// stability.
    PassedIn(Box<PassedIn>),
    /// The attachment's variable is parameter `index` of `callable` (0 the
    /// first value the callable receives), so it holds what a call that
    /// passes the callable in a contract's slot passes there. The registry
    /// opens it per read against the file's `CallableArgs`, and it is no
    /// witness at all where no site answers. Kept at the END for bincode
    /// variant-index stability.
    Receives { callable: SymbolId, index: u32 },
    /// A return arm that runs only under some of its caller's demands and
    /// reads by that demand (`docs/adr/return-expr.md` §Demand). Opened
    /// per read against the query's demand; a query with none reads every
    /// arm as written. Kept at the END for bincode variant-index stability.
    Demanded(Box<DemandedArm>),
    /// An expression read as one value where the slot holding it asks for
    /// one: Perl's scalar context, the operator the `scalar` builtin
    /// spells (`docs/adr/return-expr.md` §Demand). The registry applies
    /// `reads` to the value of `of` at every read. Kept at the END for
    /// bincode variant-index stability.
    ScalarOf { of: WitnessAttachment, reads: ScalarReads },
    /// What a call handed a scalar may leave in it (`$_[0] = …` in the
    /// callee): `arm` where the call's callee may write the arguments it is
    /// handed (`Ends::WRITES_ARGS`, the top where nothing says how it
    /// ends), no witness where it writes none. Kept at the END for bincode
    /// variant-index stability.
    ArgWritten { call: WitnessAttachment, arm: Box<WitnessPayload> },
    /// Over its span the attachment's value went through a use: whatever
    /// its facts fold to there, it holds what the use admits
    /// (`InferredType::admitted`). A meet after the fold, so writes past the
    /// use still land. `operand` is where the use reads its subject; a
    /// reader that asks what the use demands of it (hover) reads there as
    /// past the use. Kept at the END for bincode variant-index stability.
    Used { needs: Use, operand: crate::model::file_analysis::Span },
    /// `arm`, standing only where `key` read at the witness's point may be
    /// defined: an arm on which it is surely undef cannot reach the region
    /// a `defined key` guard decides. Kept at the END for bincode
    /// variant-index stability.
    KeyedArm { key: WitnessAttachment, arm: Box<WitnessPayload> },
    /// The expression at this attachment hands on a reference that the
    /// assignment or edit at `Span` stores through: the value handed on is the
    /// place written, so a read here asks past that store. A sibling of the
    /// read's own payload; no reducer claims it. Kept at the END for bincode
    /// variant-index stability.
    EvaluatedAfter(crate::model::file_analysis::Span),
    /// What a plugin says in the file's language: text `n` of the file's
    /// `PluginCode`, read as a call to it with the asker's receiver,
    /// arguments and demand. The value it states is what that sub gives,
    /// so a plugin's claim is typed by whatever types written code. Kept at
    /// the END for bincode variant-index stability.
    Code(Box<Code>),
    /// The attachment's variable is a parameter: it holds what the call that
    /// entered its callable passes it (`docs/adr/return-expr.md`
    /// §Parameters). The registry opens it per read against the query's
    /// arguments, and it is no witness at all where no call entered the
    /// callable. Kept at the END for bincode variant-index stability.
    Parameter(Box<Parameter>),
    /// What `bless` makes: an object of the class `class` says (a stated
    /// one, or the `Projected` class expression) that holds the reference at
    /// `held` as it stood when it was blessed. Kept at the END for bincode
    /// variant-index stability (`docs/adr/object-insides.md`).
    Blessed { held: WitnessAttachment, class: Box<WitnessPayload> },
    /// An arm that runs only where the values its tests read are such as they
    /// let through (`docs/adr/return-expr.md` §Tests). Each is read as it
    /// stands at its test; one still being solved decides in the solver
    /// (`AuxOp::When`). Kept at the END for bincode
    /// variant-index stability.
    Tested(Box<TestedArm>),
    /// What a slot holds until something is put in it (a `has` attribute's
    /// default): read as the edge it is, but no write, so a constructor's
    /// value in the slot still stands (`docs/adr/object-insides.md`).
    /// `called`: `from` names a method the framework calls for it (a
    /// `builder`), so what answers is what that call runs. Kept at the END
    /// for bincode variant-index stability.
    Starts { from: WitnessAttachment, called: bool },
    /// What the object a method runs on holds in this slot; where the call
    /// says nothing of it, what any object of the class may. A field's
    /// variable is this: it is read by name, with no `$self->` to read it
    /// through. Kept at the END for bincode variant-index stability.
    Kept(WitnessAttachment),
    /// The class's part of a constructor nobody wrote (a core `class`'s, a
    /// `has` framework's), on what the class's `new` returns. Kept at the
    /// END for bincode variant-index stability.
    Constructs(Box<Constructs>),
    /// On a `CallableArgs` bucket: every call of a method runs the callable
    /// a value holds too (Moose's `before`). No reducer claims it; who asks
    /// what calls pass the callable does. Kept at the END for bincode
    /// variant-index stability.
    RunsWith(Box<RunsWith>),
}

/// A `WitnessPayload::RunsWith`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunsWith {
    /// The callable is whatever this value holds.
    pub value: WitnessAttachment,
    /// The method whose calls run it, by the package it is looked up from.
    pub package: String,
    pub method: String,
    /// How many values it is passed ahead of those the call passes the
    /// method.
    pub ahead: u32,
}

/// A value a condition tests, and what one outcome of the test leaves it.
pub type ValueTest = (WitnessAttachment, Holds);

/// A `WitnessPayload::Tested` arm.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestedArm {
    /// Every test the arm runs under.
    pub tests: Vec<ValueTest>,
    pub arm: WitnessPayload,
}

/// What a value must be for what stands on it to hold (`AuxOp::When`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Holds {
    /// It may be an object of the class.
    Object(String),
    /// It may be a list of a length these let through.
    Length(crate::model::file_analysis::Lengths),
    /// Read as a string, it may be a text these let through.
    Text(crate::model::file_analysis::Texts),
    /// Some of it nothing types: it may be anything beside what is known.
    Untyped,
    /// It may have come out of a test of its kind this way
    /// (`$x instanceof Dog`, `$x === null`). Kept at the END for bincode
    /// variant-index stability.
    Kind(crate::solver::graph::KindTest),
}

impl Holds {
    pub fn guard(&self) -> crate::solver::graph::Guard {
        use crate::solver::graph::Guard;
        match self {
            Holds::Object(class) => Guard::Object(class.clone()),
            Holds::Length(lengths) => Guard::Length(*lengths),
            Holds::Text(texts) => Guard::Text(texts.clone()),
            Holds::Untyped => Guard::Open,
            Holds::Kind(test) => Guard::Kind(*test),
        }
    }

    /// `guard`, of a value nothing is left to solve in.
    pub fn may_hold(&self, t: &crate::model::file_analysis::InferredType) -> bool {
        match self {
            Holds::Object(class) => t.class_names().any(|c| c == class),
            Holds::Length(lengths) => t.may_have_length(*lengths),
            Holds::Text(texts) => t.may_be_text(texts),
            Holds::Untyped => t.is_open() || !t.is_known(),
            Holds::Kind(test) => t.may_come_out(*test),
        }
    }
}

/// What a caller does with a call's value: Perl's context. Closed, and
/// minted only where the language has it; a call in another language
/// states none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CallDemand {
    List,
    Scalar,
    Void,
}

/// The demand a call site states: its own, or, for a call whose value is
/// the callable's own value (`return $self->all`), the demand the callable
/// was itself asked under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SiteDemand {
    Is(CallDemand),
    Caller,
}

/// A set of caller demands: those a return arm runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DemandSet(u8);

impl DemandSet {
    pub const ALL: DemandSet = DemandSet(0b111);

    pub const fn of(d: CallDemand) -> DemandSet {
        DemandSet(match d {
            CallDemand::List => 1,
            CallDemand::Scalar => 1 << 1,
            CallDemand::Void => 1 << 2,
        })
    }

    pub fn admits(self, d: CallDemand) -> bool {
        self.0 & DemandSet::of(d).0 != 0
    }

    pub fn and(self, other: DemandSet) -> DemandSet {
        DemandSet(self.0 & other.0)
    }

    pub fn or(self, other: DemandSet) -> DemandSet {
        DemandSet(self.0 | other.0)
    }

    pub fn not(self) -> DemandSet {
        DemandSet(!self.0 & DemandSet::ALL.0)
    }
}

/// What an expression gives where one value is asked of it: the scalar
/// operator's rule for the expression's kind. An array gives its count, a
/// comma list its last value, a builtin what its table row says it gives as
/// one value. A `Sequence` cannot say which it was (`[1, 'a']` and
/// `(1, 'a')` read alike), so the build states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScalarReads {
    /// The value itself (a scalar, a reference, a call that reads its own
    /// demand).
    Value,
    /// How many values it holds (`@rows`, `%h`, `grep …`, `() = …`).
    Count,
    /// The value of this expression instead: the last of a comma list.
    Of(crate::model::file_analysis::Span),
    /// The last value of the list it gives (a slice).
    Last,
    /// A value of this kind, whatever the list holds (`reverse` joins a
    /// string, `stat` reports success).
    Gives(OneValueKind),
    /// One value no rule types (`sort`'s is undefined, `unpack`'s the first
    /// it unpacks).
    Unknown,
}

/// The kind of value a `ScalarReads::Gives` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OneValueKind {
    Numeric,
    String,
    Bool,
    /// A number, or undef where the builtin finds nothing (`pos` with no
    /// match, `fileno` of a closed handle, a `getpw*` lookup that misses).
    NumericOrUndef,
    /// A string, or undef at the end or on failure (`readline` at EOF,
    /// `readlink`, `substr` past the end, `readdir` exhausted).
    StringOrUndef,
}

impl OneValueKind {
    pub fn ty(self) -> crate::model::file_analysis::InferredType {
        use crate::model::file_analysis::InferredType;
        match self {
            OneValueKind::Numeric => InferredType::Numeric,
            OneValueKind::String => InferredType::String,
            OneValueKind::Bool => InferredType::Bool,
            OneValueKind::NumericOrUndef => InferredType::Optional(Box::new(InferredType::Numeric)),
            OneValueKind::StringOrUndef => InferredType::Optional(Box::new(InferredType::String)),
        }
    }
}

/// A `WitnessPayload::Demanded` arm.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DemandedArm {
    /// The demands the arm runs under.
    pub runs: DemandSet,
    /// What it gives under scalar demand.
    pub reads: ScalarReads,
    /// The arm as it reads under any other demand.
    pub arm: WitnessPayload,
}

/// A `WitnessPayload::PassedIn`: one argument of a call a callback
/// contract may bind, with what the contract says the callee passes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassedIn {
    /// The argument: the callable is whatever this value holds.
    pub value: WitnessAttachment,
    /// For a member call, the receiver and the class the contract's method
    /// is declared on: the call is the contract's only where the receiver
    /// is an instance of it, which the reader's index decides. `None` for
    /// a free call, which the build bound to the contract's package.
    pub receiver: Option<(WitnessAttachment, String)>,
    /// The slot the contract names and where the argument sits. Read
    /// again only where a call counted as one value could move it
    /// (`SlotPlace::reads_counted_calls`).
    pub slot: crate::model::file_analysis::SlotPlace,
    pub place: crate::model::file_analysis::ArgPlace,
    /// What the call passes, the callable among it: what the callee's code
    /// reads (`$_[0]` the receiver of a member call).
    pub args: Vec<CallArg>,
    /// What the callee passes, by the callable's parameter position.
    pub passes: Vec<Option<Code>>,
}

/// The closed rules a `WitnessPayload::Composite` builds a value by.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Composite {
    /// `{ k => v, … }` / `my %h = (k => v, %d, …)`: a `HashWithKeys` built
    /// from its parts in order: a key carries its value's type (a value no
    /// type names leaves its key untyped), a spread merges the keys of what
    /// it spreads, a later key replacing an earlier one, and a computed key
    /// opens it.
    Hash { parts: Vec<HashPart>, form: crate::model::file_analysis::ListForm },
    /// `[e, …]`: the list its entries give, held by reference.
    Array(Vec<ListEntry>),
    /// `$a |= $b` and the other bitwise assignments: two strings make a
    /// string Perl builds per character, which no caller wants typed;
    /// anything else is the number.
    // TODO(bitwise-feature): under `use feature 'bitwise'` (the v5.28
    // bundle) these are always numeric and `|.=` & co. are the string ops.
    // The feature is known before the code it governs, so this can read a
    // per-scope feature set once the builder records one.
    Bitwise { op: Box<str>, left: WitnessAttachment, right: WitnessAttachment },
    /// `\@a` / `\%h`: a reference to the container `of` reads, the same
    /// list or keyed shape held by reference; a container nothing types is
    /// the bare `ArrayRef` / `HashRef`. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    Reference { of: WitnessAttachment, hash: bool },
    /// A list operator or view over the list `source` gives (`map`,
    /// `grep`, `sort`, `reverse`, `keys`, `values`, `each`); `pass` is what
    /// one pass of a `map` gives. Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    Transform { source: ListEntry, op: crate::model::file_analysis::ListOp, pass: Option<ListEntry> },
    /// A comprehension (`[f(x) for x in xs]`, `{k: v for …}`): a list of
    /// any length each of whose values is `value`, or a map each of whose
    /// keys is `key` and values `value`. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    Each { key: Option<WitnessAttachment>, value: WitnessAttachment, form: crate::model::file_analysis::ListForm },
    /// A concatenation (R's `c(xs, 4)`): each part's values in order, a
    /// value that is no collection counting as one. Kept at the END for
    /// bincode variant-index stability (bump `EXTRACT_VERSION`).
    Concat(Vec<WitnessAttachment>),
    /// `$h{$k}` / `$a[$i]`: the part of the container `of` at the value of
    /// `key` (`ProjectionStep::Lookup`). Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    Lookup { of: WitnessAttachment, key: WitnessAttachment, by: crate::solver::graph::LookupBy },
    /// An operator's value: what the class of an operand answers where it
    /// overloads `op`, `plain` where neither does. `right` is `None` for an
    /// operator of one operand. Kept at the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    Operator { op: Box<str>, left: Option<WitnessAttachment>, right: Option<WitnessAttachment>, plain: BagType },
    /// `/** @var T $x */`: the value `of`, which a comment says is a `says`,
    /// read as the sharper of the two, an empty start as what it is for
    /// ([`claimed`](crate::model::file_analysis::claimed)). Kept at the END
    /// for bincode variant-index stability (bump `EXTRACT_VERSION`). With no
    /// `of`, what the comment says alone.
    Claimed { says: BoundType, of: Option<WitnessAttachment> },
}

/// One entry of a list written out: where its value is, and how many
/// values its syntax gives where nothing types it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListEntry {
    pub value: WitnessAttachment,
    pub gives: crate::model::file_analysis::EntryGives,
}

impl ListEntry {
    /// An entry whose syntax gives one value (a pack's list element).
    pub fn one(value: WitnessAttachment) -> ListEntry {
        ListEntry { value, gives: crate::model::file_analysis::EntryGives::One }
    }
}

/// One part of a `Composite::Hash`, in the order written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HashPart {
    Key(String, WitnessAttachment),
    /// A value whose keys merge in (`%d`, `**d`, `...$a`); a list's pairs,
    /// past its first `past` values (`my ($self, %o) = @_`).
    Spread { of: WitnessAttachment, past: u32 },
    /// A key nothing names (a computed key, a dangling one).
    Open,
}

/// The container a new reference is to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fresh {
    Array,
    Hash,
}

impl Composite {
    /// Whether what this makes a new reference to is a hash or an array;
    /// none where it makes a list or takes another value's.
    pub(super) fn makes_reference(&self) -> Option<Fresh> {
        use crate::model::file_analysis::ListForm;
        Some(match self {
            Composite::Hash { form: ListForm::Ref, .. } | Composite::Each { key: Some(_), form: ListForm::Ref, .. } => Fresh::Hash,
            Composite::Array(_) | Composite::Concat(_) | Composite::Each { key: None, form: ListForm::Ref, .. } => Fresh::Array,
            // The container has a name, and may be blessed through another
            // reference to it.
            Composite::Reference { .. }
            | Composite::Hash { form: ListForm::Values, .. }
            | Composite::Each { form: ListForm::Values, .. }
            | Composite::Transform { .. }
            | Composite::Bitwise { .. }
            | Composite::Operator { .. }
            | Composite::Lookup { .. }
            | Composite::Claimed { .. } => return None,
        })
    }

    /// Where the values it is built from are.
    pub(in crate::model) fn sources(&self) -> Vec<&WitnessAttachment> {
        match self {
            Composite::Hash { parts, .. } => parts
                .iter()
                .filter_map(|p| match p {
                    HashPart::Key(_, v) | HashPart::Spread { of: v, .. } => Some(v),
                    HashPart::Open => None,
                })
                .collect(),
            Composite::Array(entries) => entries.iter().map(|e| &e.value).collect(),
            Composite::Concat(parts) => parts.iter().collect(),
            Composite::Reference { of, .. } => vec![of],
            Composite::Each { key, value, .. } => key.iter().chain([value]).collect(),
            Composite::Transform { source, pass, .. } => [&source.value].into_iter().chain(pass.iter().map(|p| &p.value)).collect(),
            Composite::Bitwise { left, right, .. } => vec![left, right],
            Composite::Operator { left, right, .. } => left.iter().chain(right).collect(),
            Composite::Lookup { of, key, .. } => vec![of, key],
            Composite::Claimed { of, .. } => of.iter().collect(),
        }
    }

    #[cfg(feature = "pack-langs")]
    fn for_each_attachment_mut(&mut self, f: &mut dyn FnMut(&mut WitnessAttachment)) {
        match self {
            Composite::Hash { parts, .. } => parts.iter_mut().for_each(|p| match p {
                HashPart::Key(_, v) | HashPart::Spread { of: v, .. } => f(v),
                HashPart::Open => {}
            }),
            Composite::Array(elems) => elems.iter_mut().for_each(|e| f(&mut e.value)),
            Composite::Concat(elems) => elems.iter_mut().for_each(|e| f(e)),
            Composite::Reference { of, .. } => f(of),
            Composite::Each { key, value, .. } => {
                if let Some(key) = key {
                    f(key);
                }
                f(value);
            }
            Composite::Transform { source, pass, .. } => {
                f(&mut source.value);
                if let Some(pass) = pass {
                    f(&mut pass.value);
                }
            }
            Composite::Bitwise { left, right, .. } => {
                f(left);
                f(right);
            }
            Composite::Lookup { of, key, .. } => {
                f(of);
                f(key);
            }
            Composite::Operator { left, right, .. } => left.iter_mut().chain(right).for_each(f),
            Composite::Claimed { says, of } => {
                says.for_each_attachment_mut(f);
                of.iter_mut().for_each(f);
            }
        }
    }
}

/// A `WitnessPayload::TagGuard`'s condition and what holds where it holds:
/// a type, or the meet a reftype token proves of the tag's operand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagGuard {
    pub tag: WitnessAttachment,
    pub site: crate::model::file_analysis::Span,
    pub proves: WitnessPayload,
}

/// The type a bound states: a type, or an edge into the alias graph
/// (`TypeName`) that the chase resolves like any other edge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BoundType {
    Type(BagType),
    Edge(WitnessAttachment),
    /// Two declarations of one binding: `says`, a comment's, and `under`,
    /// which the language holds the value to (php's `@param User[] $x`
    /// beside `array $x`), read together by
    /// [`refined`](crate::model::file_analysis::refined).
    Refined(Box<RefinedBound>),
}

/// The two halves of a [`BoundType::Refined`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefinedBound {
    pub says: BoundType,
    pub under: BoundType,
}

impl BoundType {
    /// The type, each alias edge read through `chase`.
    pub fn read(
        &self,
        order: &dyn crate::model::file_analysis::TypeOrder,
        chase: &mut dyn FnMut(&WitnessAttachment) -> Option<BagType>,
    ) -> Option<BagType> {
        match self {
            BoundType::Type(t) => Some(t.clone()),
            BoundType::Edge(att) => chase(att),
            BoundType::Refined(both) => {
                let under = both.under.read(order, chase);
                let says = both.says.read(order, chase);
                match (says, under) {
                    (Some(s), Some(u)) => Some(BagType::of(crate::model::file_analysis::refined(s.handed_on(), u.handed_on(), order))),
                    (s, u) => u.or(s),
                }
            }
        }
    }

    #[cfg(feature = "pack-langs")]
    fn for_each_attachment_mut(&mut self, f: &mut dyn FnMut(&mut WitnessAttachment)) {
        match self {
            BoundType::Type(t) => t.handed_on_mut().for_each_attachment_mut(f),
            BoundType::Edge(t) => f(t),
            BoundType::Refined(both) => {
                both.says.for_each_attachment_mut(f);
                both.under.for_each_attachment_mut(f);
            }
        }
    }
}

/// Why a bound holds. Closed: every rule over evidence is an exhaustive
/// match, so a new kind fails to compile until its rule is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Evidence {
    /// The source declares it, enforced as the declaration says.
    Declared(Enforcement),
    /// Nothing states it: a convention stands in for what no caller has
    /// passed (a method's invocant). It fills only an absent value; a
    /// write or a guard reads as itself, and nothing may call a value that
    /// does not fit it a mistake.
    Assumed,
}

/// What enforces a declared type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Enforcement {
    /// Nothing at run time; a checker may (Python's annotations).
    Advisory,
    /// The runtime or compiler rejects a value that does not fit (PHP's
    /// declared types, a C++ pointer or reference binding).
    Checked,
    /// A written value is converted to the declared type (a C++ value
    /// binding slices `Derived` to `Base`).
    Converted,
}

impl Enforcement {
    /// The enforcement of a binding as it holds its value: through a
    /// pointer or reference nothing is converted, the referent keeps its
    /// type.
    pub fn of_binding(self, through_reference: bool) -> Enforcement {
        match (self, through_reference) {
            (Enforcement::Converted, true) => Enforcement::Checked,
            (other, _) => other,
        }
    }
}

/// How long a bound holds, and over what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Extent {
    /// A local, for its whole life: a write does not retire it, and a value
    /// written after the declaration reads by the enforcement's rule.
    Lifetime,
    /// A local on entry only (PHP checks a parameter's type when the call
    /// binds it): a write retires it like any other value.
    Entry,
    /// A member's slot, class-wide: its writes are arms of one value no
    /// single write decides, so the slot reads as its declaration wherever
    /// it is asked.
    Slot,
}

/// What a bound makes of a value read under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundRead {
    /// The value stands.
    Value,
    /// The declared type.
    Bound,
    /// Both, for dispatch: the value is the bound's and the guard's at
    /// once, a meet the lattice has no element for, so the read is their
    /// join.
    Both,
}

impl Evidence {
    /// The bound only stands in for a value nothing supplied, so a guard
    /// testing the value tests what was passed: its operand reads as no
    /// value where it holds only the bound. A declaration states what the
    /// value is meant to be, and a guard under it tests that.
    pub fn stands_in_only(&self) -> bool {
        match self {
            Evidence::Assumed => true,
            Evidence::Declared(_) => false,
        }
    }

    /// What the known value `t`, written under the bound, reads as. Nothing
    /// enforces an advisory declaration, so the value stands. A checked one
    /// rejects a value that does not fit, so a value there that the order
    /// cannot place did fit, and one that decidedly does not is the bound. A
    /// converting binding holds the declared type whatever it was given.
    /// `bound` is asked only where the rule reads it.
    pub fn held_under(&self, t: InferredType, bound: impl FnOnce() -> Option<InferredType>, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
        use crate::model::file_analysis::{fit, Fit};
        match self {
            Evidence::Declared(Enforcement::Advisory) | Evidence::Assumed => t,
            Evidence::Declared(Enforcement::Converted) => bound().unwrap_or(t),
            Evidence::Declared(Enforcement::Checked) => bound().filter(|b| fit(&t, b, order) == Fit::No).unwrap_or(t),
        }
    }

    /// Whether what a place reads as turns on what was put there: a
    /// converting binding holds the declared type whatever that is.
    pub fn asks_the_value(&self) -> bool {
        !matches!(self, Evidence::Declared(Enforcement::Converted))
    }

    /// How a guard's proof reads under the bound. A guard tests the value at
    /// run time, so its proof holds whatever the declaration enforces: it
    /// stands when it fits or the order cannot place it, as a write does,
    /// and under an advisory bound always. One that decidedly does not fit
    /// a checked bound proves a value that is both, which reads as their
    /// join; a converting binding holds its declared type, so there it is
    /// the bound.
    pub fn read_proven(&self, fit: impl FnOnce() -> crate::model::file_analysis::Fit) -> BoundRead {
        use crate::model::file_analysis::Fit;
        match self {
            Evidence::Declared(Enforcement::Advisory) | Evidence::Assumed => BoundRead::Value,
            Evidence::Declared(Enforcement::Checked) => match fit() {
                Fit::Yes | Fit::Undecided => BoundRead::Value,
                Fit::No => BoundRead::Both,
            },
            Evidence::Declared(Enforcement::Converted) => match fit() {
                Fit::Yes | Fit::Undecided => BoundRead::Value,
                Fit::No => BoundRead::Bound,
            },
        }
    }
}

/// What one write adds to the shape it lands in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyExtension {
    /// The keys the write goes through, outermost first (`$v->{a}{b}` is
    /// `[a, b]`).
    pub hops: Vec<crate::model::file_analysis::WriteKey>,
    /// The written value, read where the write is folded. A right-hand
    /// side that reads the place it writes (`$s->{self} = $s`) reads it
    /// before the statement, as Perl evaluates it, so it sees the shape
    /// without this key.
    pub value: Option<WrittenValue>,
    #[serde(default)]
    pub how: Lands,
    /// The write may land on what this place holds, or on a container
    /// another name holds instead (a closed alias group's member,
    /// `build/builder/aliases.rs`): the place keeps what it had, joined.
    #[serde(default)]
    pub weak: bool,
    /// The call that writes through an alias of the place its callee is
    /// handed (`f($h{k})`, `$_[0] = …` in `f`): the write lands only where
    /// that callee may write the arguments it is handed
    /// (`Ends::WRITES_ARGS`), as a scalar's `ArgWritten` arm does.
    /// Boxed: a witness carries this inline (`row_types_keep_their_size`).
    #[serde(default)]
    pub written_by: Option<Box<WitnessAttachment>>,
}

/// How a write lands, whatever keys it goes through.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Lands {
    /// The write stores its value whatever it is (`KeyWrite::replaces`): an
    /// unknown one leaves the key untyped rather than as it was.
    pub replaces: bool,
    /// What the write makes where nothing stands: a reference to a container
    /// under a scalar or a slot (`$x->[0] = 1`), the container's own values
    /// under an array or hash (`push @a, 1`).
    pub form: crate::model::file_analysis::ListForm,
}

impl Lands {
    /// A write through a scalar or a slot.
    pub fn by_reference(replaces: bool) -> Lands {
        Lands { replaces, form: crate::model::file_analysis::ListForm::Ref }
    }
}

/// The value a write stores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WrittenValue {
    /// The right-hand side.
    Of(WitnessAttachment),
    /// Value `slot` of the list the right-hand side gives, for a list
    /// assignment's target (`($v->{k}, $x) = f()`).
    Slot { list: WitnessAttachment, slot: u32 },
    /// The values a list edit adds, where one of them may give a list
    /// (`push @a, f(), 3`): the list they are written as.
    List(Vec<ListEntry>),
    /// The values of the list the right-hand side holds, added one by one
    /// (PHP's `array_splice($a, 1, 0, $more)`); a value that is no list is
    /// added as the one it is.
    ValuesOf(WitnessAttachment),
    /// The value a method writes on an object that is not its own
    /// (`$kid->{list}{up} = $self`), as the writes of a slot are sorted by
    /// object: the object the slot is read on is not the one that method was
    /// called on, so it is read with no call (`ReducerQuery::uncalled`).
    ByAnother(Box<WrittenValue>),
}

impl WrittenValue {
    /// Where the value written is.
    pub(in crate::model) fn sources(&self) -> Vec<&WitnessAttachment> {
        match self {
            WrittenValue::Of(v) | WrittenValue::ValuesOf(v) | WrittenValue::Slot { list: v, .. } => vec![v],
            WrittenValue::List(entries) => entries.iter().map(|e| &e.value).collect(),
            WrittenValue::ByAnother(v) => v.sources(),
        }
    }

    #[cfg(feature = "pack-langs")]
    pub fn for_each_attachment_mut(&mut self, f: &mut dyn FnMut(&mut WitnessAttachment)) {
        match self {
            WrittenValue::Of(v) | WrittenValue::ValuesOf(v) | WrittenValue::Slot { list: v, .. } => f(v),
            WrittenValue::List(entries) => entries.iter_mut().for_each(|e| f(&mut e.value)),
            WrittenValue::ByAnother(v) => v.for_each_attachment_mut(f),
        }
    }
}

/// What one `SlotWrite` does to the slot it lands in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SlotValue {
    /// The slot now holds this value (`$self->{s} = …`).
    Holds(WitnessAttachment),
    /// The write lands inside the slot's value (`$self->{s}{k} = …`).
    Extends(KeyExtension),
}

impl SlotValue {
    /// The witness the write is on the member it lands in.
    pub fn member_payload(&self) -> WitnessPayload {
        match self {
            SlotValue::Holds(v) => WitnessPayload::Edge(v.clone()),
            SlotValue::Extends(x) => WitnessPayload::Extend(x.clone()),
        }
    }

    #[cfg(feature = "pack-langs")]
    fn for_each_attachment_mut(&mut self, f: &mut dyn FnMut(&mut WitnessAttachment)) {
        match self {
            SlotValue::Holds(v) => f(v),
            SlotValue::Extends(x) => x.for_each_attachment_mut(f),
        }
    }
}

impl KeyExtension {
    /// The place escaped here (`f($v)`, `\$v->{k}`): anything may be
    /// written below the first hop, so the write adds nothing it names.
    pub fn escapes(&self) -> bool {
        self.hops.first() == Some(&crate::model::file_analysis::WriteKey::Unknown)
    }

    #[cfg(feature = "pack-langs")]
    fn for_each_attachment_mut(&mut self, f: &mut dyn FnMut(&mut WitnessAttachment)) {
        if let Some(v) = &mut self.value {
            v.for_each_attachment_mut(f);
        }
        if let Some(call) = &mut self.written_by {
            f(&mut **call);
        }
    }
}

/// What an `Invoke` calls.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Callee {
    /// A named method, looked up per `Lookup`. `constructs`: the name is a
    /// constructor by convention, so when no lookup answers (a parent this
    /// file can't see) the call is still an instance of the receiver's class.
    /// `beside`: the name is one only the engine gives ([`Callee::asking`]),
    /// which the index files like a free function's.
    Method { name: String, lookup: Lookup, constructs: bool, beside: bool },
    /// Whatever callable this attachment holds (`$cb->(…)`, `$obj->$cb(…)`):
    /// its `CodeRef` return edge is the call's value.
    Value(WitnessAttachment),
    /// A free function named `name`. `local` is the in-file definition the
    /// producer resolved the name to (a class named as a callable included);
    /// `None` looks the name up across files, by the same visibility the
    /// definition lookup uses. `member_of`: the call is written in a body
    /// of this class that elides the receiver, so a member of the class
    /// (its own or inherited, in any file) answers before any free
    /// function. `constructs`: in a language where calling a class
    /// constructs it, the class identity the name spells at the call, so a
    /// class declared under it in another file answers with an instance of
    /// itself. `fallback`: the name looked up when nothing indexed declares
    /// `name` — the next a bare spelling may name in its language (PHP's
    /// unqualified call: the namespace's function, then the global one).
    /// Kept at the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`). `fallback` and `member_of` hold no capacity word:
    /// that keeps `Invoke`, the widest payload, inside the witness row's bound.
    /// `beside`: as a method's.
    Function { name: String, local: Option<SymbolId>, member_of: Option<Box<str>>, constructs: Option<String>, fallback: Option<Box<str>>, beside: bool },
    /// A construction (`new Foo(…)`): an instance of the class `lookup`
    /// names. It runs that class's constructor, the member flagged
    /// `CONSTRUCTOR` in its MRO, whose name the site never spells. Kept at
    /// the END for bincode variant-index stability (bump `EXTRACT_VERSION`).
    Construct { lookup: Lookup },
    /// A function named by its package (`Foo::bar(…)`, or the word before an
    /// arrow, `mk->go`, by the package it is written in): what that package
    /// has under `name`, its own or imported, called with the arguments as
    /// written and no receiver. No other package's sub of the name answers.
    /// `over`: the name is also that of Perl's own function, which is what
    /// runs where a module a `use` line names turns out to have no such sub.
    /// Kept at the END for bincode variant-index stability.
    Package { package: String, name: String, over: Option<Box<str>> },
    /// A bare call (`foo(…)`) this file declares no sub for, written in
    /// `package`: what that package's `name` is, by its `use` lines or by
    /// another file that fills it. Kept at the END for bincode variant-index
    /// stability.
    Bare { package: String, name: String },
    /// A plugin's code: a sub of the file's `PluginCode`, handed the call's
    /// receiver and arguments. Kept at the END for bincode variant-index
    /// stability.
    Code(Code),
    /// The callable this attachment holds, which the method asked about IS
    /// (a plugin's `callable`): it runs with the call the method got, its
    /// receiver and arguments as passed. Kept at the END for bincode
    /// variant-index stability.
    Runs(WitnessAttachment),
    /// Perl's `$obj->$m(…)`: `method` is the value of `$m`, a callable or
    /// the name of a method, and only a read says which
    /// ([`Callee::spelled`]). `writer` is the package the call is written
    /// in, where a name that starts `SUPER::` is looked up from. Kept at the
    /// END for bincode variant-index stability.
    Held { method: WitnessAttachment, writer: Option<Box<str>> },
    /// The method an object's class overloads the operator `op` with
    /// (`conventions::overload_steps`), run with the other operand and
    /// whether the two are swapped. Kept at the END for bincode
    /// variant-index stability.
    Overload { op: Box<str>, asked: OverloadAsk },
}

/// Which operand's class an overload is asked of, so which names it tries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OverloadAsk {
    /// The left operand's: the operator's own overloads, then `nomethod`,
    /// before which the right operand's own overload goes.
    Left,
    /// The right operand's, where the left has none.
    Right,
    /// The right operand's own overload alone, asked ahead of the left's
    /// `nomethod`.
    BeforeNomethod,
}

impl Callee {
    /// The name the call goes by, where it is written with one.
    pub fn name(&self) -> Option<&str> {
        match self {
            Callee::Method { name, .. } | Callee::Function { name, .. } | Callee::Package { name, .. } | Callee::Bare { name, .. } => Some(name),
            Callee::Value(_) | Callee::Construct { .. } | Callee::Code(_) | Callee::Runs(_) | Callee::Held { .. } | Callee::Overload { .. } => None,
        }
    }

    /// The method a call token spells (`m`, `SUPER::m`, `Foo::m`), called
    /// from `writer`. The one rule for a token written at the call and for
    /// one a variable holds. `None`: `SUPER::m` where no package is known.
    pub fn spelled(token: &str, writer: Option<&str>) -> Option<Callee> {
        use crate::model::conventions::MethodToken;
        let token = MethodToken::parse(token);
        let name = token.name().to_string();
        let lookup = match token {
            MethodToken::Bare(_) => Lookup::Receiver,
            MethodToken::Super(_) => Lookup::Super { writer: writer?.to_string() },
            t => Lookup::Named(t.literal_package()?.to_string()),
        };
        Some(Callee::Method { constructs: crate::model::conventions::is_constructor_name(&name), name, lookup, beside: false })
    }

    /// The same call, of the callable that stands beside this one under
    /// another name: `named` of its own name, or of a constructor's
    /// `made`. `None`: a value is called, which has no name to go by.
    pub fn asking(&self, names: &crate::model::file_analysis::NameSpellings, named: &dyn Fn(&str) -> String, made: &str, symbols: &crate::model::file_analysis::SymbolTable) -> Option<Callee> {
        use crate::model::conventions::{join_qualified, split_qualified};
        let beside = |name: &str| match split_qualified(name, names) {
            (Some(within), leaf) => join_qualified(within, &named(leaf), names.sep().unwrap_or_default()),
            (None, leaf) => named(leaf),
        };
        Some(match self {
            Callee::Method { name, lookup, .. } => Callee::Method { name: named(name), lookup: lookup.clone(), constructs: false, beside: true },
            Callee::Construct { lookup } => Callee::Method { name: made.to_string(), lookup: lookup.clone(), constructs: false, beside: true },
            Callee::Function { name, local, member_of, fallback, .. } => {
                let of = local.and_then(|sid| symbols.get(sid.0 as usize));
                let asked = of.map(|of| named(&of.name));
                Callee::Function {
                    name: beside(name),
                    local: of.zip(asked).and_then(|(of, asked)| symbols.callables_in(&asked, of.package.as_deref()).next()).map(|s| s.id),
                    member_of: member_of.clone(),
                    constructs: None,
                    fallback: fallback.as_ref().map(|f| beside(f).into()),
                    beside: true,
                }
            }
            Callee::Package { package, name, over } => Callee::Package { package: package.clone(), name: named(name), over: over.clone() },
            Callee::Bare { package, name } => Callee::Bare { package: package.clone(), name: named(name) },
            Callee::Overload { .. } | Callee::Value(_) | Callee::Held { .. } | Callee::Runs(_) | Callee::Code(_) => return None,
        })
    }

    /// Does the call name its callee the same in every file (by name, by
    /// class), so a reader without the calling file's bag can dispatch it?
    pub fn is_portable(&self) -> bool {
        !matches!(self, Callee::Value(_) | Callee::Held { .. } | Callee::Runs(_) | Callee::Code(_) | Callee::Function { local: Some(_), .. })
    }

    /// The question a call of the method on a receiver of `class` puts to
    /// it. `None`: it is no method, or no one class answers it (`SUPER`).
    pub fn asked_on(&self, class: Option<&str>) -> Option<WitnessAttachment> {
        let Callee::Method { name, lookup, .. } = self else { return None };
        let class = match lookup {
            Lookup::Receiver => class?,
            Lookup::Named(class) => class,
            Lookup::Super { .. } | Lookup::Next { .. } => return None,
        };
        Some(WitnessAttachment::returns_of(class, name.clone()))
    }
}

/// Where a named method's lookup starts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lookup {
    /// The receiver's class (`$o->m`).
    Receiver,
    /// The parents of the package the call is written in (`->SUPER::m`).
    Super { writer: String },
    /// A named class (`->Foo::m`, or a plugin-declared dispatch class).
    Named(String),
    /// The class after `writer` in the object's own method order
    /// (`->next::method`). Read through the writer's parents, as `SUPER` is:
    /// an object of a class below may put a sibling in between, so how the
    /// call ends is not stated (TODO(next-method-siblings)). Kept at the END
    /// for bincode variant-index stability.
    Next { writer: String },
}

/// One argument of an `Invoke`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CallArg {
    One(WitnessAttachment),
    /// Flattens to any number of values (`@args`, `%h`): positions after it,
    /// and the arity, are unknown.
    Spread(WitnessAttachment),
    /// Passed by name (`f(b: 2)`, `f(b=2)`): it fills no place, so the
    /// arity and the places after it count without it.
    Named { key: String, value: WitnessAttachment },
    /// The argument array of the callable `scope` itself (`m(x => @_)`):
    /// a spread whose length the call that entered that callable gives,
    /// less the shifts already pulled, even where its values are unknown.
    /// Kept at the END for bincode variant-index stability.
    Window { value: WitnessAttachment, scope: ScopeId },
    /// An operand whose syntax can give a list and that is no aggregate (a
    /// call, a `map`, a ternary with such an arm; `cst::entry_gives`): one
    /// place as written, which the arity counts, and in the argument window
    /// the values it gives there (`InferredType::listed`). Kept at the END
    /// for bincode variant-index stability.
    MayGiveList(ListEntry),
    /// A collection unpacked into the call (python's `*xs` and `**kw`,
    /// php's `...$xs`): the places a list fills, the names a keyed value
    /// spells, as `fills` says the syntax takes. Kept at the END for
    /// bincode variant-index stability.
    Unpack { value: WitnessAttachment, fills: Unpacked },
}

/// Which arguments a collection unpacked into a call can give.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Unpacked {
    /// Places only (python's `*xs`).
    Places,
    /// Names only (python's `**kw`).
    Names,
    /// Whichever the collection holds: an entry with a name goes by it, any
    /// other fills the next place (php's `...$xs`).
    Either,
}

/// A `WitnessPayload::Constructs`: what a class's declarations make of the
/// arguments `new` is called with. The constructor of an object runs the part
/// of each of its classes, parents first, wherever each is written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Constructs {
    /// In the order declared: a default may read a slot filled before it.
    pub fills: Vec<Fill>,
    /// The class whose own `new` runs these parts (`Moo::Object`); none where
    /// the language does.
    pub runner: Option<String>,
    /// The class rewrites the arguments before they are read (`BUILDARGS`),
    /// so what a call passes under a name says nothing of the slot.
    pub rewrites: bool,
}

impl Constructs {
    /// What a file that makes the object reads of this, wherever it is
    /// written: a value stands in as what its slot starts as, which the slot
    /// answers for (`WitnessPayload::Starts`).
    pub(crate) fn shown(&self) -> impl Serialize + '_ {
        let Constructs { fills, runner, rewrites } = self;
        let fills = fills.iter().map(|Fill { slot, key, otherwise }| {
            let otherwise = otherwise.as_ref().map(|Otherwise { from, over }| match from {
                FillFrom::Value(_) => (None, over),
                FillFrom::Method(name) => (Some(name), over),
            });
            (slot, key, otherwise)
        });
        (fills.collect::<Vec<_>>(), runner, rewrites)
    }
}

/// One slot a constructor fills.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub slot: String,
    /// The name `new` takes its value under, where it takes one.
    pub key: Option<String>,
    pub otherwise: Option<Otherwise>,
}

/// What a slot is filled with where its argument does not do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Otherwise {
    pub from: FillFrom,
    pub over: FillsOver,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FillFrom {
    Value(WitnessAttachment),
    /// What this method of the object returns, a child's where it has one.
    Method(String),
}

/// Which arguments a default stands in for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FillsOver {
    /// One left out (`=`).
    Absent,
    /// One left out or `undef` (`//=`).
    Undef,
    /// One left out or false (`||=`).
    False,
}

/// A `WitnessPayload::Parameter`: which of the arguments its callable is
/// called with a parameter holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Parameter {
    pub callable: SymbolId,
    pub takes: Takes,
    /// What it holds where a call that passes everything it writes leaves
    /// it out.
    pub default: Option<WitnessAttachment>,
    /// What the call its callable is an argument of says it passes here
    /// (`$users->map(fn ($u) => …)`): an `Invoke` of the name that call's
    /// callee has for it (`conventions::handed_name`). It holds that where
    /// no call of the callable says what it is given.
    pub handed: Option<Box<WitnessPayload>>,
}

/// The arguments a parameter takes. Places are counted past the receiver.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Takes {
    /// The one at this place or under this name.
    One { place: Option<u32>, name: Option<String> },
    /// A list of every place from this one on. `beside`: where the
    /// parameter collects names too (php's `...$rest`), the names other
    /// parameters take, any other making it no list.
    Places { from: u32, beside: Option<Vec<String>> },
    /// A map of every name none of these parameters takes.
    Names { but: Vec<String> },
}

impl CallArg {
    /// Where its value is read.
    pub fn value(&self) -> &WitnessAttachment {
        match self {
            CallArg::One(t)
            | CallArg::Spread(t)
            | CallArg::MayGiveList(ListEntry { value: t, .. })
            | CallArg::Named { value: t, .. }
            | CallArg::Unpack { value: t, .. }
            | CallArg::Window { value: t, .. } => t,
        }
    }

    /// Where its value is read.
    #[cfg(feature = "pack-langs")]
    pub fn value_mut(&mut self) -> &mut WitnessAttachment {
        match self {
            CallArg::One(t)
            | CallArg::Spread(t)
            | CallArg::MayGiveList(ListEntry { value: t, .. })
            | CallArg::Named { value: t, .. }
            | CallArg::Unpack { value: t, .. }
            | CallArg::Window { value: t, .. } => t,
        }
    }

    /// How many values it passes at the least, by its syntax alone: a list
    /// may be empty, a call nothing types counts as the one value written.
    pub fn least_passed(&self) -> usize {
        match self {
            CallArg::One(_) => 1,
            CallArg::MayGiveList(e) => usize::from(e.gives != crate::model::file_analysis::EntryGives::List),
            CallArg::Spread(_) | CallArg::Window { .. } | CallArg::Named { .. } | CallArg::Unpack { .. } => 0,
        }
    }
}

/// What a [`ProjectionStep::Defined`] answers over a base that is never
/// unset: how much else speaks for the place it is stated on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Unstripped {
    /// Nothing: whatever else the read of the place knows stands, and the
    /// test never outranks it.
    Silent,
    /// The base where something types it: the test ran after another of its
    /// subject, whose proof only its own read holds now.
    Typed,
    /// The base, typed or not: a join's arm, which is all there is.
    Itself,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProjectionStep {
    HashKey(String),
    ArrayIndex(i32),
    /// An element of a sequence — the foreach/iteration peel
    /// (`foreach ($this->handlers as $handler)` types `$handler` as the
    /// collection's element). Projects a `Sequence` to the join of its
    /// elements (any of its values); an untyped `ArrayRef`/`HashRef`
    /// answers `None`. Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    Element,
    /// A member VALUE read (`$this->prop`, `obj->field`): what the member
    /// `Holds` on the base's class, in the namespaces the site may land in
    /// (`SpaceAsk::in_order`) — never what a call `Returns`, so a
    /// same-named callable's return can never answer a value read. Kept at
    /// the END for bincode variant-index stability (bump `EXTRACT_VERSION`).
    ValueHop { member: String, spaces: crate::model::file_analysis::SpaceAsk },
    /// The KEY axis of an iterated collection — the pair-form foreach's
    /// first binding (`foreach ($m as $k => $v)`). A `Sequence`'s keys ARE
    /// its positions (`Numeric`); a two-argument parametric instance
    /// (`array<string, V>` docs) projects its first argument. Kept at the
    /// END for bincode variant-index stability (bump `EXTRACT_VERSION`).
    Key,
    /// The value once it is set: the base without its null (`?Foo` →
    /// `Foo`, `A|B|null` → `A|B`), what a passing `isset($x)` / `$x !==
    /// null` / `if (opt)` / `defined $x` proves of the value it tests. A
    /// base the test takes nothing from (a class, `Unknown`) answers as
    /// [`Unstripped`] says. Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    Defined(Unstripped),
    /// What a type-constraint value admits: `TypeConstraintOf(T)` → `T`,
    /// what a passing `$type->check($x)` proves of `$x`. Any other base
    /// answers nothing. Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    ConstrainedInner,
    /// The list from index `n` on: the slurpy target of a destructure
    /// (`my ($a, @rest) = f()`). Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    Tail(u32),
    /// What one pass of a loop binds where iterating a map gives its keys
    /// (Python's `for k in d`): a list's element, a map's key. Kept at the
    /// END for bincode variant-index stability (bump `EXTRACT_VERSION`).
    ElementOrKey,
    /// The values a spread entry of a literal gives (`[*xs, 1]`,
    /// `[...$xs]`): a collection read as a list of its values, spliced in
    /// where it stands. Kept at the END for bincode variant-index stability
    /// (bump `EXTRACT_VERSION`).
    Splice,
    /// What a list assignment's target holds of the value it is given
    /// (`my @l = %h`, `my @l = @m`, `my @l = $x`): a list's values, a
    /// hash's pairs, any other value as the one value it is. A value
    /// nothing types is a list of unknown length where its syntax can give
    /// a list (`InferredType::as_entry`). Kept at the END for bincode variant-index stability (bump `EXTRACT_VERSION`).
    Values { gives: crate::model::file_analysis::EntryGives },
    /// The container a reference holds, read whole (`@$r`, `%{$h->{k}}`,
    /// `$r->@*`): the same list (or, `hash`, keyed shape), by value. Kept
    /// at the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    Deref { hash: bool },
    /// The `n`-th value a list assignment's target takes (`my ($a, $b) =
    /// …`): the `n`-th of the values `Values` reads, so a single value is
    /// a one-value list (`my ($x) = $y`), unlike `ArrayIndex`, which reads
    /// a list and nothing else. Kept at the END for bincode variant-index
    /// stability (bump `EXTRACT_VERSION`).
    Slot(u32),
    /// What a use of the base leaves standing past it: as a reference
    /// (`$x->{k}`, `@$x`, `$x->()`, `ref $x eq 'HASH'`) the base's arms the
    /// use admits, the others dropped, since on their paths the use dies; in
    /// a scalar context (`$x + 1`) the base with its untyped part named by
    /// the context. A meet with what the use needs
    /// (`docs/adr/flow-narrowing.md`). Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    Admits(Use),
    /// A new object of the class the base names (`bless {}, ref $self`,
    /// `ref($class) || $class`): per arm, an object or class gives a fresh
    /// one of its class, a `ref` string the class it spells; an arm naming
    /// no class (a plain string, a container, undef) is an object of a
    /// class nothing here names, the top. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    Constructed,
    /// The string `ref` / `reftype` / `blessed` makes of the base, minted at
    /// `site` ([`InferredType::ref_tag`], the one rule): the class it
    /// spells where the base's defined part is exactly one class, else a
    /// bare tag; no value where the base has none. The term for a `ref` of
    /// a value the solver holds by name. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    RefTag {
        via: crate::model::file_analysis::RefTagFn,
        site: HeldSite,
        subject: Option<String>,
    },
    /// A list operator over the base (`grep`, `sort`, `keys`, `x N`, ...,
    /// [`InferredType::list_op`]); for `map` the base is the pair
    /// `[list, pass]`. The term for a list op over a value the solver holds
    /// by name. Kept at the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    List(crate::model::file_analysis::ListOp),
    /// The list a list written out gives, the base holding its entries one
    /// per slot ([`InferredType::listed`], the one rule). The term for a
    /// list with an entry the solver holds by name. Kept at the END for
    /// bincode variant-index stability (bump `EXTRACT_VERSION`).
    Entries { form: crate::model::file_analysis::ListForm, gives: Vec<crate::model::file_analysis::EntryGives> },
    /// Any of the values a list takes the base for (`Values`): what a loop
    /// over it binds, where `for my $x (f())` over one plain value runs once
    /// on that value. A loop of `every` names takes that many a pass, and its
    /// name `at` binds the values at `at`, `at + every`, …. Kept at the END
    /// for bincode variant-index stability (bump `EXTRACT_VERSION`).
    ListElement { at: u32, every: u32 },
    /// What a subscript reaches through the base outside `strict refs`: the
    /// base, or where it is a string the container it names, out of sight.
    /// Kept at the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    Named,
    /// The list, each value in it one that passed `Passed`: what a `grep` that
    /// counted none of the others leaves (`die if grep { !ref $_ } @l`). Read
    /// slot by slot, so the list keeps its length and which value stands
    /// where; anything but a list stands. Kept at the END for bincode
    /// variant-index stability (bump `EXTRACT_VERSION`).
    Every(Passed),
    /// What a method called on the base runs on: a string naming classes is
    /// each class it names (`InferredType::into_invocant`), any other value
    /// itself. No source writes one; a call that hands on a receiver still
    /// being solved does (`ref($p) || $p` through `SUPER::new`). Kept at the
    /// END for bincode variant-index stability (bump `EXTRACT_VERSION`).
    Invocant,
    /// What a container holds at a key that is a value too (`$h{$k}`,
    /// `$a[$i]`), the base being the pair `[container, key]`
    /// ([`Composite::Lookup`]): the parts the key's texts name, or where it
    /// may be any string or number, any part or none. Kept at the END for
    /// bincode variant-index stability (bump `EXTRACT_VERSION`).
    Lookup(crate::solver::graph::LookupBy),
    /// The base where a test of its text (`$m eq 'read'`) let these through:
    /// the arms that may be one of them, and in place of a string that said
    /// nothing, or of what nothing types, the texts themselves. Kept at the
    /// END for bincode variant-index stability (bump `EXTRACT_VERSION`).
    Compared(crate::model::file_analysis::Texts),
}

/// What each value of a list passed (`ProjectionStep::Every`): all of these
/// held of it at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Passed {
    /// It is not undef.
    pub defined: bool,
    /// It is a reference.
    pub refers: bool,
    /// It is a reference of this kind.
    pub admits: Option<UseNeeds>,
    /// It failed this test.
    pub refuses: Option<RefTest>,
    /// It reads as a number.
    pub number: bool,
}

/// A use of a value ([`ProjectionStep::Admits`], `WitnessPayload::Used`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Use {
    /// As a reference: the value holds only the arms the use takes.
    Ref(UseNeeds),
    /// A test of what it refers to that failed (`ref $x eq 'ARRAY'` in the
    /// `else`): every arm stands but those the test always passes.
    Failed(RefTest),
    /// `ref $x` held: only references stand, whatever they refer to.
    Reference,
    /// In a scalar context: every arm stands, and the part of the value
    /// nothing types is what the context makes of it, left open.
    Scalar(ScalarUse),
    /// A test of its kind (`is_string($x)`), by how it came out: the arms
    /// that may have come out so stand. Kept at the END for bincode
    /// variant-index stability.
    Kind(crate::solver::graph::KindTest),
    /// `looks_like_number $x` held: a number, or text that reads as one. An
    /// object that overloads its number passes too, unless the value is
    /// `plain`, a failed `ref $x` beside it.
    Number { plain: bool },
}

/// What a scalar context makes of the value it reads (`$x + 1`, `$x . ''`,
/// `$x =~ $re`). Ordered by how much the context says: of the scalar uses
/// holding at a read, the greatest names the untyped part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ScalarUse {
    String,
    Numeric,
    Regexp,
}

impl ScalarUse {
    /// The type the context makes of an untyped value. Left open by the
    /// reader: a reference takes each of these uses too (an object may
    /// overload each).
    pub fn made(self) -> InferredType {
        match self {
            ScalarUse::String => InferredType::String,
            ScalarUse::Numeric => InferredType::Numeric,
            ScalarUse::Regexp => InferredType::Regexp,
        }
    }
}

/// What a use needs of a value it treats as a reference ([`Use::Ref`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct UseNeeds {
    pub rep: RefRep,
    /// A string names a package variable here (outside `strict refs`).
    pub strings: bool,
    pub undef: UndefAtUse,
    /// A blessed value passes: a deref reaches through the blessing, a
    /// `ref` test sees the class instead.
    pub objects: bool,
}

impl UseNeeds {
    /// What a write to a key takes the value the key is on as.
    pub(super) const KEYED: UseNeeds = UseNeeds { rep: RefRep::Hash, strings: false, undef: UndefAtUse::Vivifies, objects: true };

    /// What a write to an index takes the value the index is on as.
    pub(super) const LISTED: UseNeeds = UseNeeds { rep: RefRep::Array, ..UseNeeds::KEYED };
}

/// The kind of reference a use takes its value as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RefRep {
    Hash,
    Array,
    Code,
}

/// The kinds of reference a test always passes; tests that failed
/// one after another join (`Self::or`), since the value is none of them. A
/// class type is never among them: the value of a class type may be the class's
/// name (`my $class = ref($self) || $self`), a string no reference test passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RefTest {
    pub hash: bool,
    pub array: bool,
    pub code: bool,
    /// Every reference there is, a blessed one too: what nothing types is a
    /// plain scalar where the test failed.
    pub every: bool,
}

impl RefTest {
    /// `$x` itself: a reference is true, unless it overloads that.
    pub const ANY: RefTest = RefTest { hash: true, array: true, code: true, every: false };
    /// `ref $x`.
    pub const EVERY: RefTest = RefTest { every: true, ..RefTest::ANY };
    /// Passes none for certain (`blessed $x`).
    pub const NONE: RefTest = RefTest { hash: false, array: false, code: false, every: false };

    /// `ref $x eq 'HASH'`, `reftype $x eq 'HASH'`.
    pub fn kind(rep: RefRep) -> RefTest {
        RefTest { hash: rep == RefRep::Hash, array: rep == RefRep::Array, code: rep == RefRep::Code, every: false }
    }

    pub fn and(self, other: RefTest) -> RefTest {
        RefTest { hash: self.hash && other.hash, array: self.array && other.array, code: self.code && other.code, every: self.every && other.every }
    }

    pub fn or(self, other: RefTest) -> RefTest {
        RefTest { hash: self.hash || other.hash, array: self.array || other.array, code: self.code || other.code, every: self.every || other.every }
    }
}

/// What an undef (or absent) value becomes at a use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum UndefAtUse {
    /// The use makes it an empty container (`$x->{k}` on undef `$x`).
    Vivifies,
    /// It passes unchanged (`no autovivification`).
    Stays,
    /// The use fails on it (`$x->()`, `ref $x eq 'HASH'`).
    Fails,
}

impl ProjectionStep {
    /// Any value a list takes the base for: a loop of one name.
    pub const EACH_LISTED: ProjectionStep = ProjectionStep::ListElement { at: 0, every: 1 };

    /// The read of the part `text` names in a lookup by `by`
    /// (`LookupBy::at`).
    pub(super) fn at_text(by: crate::solver::graph::LookupBy, text: &str) -> Option<ProjectionStep> {
        use crate::solver::graph::PStep;
        match by.at(text)? {
            PStep::HashKey(k) => Some(ProjectionStep::HashKey(k)),
            PStep::ArrayIndex(i) => i32::try_from(i).ok().map(ProjectionStep::ArrayIndex),
            _ => None,
        }
    }

    /// A step the order-free solver reads the way the registry does
    /// (`solver::term::proj_step`); any other read out of a value held by
    /// name answers the top.
    pub fn solver_reads(&self) -> bool {
        matches!(
            self,
            ProjectionStep::HashKey(_)
                | ProjectionStep::ArrayIndex(_)
                | ProjectionStep::Slot(_)
                | ProjectionStep::Tail(_)
                | ProjectionStep::Deref { .. }
                | ProjectionStep::Element
                | ProjectionStep::ListElement { .. }
                | ProjectionStep::Values { .. }
                | ProjectionStep::Defined(_)
                | ProjectionStep::Admits(_)
                | ProjectionStep::Constructed
                | ProjectionStep::Invocant
                | ProjectionStep::Named
                | ProjectionStep::List(_)
                | ProjectionStep::Entries { .. }
                | ProjectionStep::Every(_)
                | ProjectionStep::Lookup(_)
                | ProjectionStep::Compared(_)
        )
    }

    /// Whether a value held by name can be read this way: the solver keeps
    /// the read until it has the value. A member read (`ValueHop`) reads
    /// nothing the solver knows, only what each class answers.
    pub fn waits_for_its_base(&self) -> bool {
        self.solver_reads() || matches!(self, ProjectionStep::ValueHop { .. })
    }

    /// A step an object answers through its class's members (its slots, what
    /// iterating it gives), which only the registry can look up.
    pub fn asks_the_class(&self) -> bool {
        matches!(self, ProjectionStep::HashKey(_) | ProjectionStep::Element | ProjectionStep::ValueHop { .. })
    }

    /// Whether the step reads a part of a container, so of an object what it
    /// holds.
    pub fn goes_into_an_object(&self) -> bool {
        matches!(
            self,
            ProjectionStep::HashKey(_) | ProjectionStep::ArrayIndex(_) | ProjectionStep::Element | ProjectionStep::Key | ProjectionStep::ElementOrKey | ProjectionStep::Deref { .. }
        )
    }

    /// What the step reads off an object whose class says nothing of it: a
    /// key nobody writes is no answer, but what iterating the object gives
    /// is never the class's alone to say (it may hold a list, or overload
    /// one), so that may be anything.
    pub fn class_untold(&self) -> Option<crate::model::file_analysis::InferredType> {
        matches!(self, ProjectionStep::Element).then_some(crate::model::file_analysis::InferredType::Unknown)
    }

    /// Whether the step reads a part of the value rather than the value
    /// itself, as a guard's proof does (`Defined`, `Admits`, a constraint's
    /// inner type). Only a part may have been written out of sight.
    pub(in crate::model::witnesses) fn reads_a_part(&self) -> bool {
        !matches!(
            self,
            ProjectionStep::Defined(_) | ProjectionStep::Admits(_) | ProjectionStep::ConstrainedInner | ProjectionStep::Constructed | ProjectionStep::Invocant | ProjectionStep::Named | ProjectionStep::RefTag { .. } | ProjectionStep::List(_) | ProjectionStep::Entries { .. } | ProjectionStep::Every(_) | ProjectionStep::Compared(_)
        )
    }

    /// Whether the part the step reads is missing from `t`: a key a closed
    /// hash does not name, an index past an exact list's end.
    pub(super) fn finds_nothing_in(&self, t: &InferredType) -> bool {
        match (self, t.without_hope()) {
            (ProjectionStep::HashKey(k), InferredType::HashWithKeys { keys, rest: None, .. }) => !keys.iter().any(|(name, _)| name == k),
            (ProjectionStep::ArrayIndex(i), InferredType::Sequence(seq)) if seq.is_exact() => {
                let n = seq.slots().len() as i64;
                !(-n..n).contains(&i64::from(*i))
            }
            _ => false,
        }
    }

    /// Whether the step reads a part `t` holds and nothing types: a key
    /// the shape names, a position the list has. Unlike a part `t` lacks,
    /// it is a value the read may give.
    pub(super) fn lands_untyped(&self, t: &InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
        // A part read off a value nothing says the parts of (a bare hash or
        // array, a class whose member answers nothing, the top) is the top
        // that may be missing, never no arm (the solver reads them so).
        let bare = |t: &InferredType| matches!(t, InferredType::HashRef | InferredType::ArrayRef | InferredType::Unknown) || t.is_object();
        match self {
            ProjectionStep::HashKey(k) => t.key_value(k) == Some(None) || (t.key_value(k).is_none() && bare(t.without_hope())),
            ProjectionStep::ArrayIndex(i) => match t.without_hope() {
                InferredType::Sequence(seq) => !seq.element_at(*i, order).is_known(),
                other => bare(other),
            },
            // A list assignment's `n`-th target off a list whose `n`-th value
            // nothing types (`my ($fh) = cond ? ($x, 1) : ()`).
            ProjectionStep::Slot(n) => match t.without_hope().spread(order) {
                Some(seq) => !seq.element_at(*n as i32, order).is_known(),
                None => matches!(t.without_hope(), InferredType::Unknown),
            },
            // The container a bare reference holds is one nothing types, and
            // a shape joined to one takes nothing from it.
            ProjectionStep::Deref { .. } => {
                t.dereferenced(matches!(self, ProjectionStep::Deref { hash: true })).is_none() && (bare(t.without_hope()) || t.is_open_container())
            }
            _ => false,
        }
    }
}

/// A sub's return type as a **deferred computation**, not a value:
/// conceptually `(receiver, arity) -> InferredType`. `ReturnExprReducer`
/// evaluates it against the query's `q.receiver` / `q.arity_hint`.
///
/// This is deliberately distinct from `InferredType` and must NOT be
/// merged into it: `Receiver` is a free variable and `UnionOnArgs` is an
/// arity-indexed dispatch table — neither is a concrete type. Folding
/// these into `InferredType` would force every type *consumer* to handle
/// "what if this is still an unsubstituted hole / a dispatch table?".
/// Keeping the schema (`ReturnExpr`) separate from the value
/// (`InferredType`) confines that concern to `eval_return_expr`.
///
/// See `docs/adr/return-expr.md` and `docs/adr/parametric-types.md` for
/// the sealed-enum rationale (every consumer matches, no `_ => …`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReturnExpr {
    /// Concrete type — equivalent to a plain `InferredType` payload on a
    /// Symbol attachment.
    Concrete(BagType),
    /// Receiver placeholder. Evaluates to `q.receiver`; `None` when the
    /// query carries no receiver (build-time lookup, not a call site) —
    /// the reducer returns `None` rather than guessing.
    Receiver,
    /// Receiver-polymorphic constructor return: the call-site invocant's
    /// class, else the carried fallback when there is no receiver. This is
    /// the `bless {}, $class` / `bless {}, ref $self || $self` idiom — an
    /// inherited constructor returns whatever class it was *called on*
    /// (`Child->new` → `Child`), so it must substitute the receiver; the
    /// fallback (the enclosing class) keeps bare `sub_return_type` queries
    /// answering instead of going `None`. Composes through `SUPER::new`.
    ReceiverOr(BagType),
    /// Apply a parametric operator with `ReturnExpr`-valued sub-positions.
    /// Substitution recurses, evaluates, and re-wraps as `ParametricType`
    /// so the value-side accessors (`class_name`, …)
    /// handle consumption downstream.
    Operator(ParametricOp),
    /// Union over arg-shape. Each branch is `(guard, expr)`; for a
    /// concrete `arity_hint` the first matching guard wins. For a
    /// hint-less query the `Any` branch is preferred, falling back to
    /// `Empty` (so a Mojo `has` getter+writer pair surfaces its primary).
    /// Branch order matters when the hint is concrete — narrow guards
    /// (`Empty`, `Exact`, `AtLeast`) before `Any`.
    UnionOnArgs { branches: Vec<(ArgGuard, ReturnExpr)> },
    /// The call's `n`-th argument type — the positional mirror of
    /// `Receiver`. A parametric identity/projection macro (`#define ID(x)
    /// (x)`, `#define SEL2(a,b) (b)`) declares `Arg(n)` on its Symbol;
    /// `eval_return_expr` substitutes `q.args[n]`, `None` when the query
    /// carries no args (build-time probe / no call site) — same honest
    /// `None` as `Receiver` without a receiver. In-file call sites resolve
    /// the concrete value by chasing the argument's own `Expr` witness
    /// (edges-not-values); this declarative form serves introspection and
    /// arg-threaded queries. See `docs/adr/macro-handling.md`.
    ///
    /// Kept at the END for bincode variant-index stability (bump
    /// `EXTRACT_VERSION`).
    Arg(u32),
    /// Whatever `att` answers under the same query — an arity arm's body
    /// read with the call's own receiver and args, not a value the build
    /// computed without them. The registry resolves it before a reducer
    /// sees the expression.
    Of(WitnessAttachment),
    /// A new value of the class the inner expression evaluates to (`bless
    /// {}, $class` is `New(ReceiverOr(enclosing))`): the class and its class
    /// marks carry over, the inner value's own marks don't, so "returns the
    /// receiver" and "builds on the receiver's class" stay apart.
    ///
    /// Kept at the END for bincode variant-index stability.
    New(Box<ReturnExpr>),
    /// An argument window (Perl's `@_`): the values the call passes — its
    /// receiver first where it has one, then its arguments — with the first
    /// `known.len()` of them as the callee states them itself (its invocant
    /// head). It is what the array holds as the callable is entered; a
    /// `shift` or any other write of the array is a write of it. The registry resolves it against the call the query entered
    /// the window's callable through (`CallArgs::binds`); one left here had
    /// no such call, and answers nothing, so the window's own witnesses
    /// answer as they do without one (`docs/adr/return-expr.md` §Parameters).
    ///
    /// Kept at the END for bincode variant-index stability.
    Passed { known: Vec<BagType> },
    /// The inner expression, read under the call the chase entered the
    /// callable around this witness with: what a value built from that
    /// callable's parameters is at a call site. Outside such a call it
    /// answers nothing, so the site's other witnesses answer as they do
    /// without one. The registry resolves it before a reducer sees it.
    ///
    /// Kept at the END for bincode variant-index stability.
    Called(Box<ReturnExpr>),
    /// A slot's initial value read as its getter's return: the inner value
    /// unless it is `undef` (Mojo `has parent => undef` starts empty and is
    /// set later, so its `undef` is no claim about what the getter returns),
    /// open inside (`read_from_store`) and open itself (`T|…`), since the
    /// slot is a stored place no one file sees every writer of.
    ///
    /// Kept at the END for bincode variant-index stability.
    StoredDefault(Box<ReturnExpr>),
    /// What the inner constraint value constrains to: `isa => $Num` reads
    /// `$Num`'s `TypeConstraintOf(T)` and answers `T`.
    ///
    /// Kept at the END for bincode variant-index stability.
    Constrained(Box<ReturnExpr>),
    /// The join of the arms' values; no answer where one has none.
    ///
    /// Kept at the END for bincode variant-index stability.
    AnyOf(Vec<ReturnExpr>),
    /// Two declarations of one return, as [`BoundType::Refined`] is two of
    /// one binding.
    ///
    /// Kept at the END for bincode variant-index stability.
    Refined { says: Box<ReturnExpr>, under: Box<ReturnExpr> },
    /// What the call gives the parameter that `takes` these arguments: its
    /// `default` where it passes none, no answer where it has none, and any
    /// value where what is passed is not known.
    ///
    /// Kept at the END for bincode variant-index stability.
    Given { takes: Takes, default: Option<Box<ReturnExpr>> },
    /// What a value holds or says, read off the inner expression's.
    Read(ValueRead, Box<ReturnExpr>),
    /// The type a call picks for a type parameter (a docblock's `@template
    /// T`): the join of what each argument that names it says, held to
    /// `otherwise`, its bound, which stands where none says anything.
    Picked { picks: Vec<ReturnExpr>, otherwise: Box<ReturnExpr> },
    /// `then` where `of` passes the test and `otherwise` where it does not
    /// (a docblock's `($x is T ? A : B)`); either where what is known of it
    /// does not say.
    When { of: Box<ReturnExpr>, is: ArgTest, then: Box<ReturnExpr>, otherwise: Box<ReturnExpr> },
    /// An object of every one of these (`MockObject&T`), one that names no
    /// class left out.
    AllOf(Vec<ReturnExpr>),
    /// The value as an object of `class`, with the type arguments it is one
    /// under: itself where that is its class, else what its class or one
    /// above it states (`WitnessAttachment::seen_as`). The registry resolves
    /// it before a reducer sees it.
    As { class: String, of: Box<ReturnExpr> },
    /// What a callable declares it returns, with what that leaves out read
    /// off what its body gives: the contents of a list or map it names no
    /// further, the type arguments of a class it names without them. The
    /// body is read only where something is left out. The registry resolves
    /// it before a reducer sees it.
    Filled { says: Box<ReturnExpr>, body: Box<ReturnExpr> },
    /// What calling the callable the value is gives, passed `with` and
    /// perhaps more. The registry resolves it before a reducer sees it.
    Run { of: Box<ReturnExpr>, with: Vec<ReturnExpr> },
    /// What a place declared `bound` reads as, once `of`, what was put there,
    /// is known (`Evidence::held_under`): the bound where it stays unknown.
    Under { of: Box<ReturnExpr>, bound: Box<ReturnExpr>, evidence: Evidence },
}

/// What [`ReturnExpr::Read`] reads off a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ValueRead {
    /// Any value of the list or map.
    Element,
    /// Any key of it.
    Key,
    /// The value, null left out.
    Set,
    /// An object of the class it names, or the object it is.
    Object,
}

/// What [`ReturnExpr::When`] asks of a value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArgTest {
    /// It names a class.
    NamesClass,
    /// It is one of this type's.
    Is(BagType),
    /// It is among this type's, which the test asks more of than the type
    /// says (`non-empty-string`).
    Among(BagType),
    /// Something no reader answers.
    Unread,
}

/// A part of a `ReturnExpr` only the registry can read
/// (`ReturnExpr::map_seen`).
pub enum Seen<'r> {
    /// [`ReturnExpr::As`].
    As { class: &'r str, of: &'r ReturnExpr },
    /// [`ReturnExpr::Filled`].
    Filled { says: &'r ReturnExpr, body: &'r ReturnExpr },
    /// [`ReturnExpr::Run`].
    Run { of: &'r ReturnExpr, with: &'r [ReturnExpr] },
}

/// How a `ReturnExpr` leaf is asked for (`ReturnExpr::map_of`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafRead {
    /// A stored slot, of the object the call is made on alone: no answer
    /// where nothing says what that one holds.
    OfTheObject,
    /// All the attachment answers.
    Whole,
}

impl ReturnExpr {
    /// Rewrite every `Of` leaf through `f`; `None` from `f` leaves the leaf
    /// unresolved (the reducer then reads it as no answer).
    pub fn map_of(&self, f: &mut impl FnMut(&WitnessAttachment, LeafRead) -> Option<InferredType>) -> ReturnExpr {
        // What the object itself holds is its value, however many others
        // write the place.
        if let ReturnExpr::StoredDefault(inner) = self {
            if let ReturnExpr::Of(slot) = &**inner {
                if let Some(t) = f(slot, LeafRead::OfTheObject) {
                    return ReturnExpr::Concrete(BagType::of(t));
                }
            }
        }
        match self {
            ReturnExpr::Of(att) => match f(att, LeafRead::Whole) {
                Some(t) => ReturnExpr::Concrete(BagType::of(t)),
                None => self.clone(),
            },
            // The registry reads its inner expression under the call.
            ReturnExpr::Called(_) => self.clone(),
            // The registry reads the body where what is declared leaves
            // something out, which only it can tell.
            ReturnExpr::Filled { says, body } => ReturnExpr::Filled { says: Box::new(says.map_of(f)), body: body.clone() },
            _ => self.over_parts(&mut |p| p.map_of(f)),
        }
    }

    /// Resolve every part only the registry can read, the innermost first,
    /// through `f`. `None` leaves it unresolved, which a reducer reads as no
    /// answer.
    pub fn map_seen(&self, f: &mut dyn FnMut(Seen<'_>) -> Option<InferredType>) -> ReturnExpr {
        // Another call's: the registry comes back to it under that one.
        if let ReturnExpr::Called(_) = self {
            return self.clone();
        }
        let read = self.over_parts(&mut |p| p.map_seen(f));
        match &read {
            ReturnExpr::As { class, of } => f(Seen::As { class, of }),
            ReturnExpr::Filled { says, body } => f(Seen::Filled { says, body }),
            ReturnExpr::Run { of, with } => f(Seen::Run { of, with }),
            _ => None,
        }
        .map_or(read.clone(), |t| ReturnExpr::Concrete(BagType::of(t)))
    }

    /// Whether [`ReturnExpr::map_seen`] has anything to resolve.
    pub fn sees_as(&self) -> bool {
        matches!(self, ReturnExpr::As { .. } | ReturnExpr::Filled { .. } | ReturnExpr::Run { .. }) || self.parts().into_iter().any(ReturnExpr::sees_as)
    }

    /// The expression with each of its [`parts`](ReturnExpr::parts) as `f`
    /// gives it.
    fn over_parts(&self, f: &mut dyn FnMut(&ReturnExpr) -> ReturnExpr) -> ReturnExpr {
        match self {
            ReturnExpr::UnionOnArgs { branches } => ReturnExpr::UnionOnArgs {
                branches: branches.iter().map(|(g, e)| (g.clone(), f(e))).collect(),
            },
            ReturnExpr::New(inner) => ReturnExpr::New(Box::new(f(inner))),
            ReturnExpr::AnyOf(arms) => ReturnExpr::AnyOf(arms.iter().map(|a| f(a)).collect()),
            ReturnExpr::Refined { says, under } => {
                ReturnExpr::Refined { says: Box::new(f(says)), under: Box::new(f(under)) }
            }
            ReturnExpr::Filled { says, body } => ReturnExpr::Filled { says: Box::new(f(says)), body: Box::new(f(body)) },
            ReturnExpr::StoredDefault(inner) => ReturnExpr::StoredDefault(Box::new(f(inner))),
            ReturnExpr::Constrained(inner) => ReturnExpr::Constrained(Box::new(f(inner))),
            ReturnExpr::Operator(op) => ReturnExpr::Operator(match op {
                ParametricOp::ParamOf { index, of } => {
                    ParametricOp::ParamOf { index: *index, of: Box::new(f(of)) }
                }
                ParametricOp::InstanceOf { of, args } => ParametricOp::InstanceOf {
                    of: Box::new(f(of)),
                    args: args.iter().map(|a| f(a)).collect(),
                },
                ParametricOp::ListOf(of) => ParametricOp::ListOf(Box::new(f(of))),
                ParametricOp::MapOf(of) => ParametricOp::MapOf(Box::new((f(&of.0), f(&of.1)))),
                ParametricOp::CallableOf { parts, form } => {
                    ParametricOp::CallableOf { parts: parts.iter().map(|p| f(p)).collect(), form: form.clone() }
                }
            }),
            ReturnExpr::Given { takes, default } => {
                ReturnExpr::Given { takes: takes.clone(), default: default.as_ref().map(|d| Box::new(f(d))) }
            }
            ReturnExpr::AllOf(parts) => ReturnExpr::AllOf(parts.iter().map(|p| f(p)).collect()),
            ReturnExpr::Read(what, of) => ReturnExpr::Read(*what, Box::new(f(of))),
            ReturnExpr::Picked { picks, otherwise } => {
                ReturnExpr::Picked { picks: picks.iter().map(|p| f(p)).collect(), otherwise: Box::new(f(otherwise)) }
            }
            ReturnExpr::When { of, is, then, otherwise } => ReturnExpr::When {
                of: Box::new(f(of)),
                is: is.clone(),
                then: Box::new(f(then)),
                otherwise: Box::new(f(otherwise)),
            },
            ReturnExpr::Concrete(_)
            | ReturnExpr::Receiver
            | ReturnExpr::Arg(_)
            | ReturnExpr::ReceiverOr(_)
            | ReturnExpr::Of(_)
            | ReturnExpr::Passed { .. } => self.clone(),
            ReturnExpr::Called(of) => ReturnExpr::Called(Box::new(f(of))),
            ReturnExpr::As { class, of } => ReturnExpr::As { class: class.clone(), of: Box::new(f(of)) },
            ReturnExpr::Run { of, with } => ReturnExpr::Run { of: Box::new(f(of)), with: with.iter().map(|w| f(w)).collect() },
            ReturnExpr::Under { of, bound, evidence } => ReturnExpr::Under { of: Box::new(f(of)), bound: Box::new(f(bound)), evidence: *evidence },
        }
    }

    /// Whether the expression says what it says without the file that
    /// states it: no attachment to read, no call to read it under, and no
    /// value naming one of the file's unknowns. Only such a contract goes
    /// into a stored row for a reader to apply.
    pub fn stands_alone(&self) -> bool {
        let here = match self {
            ReturnExpr::Of(_) | ReturnExpr::Called(_) | ReturnExpr::Passed { .. } => false,
            ReturnExpr::Concrete(t) | ReturnExpr::ReceiverOr(t) | ReturnExpr::When { is: ArgTest::Is(t) | ArgTest::Among(t), .. } => t.handed_on().passes_named().is_empty(),
            _ => true,
        };
        here && self.parts().into_iter().all(ReturnExpr::stands_alone)
    }

    /// True when the expression reads another attachment the registry must
    /// resolve first.
    pub fn reads_attachments(&self) -> bool {
        matches!(self, ReturnExpr::Of(_) | ReturnExpr::Called(_) | ReturnExpr::As { .. } | ReturnExpr::Filled { .. } | ReturnExpr::Run { .. }) || self.parts().into_iter().any(ReturnExpr::reads_attachments)
    }
}

/// Type-level operators with `ReturnExpr`-valued sub-positions —
/// projections that can't resolve until the receiver is substituted, so
/// they live on the deferred (`ReturnExpr`) side, not on the concrete
/// `InferredType`/`ParametricType` value side. No `_ => …` fall-throughs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ParametricOp {
    /// `ParamOf<i>` — projects a template `Instance { args }` to its i-th
    /// type argument (`Box<int>::get() → int`). An operand with no instance args (a bare
    /// `ClassName`) has no i-th parameter → `None`.
    ParamOf { index: u32, of: Box<ReturnExpr> },
    /// Re-wraps evaluated sub-positions as a template instance —
    /// `vector<T> all()` on `Box<int>` evaluates each arg (`ParamOf`)
    /// and yields `Instance { base: "vector", args: [Numeric] }`, so a
    /// param nested one hop under a template spelling substitutes. Any
    /// arg evaluating to `None` fails the whole instance (an
    /// under-substituted spelling would lie).
    /// `of` is what the class is read off: the one written, or the receiver
    /// (php's `static<T>`), whose own arguments these replace.
    InstanceOf { of: Box<ReturnExpr>, args: Vec<ReturnExpr> },
    /// A list of the inner expression's values.
    ListOf(Box<ReturnExpr>),
    /// A map of these keys to these values.
    MapOf(Box<(ReturnExpr, ReturnExpr)>),
    /// A callable that takes all but the last of these and returns that.
    CallableOf { parts: Vec<ReturnExpr>, form: crate::model::file_analysis::CallableForm },
}

/// How many values the call behind a question passes. A call that passes a
/// list nothing measured (`f(1, @_)`) passes what is written beside it, or more,
/// which is not the same as no call asking.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ArgCount {
    /// No call: the question is about the callable itself.
    #[default]
    NoCall,
    Exactly(u32),
    AtLeast(u32),
}

impl ArgCount {
    /// The count of a call that passes `counted` values, and an unmeasured
    /// list beside them unless they are the `whole` of it.
    pub fn of_call(counted: usize, whole: bool) -> ArgCount {
        match whole {
            true => ArgCount::Exactly(counted as u32),
            false => ArgCount::AtLeast(counted as u32),
        }
    }

    /// A count an asker states outright; without one it asks for no call.
    pub fn stated(n: Option<usize>) -> ArgCount {
        n.map_or(ArgCount::NoCall, |n| ArgCount::Exactly(n as u32))
    }

    /// The same call, its first value taken off as the receiver.
    pub fn after_first(self) -> ArgCount {
        match self {
            ArgCount::NoCall => ArgCount::NoCall,
            ArgCount::Exactly(n) => ArgCount::Exactly(n.saturating_sub(1)),
            ArgCount::AtLeast(n) => ArgCount::AtLeast(n.saturating_sub(1)),
        }
    }

    /// The same call, its first value a list of `n`, counted as one before.
    pub(crate) fn with_first_giving(self, n: usize) -> ArgCount {
        let count = |c: u32| c.saturating_sub(1).saturating_add(n as u32);
        match self {
            ArgCount::NoCall => ArgCount::NoCall,
            ArgCount::Exactly(c) => ArgCount::Exactly(count(c)),
            ArgCount::AtLeast(c) => ArgCount::AtLeast(count(c)),
        }
    }

    /// How many values the callee finds in its arguments: a method's object is
    /// one of them, ahead of what the call passes.
    pub(crate) fn with_object(self, on_object: bool) -> ArgCount {
        let object = u32::from(on_object);
        match self {
            ArgCount::NoCall => ArgCount::NoCall,
            ArgCount::Exactly(n) => ArgCount::Exactly(n.saturating_add(object)),
            ArgCount::AtLeast(n) => ArgCount::AtLeast(n.saturating_add(object)),
        }
    }

    /// The first of `guards` to admit each count the call may have, in the
    /// order of the counts; `None` for a count none of them admits.
    pub(crate) fn picked(self, guards: impl Iterator<Item = ArgGuard> + Clone) -> Vec<Option<ArgGuard>> {
        let first = |count: u32| guards.clone().find(|g| g.admits(count));
        let least = match self {
            ArgCount::NoCall => return Vec::new(),
            ArgCount::Exactly(n) => return vec![first(n)],
            ArgCount::AtLeast(n) => n,
        };
        // Which guard comes first changes only at a guard's own bound.
        let bounds = guards.clone().flat_map(|g| match g {
            ArgGuard::Empty => [0, 1],
            ArgGuard::Exact(n) | ArgGuard::AtLeast(n) | ArgGuard::AtMost(n) => [n, n.saturating_add(1)],
            ArgGuard::Any => [0, 0],
        });
        let counts: std::collections::BTreeSet<u32> = bounds.filter(|&n| n > least).chain([least]).collect();
        let mut picked = Vec::new();
        for g in counts.into_iter().map(first) {
            if !picked.contains(&g) {
                picked.push(g);
            }
        }
        picked
    }
}

/// Guard for `ReturnExpr::UnionOnArgs` branches, matched against what the
/// callee finds in its arguments, a method's object included
/// (`ArgCount::with_object`, `ArgCount::picked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArgGuard {
    Empty,
    Exact(u32),
    AtLeast(u32),
    /// Arity ≤ N — the `unless @_ > N` band (a low-arity getter guard,
    /// including the compound `unless @_ > N || <non-arity>` where `@_ ≤ N`
    /// is the sound necessary condition).
    AtMost(u32),
    Any,
}

impl ArgGuard {
    /// An accessor asked for its value: its object alone.
    pub const READER: ArgGuard = ArgGuard::Exact(1);
    /// An accessor handed a value to store.
    pub const WRITER: ArgGuard = ArgGuard::AtLeast(2);

    /// Whether this is the arm of the call that passes nothing, or its
    /// object alone, and of no call that passes more.
    pub(crate) fn takes_a_bare_call(self) -> bool {
        matches!(self, ArgGuard::Empty | ArgGuard::Exact(0 | 1) | ArgGuard::AtMost(0 | 1))
    }

    /// Whether a call that passes `count` values takes this branch.
    pub fn admits(self, count: u32) -> bool {
        match self {
            ArgGuard::Empty => count == 0,
            ArgGuard::Exact(n) => count == n,
            ArgGuard::AtLeast(n) => count >= n,
            ArgGuard::AtMost(n) => count <= n,
            ArgGuard::Any => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FactValue {
    Str(String),
    List(Vec<FactValue>),
    Bool(bool),
    Num(f64),
    Map(Vec<(String, FactValue)>),
}

// ---- Framework-mode mirror (builder's FrameworkMode is private to
// builder.rs, so the resolver duplicates a small view) ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FrameworkFact {
    Moo,
    Moose,
    /// Mojo::Base — hashref-backed, fluent-by-default.
    MojoBase,
    /// Perl 5.38 `class` — opaque / inside-out.
    CoreClass,
    /// No framework detected.
    Plain,
}

impl FrameworkFact {
}

/// A text of the file's `PluginCode`, and how it is called.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Code {
    pub text: u32,
    /// The class whose method the text states: its `$_[0]` is the object, an
    /// instance of this class where the asker names none (a question about
    /// the method itself, a method imported as a function).
    pub method_of: Option<String>,
}

impl From<Code> for WitnessPayload {
    fn from(code: Code) -> WitnessPayload {
        WitnessPayload::Code(Box::new(code))
    }
}
