//! Flow-sensitive narrowing — guard recognition, span-scoped emission, and
//! the declarative `@flow` value-flow pass (FlowEdge minting + lowering), so
//! `docs/adr/flow-narrowing.md` maps to exactly this part.
//!
//! A child module of `builder` (so it keeps direct access to `Builder`'s
//! private fields) rather than a sibling: narrowing is still part of the
//! single tree-sitter consumer (rule #1) — `build()` drives it, it just
//! lives in its own file. Recognition (`recognize_*`) is pure CST
//! inspection; emission + span/truncation are `Builder` methods.
//! Decisions (engine-is-emission, truncation soundness, polarity +
//! the `Undef` negative lattice): `docs/adr/flow-narrowing.md`.


use tree_sitter::{Node, Point};

use crate::cst::{node_to_span, Field, Kind, NodeExt};
use crate::model::file_analysis::{Access, AccessKind, Binding, GuardedOn, NameGuard, Place, PlaceDisturbanceIndex, RefKind, ScopeId, Span, Texts};
use crate::model::witnesses::{StatedType, Unstripped};

use super::extract::ListSlot;
use super::{connector_keyword_between, raw_leading_op, raw_mid_op, Builder};

/// One `@flow` match, read through the capture vocabulary. `source` is
/// optional: a clear (`@flow.clear`) carries no inflowing value.
pub(super) struct FlowMatch<'t> {
    target: Option<Node<'t>>,
    clear: Option<Node<'t>>,
    rebind: Option<Node<'t>>,
    pass: Option<Node<'t>>,
    source: Option<Node<'t>>,
}

impl<'t> FlowMatch<'t> {
    /// A match's captures; `None` when it binds nothing.
    pub(super) fn of(caps: impl IntoIterator<Item = (Option<crate::build::query_extract::Capture>, Node<'t>)>) -> Option<Self> {
        use crate::build::query_extract::{Capture, FlowCap};
        let mut m = FlowMatch { target: None, clear: None, rebind: None, pass: None, source: None };
        for (cap, node) in caps {
            match cap {
                Some(Capture::Flow(FlowCap::Target)) => m.target = Some(node),
                Some(Capture::Flow(FlowCap::Clear)) => m.clear = Some(node),
                Some(Capture::Flow(FlowCap::Rebind)) => m.rebind = Some(node),
                Some(Capture::Flow(FlowCap::Pass)) => m.pass = Some(node),
                Some(Capture::Flow(FlowCap::Source)) => m.source = Some(node),
                other => unreachable!("flow_query admits only the captures read here, not {other:?}"),
            }
        }
        m.target.or(m.clear).or(m.rebind).is_some().then_some(m)
    }
}

/// The subject a guard narrows — a variable or a part of one (`$x`,
/// `$self->{x}`, `$h{k}`, `$self->{$k}`), named by its `Place`. `key_vars`
/// spell the place's key variables (`$k` in `$self->{$k}`): rebinding one
/// moves the place, so the narrowing ends there. `spelling` is for display.
#[derive(Clone)]
pub(super) enum NarrowSubject {
    Place { place: Place, spelling: String, key_vars: Vec<String> },
    /// A variable holding a `ref`/`reftype`/`blessed` result (`$ref` in
    /// `$ref eq 'ARRAY'`): the guard is on whatever that tag names, which
    /// only the bag can say once `$ref`'s value has folded.
    TagOf(Place),
    /// A sub or method (`defined &f`, `$o->can('m')`): the guard says it
    /// exists.
    Named(Asked, Holder),
}

/// Which subs a test says exist.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Asked {
    Name(String),
    /// Whatever is called on it: a pattern picked the receiver's class
    /// (`ref($x) =~ /^My::/`), and which class that is it doesn't say.
    AnyMethod,
}

/// What a test asked for a sub or method.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Holder {
    /// `defined &P::f`, `P->can('f')`.
    Package(String),
    /// `$o->can('m')`, the receiver as written.
    Receiver(String),
}

impl Holder {
    fn receiver(&self) -> Option<&str> {
        match self {
            Holder::Package(_) => None,
            Holder::Receiver(written) => Some(written),
        }
    }
}

/// A test of a name, until the calls it speaks for are all walked
/// (`Builder::settle_name_guards`).
pub(super) struct PendingNameGuard {
    asked: Asked,
    on: Holder,
    region: Span,
    /// [`NameGuard::exit`].
    exit: Option<Span>,
}

impl NarrowSubject {
    /// The subject's identity, for dedup across arms and the guard record.
    fn subject(&self) -> Option<&Place> {
        match self {
            NarrowSubject::Place { place, .. } | NarrowSubject::TagOf(place) => Some(place),
            NarrowSubject::Named(..) => None,
        }
    }

    fn spelling(&self) -> &str {
        match self {
            NarrowSubject::Place { spelling, .. } => spelling,
            NarrowSubject::TagOf(_) | NarrowSubject::Named(..) => "",
        }
    }
}

/// Binds a place's spellings where the walk stands.
struct WalkBinder<'b, 'a>(&'b Builder<'a>);

impl crate::cst::PlaceBinder for WalkBinder<'_, '_> {
    fn root(&mut self, spelling: &str, at: Point) -> Option<Binding> {
        Some(self.0.binding_key_here(spelling, at))
    }
    fn key(&mut self, spelling: &str, at: Point) -> Binding {
        self.0.binding_key_here(spelling, at)
    }
}

/// Binds a surveyed place's spellings by position, for the roots some
/// narrowing is about: a root no subject names cannot disturb one, so it
/// is never resolved.
struct SurveyBinder<'b, 'a> {
    builder: &'b Builder<'a>,
    wanted: &'b std::collections::HashSet<String>,
}

impl crate::cst::PlaceBinder for SurveyBinder<'_, '_> {
    fn root(&mut self, spelling: &str, at: Point) -> Option<Binding> {
        let key = crate::model::conventions::name_match_key(spelling, &crate::model::conventions::PERL_SPELLINGS);
        if !self.wanted.contains(&key) {
            return None;
        }
        Some(self.key(spelling, at))
    }
    fn key(&mut self, spelling: &str, at: Point) -> Binding {
        let scope = self.builder.scope_at_point(at);
        self.builder.binding_key_in(spelling, at, scope)
    }
}

/// What a guard does to the subject's type where it holds.
#[derive(Clone)]
pub(super) enum NarrowOp {
    /// `isa` / `ref…eq` prove a concrete type.
    To(StatedType),
    /// `ref…eq` / `blessed…eq` name the class the subject was blessed into:
    /// the region narrows as [`NarrowOp::To`], but the test fails on an
    /// object of a class below, where an `isa` passes.
    Exactly(StatedType),
    /// `defined` / `blessed` prove the value the guard `read` once set: the
    /// region holds `Projected { base: Expr(read), step: Defined }`, an edge
    /// the registry resolves when asked. The read sits in the guard, outside
    /// every region the guard decides, so it never reads its own narrowing.
    Defined { read: Span, unstripped: Unstripped },
    /// A test that holds only on a defined subject but may fail on one:
    /// its own truth (`if ($x)`, `die unless $x`; `undef` is false whatever
    /// an overload says) or `blessed($x)`. Where it holds the subject is
    /// defined, stated as `Defined`'s strip. Where it fails the subject may
    /// still be defined (`0`, `''`), so its complement says nothing of
    /// definedness, and neither does it to D3/D4. `test` is the references
    /// it passes: a false `$x` is none of them.
    ImpliesDefined { read: Span, unstripped: Unstripped, test: crate::model::witnesses::RefTest },
    /// The tag a [`NarrowSubject::TagOf`] holds equals this literal.
    /// `read` is the tag as the guard read it.
    TagEq { read: Span, lit: String },
    /// The type-constraint value `constraint` holds admitted the subject:
    /// the region holds `Projected { base: constraint, step:
    /// ConstrainedInner }`, so what it proves is whatever that value
    /// constrains, answered when asked — a receiver's `Expr`, or the
    /// constraint a library declares.
    Constrained { constraint: crate::model::witnesses::WitnessAttachment },
    /// A use of the subject as a reference (`$x->{k}`, `@$x`, `$x->()`)
    /// was passed: past it the subject holds what its value at the use
    /// `read` admits (`ProjectionStep::Admits`), since every other arm
    /// died there.
    Admits { read: Span, needs: crate::model::witnesses::UseNeeds },
    /// `ref $x` held: the subject is a reference, of its value at `read`
    /// only those arms stand.
    Refers { read: Span },
    /// `looks_like_number $x` held: of its value at `read`, each arm stands
    /// as the number it may read as. `plain` where a failed `ref $x` stands
    /// beside it, so no object is among them.
    Number { read: Span, plain: bool },
    /// The test failed on the subject: its value at `read` keeps every arm
    /// but the ones that always pass.
    Refuses { read: Span, test: crate::model::witnesses::RefTest },
    /// A [`NarrowSubject::Named`] exists. Where it does not, nothing is said:
    /// the sub may be made there.
    Exists,
    /// Each value of the list the subject is, or refers to, passed: of its
    /// value at `read`, each slot holds only that.
    Every { read: Span, passed: crate::model::witnesses::Passed },
    /// A test of the subject's text (`$m eq 'read'`) let `texts` through: of
    /// its value at `read`, what may be one of them stands.
    Compared { read: Span, texts: Texts },
}

impl NarrowOp {
    /// The op for the region where the guard is FALSE: a failed `defined`
    /// leaves `undef`, a failed test that references pass leaves none of
    /// those. "Not a class" (`isa`/`ref-eq` negated) has no positive
    /// target, so it self-suppresses (`None` → emit nothing, wide type
    /// wins). See `docs/adr/flow-narrowing.md` negative-polarity rows.
    fn negated(&self) -> Option<NarrowOp> {
        match self {
            NarrowOp::To(_) | NarrowOp::Exactly(_) | NarrowOp::TagEq { .. } | NarrowOp::Constrained { .. } | NarrowOp::Refuses { .. } | NarrowOp::Every { .. } | NarrowOp::Number { .. } | NarrowOp::Exists => None,
            NarrowOp::ImpliesDefined { read, test, .. } => (*test != crate::model::witnesses::RefTest::NONE).then_some(NarrowOp::Refuses { read: *read, test: *test }),
            NarrowOp::Defined { .. } => Some(NarrowOp::To(StatedType::null())),
            NarrowOp::Compared { read, texts } => Some(NarrowOp::Compared { read: *read, texts: texts.clone().refused() }),
            NarrowOp::Admits { read, needs } => Some(NarrowOp::Refuses { read: *read, test: crate::model::witnesses::RefTest::kind(needs.rep) }),
            NarrowOp::Refers { read } => Some(NarrowOp::Refuses { read: *read, test: crate::model::witnesses::RefTest::EVERY }),
        }
    }

    /// Whether an undef subject comes out as the op says.
    fn holds_of_undef(&self) -> bool {
        self.clone().payload().is_some_and(|p| p.holds_of_undef())
    }

    /// Whether the op states its subject's type outright, whatever the
    /// subject held when it was read.
    fn states_a_type(&self) -> bool {
        matches!(self, NarrowOp::To(_) | NarrowOp::Exactly(_) | NarrowOp::Constrained { .. })
    }

    /// The region holds a projection of the guard's read, so the read
    /// carries a witness.
    fn subject_read_mut(&mut self) -> Option<&mut Span> {
        match self {
            NarrowOp::Defined { read, .. }
            | NarrowOp::ImpliesDefined { read, .. }
            | NarrowOp::Admits { read, .. }
            | NarrowOp::Refers { read }
            | NarrowOp::Number { read, .. }
            | NarrowOp::Refuses { read, .. }
            | NarrowOp::Compared { read, .. }
            | NarrowOp::Every { read, .. } => Some(read),
            NarrowOp::To(_) | NarrowOp::Exactly(_) | NarrowOp::TagEq { .. } | NarrowOp::Constrained { .. } | NarrowOp::Exists => None,
        }
    }

    /// The op where `to` says how much else speaks for the subject.
    fn over(mut self, to: Unstripped) -> NarrowOp {
        if let NarrowOp::Defined { unstripped, .. } | NarrowOp::ImpliesDefined { unstripped, .. } = &mut self {
            *unstripped = to;
        }
        self
    }

    /// The op as a test of the subject says it after `before` spoke for the
    /// same one. A failed `ref` and a number test each leave out what the
    /// other says, so together they are one: a plain number.
    fn after(self, before: &NarrowOp) -> NarrowOp {
        use crate::model::witnesses::RefTest;
        match (self.over(Unstripped::Typed), before) {
            (NarrowOp::Number { read, .. }, NarrowOp::Refuses { test: RefTest { every: true, .. }, .. })
            | (NarrowOp::Number { read, .. } | NarrowOp::Refuses { read, .. }, NarrowOp::Number { plain: true, .. })
            | (NarrowOp::Refuses { read, test: RefTest { every: true, .. } }, NarrowOp::Number { .. }) => NarrowOp::Number { read, plain: true },
            (op, _) => op,
        }
    }

    /// The region's value as a witness payload, for an op that states one
    /// at walk time; a tag guard's waits for its tag to fold.
    fn payload(self) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{ProjectionStep, WitnessAttachment, WitnessPayload};
        match self {
            NarrowOp::To(ty) | NarrowOp::Exactly(ty) => Some(ty.into()),
            NarrowOp::Defined { read, unstripped } | NarrowOp::ImpliesDefined { read, unstripped, .. } => Some(WitnessPayload::Projected {
                base: WitnessAttachment::Expr(read),
                step: ProjectionStep::Defined(unstripped),
            }),
            NarrowOp::Constrained { constraint } => Some(WitnessPayload::Projected {
                base: constraint,
                step: ProjectionStep::ConstrainedInner,
            }),
            NarrowOp::Admits { read, needs } => Some(WitnessPayload::Projected {
                base: WitnessAttachment::Expr(read),
                step: ProjectionStep::Admits(crate::model::witnesses::Use::Ref(needs)),
            }),
            NarrowOp::Refers { read } => Some(WitnessPayload::Projected {
                base: WitnessAttachment::Expr(read),
                step: ProjectionStep::Admits(crate::model::witnesses::Use::Reference),
            }),
            NarrowOp::Number { read, plain } => Some(WitnessPayload::Projected {
                base: WitnessAttachment::Expr(read),
                step: ProjectionStep::Admits(crate::model::witnesses::Use::Number { plain }),
            }),
            NarrowOp::Refuses { read, test } => Some(WitnessPayload::Projected {
                base: WitnessAttachment::Expr(read),
                step: ProjectionStep::Admits(crate::model::witnesses::Use::Failed(test)),
            }),
            NarrowOp::Every { read, passed } => Some(WitnessPayload::Projected {
                base: WitnessAttachment::Expr(read),
                step: ProjectionStep::Every(passed),
            }),
            NarrowOp::Compared { read, texts } => Some(WitnessPayload::Projected {
                base: WitnessAttachment::Expr(read),
                step: ProjectionStep::Compared(texts),
            }),
            NarrowOp::TagEq { .. } | NarrowOp::Exists => None,
        }
    }
}

/// A recognized guard fact: the subject, what the guard proves, and
/// whether the proof holds where the guard *expression* is TRUE (`!`
/// flips it).
pub(super) struct GuardFact<'a> {
    subject: NarrowSubject,
    op: NarrowOp,
    asserts_when_true: bool,
    /// The subject's read in the guard.
    read: Node<'a>,
}

impl GuardFact<'_> {
    /// The op to emit in a region where the guard holds iff the guard
    /// expression is `holds`: the fact's own op when the polarity matches
    /// (positive narrowing), else its negation (which may be
    /// unrepresentable → `None`, so the region stays wide).
    fn op_for_region(&self, holds: bool) -> Option<NarrowOp> {
        if self.asserts_when_true == holds {
            Some(self.op.clone())
        } else {
            self.op.negated()
        }
    }
}

/// What a condition proves of `subject` in a region it decides.
#[derive(Clone)]
pub(super) struct Proven<'a> {
    subject: NarrowSubject,
    op: NarrowOp,
    read: Node<'a>,
    /// What runs between the read and the region: the rest of the condition,
    /// and in a chain the conditions tried after it. A write there leaves a
    /// value the test never saw.
    since: Vec<Span>,
    /// Where the test's outcome was kept in a variable, and read there.
    held: Option<HeldTest<'a>>,
}

/// A test whose outcome a variable holds (`my $ok = ref $x; … if ($ok)`).
#[derive(Clone)]
pub(super) struct HeldTest<'a> {
    /// Where the outcome is read.
    read: Node<'a>,
    /// The variable: rewritten before it is read, it says nothing of the test.
    holder: Place,
    /// From where the variable was written to where it is read, and on to the
    /// end of a loop that comes back to the read.
    until_read: Span,
    /// The test read the values of a list, not only what holds them: a value
    /// added since was never tested.
    of_values: bool,
    /// The outcome is one an undef subject gives (`!$x`): a use since that
    /// makes a container of an undef leaves a value never tested.
    of_undef: bool,
}

/// A construct that may run what is in it again: a loop, or a body of code
/// run when it is called.
pub(super) struct Rerun<'a> {
    node: Node<'a>,
    is_loop: bool,
    outer: Option<std::rc::Rc<Rerun<'a>>>,
}

/// A pending tag guard (`$ref eq 'ARRAY'`): re-derived each fold iteration,
/// since what `var` holds is a fold answer.
#[derive(Clone)]
pub(super) struct TagNarrowing {
    read: Span,
    scope: ScopeId,
    region: Span,
    lit: String,
}

/// What holds over a region of a subject's lifetime: a guard's proof, or
/// a use's evidence. Both share the region and its cutoffs; only the
/// payload's strength differs — a proof outranks every other belief, a
/// use ranks below a value and a class.
pub(super) enum RegionFact<'a> {
    /// `since` and `held` are [`Proven`]'s.
    Guard { op: NarrowOp, since: Vec<Span>, held: Option<HeldTest<'a>> },
    /// A use: past it, the subject holds what the use admits (as a
    /// reference, only the arms it takes; in a scalar context, its untyped
    /// part named by the context). A meet on the subject's stated value, not
    /// a guard read of the operand, so writes between the use and the read
    /// still land, and a value the solver holds by name meets as a term.
    /// `from` is where the use reads its subject: a rebind between it and
    /// the region (`$x = $x->{next}`, `$i = {..} if ..` reading `$i->[0]`)
    /// leaves a value the use never took.
    Use { needs: crate::model::witnesses::Use, from: Point },
}

/// A recognized narrowing whose region cutoff is computed AFTER the walk
/// (`apply_narrowing_cutoffs`), against indexes built once per file: the
/// scalar rebinds from the FlowEdges, the place disturbances from one tree
/// pass. A cutoff searched per fact is a scan per use, and every use
/// observes. `scope` is captured at recognition time (the walk's
/// `current_scope`), invisible post-walk.
/// What a test proves of a place on the path through its construct on
/// which no arm runs (`of`): an arm of that construct's join.
pub(super) struct UntakenProof<'a> {
    pub(super) of: Span,
    pub(super) place: Place,
    pub(super) payload: crate::model::witnesses::WitnessPayload,
    /// [`Proven::since`], and the key variables a write to moves the place.
    pub(super) since: Vec<Span>,
    pub(super) held: Option<HeldTest<'a>>,
    pub(super) key_vars: Vec<String>,
    pub(super) scope: ScopeId,
}

/// A construct whose test proves something of `places` (each with the key
/// variables its subscripts read), written in `scope`: where an arm of it
/// leaves, the places join past it.
pub(super) struct GuardSeed<'a> {
    pub(super) construct: Node<'a>,
    /// The construct is a statement that dies unless its test holds.
    pub(super) asserts: bool,
    pub(super) places: Vec<(Place, Vec<String>)>,
    pub(super) scope: ScopeId,
}

pub(super) struct PendingNarrow<'a> {
    subject: NarrowSubject,
    fact: RegionFact<'a>,
    region: Span,
    scope: ScopeId,
    /// Where the walk met the construct that stated it: facts apply in
    /// walk order, whenever the guard was read.
    order: u32,
}


/// What a run of tests has let through, each fact stated once: from the test
/// that proves it on through everything the run still tries, up to the next
/// test that speaks for the same subject. An arm holds what stands where it
/// starts, so no arm is handed the facts of the tests before it.
struct LetThrough<'a> {
    /// Where the run ends.
    end: Point,
    /// By subject, what stands and since where.
    standing: std::collections::HashMap<Place, (Proven<'a>, Point)>,
    /// Facts another test has since spoken for, and tag guards, which each
    /// speak for whatever their tag names.
    said: Vec<(Proven<'a>, Span)>,
}

impl<'a> LetThrough<'a> {
    fn until(end: Point) -> Self {
        LetThrough { end, standing: Default::default(), said: Vec::new() }
    }

    /// A test let `facts` through to what starts at `from`. What it read is
    /// what stood, so it speaks for that too, even where it adds nothing of
    /// its own ([`Unstripped::Typed`]).
    fn then(&mut self, facts: Vec<Proven<'a>>, from: Point) {
        for mut f in facts {
            let NarrowSubject::Place { place, .. } = &f.subject else {
                self.said.push((f, Span { start: from, end: self.end }));
                continue;
            };
            let place = place.clone();
            if let Some((before, since)) = self.standing.remove(&place) {
                f.op = f.op.after(&before.op);
                self.said.push((before, Span { start: since, end: from }));
            }
            self.standing.insert(place, (f, from));
        }
    }

    /// Every fact with the region it is stated over, and those that stand
    /// where the run ends.
    fn finish(self) -> (Vec<(Proven<'a>, Span)>, Vec<Proven<'a>>) {
        let LetThrough { end, standing, mut said } = self;
        let mut left: Vec<(Proven<'a>, Point)> = standing.into_values().collect();
        left.sort_by_key(|(f, since)| (*since, f.read.start_byte()));
        said.extend(left.iter().map(|(f, since)| (f.clone(), Span { start: *since, end })));
        (said, left.into_iter().map(|(f, _)| f).collect())
    }
}

/// What the builtin reftype token `s` proves: the tokens are a fixed Perl
/// language constant (reading a grammar constant, not a rule-#10 shape-table
/// over an open behavior set). `None` when `s` is no token, `Some(None)` when
/// it is one that states no type.
fn reftype_token(s: &str) -> Option<Option<StatedType>> {
    match s {
        // A container token is a meet with what the operand held
        // (`ref_tag_proof`), never a type standing alone.
        "Regexp" => Some(Some(StatedType::regexp())),
        s => crate::model::file_analysis::RefTagFn::is_reftype(s).then_some(None),
    }
}

/// Whether `word`, written where a class is named, is one's name. `HASH` is
/// what a value is, and the trailing `::` of a bareword (`Foo::Bar::`) quotes
/// the name before it.
pub(super) fn spells_a_class(word: &str) -> bool {
    use crate::model::conventions::{is_bareword_class_name, PERL_SEP, PERL_SPELLINGS};
    !word.ends_with(PERL_SEP) && reftype_token(word).is_none() && is_bareword_class_name(word, &PERL_SPELLINGS)
}

/// What a tag from `via` equal to `s` proves of the operand `read`: a
/// container token keeps the arms of its value that are such a container
/// (`ref` an unblessed one, `reftype` any), any other token or class is the
/// type it names.
fn ref_tag_proof(via: crate::model::file_analysis::RefTagFn, s: &str, read: Span) -> Option<NarrowOp> {
    use crate::model::file_analysis::RefTagFn;
    use crate::model::witnesses::{RefRep, UndefAtUse, UseNeeds};
    let rep = match s {
        "HASH" => RefRep::Hash,
        "ARRAY" => RefRep::Array,
        "CODE" => RefRep::Code,
        _ => return tag_string_to_type(via, s).map(NarrowOp::Exactly),
    };
    let objects = match via {
        RefTagFn::Ref => false,
        RefTagFn::RefType => true,
        RefTagFn::Blessed => return None,
    };
    Some(NarrowOp::Admits { read, needs: UseNeeds { rep, strings: false, undef: UndefAtUse::Fails, objects } })
}

/// What a tag from `via` equal to `s` proves: `ref` names a reftype token
/// or a class, `reftype` only a token, `blessed` only a class.
fn tag_string_to_type(via: crate::model::file_analysis::RefTagFn, s: &str) -> Option<StatedType> {
    use crate::model::file_analysis::RefTagFn;
    match via {
        RefTagFn::Ref => reftype_token(s).unwrap_or_else(|| Some(StatedType::exactly(s))),
        RefTagFn::RefType => reftype_token(s).flatten(),
        RefTagFn::Blessed => (!s.is_empty()).then(|| StatedType::exactly(s)),
    }
}

/// A narrowable subject node: a plain scalar, or a constant hash/array
/// place element (`$self->{x}`).
fn is_subject_node_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Scalar | Kind::HashElementExpression | Kind::ArrayElementExpression
    )
}

/// The subject a one-argument call asks about (`defined($x)` /
/// `defined $self->{x}` / `defined($x = f())`) — the first scalar, place or
/// assignment operand, groups peeled.
/// Does NOT descend into a call/deref (`ref(f($x))` is `f`'s return, not
/// `$x`), so the group-peeling child finder is exactly right.
fn call_subject<'a>(node: Node<'a>) -> Option<Node<'a>> {
    crate::cst::first_named_child_where(node, |k| is_subject_node_kind(k) || k == Kind::AssignmentExpression)
}

/// A condition's logical connective. Each operator has two spellings, and
/// the low-precedence ones (`not`, `and`, `or`) are nodes of their own.
enum Logical<'a> {
    Not(Node<'a>),
    And(Node<'a>, Node<'a>),
    Or(Node<'a>, Node<'a>),
}

fn logical_shape<'a>(cond: Node<'a>, source: &[u8]) -> Option<Logical<'a>> {
    match cond.kind_of() {
        Kind::UnaryExpression if raw_leading_op(cond, source) == "!" => {
            cond.field(Field::Operand).map(Logical::Not)
        }
        Kind::LogicalNotExpression => cond.field(Field::Operand).map(Logical::Not),
        Kind::BinaryExpression | Kind::LowprecLogicalExpression => {
            let (l, r) = (cond.field(Field::Left)?, cond.field(Field::Right)?);
            match raw_mid_op(cond, source).as_str() {
                "&&" | "and" => Some(Logical::And(l, r)),
                "||" | "or" => Some(Logical::Or(l, r)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `L && R` / `L || R`: whether R runs where L holds, and the two sides.
fn connective<'a>(expr: Node<'a>, source: &[u8]) -> Option<(bool, Node<'a>, Node<'a>)> {
    match logical_shape(expr, source)? {
        Logical::And(l, r) => Some((true, l, r)),
        Logical::Or(l, r) => Some((false, l, r)),
        Logical::Not(_) => None,
    }
}

/// The facts `refused` states where `cond`, which refuses them, is past.
fn refused_in<'a>(refused: Vec<Refusal<'a>>, cond: Node<'a>) -> Vec<Proven<'a>> {
    let end = cond.end_position();
    let fact = |(subject, test, read): Refusal<'a>| {
        let since = vec![Span { start: read.end_position(), end }];
        Proven { subject, op: NarrowOp::Refuses { read: node_to_span(read), test }, read, since, held: None }
    };
    last_speaks(refused.into_iter().map(fact).collect())
}

/// The narrowing facts `cond` proves over a region where it evaluates to
/// `holds`. A connective proves its sides only where every side is known:
/// `A && B` true proves A and B, `A || B` false proves not-A and not-B,
/// and the other two outcomes prove only what both sides would
/// (`refused_either_way`).
/// `builder` is threaded so recognizers can consult constant-fold state (a
/// folded class name in `$x->isa($CLASS)`).
fn facts_for_region<'a>(builder: &Builder<'a>, cond: Node<'a>, holds: bool) -> Vec<Proven<'a>> {
    facts_of(builder, cond, holds, Follow::Held)
}

/// Whether a variable in a condition stands for the test it holds. One held
/// by a test already followed doesn't: a chain of them would be walked again
/// from each of its links.
#[derive(Clone, Copy, PartialEq)]
enum Follow {
    Held,
    Nothing,
}

fn facts_of<'a>(builder: &Builder<'a>, cond: Node<'a>, holds: bool, follow: Follow) -> Vec<Proven<'a>> {
    let mut facts = Vec::new();
    collect_facts(builder, cond, holds, follow, &mut facts);
    let end = cond.end_position();
    for f in &mut facts {
        f.since.push(Span { start: f.read.end_position(), end });
    }
    last_speaks(facts)
}

fn collect_facts<'a>(builder: &Builder<'a>, cond: Node<'a>, holds: bool, follow: Follow, out: &mut Vec<Proven<'a>>) {
    // Peel transparent `(...)` / single-element list wrappers up front, so
    // `if (($x->isa('Foo')))` and nested grouping fall through to the real
    // condition — one shared primitive instead of a per-shape arm.
    let cond = crate::cst::peel_groups(cond);
    match logical_shape(cond, builder.source) {
        Some(Logical::Not(x)) => collect_facts(builder, x, !holds, follow, out),
        Some(Logical::And(l, r)) if holds => {
            collect_facts(builder, l, true, follow, out);
            collect_facts(builder, r, true, follow, out);
        }
        Some(Logical::Or(l, r)) if !holds => {
            collect_facts(builder, l, false, follow, out);
            collect_facts(builder, r, false, follow, out);
        }
        Some(Logical::And(..) | Logical::Or(..)) => {
            out.extend(refusals(builder, cond, holds).into_iter().map(|(subject, test, read)| {
                Proven { subject, op: NarrowOp::Refuses { read: node_to_span(read), test }, read, since: Vec::new(), held: None }
            }));
            out.extend(text_fact(builder, cond, holds));
        }
        None => {
            out.extend(recognize_atom(builder, cond).and_then(|f| {
                f.op_for_region(holds).map(|op| Proven { subject: f.subject, op, read: f.read, since: Vec::new(), held: None })
            }));
            out.extend(text_fact(builder, cond, holds));
            out.extend(every_value_facts(builder, cond, holds, follow));
            if follow == Follow::Held {
                out.extend(held_facts(builder, cond, holds));
            }
        }
    }
}

/// What `cond` leaves the one string it tests, where it evaluates to `holds`:
/// `$m eq 'read'`, `$m eq 'r' || $m eq 'w'`.
fn text_fact<'a>(builder: &Builder<'a>, cond: Node<'a>, holds: bool) -> Option<Proven<'a>> {
    let (read, texts) = builder.tested_text(cond, holds)?;
    let op = NarrowOp::Compared { read: node_to_span(read), texts };
    Some(Proven { subject: builder.narrow_subject_of(read)?, op, read, since: Vec::new(), held: None })
}

/// What a `grep` used as a count proves of each list it counted, where `cond`
/// evaluates to `holds`: with none counted every value failed the test
/// (`die if grep { !ref $_ } @l`), with as many as the list has every value
/// passed (`@l == grep { ref $_ } @l`).
fn every_value_facts<'a>(builder: &Builder<'a>, cond: Node<'a>, holds: bool, follow: Follow) -> Vec<Proven<'a>> {
    use crate::model::file_analysis::ListForm;
    let Some((grep, held, passes)) = counted_grep(builder, cond, holds, follow) else { return Vec::new() };
    let (Some(callback), Some(list)) = (grep.field(Field::Callback), grep.field(Field::List)) else { return Vec::new() };
    let Some(test) = crate::cst::lone_test(callback) else { return Vec::new() };
    let Some(proof) = value_proof(builder, facts_of(builder, test, passes, Follow::Nothing)) else { return Vec::new() };
    let mut out = Vec::new();
    for list in crate::cst::list_elements_or_self(list) {
        // Of `@$r` the subject is `$r`, whose list the values are.
        let (holder, form) = match crate::cst::deref_operand_expr(list) {
            Some(holder) => (holder, ListForm::Ref),
            None => (list, ListForm::Values),
        };
        if !list.is(Kind::Array) || !(holder == list || is_subject_node_kind(holder.kind_of())) {
            continue;
        }
        let Some(subject) = builder.narrow_subject_of(holder) else { continue };
        let op = match &proof {
            ValueProof::Is(ty) => NarrowOp::To(StatedType::list_of(ty.clone(), form)),
            ValueProof::Passed(passed) => NarrowOp::Every { read: node_to_span(holder), passed: *passed },
        };
        out.push(Proven { subject, op, read: holder, since: vec![node_to_span(callback)], held: None });
    }
    match held {
        Some(held) => held_by(out, &held),
        None => out,
    }
}

/// What a test proved, where `cond` is the variable its outcome was kept in.
/// A `grep` kept is read by its count ([`counted_grep`]).
fn held_facts<'a>(builder: &Builder<'a>, cond: Node<'a>, holds: bool) -> Vec<Proven<'a>> {
    let Some((test, held)) = builder.held_test(cond).filter(|(test, _)| !crate::cst::is_grep(*test)) else { return Vec::new() };
    held_by(facts_of(builder, test, holds, Follow::Nothing), &held)
}

/// `facts` of a test, where the outcome `held` keeps is what was read. A tag's
/// own rule follows its variable by name, and is left to it.
fn held_by<'a>(mut facts: Vec<Proven<'a>>, held: &HeldTest<'a>) -> Vec<Proven<'a>> {
    facts.retain(|f| matches!(f.subject, NarrowSubject::Place { .. }));
    for f in &mut facts {
        f.since.push(held.until_read);
        f.held = Some(HeldTest { of_undef: f.op.holds_of_undef(), ..held.clone() });
    }
    facts
}

/// Is `value` a test, or a `grep` counted, which a scalar assigned it is
/// true by?
pub(super) fn is_test(value: Node<'_>, source: &[u8]) -> bool {
    let value = crate::cst::peel_groups(value);
    crate::cst::is_grep(value)
        || logical_shape(value, source).is_some()
        || matches!(
            value.kind_of(),
            Kind::MethodCallExpression
                | Kind::EqualityExpression
                | Kind::Func1opCallExpression
                | Kind::AmbiguousFunctionCallExpression
                | Kind::FunctionCallExpression
        )
}

/// What one test proved of the value it was given.
enum ValueProof {
    /// Its type.
    Is(StatedType),
    Passed(crate::model::witnesses::Passed),
}

/// What `facts` say of the topic itself, the value a `grep` tests; `None`
/// where they say nothing a list's values can carry.
fn value_proof<'a>(builder: &Builder<'a>, facts: Vec<Proven<'a>>) -> Option<ValueProof> {
    let mut passed = crate::model::witnesses::Passed::default();
    let mut any = false;
    for f in facts {
        let topic = Place::variable(builder.binding_key_here(crate::model::conventions::TOPIC_VARIABLE, f.read.start_position()));
        if !matches!(&f.subject, NarrowSubject::Place { place, .. } if *place == topic) {
            continue;
        }
        any = true;
        match f.op {
            NarrowOp::To(ty) | NarrowOp::Exactly(ty) => return Some(ValueProof::Is(ty)),
            NarrowOp::Defined { .. } | NarrowOp::ImpliesDefined { .. } => passed.defined = true,
            NarrowOp::Refers { .. } => passed.refers = true,
            // Where nothing else says so, an object may be among them.
            NarrowOp::Number { plain, .. } => {
                passed.number = true;
                if plain {
                    passed.refuses = Some(crate::model::witnesses::RefTest::EVERY);
                }
            }
            NarrowOp::Admits { needs, .. } => passed.admits = Some(needs),
            NarrowOp::Refuses { test, .. } => passed.refuses = Some(passed.refuses.map_or(test, |t| t.or(test))),
            NarrowOp::TagEq { .. } | NarrowOp::Constrained { .. } | NarrowOp::Every { .. } | NarrowOp::Compared { .. } | NarrowOp::Exists => any = false,
        }
    }
    any.then_some(ValueProof::Passed(passed))
}

/// The `grep` whose count `cond` tests, and whether every value of its list
/// passed its test (`true`) or failed it, where `cond` evaluates to `holds`.
/// `None` where the count leaves some of each.
fn counted_grep<'a>(builder: &Builder<'a>, cond: Node<'a>, holds: bool, follow: Follow) -> Option<(Node<'a>, Option<HeldTest<'a>>, bool)> {
    let count = |n: Node<'a>| {
        let n = crate::cst::peel_groups(n);
        let n = crate::cst::callee_word(n, builder.source)
            .filter(|f| crate::model::builtins::gives_operand_as_one_value(f))
            .and_then(|_| crate::cst::call_arg(n, 0))
            .map_or(n, crate::cst::peel_groups);
        if crate::cst::is_grep(n) {
            return Some((n, None));
        }
        let (grep, held) = builder.held_test(n).filter(|(test, _)| follow == Follow::Held && crate::cst::is_grep(*test))?;
        Some((grep, Some(held)))
    };
    if !cond.is(Kind::EqualityExpression) {
        return count(cond).filter(|_| !holds).map(|(grep, held)| (grep, held, false));
    }
    let equal = match raw_mid_op(cond, builder.source).as_str() {
        "==" => true,
        "!=" => false,
        _ => return None,
    };
    let (left, right) = (cond.field(Field::Left)?, cond.field(Field::Right)?);
    let ((grep, held), other) = count(left).map(|g| (g, right)).or_else(|| count(right).map(|g| (g, left)))?;
    let other = crate::cst::peel_groups(other);
    let text = other.utf8_text(builder.source).ok()?;
    let whole = other.is(Kind::Array) && grep.field(Field::List)?.utf8_text(builder.source).ok()? == text;
    (equal == holds && (whole || text == "0")).then_some((grep, held, whole))
}

/// Facts that hold together over one region, in the order their tests ran:
/// of one subject the last speaks, since two regions on one span would
/// otherwise tie and join. What a test reads is what the ones before it left
/// (`!defined $n || !$n`, an `elsif`), so it holds what they proved too, and
/// says it even where it adds nothing of its own ([`Unstripped::Typed`]). Two
/// that each state a type (`$x->isa('A') && $x->isa('B')`) both stand:
/// neither read the other, and the subject answers to both.
fn last_speaks(facts: Vec<Proven<'_>>) -> Vec<Proven<'_>> {
    let mut kept: Vec<Proven<'_>> = Vec::new();
    // By subject, which kept facts are of it: one, unless each states a type.
    let mut of: std::collections::HashMap<Place, Vec<usize>> = Default::default();
    for f in facts.into_iter().rev() {
        let NarrowSubject::Place { place, .. } = &f.subject else {
            kept.push(f);
            continue;
        };
        let later = of.entry(place.clone()).or_default();
        let types = f.op.states_a_type() && later.iter().all(|&i| kept[i].op.states_a_type());
        if later.is_empty() || types {
            later.push(kept.len());
            kept.push(f);
        } else {
            for &i in later.iter() {
                kept[i].op = kept[i].op.clone().after(&f.op);
            }
        }
    }
    kept.reverse();
    kept
}

/// What a condition refuses of one subject, with the subject's read.
type Refusal<'a> = (NarrowSubject, crate::model::witnesses::RefTest, Node<'a>);

/// What `cond` refuses of each subject where it evaluates to `holds`: a
/// failed test of the reference the kinds it passes, a failed `defined`
/// (undef is no reference) and a false `$x` all of them.
fn refusals<'a>(builder: &Builder<'a>, cond: Node<'a>, holds: bool) -> Vec<Refusal<'a>> {
    use crate::model::witnesses::RefTest;
    let cond = crate::cst::peel_groups(cond);
    match logical_shape(cond, builder.source) {
        Some(Logical::Not(x)) => refusals(builder, x, !holds),
        Some(Logical::And(l, r)) if holds => [refusals(builder, l, true), refusals(builder, r, true)].concat(),
        Some(Logical::Or(l, r)) if !holds => [refusals(builder, l, false), refusals(builder, r, false)].concat(),
        Some(Logical::And(l, r) | Logical::Or(l, r)) => refused_either_way(refusals(builder, l, holds), refusals(builder, r, holds)),
        None => recognize_atom(builder, cond)
            .filter(|f| f.asserts_when_true != holds)
            .and_then(|f| {
                let test = match f.op {
                    NarrowOp::Admits { needs, .. } => RefTest::kind(needs.rep),
                    NarrowOp::ImpliesDefined { test, .. } => test,
                    NarrowOp::Defined { .. } | NarrowOp::Refers { .. } => RefTest::EVERY,
                    NarrowOp::Number { .. } | NarrowOp::To(_) | NarrowOp::Exactly(_) | NarrowOp::TagEq { .. } | NarrowOp::Constrained { .. } | NarrowOp::Refuses { .. } | NarrowOp::Every { .. } | NarrowOp::Compared { .. } | NarrowOp::Exists => return None,
                };
                Some((f.subject, test, f.read))
            })
            .into_iter()
            .collect(),
    }
}

/// What one of two failed tests refuses, whichever it was: of a subject
/// both name, what each turns away (`ref $x && ref $x eq 'HASH'` failed on
/// no hash).
fn refused_either_way<'a>(left: Vec<Refusal<'a>>, right: Vec<Refusal<'a>>) -> Vec<Refusal<'a>> {
    use crate::model::witnesses::RefTest;
    use std::collections::HashMap;
    fn of<'s>(side: &'s [Refusal<'_>]) -> HashMap<&'s Place, RefTest> {
        let mut tests: HashMap<&Place, RefTest> = HashMap::new();
        for (s, test, _) in side {
            let Some(place) = s.subject() else { continue };
            let t = tests.entry(place).or_insert(RefTest::NONE);
            *t = t.or(*test);
        }
        tests
    }
    let (mut each, other) = (of(&left), of(&right));
    let mut out: Vec<Refusal<'a>> = Vec::new();
    for (subject, _, read) in &left {
        // A subject's first refusal speaks for all of them.
        let Some(place) = subject.subject() else { continue };
        let Some(test) = each.remove(place) else { continue };
        let test = test.and(other.get(place).copied().unwrap_or(RefTest::NONE));
        if test != RefTest::NONE {
            out.push((subject.clone(), test, *read));
        }
    }
    out
}

/// Every guard literal in `cond` — an atom plus the negations applied
/// directly to it — with the literal's node. A negation over a connective
/// does not reach the atoms inside it (`!(A && B)` says nothing about A
/// alone), so each literal's polarity is its own.
fn guard_literals<'a>(builder: &Builder<'a>, cond: Node<'a>, out: &mut Vec<(GuardFact<'a>, Node<'a>)>) {
    let cond = crate::cst::peel_groups(cond);
    if let Some(fact) = guard_literal(builder, cond) {
        out.push((fact, cond));
        return;
    }
    match logical_shape(cond, builder.source) {
        Some(Logical::Not(x)) => guard_literals(builder, x, out),
        Some(Logical::And(l, r) | Logical::Or(l, r)) => {
            guard_literals(builder, l, out);
            guard_literals(builder, r, out);
        }
        None => {}
    }
}

fn guard_literal<'a>(builder: &Builder<'a>, cond: Node<'a>) -> Option<GuardFact<'a>> {
    let cond = crate::cst::peel_groups(cond);
    match logical_shape(cond, builder.source) {
        Some(Logical::Not(x)) => guard_literal(builder, x).map(|mut f| {
            f.asserts_when_true = !f.asserts_when_true;
            f
        }),
        Some(_) => None,
        None => recognize_atom(builder, cond),
    }
}

/// The guard fact a single (non-connective) condition states, if any.
fn recognize_atom<'a>(builder: &Builder<'a>, cond: Node<'a>) -> Option<GuardFact<'a>> {
    let source = builder.source;
    match cond.kind_of() {
        Kind::MethodCallExpression => {
            recognize_can_guard(builder, cond, source).or_else(|| recognize_isa_guard(builder, cond)).or_else(|| recognize_type_check(builder, cond).map(|(f, _)| f))
        }
        Kind::EqualityExpression => recognize_ref_eq_guard(builder, cond, source),
        Kind::BinaryExpression => recognize_class_pattern_guard(builder, cond),
        Kind::RelationalExpression => recognize_isa_guard(builder, cond),
        Kind::Func1opCallExpression | Kind::AmbiguousFunctionCallExpression | Kind::FunctionCallExpression => {
            recognize_sub_guard(builder, cond)
                .or_else(|| recognize_defined_guard(builder, cond, source))
                .or_else(|| recognize_ref_guard(builder, cond))
                .or_else(|| recognize_number_test(builder, cond))
                .or_else(|| recognize_isa_guard(builder, cond))
                .or_else(|| recognize_type_check(builder, cond).map(|(f, _)| f))
        }
        // `if (my $x = f())`, `$x = f() or die`: the test is the value the
        // assignment stored, so it is a truth test of the scalar it wrote.
        kind if is_subject_node_kind(kind) || kind == Kind::AssignmentExpression => Some(GuardFact {
            subject: builder.narrow_subject_of(cond)?,
            op: NarrowOp::ImpliesDefined { read: node_to_span(cond), unstripped: Unstripped::Silent, test: crate::model::witnesses::RefTest::ANY },
            asserts_when_true: true,
            read: cond,
        }),
        _ => None,
    }
}

/// A plugin-declared type check → narrow its operand to what a passing
/// check proves: a function (`is_ArrayRef($x)` / `assert_Str($x)`), or a
/// method of a constraint value (`$type->check($x)`, `Int->assert_valid($x)`).
/// The second answer says whether the call dies when the check fails.
pub(super) fn recognize_type_check<'a>(builder: &Builder<'a>, call: Node<'a>) -> Option<(GuardFact<'a>, bool)> {
    if let Some(mc) = crate::cst::MethodCall::cast(call) {
        let check = builder.plugins.type_check_method(mc.method()?.utf8_text(builder.source).ok()?)?;
        let arg = crate::cst::peel_groups(call.field(Field::Arguments)?);
        if !is_subject_node_kind(arg.kind_of()) {
            return None;
        }
        let constraint = crate::model::witnesses::WitnessAttachment::Expr(node_to_span(mc.invocant()?));
        return Some((
            GuardFact {
                subject: builder.narrow_subject_of(arg)?,
                op: NarrowOp::Constrained { constraint },
                asserts_when_true: true,
                read: arg,
            },
            check.asserts,
        ));
    }
    let at = call.start_position();
    let (check, arg) = crate::cst::subject_call(call, builder.source, |name| builder.type_check_fn(name, at))?;
    let op = match check.constraint {
        crate::build::plugin::CheckedConstraint::Proves(ty) => NarrowOp::To(ty),
        crate::build::plugin::CheckedConstraint::Declared { library, name } => NarrowOp::Constrained {
            constraint: crate::model::witnesses::WitnessAttachment::returns_of(library, name),
        },
    };
    Some((
        GuardFact {
            subject: builder.narrow_subject_of(arg)?,
            op,
            asserts_when_true: true,
            read: arg,
        },
        check.asserts,
    ))
}

/// `looks_like_number $x`: the operand reads as a number.
fn recognize_number_test<'a>(builder: &Builder<'a>, call: Node<'a>) -> Option<GuardFact<'a>> {
    if !builder.is_number_test(crate::cst::callee_word(call, builder.source)?, call.start_position()) {
        return None;
    }
    let arg = call_subject(call)?;
    Some(GuardFact {
        subject: builder.narrow_subject_of(arg)?,
        op: NarrowOp::Number { read: node_to_span(arg), plain: false },
        asserts_when_true: true,
        read: arg,
    })
}

/// `defined &f` / `exists &P::f`: the sub exists.
fn recognize_sub_guard<'a>(builder: &Builder<'a>, call: Node<'a>) -> Option<GuardFact<'a>> {
    let asked = crate::cst::asked_sub(call, builder.source)?;
    let written_in = builder.import_scope_at(call.start_position());
    let (package, name) = match crate::model::file_analysis::split_qualified(asked.name, &crate::model::conventions::PERL_SPELLINGS) {
        (Some(""), name) => (crate::model::conventions::PERL_ROOT_PACKAGE, name),
        (Some(package), name) => (package, name),
        (None, name) => (written_in.package(), name),
    };
    let on = Holder::Package(package.to_string());
    Some(GuardFact { subject: NarrowSubject::Named(Asked::Name(name.to_string()), on), op: NarrowOp::Exists, asserts_when_true: true, read: asked.node })
}

/// `$o->can('m')` / `Foo->can('m')`: the invocant answers `m`.
fn recognize_can_guard<'a>(builder: &Builder<'a>, call: Node<'a>, source: &[u8]) -> Option<GuardFact<'a>> {
    let mc = crate::cst::MethodCall::cast(call)?;
    if mc.method()?.utf8_text(source).ok()? != "can" {
        return None;
    }
    let read = mc.invocant()?;
    let name = String::from(crate::cst::string_content_text(call.field(Field::Arguments)?, source)?);
    let on = match builder.current_package_literal(read) {
        Some(package) => Holder::Package(package),
        None if matches!(read.kind_of(), Kind::Bareword | Kind::Package) => Holder::Package(read.utf8_text(source).ok()?.to_string()),
        None => Holder::Receiver(read.utf8_text(source).ok()?.to_string()),
    };
    Some(GuardFact { subject: NarrowSubject::Named(Asked::Name(name), on), op: NarrowOp::Exists, asserts_when_true: true, read })
}

/// `ref($x) =~ /^My::/` / `blessed($x) !~ $re`: a pattern picked the class,
/// so the subject may be a child nobody told us of, with methods the class we
/// know lacks. What we do know of the subject stands.
/// `TODO(kept-tag-pattern)`: the tag kept in a variable (`my $r = ref $x;
/// $r =~ …`) says nothing yet. Rule: `$r` read there holds the tag of `$x`
/// (`emit_tag_narrowing_witnesses`), so it is the same test.
fn recognize_class_pattern_guard<'a>(builder: &Builder<'a>, test: Node<'a>) -> Option<GuardFact<'a>> {
    use crate::model::file_analysis::RefTagFn;
    let asserts_when_true = match raw_mid_op(test, builder.source).as_str() {
        "=~" => true,
        "!~" => false,
        _ => return None,
    };
    let (via, read) = builder.ref_tag_call(crate::cst::peel_groups(test.field(Field::Left)?))?;
    // `reftype` never gives a class.
    if via == RefTagFn::RefType {
        return None;
    }
    let on = Holder::Receiver(read.utf8_text(builder.source).ok()?.to_string());
    Some(GuardFact { subject: NarrowSubject::Named(Asked::AnyMethod, on), op: NarrowOp::Exists, asserts_when_true, read })
}

/// `defined $x` / `defined($x)` → strip `Optional` off the subject.
fn recognize_defined_guard<'a>(builder: &Builder<'a>, call: Node<'a>, source: &[u8]) -> Option<GuardFact<'a>> {
    if crate::model::builtins::asks_of_operand(crate::cst::callee_word(call, source)?) != Some(crate::model::builtins::Asked::Defined) {
        return None;
    }
    let arg = call_subject(call)?;
    Some(GuardFact {
        subject: builder.narrow_subject_of(arg)?,
        op: NarrowOp::Defined { read: node_to_span(arg), unstripped: Unstripped::Silent },
        asserts_when_true: true,
        read: arg,
    })
}

/// The truth of `ref $x` / `reftype $x` / `blessed $x`. A reference's tag
/// is true and any other value's false, so `ref` keeps the references where
/// it holds and drops them where it fails. `blessed` strips `Optional` where
/// it holds (the extra "is an object" precision has no lattice target yet)
/// and proves nothing where it fails, since a class type is also the type of
/// the class's name.
fn recognize_ref_guard<'a>(builder: &Builder<'a>, call: Node<'a>) -> Option<GuardFact<'a>> {
    use crate::model::file_analysis::RefTagFn;
    let (via, arg) = builder.ref_tag_call(call)?;
    let read = node_to_span(arg);
    let op = match via {
        RefTagFn::Ref | RefTagFn::RefType => NarrowOp::Refers { read },
        RefTagFn::Blessed => NarrowOp::ImpliesDefined { read, unstripped: Unstripped::Silent, test: crate::model::witnesses::RefTest::NONE },
    };
    Some(GuardFact {
        subject: builder.narrow_subject_of(arg)?,
        op,
        asserts_when_true: true,
        read: arg,
    })
}

/// `$x->isa('Foo')`, `$x->DOES('Role')`, `UNIVERSAL::isa($x, 'Foo')`,
/// `$x isa Foo` → narrow `$x` to `ClassName`; `$x->isa('UNIVERSAL')` holds of
/// any object and says only that it is one. The class operand is a name, or a
/// scalar that the builder's constant fold pins to a single class
/// (`my $C = 'Foo'; $x->isa($C)`).
fn recognize_isa_guard<'a>(builder: &Builder<'a>, test: Node<'a>) -> Option<GuardFact<'a>> {
    use crate::model::file_analysis::RefTagFn;
    let (read, class) = builder.instance_test(test)?;
    let subject = builder.narrow_subject_of(read)?;
    // Beside the operator a bareword is the class; handed to a call it may
    // be a constant's.
    let bare = test.is(Kind::RelationalExpression) && class.is(Kind::Bareword);
    let class = crate::cst::string_content_text(class, builder.source)
        .map(String::from)
        .or_else(|| builder.folded_class_name_arg(class))
        .or_else(|| builder.current_package_literal(class))
        .or_else(|| bare.then(|| class.utf8_text(builder.source).ok().map(str::to_string))?)?;
    let at = node_to_span(read);
    let op = match crate::model::conventions::is_universal_class(&class) {
        true => NarrowOp::ImpliesDefined { read: at, unstripped: Unstripped::Silent, test: crate::model::witnesses::RefTest::NONE },
        // Asked as a function, it holds of what a value refers to as well:
        // `UNIVERSAL::isa({}, 'HASH')`.
        false if crate::cst::MethodCall::cast(test).is_none() && reftype_token(&class).is_some() => {
            ref_tag_proof(RefTagFn::RefType, &class, at)?
        }
        false => NarrowOp::To(StatedType::class(class)),
    };
    Some(GuardFact { subject, op, asserts_when_true: true, read })
}

/// `ref($x) eq 'Foo'` / `reftype($x) eq 'HASH'` / `blessed($x) eq 'Foo'`
/// (either operand order) → narrow `$x` to the proven type;
/// `__PACKAGE__` proves the enclosing class. A scalar compared to a
/// literal (`$ref eq 'ARRAY'`) is a guard on whatever tag it holds —
/// resolved once its value folds (`emit_tag_narrowing_witnesses`).
fn recognize_ref_eq_guard<'a>(builder: &Builder<'a>, eq: Node<'a>, source: &[u8]) -> Option<GuardFact<'a>> {
    let asserts_when_true = match raw_mid_op(eq, source).as_str() {
        "eq" => true,
        "ne" => false,
        _ => return None,
    };
    let left = eq.field(Field::Left)?;
    let right = eq.field(Field::Right)?;
    let call = |n: Node<'a>| builder.ref_tag_call(crate::cst::peel_groups(n));
    if let Some(((via, operand), lit)) = call(left).map(|c| (c, right)).or_else(|| call(right).map(|c| (c, left))) {
        let op = match crate::cst::string_content_text(lit, source) {
            Some(s) => ref_tag_proof(via, &s, node_to_span(operand))?,
            None => NarrowOp::Exactly(StatedType::exactly(builder.current_package_literal(lit)?)),
        };
        return Some(GuardFact {
            subject: builder.narrow_subject_of(operand)?,
            op,
            asserts_when_true,
            read: operand,
        });
    }
    let tagged = |var: Node<'a>, lit: Node<'a>| {
        let var = crate::cst::peel_groups(var);
        if !var.is(Kind::Scalar) {
            return None;
        }
        let name = crate::cst::canonical_var_name(var, source)?;
        let place = Place::variable(builder.binding_key_here(&name, var.start_position()));
        Some((place, crate::cst::string_content_text(lit, source)?, var))
    };
    let (var, lit, read) = tagged(left, right).or_else(|| tagged(right, left))?;
    Some(GuardFact { subject: NarrowSubject::TagOf(var), op: NarrowOp::TagEq { read: node_to_span(read), lit: lit.into() }, asserts_when_true, read })
}

impl<'a> Builder<'a> {
    /// An operator that tests a class names it, wherever it stands and
    /// whatever it tests: `ref $x eq 'Foo'`, `$x isa Foo`. (A guard needs a
    /// subject it can narrow; the name doesn't.) A call that does is a row of
    /// the class table (`name_call_classes`).
    pub(super) fn add_class_test_ref(&mut self, test: Node<'a>) {
        let Some(class) = self.tested_class(test) else { return };
        let (name, span) = match class.is(Kind::Bareword) {
            true => (class.utf8_text(self.source).ok().map(str::to_string), node_to_span(class)),
            false => (crate::cst::string_content_text(class, self.source).map(String::from), crate::cst::string_content_span(class)),
        };
        if let Some(name) = name.filter(|name| spells_a_class(name)) {
            self.add_ref(RefKind::PackageRef, span, name, AccessKind::Test);
        }
    }

    /// `call` only asks about a value, so it writes nothing: a type check,
    /// a number test or a ref-tag function, whose contract a library declares, and what every
    /// class answers of itself (`$x->isa('A')`, `UNIVERSAL::can($x, 'm')`).
    /// The one answer to "may this call write?" for a callee that is not a
    /// builtin.
    pub(super) fn only_asks(&self, call: Node<'a>) -> bool {
        use crate::model::conventions::{is_class_question_name, is_universal_class, split_qualified, PERL_SPELLINGS};
        let of_a_class = match crate::cst::MethodCall::cast(call) {
            Some(mc) => mc.method().and_then(|m| m.utf8_text(self.source).ok()).is_some_and(is_class_question_name),
            None => crate::cst::callee_word(call, self.source).is_some_and(|word| {
                let (package, name) = split_qualified(word, &PERL_SPELLINGS);
                package.is_some_and(is_universal_class) && is_class_question_name(name)
            }),
        };
        of_a_class || recognize_type_check(self, call).is_some() || self.ref_tag_call(call).is_some() || recognize_number_test(self, call).is_some()
    }

    /// What `test` asks about and the class it names, where it asks whether a
    /// value is of a class: the one reader of its three spellings.
    fn instance_test(&self, test: Node<'a>) -> Option<(Node<'a>, Node<'a>)> {
        use crate::model::conventions::{is_instance_test_name, is_universal_class, split_qualified, PERL_SPELLINGS};
        if let Some(mc) = crate::cst::MethodCall::cast(test) {
            let method = mc.method()?.utf8_text(self.source).ok()?;
            return is_instance_test_name(method).then(|| Some((mc.invocant()?, crate::cst::call_arg(test, 0)?)))?;
        }
        if crate::cst::ARGUMENT_TAKERS.contains(&test.kind_of()) {
            let (package, name) = split_qualified(crate::cst::callee_word(test, self.source)?, &PERL_SPELLINGS);
            return (package.is_some_and(is_universal_class) && is_instance_test_name(name))
                .then(|| Some((crate::cst::call_arg(test, 0)?, crate::cst::call_arg(test, 1)?)))?;
        }
        self.isa_operands(test)
    }

    /// The operand of `test` that names the class.
    fn tested_class(&self, test: Node<'a>) -> Option<Node<'a>> {
        match test.kind_of() {
            Kind::EqualityExpression if matches!(raw_mid_op(test, self.source).as_str(), "eq" | "ne") => {
                let (left, right) = (test.field(Field::Left)?, test.field(Field::Right)?);
                let tag = |n: Node<'a>| {
                    self.ref_tag_call(crate::cst::peel_groups(n)).is_some_and(|(via, _)| via.can_name_a_class())
                };
                match (tag(left), tag(right)) {
                    (true, _) => Some(right),
                    (_, true) => Some(left),
                    _ => None,
                }
            }
            _ => self.instance_test(test).map(|(_, class)| class),
        }
    }

    /// The object and the class of an `$x isa Foo`.
    pub(super) fn isa_operands(&self, node: Node<'a>) -> Option<(Node<'a>, Node<'a>)> {
        use crate::model::conventions::is_instance_test_name;
        let isa = node.is(Kind::RelationalExpression) && is_instance_test_name(&raw_mid_op(node, self.source));
        isa.then(|| Some((node.field(Field::Left)?, node.field(Field::Right)?)))?
    }

    /// Classify a guard's operand into the subject it narrows: a plain
    /// scalar (`Variable`), else a part of a variable whose every
    /// subscript names its slot (`Place`). An assignment's value is what it
    /// stored, so a guard on one is about the scalar it wrote.
    /// The test whose outcome the variable `read` holds, where its one
    /// assignment always runs before `read` does: a statement of its own, in
    /// a block around the read, of the same body.
    fn held_test(&self, read: Node<'a>) -> Option<(Node<'a>, HeldTest<'a>)> {
        if !matches!(read.kind_of(), Kind::Scalar | Kind::Array) {
            return None;
        }
        let name = crate::cst::canonical_var_name(read, self.source)?;
        let test = crate::cst::peel_groups(self.resolve_constant_test(&name, read)?);
        let mut write = self.syntax.parent(test)?;
        while !write.is(Kind::AssignmentExpression) {
            write = self.syntax.parent(write)?;
        }
        // `my ($x) = grep ...` holds a value, not the count.
        let target = write.field_raw(Field::Left)?;
        if !matches!(target.field_raw(Field::Variable).unwrap_or(target).kind_of(), Kind::Scalar | Kind::Array) {
            return None;
        }
        let statement = self.syntax.parent(write).filter(|s| s.is(Kind::ExpressionStatement))?;
        let block = self.syntax.parent(statement)?;
        if !block.byte_range().contains(&read.start_byte()) {
            return None;
        }
        // A loop around the read alone comes back to it, so what the loop
        // runs after the read runs before the next one.
        let mut end = read.end_position();
        let mut around = self.reruns_of(read);
        while let Some(r) = around.filter(|r| r.node != block && block.byte_range().contains(&r.node.start_byte())) {
            if !r.is_loop {
                return None;
            }
            end = r.node.end_position();
            around = r.outer.clone();
        }
        // Past where the write itself is filed (`add_rebind`).
        let end_of_write = statement.end_position();
        let start = Point { row: end_of_write.row, column: end_of_write.column + 1 };
        let holder = Place::variable(self.binding_key_here(&name, read.start_position()));
        Some((test, HeldTest { read, holder, of_values: crate::cst::is_grep(test), of_undef: false, until_read: Span { start, end } }))
    }

    /// The loops and bodies around `node`, innermost first.
    fn reruns_of(&self, node: Node<'a>) -> Option<std::rc::Rc<Rerun<'a>>> {
        let at = self.syntax.lift(node)?;
        self.reruns.from(at, |_| false, |n, above| {
            let outer = above.flatten();
            let is_loop = crate::cst::LOOP_KINDS.contains(&n.kind_of());
            // The code of an `s///e` is a parse of its own, run at each match.
            if is_loop || crate::cst::is_callable_boundary(n.kind_of()) || n.up().is_none() {
                return Some(std::rc::Rc::new(Rerun { node: n.ts(), is_loop, outer }));
            }
            outer
        })
    }

    fn narrow_subject_of(&self, node: Node<'a>) -> Option<NarrowSubject> {
        let node = crate::cst::scalar_assign_target(node).unwrap_or(node);
        if let Some(v) = crate::cst::canonical_var_name(node, self.source) {
            let place = Place::variable(self.binding_key_here(&v, node.start_position()));
            return Some(NarrowSubject::Place { place, spelling: v, key_vars: Vec::new() });
        }
        let read = self.place_read(node)?;
        Some(NarrowSubject::Place {
            place: read.place,
            spelling: node.utf8_text(self.source).ok()?.to_string(),
            key_vars: read.key_vars,
        })
    }

    /// The part of a variable `node` names, when every subscript names its
    /// slot: a place a narrowing can be about.
    pub(super) fn place_subject(&self, node: Node<'a>) -> Option<Place> {
        self.place_read(node).map(|r| r.place)
    }

    /// The place `node` reads, a variable or a part of one, when every
    /// subscript names its slot: two nodes with one place read one value.
    pub(super) fn exact_place(&self, node: Node<'a>) -> Option<Place> {
        self.exact_read(node).map(|r| r.place)
    }

    fn place_read(&self, node: Node<'a>) -> Option<crate::cst::PlaceRead> {
        self.exact_read(node).filter(|r| !r.place.is_variable())
    }

    fn exact_read(&self, node: Node<'a>) -> Option<crate::cst::PlaceRead> {
        crate::cst::read_place(self.syntax, node, self.source, &mut WalkBinder(self)).filter(|r| r.exact)
    }

    /// `__PACKAGE__` as a class operand: the enclosing package.
    fn current_package_literal(&self, node: Node<'a>) -> Option<String> {
        self.token_class(node)
    }

    /// A scalar `isa`/`DOES` argument (`$x->isa($C)`) that the constant
    /// fold pins to exactly one class name. A multi-valued fold can't name
    /// a single dispatch class, so it doesn't narrow. `None` for non-scalar
    /// args (literals are handled by `string_content_text`).
    fn folded_class_name_arg(&self, arg: Node<'a>) -> Option<String> {
        if !arg.is(Kind::Scalar) {
            return None;
        }
        let key = crate::cst::canonical_var_name(arg, self.source)?;
        match self.resolve_constant_strings(&key, arg).as_deref() {
            Some([class]) => Some(class.to_string()),
            _ => None,
        }
    }

    /// Narrow an `if` / `elsif`* / `else` chain: nested branches, each arm
    /// under its own condition, and the rest of the chain, later conditions
    /// included, where that condition failed. What a failed condition proves
    /// is said once, over the rest of the chain; an arm reads all of them,
    /// the nearest first, as one inside nested `else` blocks does. `defined`
    /// complements to `Undef` and a `ref` test to a refusal of what it
    /// passes; an `isa` has no complement (stays wide). A chain with no
    /// `else` has an implicit one, which runs no arm: what it proves goes to
    /// the chain's join (`assemble_joins`), which is also what carries a
    /// narrowing past an arm that leaves.
    pub(super) fn narrow_block_guard(&mut self, cond_stmt: Node<'a>) {
        let arms: Vec<(Option<Node<'a>>, Node<'a>, bool)> = super::control::branch_chain(self.syntax, self.control_roles(), cond_stmt)
            .into_iter()
            .map(|arm| (arm.cond, arm.block, arm.enter))
            .collect();

        let Some(end) = arms.last().map(|(_, block, _)| block.end_position()) else { return };
        let conds: Vec<Option<Node<'a>>> = arms.iter().map(|(cond, ..)| *cond).collect();
        let tried = |k: usize| conds.get(k + 1).map(|c| c.unwrap_or(arms[k + 1].1).start_position());
        let mut subjects = Vec::new();
        // An `elsif` tests what every arm before it let through, and its arm
        // and the `else` run where it did.
        let mut fell_through = LetThrough::until(end);
        for (k, &(cond, block, enter)) in arms.iter().enumerate() {
            let Some(cond) = cond else { continue };
            self.record_guard_sites(cond, None);
            subjects.extend(self.narrow_arm(cond, block, enter));
            fell_through.then(facts_for_region(self, cond, !enter), tried(k).unwrap_or(end));
        }
        let (said, left) = fell_through.finish();
        subjects.extend(said.iter().map(|(f, _)| f.subject.clone()));
        self.narrow_run(said);
        // The implicit `else` belongs to the last arm's own construct (the
        // final `elsif`, or the statement).
        if let Some(&(Some(_), block, _)) = arms.last() {
            if let [(Some(cond), _, enter)] = arms[..] {
                let untaken = facts_for_region(self, cond, !enter);
                self.guard_names_past(cond_stmt, block, &untaken);
            }
            let of = self.syntax.parent(block).map_or(node_to_span(cond_stmt), node_to_span);
            for proven in left {
                self.prove_untaken(proven, of);
            }
        }
        self.seed_guard_joins(cond_stmt, subjects);
    }

    /// State each fact of a run of tests over its region.
    fn narrow_run(&mut self, said: Vec<(Proven<'a>, Span)>) {
        for (proven, region) in said.into_iter().filter(|(_, r)| r.start < r.end) {
            self.note_narrowed_arm(&proven.subject, &proven.op, region);
            self.emit_narrowing_fact(proven, region);
        }
    }

    /// `proven` with the value its op reads witnessed. Of a test whose outcome
    /// was kept, that is the subject as it stands where the outcome is read:
    /// what was learnt or written into it since the test is in it.
    fn with_subject_read(&mut self, mut proven: Proven<'a>) -> Proven<'a> {
        let Some(tested) = proven.op.subject_read_mut() else { return proven };
        let (Some(held), NarrowSubject::Place { place, .. }) = (&proven.held, &proven.subject) else {
            self.emit_expr_witness(proven.read);
            return proven;
        };
        *tested = self.read_again(proven.read, &Place::variable(place.root.clone()), held.read);
        proven
    }

    /// `node`, `root` or a part of it, as it stands at `at`, further on: the
    /// `Expr` that value is witnessed on. It has no token there, so its span
    /// is from past `node` to past `at`, which each part has for its own.
    fn read_again(&mut self, node: Node<'a>, root: &Place, at: Node<'a>) -> Span {
        use crate::model::witnesses::{ProjectionStep, WitnessAttachment, WitnessPayload};
        let past = |p: Point| Span { start: p, end: at.end_position() };
        let span = past(node.end_position());
        if self.has_read_again(span) {
            return span;
        }
        let whole = WitnessPayload::Edge(WitnessAttachment::Place(Box::new(root.clone())));
        // The step a part is read by is the one its own token has.
        let step = match node.kind_of() {
            Kind::HashElementExpression | Kind::ArrayElementExpression => match self.expr_payload(node) {
                Some(WitnessPayload::Projected { step, .. }) => Some(step),
                _ => return span,
            },
            _ => None,
        };
        let payload = match (step, crate::cst::element_deref_base(node)) {
            (None, _) => whole,
            // `$h{k}`, `$l[0]`: the variable is the container itself.
            (Some(step), None) => WitnessPayload::Projected { base: WitnessAttachment::Place(Box::new(root.clone())), step },
            (Some(step), Some(base)) => {
                let mut of = self.read_again(base, root, at);
                if self.names_symbolically(base) {
                    // The container a string names stands before the subscript.
                    let named = past(Point { column: of.start.column + 1, ..of.start });
                    self.push_read_again(named, WitnessPayload::Projected { base: WitnessAttachment::Expr(of), step: ProjectionStep::Named }, at);
                    of = named;
                }
                WitnessPayload::Projected { base: WitnessAttachment::Expr(of), step }
            }
        };
        self.push_read_again(span, payload, at);
        span
    }

    fn has_read_again(&self, span: Span) -> bool {
        !self.bag.for_attachment(&crate::model::witnesses::WitnessAttachment::Expr(span)).is_empty()
    }

    /// `value` as `Expr(span)`, read at `at` rather than where the span starts.
    fn push_read_again(&mut self, span: Span, value: crate::model::witnesses::WitnessPayload, at: Node<'a>) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        if self.has_read_again(span) {
            return;
        }
        let before = self.runs_before(at).map(WitnessPayload::EvaluatedBefore);
        let at = at.start_position();
        let after = WitnessPayload::EvaluatedAfter(Span { start: span.start, end: at });
        for payload in [value, after].into_iter().chain(before) {
            self.push_witness(Witness {
                attachment: WitnessAttachment::Expr(span),
                source: WitnessSource::Builder("held_test".into()),
                payload,
                span: Span { start: at, end: at },
            });
        }
    }

    /// What a test proves on the path through the construct at `of` on which
    /// no arm runs, for that construct's join.
    fn prove_untaken(&mut self, proven: Proven<'a>, of: Span) {
        let Proven { subject, op, since, held, .. } = self.with_subject_read(proven);
        if let (NarrowSubject::Place { place, key_vars, .. }, Some(payload)) = (subject, op.over(Unstripped::Itself).payload()) {
            let scope = self.current_scope();
            self.untaken_proofs.push(UntakenProof { of, place, payload, since, held, key_vars, scope });
        }
    }

    /// A construct whose test proves something of `subjects` joins them
    /// where an arm of it leaves (`assemble_joins`).
    fn seed_guard_joins(&mut self, construct: Node<'a>, subjects: Vec<NarrowSubject>) {
        self.seed_joins(construct, false, subjects);
    }

    /// `defined &f` asks about `f` without calling it: the mention is no
    /// missing sub wherever it is written.
    pub(super) fn guard_asked_sub(&mut self, call: Node<'a>) {
        if let Some(GuardFact { subject: NarrowSubject::Named(asked, on), read, .. }) = recognize_sub_guard(self, call) {
            self.name_guards.push(PendingNameGuard { asked, on, region: node_to_span(read), exit: None });
        }
    }

    /// Every test of a name with the calls it speaks for. A receiver may be
    /// any expression, and a ref holds no text of one, so the calls on the
    /// same receiver are found here, where the nodes are at hand.
    pub(super) fn settle_name_guards(&mut self, sites: &super::CallSites<'a>) -> Vec<NameGuard> {
        let pending = std::mem::take(&mut self.name_guards);
        let on_receivers: std::collections::HashSet<&str> = pending.iter().filter_map(|g| g.on.receiver()).collect();
        let mut calls: std::collections::HashMap<&str, std::collections::BTreeMap<&str, Vec<Span>>> = Default::default();
        for site in sites.all().iter().filter(|_| !on_receivers.is_empty()) {
            let Some(written) = site.receiver.and_then(|r| r.utf8_text(self.source).ok()).filter(|w| on_receivers.contains(w)) else { continue };
            let call = &self.refs[site.ref_idx];
            calls.entry(written).or_default().entry(call.target_name.as_str()).or_default().push(call.span);
        }
        let mut settled = Vec::new();
        for PendingNameGuard { asked, on, region, exit } in &pending {
            let mut guard = |name: &str, on| settled.push(NameGuard { name: name.to_string(), on, region: *region, exit: *exit });
            let within = |spans: &[Span]| GuardedOn::Calls(spans.iter().copied().filter(|c| region.contains(c)).collect());
            match (asked, on) {
                (Asked::Name(name), Holder::Package(package)) => guard(name, GuardedOn::Package(package.clone())),
                (Asked::Name(name), Holder::Receiver(written)) => {
                    if let Some(spans) = calls.get(written.as_str()).and_then(|on| on.get(name.as_str())) {
                        guard(name, within(spans));
                    }
                }
                (Asked::AnyMethod, Holder::Receiver(written)) => {
                    for (name, spans) in calls.get(written.as_str()).into_iter().flatten() {
                        guard(name, within(spans));
                    }
                }
                // A pattern is asked of a value, never of a package.
                (Asked::AnyMethod, Holder::Package(_)) => {}
            }
        }
        settled
    }

    /// Past `construct`, a name its test says exists where no arm of it ran
    /// (`return unless defined &f;`) is known to exist where `arm` does not
    /// come back.
    fn guard_names_past(&mut self, construct: Node<'a>, arm: Node<'a>, facts: &[Proven<'a>]) {
        let last = if arm.is(Kind::Block) { super::control::statements_of(arm).pop() } else { Some(arm) };
        let Some(exit) = last.and_then(|n| self.statement_call(n)) else { return };
        let region = Span { start: construct.end_position(), end: self.scopes[self.current_scope().0 as usize].span.end };
        for proven in facts {
            if let NarrowSubject::Named(asked, on) = &proven.subject {
                self.name_guards.push(PendingNameGuard { asked: asked.clone(), on: on.clone(), region, exit: Some(node_to_span(exit)) });
            }
        }
    }

    fn seed_joins(&mut self, construct: Node<'a>, asserts: bool, subjects: Vec<NarrowSubject>) {
        let mut places: Vec<(Place, Vec<String>)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for s in subjects {
            if let NarrowSubject::Place { place, key_vars, .. } = s {
                if seen.insert(place.clone()) {
                    places.push((place, key_vars));
                }
            }
        }
        if !places.is_empty() {
            self.guard_seeds.push(GuardSeed { construct, asserts, places, scope: self.current_scope() });
        }
    }

    /// Record each guard literal in `condition` as a `GuardSite` for the
    /// D3/D4 redundancy diagnostics — subject, predicate, the literal's own
    /// span and polarity (a verdict on one conjunct is not a verdict on the
    /// condition), and the point where the literal reads the subject: what
    /// ran before it in the same condition has written and proved by then
    /// (`$x = f() and $x->isa('A')`). Recognition is shared with emission.
    fn record_guard_sites(&mut self, condition: Node<'a>, exit: Option<Span>) {
        use crate::model::file_analysis::{ClassTest, GuardPredicate, GuardSite};
        let scope = self.current_scope();
        let mut literals = Vec::new();
        guard_literals(self, condition, &mut literals);
        for (fact, literal) in literals {
            let Some(subject) = fact.subject.subject() else { continue };
            let predicate = match &fact.op {
                NarrowOp::To(ty) => GuardPredicate::is_type(ty.clone(), ClassTest::InstanceOf),
                NarrowOp::Exactly(ty) => GuardPredicate::is_type(ty.clone(), ClassTest::Exactly),
                NarrowOp::Defined { .. } => GuardPredicate::Defined,
                // What it proves is a fold answer; D3/D4 read the prior
                // type at the guard, which a tag guard has no subject for.
                NarrowOp::TagEq { .. } | NarrowOp::Constrained { .. } | NarrowOp::Exists => continue,
                // A truth or `blessed` test is no definedness test: `if
                // ($n)` on a number always defined still decides something.
                NarrowOp::ImpliesDefined { .. } | NarrowOp::Refers { .. } | NarrowOp::Number { .. } | NarrowOp::Refuses { .. } | NarrowOp::Every { .. } | NarrowOp::Compared { .. } => continue,
                // A container token's guard: the reftype it tests.
                NarrowOp::Admits { needs, .. } => {
                    let container = match needs.rep {
                        crate::model::witnesses::RefRep::Hash => StatedType::any_map(),
                        crate::model::witnesses::RefRep::Array => StatedType::any_list(),
                        crate::model::witnesses::RefRep::Code => StatedType::callable(None),
                    };
                    GuardPredicate::is_type(container, ClassTest::InstanceOf)
                }
            };
            self.guard_sites.push(GuardSite {
                subject: subject.clone(),
                spelling: fact.subject.spelling().to_string(),
                scope,
                predicate,
                asserts_when_true: fact.asserts_when_true,
                span: node_to_span(literal),
                // An assignment is tested on what it stored.
                read_at: match fact.read.is(Kind::AssignmentExpression) {
                    true => self.syntax.value_end(fact.read),
                    false => fact.read.start_position(),
                },
                exit,
            });
        }
    }

    /// `STMT if/unless G;` — STMT runs only where G says, so it is a one-arm
    /// region the guard narrows; when STMT is a control-flow exit, the rest
    /// of the enclosing block is the fall-through, which holds the opposite.
    /// `STMT while/until G;` tests G before every run of STMT, so it narrows
    /// STMT the same way — except `do BLOCK while G`, whose first run comes
    /// before any test. A loop's fall-through is not narrowed: `last` leaves
    /// with G unchanged.
    pub(super) fn narrow_postfix(&mut self, postfix: Node<'a>) {
        let Some(condition) = postfix.field(Field::Condition) else { return };
        let Some(modified) = postfix.named_child(0) else { return };
        let Some(kw) = connector_keyword_between(modified, condition, self.source) else { return };
        let (runs_when_true, is_loop) = match kw.as_str() {
            "if" => (true, false),
            "unless" => (false, false),
            "while" => (true, true),
            "until" => (false, true),
            _ => return,
        };
        // TODO(do-loop-node): the grammar gives `do BLOCK while G` the same
        // node as `STMT while G`; a node of its own would make this a kind.
        if is_loop && modified.is(Kind::DoExpression) {
            return;
        }
        let mut subjects = self.narrow_arm(condition, modified, runs_when_true);
        if is_loop {
            return;
        }
        let of = node_to_span(postfix);
        let untaken = facts_for_region(self, condition, !runs_when_true);
        self.guard_names_past(postfix, modified, &untaken);
        for proven in untaken {
            subjects.push(proven.subject.clone());
            self.prove_untaken(proven, of);
        }
        self.seed_guard_joins(postfix, subjects);
        self.record_guard_sites(condition, self.statement_call(modified).map(node_to_span));
    }

    /// `while (G) BLOCK` / `for (…; G; …) BLOCK` — G is tested before every
    /// run of the body, so the body narrows by G (`until` by its negation),
    /// and the rebind cutoff ends it at a write. Past the loop, the paths
    /// where G failed carry its negation; a `last` leaves with G unknown, so
    /// where one can reach past the loop nothing narrows there.
    pub(super) fn narrow_loop(&mut self, stmt: Node<'a>) {
        let (Some(condition), Some(body)) = (stmt.field(Field::Condition), stmt.field(Field::Block))
        else {
            return;
        };
        // The C-style condition is an `expression_statement` around the test.
        let condition = match condition.kind_of() {
            Kind::ExpressionStatement => match crate::cst::nth_element(condition, 0) {
                Some(test) => test,
                None => return,
            },
            _ => condition,
        };
        let enter = !crate::cst::runs_until(stmt);
        // A test that assigns the topic asks whether what it read is defined.
        let topic = self.topic_test(stmt).map(|(test, read)| GuardFact {
            subject: NarrowSubject::Place {
                place: Place::variable(self.binding_key_here(crate::model::conventions::TOPIC_VARIABLE, read.start)),
                spelling: crate::model::conventions::TOPIC_VARIABLE.to_string(),
                key_vars: Vec::new(),
            },
            op: NarrowOp::Defined { read, unstripped: Unstripped::Itself },
            asserts_when_true: true,
            read: test,
        });
        let proves = |b: &Self, holds| {
            let mut facts = facts_for_region(b, condition, holds);
            facts.extend(topic.as_ref().and_then(|f| {
                f.op_for_region(holds).map(|op| Proven { subject: f.subject.clone(), op, read: f.read, since: Vec::new(), held: None })
            }));
            facts
        };
        let mut subjects = Vec::new();
        for proven in proves(self, enter) {
            subjects.push(proven.subject.clone());
            self.narrow_by(proven, node_to_span(body));
        }
        let of = node_to_span(stmt);
        for proven in proves(self, !enter) {
            subjects.push(proven.subject.clone());
            self.prove_untaken(proven, of);
        }
        self.seed_guard_joins(stmt, subjects);
    }

    /// `G ? A : B` — A runs where G holds, B where it fails.
    pub(super) fn narrow_ternary(&mut self, expr: Node<'a>) {
        let Some(condition) = expr.field(Field::Condition) else { return };
        let mut subjects = Vec::new();
        if let Some(a) = expr.field(Field::Consequent) {
            subjects.extend(self.narrow_arm(condition, a, true));
        }
        if let Some(b) = expr.field(Field::Alternative) {
            subjects.extend(self.narrow_arm(condition, b, false));
        }
        self.seed_guard_joins(expr, subjects);
    }

    /// `L && R` / `L and R` — R runs where L holds; `||` / `or` where it
    /// fails. `A && B && C` is one run of tests, read from its outermost
    /// connective: each operand runs on what the ones before it let through.
    pub(super) fn narrow_logical_rhs(&mut self, expr: Node<'a>) {
        let Some((holds, _, _)) = connective(expr, self.source) else { return };
        let continued = self.syntax.parent(expr).and_then(|p| connective(p, self.source));
        if continued.is_some_and(|(h, l, _)| h == holds && crate::cst::peel_groups(l) == expr) {
            return;
        }
        // Down the left sides, then read in source order.
        let mut steps: Vec<(Node<'a>, Node<'a>, Node<'a>)> = Vec::new();
        let mut at = expr;
        while let Some((_, left, right)) = connective(at, self.source).filter(|(h, ..)| *h == holds) {
            steps.push((at, left, right));
            at = crate::cst::peel_groups(left);
        }
        steps.reverse();
        let mut let_through = LetThrough::until(expr.end_position());
        let mut operand = steps[0].1;
        // What the operands so far refuse where one of them, whichever it
        // was, went the other way.
        let mut either: Option<Vec<Refusal<'a>>> = None;
        for (node, left, right) in steps {
            let_through.then(facts_for_region(self, operand, holds), right.start_position());
            let failed = refusals(self, operand, !holds);
            let one = either.is_none();
            let refused = match either.take() {
                Some(before) => refused_either_way(before, failed),
                None => failed,
            };
            let proved = match one {
                true => facts_for_region(self, operand, !holds),
                false => refused_in(refused.clone(), left),
            };
            self.guard_names_past(node, right, &proved);
            let mut subjects = Vec::new();
            for proven in proved {
                subjects.push(proven.subject.clone());
                self.prove_untaken(proven, node_to_span(node));
            }
            // A path no operand after `left` runs on leaves here, so only
            // what holds on it can hold past the connective.
            self.seed_guard_joins(node, subjects);
            either = Some(refused);
            operand = right;
        }
        let (said, _) = let_through.finish();
        self.narrow_run(said);
    }

    /// `X &&= R` — R runs where X holds; `X ||= R` where it fails. Past the
    /// assignment X is what the write left, which the assignment's own value
    /// says, so nothing its test proves reaches there.
    pub(super) fn narrow_fallback_rhs(&mut self, assign: Node<'a>) {
        let holds = match crate::cst::assign_op(assign) {
            Some(crate::cst::AssignOp::AndThen) => true,
            Some(crate::cst::AssignOp::OrElse) => false,
            // `//=` runs R where X is undefined, which truth can't state.
            _ => return,
        };
        if let (Some(target), Some(right)) = (assign.field(Field::Left), assign.field(Field::Right)) {
            self.narrow_arm(target, right, holds);
        }
    }

    /// Narrow `arm`, which runs only where `condition` is `holds`; the
    /// subjects it narrows.
    fn narrow_arm(&mut self, condition: Node<'a>, arm: Node<'a>, holds: bool) -> Vec<NarrowSubject> {
        self.narrow_region(condition, node_to_span(arm), holds)
    }

    /// Narrow `region`, past the test a `grep` block ends in, to where the
    /// test holds.
    pub(super) fn narrow_kept(&mut self, test: Node<'a>, region: Span) {
        self.narrow_region(test, region, true);
    }

    fn narrow_region(&mut self, condition: Node<'a>, region: Span, holds: bool) -> Vec<NarrowSubject> {
        let mut subjects = Vec::new();
        for proven in facts_for_region(self, condition, holds) {
            subjects.push(proven.subject.clone());
            self.narrow_by(proven, region);
        }
        subjects
    }

    fn narrow_by(&mut self, proven: Proven<'a>, region: Span) {
        self.note_narrowed_arm(&proven.subject, &proven.op, region);
        self.emit_narrowing_fact(proven, region);
    }

    /// The arm at `region` carries what its test proves of `subject`, for
    /// the join past its construct.
    fn note_narrowed_arm(&mut self, subject: &NarrowSubject, op: &NarrowOp, region: Span) {
        if let (NarrowSubject::Place { place, .. }, false) = (subject, matches!(op, NarrowOp::TagEq { .. })) {
            self.narrowed_arms.hold(place.clone(), region);
        }
    }

    /// `G or EXIT;` / `G and EXIT;` — the bare-logical early-exit idiom
    /// states its guard for the D3/D4 diagnostics, which hold it to a right
    /// side that does not come back.
    pub(super) fn record_logical_exit_guard(&mut self, expr: Node<'a>) {
        let (left, right) = match logical_shape(expr, self.source) {
            Some(Logical::Or(l, r) | Logical::And(l, r)) => (l, r),
            _ => return,
        };
        self.record_guard_sites(left, self.statement_call(right).map(node_to_span));
    }

    /// `assert_X($x);` / `$type->assert_valid($x);` — a statement that dies
    /// unless its check passes is `die unless is_X($x)`: the path that comes
    /// back out of it is the one where the check held.
    pub(super) fn narrow_assertion(&mut self, call: Node<'a>) {
        if self.syntax.parent(call).is_none_or(|p| !p.is(Kind::ExpressionStatement)) {
            return;
        }
        if !recognize_type_check(self, call).is_some_and(|(_, asserts)| asserts) {
            return;
        }
        let of = node_to_span(call);
        let mut subjects = Vec::new();
        for proven in facts_for_region(self, call, true) {
            subjects.push(proven.subject.clone());
            self.prove_untaken(proven, of);
        }
        self.seed_joins(call, true, subjects);
        self.record_guard_sites(call, None);
    }

    /// A deref observes its operand as the reference it is read through as,
    /// whichever way it is spelled (`cst::dereferenced`). Every node of the
    /// walk reaches here.
    pub(super) fn observe_deref(&mut self, node: Node<'a>) {
        use crate::model::conventions::Sigil;
        use crate::model::witnesses::RefRep;
        let Some((operand, sigil)) = crate::cst::dereferenced(self.syntax, node) else { return };
        let rep = match sigil {
            Sigil::Array => RefRep::Array,
            Sigil::Hash => RefRep::Hash,
            Sigil::Code => RefRep::Code,
            // No reference type in the lattice to take it as.
            Sigil::Scalar | Sigil::Glob => return,
        };
        self.use_as_reference(operand, node, rep);
        // An element access lays its own (`record_read_vivify`).
        if rep != RefRep::Code
            && !matches!(node.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression)
            && self.deref_vivifies(node)
        {
            self.lay_vivify(operand, rep, node);
        }
    }

    /// `operand` is used as a `rep` reference by `context`: a guard over
    /// what runs after the use (`control::runs_after`: the rest of a late
    /// part around it, then past its construct), since a value the use dies
    /// on goes no further. It holds, like an observation, to the end of the arm or
    /// block around the use and until the subject's next rebind. Outside
    /// `no strict 'refs'` a string dies there too, except where the use takes
    /// the sub itself (`cst::SubTaker`); an undef the use makes a container,
    /// unless `no autovivification` leaves it be, and a call dies on it.
    pub(super) fn use_as_reference(&mut self, operand: Node<'a>, context: Node<'a>, rep: crate::model::witnesses::RefRep) {
        use crate::model::file_analysis::{hint_in, LexicalHint};
        use crate::model::witnesses::{RefRep, UndefAtUse, UseNeeds};
        let operand = crate::cst::peel_groups(operand);
        if !is_subject_node_kind(operand.kind_of()) {
            return;
        }
        let Some(subject) = self.narrow_subject_of(operand) else { return };
        let Some(extent) = super::control::extent_of(self.syntax, self.control_roles(), context) else { return };
        let at = context.start_position();
        let scope = self.current_scope();
        let taken = crate::cst::sub_taken_by(self.syntax, context, self.source);
        let undef = match rep {
            RefRep::Code if taken == Some(crate::cst::SubTaker::Names) => UndefAtUse::Stays,
            RefRep::Code => UndefAtUse::Fails,
            RefRep::Hash | RefRep::Array => {
                if self.vivify_off_at(scope, at) { UndefAtUse::Stays } else { UndefAtUse::Vivifies }
            }
        };
        let needs = UseNeeds {
            rep,
            strings: taken.is_some() || hint_in(&self.scopes, scope, at, LexicalHint::SymbolicRefs),
            undef,
            objects: true,
        };
        self.reference_uses.push(super::sub_needs::ReferenceUse { operand, context, needs });
        let Some(after) = super::control::runs_after(self.syntax, self.control_roles(), context) else { return };
        let end = extent.end_position();
        let regions = after.within.into_iter().chain([Span { start: after.past, end }]);
        for region in regions.map(|r| Span { start: r.start, end: r.end.min(end) }).filter(|r| r.start < r.end) {
            self.emit_region_fact(&subject, RegionFact::Use { needs: crate::model::witnesses::Use::Ref(needs), from: context.start_position() }, region);
        }
    }

    /// Whether `no autovivification` turns any category off at `at`: a
    /// use there may leave an undef receiver as it is.
    pub(super) fn vivify_off_at(&self, scope: ScopeId, at: Point) -> bool {
        use crate::model::file_analysis::{hint_in, LexicalHint, VivifyAccess};
        [VivifyAccess::Fetch, VivifyAccess::Store, VivifyAccess::Exists, VivifyAccess::Delete]
            .into_iter()
            .any(|a| hint_in(&self.scopes, scope, at, LexicalHint::NoVivify(a)))
    }

    /// Record what `operand`'s use at `context` reveals about it. A use
    /// says what the operand holds on the paths that reach it and no others:
    /// it holds from `context` to the end of the conditionally-run arm
    /// around it (`control::arm_around`), or else to the end of the block
    /// it sits in, and like any narrowing it ends at the subject's next
    /// rebind. Past an arm the value is a join of the arm and its bypass,
    /// which `JoinFold` will answer; until then the arm says nothing
    /// outside itself.
    pub(super) fn observe(
        &mut self,
        operand: Node<'a>,
        context: Node<'a>,
        obs: crate::model::witnesses::ScalarUse,
    ) {
        let operand = crate::cst::peel_groups(operand);
        if !is_subject_node_kind(operand.kind_of()) {
            return;
        }
        let Some(subject) = self.narrow_subject_of(operand) else { return };
        let Some(extent) = super::control::extent_of(self.syntax, self.control_roles(), context) else { return };
        let region = Span { start: context.start_position(), end: extent.end_position() };
        let from = region.start;
        self.emit_region_fact(&subject, RegionFact::Use { needs: crate::model::witnesses::Use::Scalar(obs), from }, region);
    }

    /// Emit a guard's narrowing into `region`. Its `op` is the polarity-
    /// resolved operation (`GuardFact::op_for_region`); the region is
    /// truncated at the subject's first disturbance (`proved_region`). A `defined` region's value is the
    /// subject's `read` in the guard, so that read carries its witness.
    fn emit_narrowing_fact(&mut self, proven: Proven<'a>, region: Span) {
        if let NarrowSubject::Named(asked, on) = proven.subject {
            self.name_guards.push(PendingNameGuard { asked, on, region, exit: None });
            return;
        }
        let Proven { subject, op, since, held, .. } = self.with_subject_read(proven);
        self.emit_region_fact(&subject, RegionFact::Guard { op, since, held }, region);
    }

    fn emit_region_fact(&mut self, subject: &NarrowSubject, fact: RegionFact<'a>, region: Span) {
        let order = self.narrowing_at.unwrap_or_else(|| self.walk_tick());
        self.pending_narrowings.push(PendingNarrow {
            subject: subject.clone(),
            fact,
            region,
            scope: self.current_scope(),
            order,
        });
    }

    pub(super) fn walk_tick(&mut self) -> u32 {
        self.walk_clock += 1;
        self.walk_clock
    }

    /// Read `construct`'s guard once its children are walked, so a name its
    /// test declares (`if (my $x = f())`, `my $x = f() or die`) is bound
    /// when the guard names it; what it proves still applies in the order
    /// the walk met the construct.
    pub(super) fn narrow_after_children(&mut self, construct: Node<'a>, narrow: fn(&mut Builder<'a>, Node<'a>)) {
        let at = self.walk_tick();
        self.queue_children_then(construct, move |b| b.narrowing_as_of(at, |b| narrow(b, construct)));
    }

    /// Runs `narrow` with what it proves stamped `at`.
    pub(super) fn narrowing_as_of(&mut self, at: u32, narrow: impl FnOnce(&mut Builder<'a>)) {
        let outer = self.narrowing_at.replace(at);
        narrow(self);
        self.narrowing_at = outer;
    }

    /// Tag guards. A guard `$ref eq 'LIT'` narrows the variable whose tag
    /// `$ref` holds, when that tag was computed in the same sub and its
    /// subject is not rebound between the tag and the guard. Which tag
    /// `$ref` holds is a query, so each tag of the sub that comes before the
    /// guard gets a `TagGuard` on its subject, and the read decides which one
    /// holds.
    pub(super) fn emit_tag_narrowing_witnesses(&mut self) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let mut sites = std::mem::take(&mut self.ref_tag_sites);
        sites.sort_by_key(|(site, ..)| (site.start, site.end));
        sites.dedup_by_key(|(site, ..)| *site);
        let mut emits: Vec<Witness> = Vec::new();
        for g in &self.tag_narrowings {
            let sub = self.enclosing_sub_scope_at(g.region.start);
            for (site, subject, via, read) in &sites {
                if site.end > g.region.start || self.enclosing_sub_scope_at(site.start) != sub {
                    continue;
                }
                let since_tag = Span { start: site.end, end: g.region.start };
                let rebound = Place::variable(self.binding_of(subject, g.region.start, g.scope).0);
                if self.rebinds.earliest_in(&rebound, since_tag).is_some() {
                    continue;
                }
                let Some(proves) = ref_tag_proof(*via, &g.lit, *read).and_then(NarrowOp::payload) else { continue };
                let cut = self.rebinds.earliest_in(&rebound, g.region);
                let Some(region) = crate::model::file_analysis::cut_region(g.region, [cut]) else { continue };
                // Where the tag is this site's, the region is a guard's proof
                // as a class test's is.
                let proof = proves.proof();
                for proves in [proves, proof] {
                    emits.push(Witness {
                        attachment: WitnessAttachment::Variable { name: subject.clone(), scope: g.scope },
                        source: WitnessSource::Builder("tag_narrowing".into()),
                        payload: WitnessPayload::TagGuard(Box::new(crate::model::witnesses::TagGuard {
                            tag: WitnessAttachment::Expr(g.read),
                            site: *site,
                            proves,
                        })),
                        span: region,
                    });
                }
            }
        }
        for w in emits {
            self.push_witness(w);
        }
    }

    /// The innermost sub or method scope holding `at` — the extent a
    /// variable's tag means anything in.
    fn enclosing_sub_scope_at(&self, at: Point) -> Option<ScopeId> {
        use crate::model::file_analysis::ScopeKind;
        self.scopes.around(at).find(|s| matches!(s.kind, ScopeKind::Sub { .. } | ScopeKind::Method { .. })).map(|s| s.id)
    }

    /// The file's branches and what may run again, for what a write reaches.
    fn paths(&self) -> crate::model::file_analysis::Paths {
        use crate::model::file_analysis::Paths;
        let branches = self.syntax.file_nodes_of_kind(&[Kind::ConditionalStatement, Kind::Elsif, Kind::ConditionalExpression]);
        let branches = branches.into_iter().filter_map(|n| super::control::branch_at(self.syntax, self.control_roles(), n.ts()));
        let loops = self.syntax.file_nodes_of_kind(crate::cst::LOOP_KINDS);
        let bodies = self.scopes.iter().filter(|s| s.kind.is_callable()).map(|s| s.span);
        Paths::new(
            branches.map(|(_, arms)| arms.into_iter().map(|(_, arm)| node_to_span(arm)).collect()),
            loops.into_iter().map(|n| node_to_span(n.ts())),
            bodies,
        )
    }

    /// Post-walk: resolve every recognized narrowing's region cutoff against
    /// the now-minted FlowEdges, then emit each region's value as a scoped
    /// witness; a tag guard's waits for the fold (`TagNarrowing`).
    /// Deferred from the walk so the scalar-rebind truncation can read edges
    /// (minted post-walk). The place index walks the injected `s///e` trees
    /// too: their code runs, so a write there disturbs a place.
    pub(super) fn apply_narrowing_cutoffs(&mut self) {
        use crate::model::witnesses::{Witness, WitnessPayload, WitnessSource};
        let mut pending = std::mem::take(&mut self.pending_narrowings);
        pending.sort_by_key(|pn| pn.order);
        let joined = self.guard_seeds.iter().flat_map(|g| g.places.iter().map(|(p, _)| p));
        let wanted: std::collections::HashSet<String> = pending
            .iter()
            .filter_map(|pn| match &pn.subject {
                NarrowSubject::Place { place, .. } => Some(place),
                NarrowSubject::TagOf(_) | NarrowSubject::Named(..) => None,
            })
            .chain(joined)
            .filter(|place| !place.is_variable())
            .map(|place| self.binding_name(&place.root).to_string())
            .collect();
        let places = if wanted.is_empty() {
            None
        } else {
            let (idx, sites, reads) = self.place_disturbances(self.syntax.roots(), &wanted);
            self.arrow_deref_sites.extend(sites);
            self.part_reads = reads;
            Some(idx)
        };
        self.rebinds = self.rebind_index();
        self.value_writes = self.value_write_index(&pending);
        self.filled_undefs = self.filled_undef_index(&pending);
        let paths = self.paths();
        let mut facts = Vec::new();
        // A use's meet is idempotent: one inside a region a like use of the
        // same subject already holds adds nothing, and a run of uses would
        // otherwise chain each read through every use before it.
        let mut uses: crate::model::file_analysis::HeldRegions<(Place, crate::model::witnesses::Use)> = Default::default();
        for pn in pending {
            if let (NarrowSubject::TagOf(var), RegionFact::Guard { op: NarrowOp::TagEq { read, lit }, since, .. }) = (&pn.subject, &pn.fact) {
                // A tag written again before the region is not the one tested.
                if crate::model::file_analysis::proved_region(true, pn.region, since, &paths, |over| self.rebinds.earliest_in(var, over)).is_empty() {
                    continue;
                }
                // The guard reads the tag once, where it stands: past it, the
                // tag is the string it was found equal to. What truncates is
                // a write to the subject it names, known only once the tag
                // resolves.
                self.tag_narrowings.push(TagNarrowing {
                    read: *read,
                    scope: pn.scope,
                    region: pn.region,
                    lit: lit.clone(),
                });
                continue;
            }
            let NarrowSubject::Place { place, key_vars, .. } = &pn.subject else { continue };
            let held = match &pn.fact {
                RegionFact::Guard { held: Some(held), .. } if !self.held_stands(held, place) => Vec::new(),
                RegionFact::Guard { since, op, .. } => {
                    let of_undef = op.holds_of_undef();
                    crate::model::file_analysis::proved_region(place.is_variable(), pn.region, since, &paths, |over| {
                        let disturbed = self.place_disturbed(places.as_ref(), place, key_vars, pn.scope, pn.region.start, over);
                        disturbed.into_iter().chain(self.part_filled(place, of_undef, over)).min()
                    })
                }
                // A use's subject must not be rebound from where the use read it.
                RegionFact::Use { from, .. } => {
                    let since_use = Span { start: *from, end: pn.region.end };
                    let over = if place.is_variable() { since_use } else { pn.region };
                    let cuts = [
                        self.place_disturbed(places.as_ref(), place, &[], pn.scope, pn.region.start, over),
                        self.key_rebound(key_vars, pn.scope, pn.region.start, since_use),
                    ];
                    let reached = cuts.map(|c| c.map(|at| paths.reached(place.is_variable(), at, pn.region)));
                    Vec::from_iter(crate::model::file_analysis::cut_region(pn.region, reached))
                }
            };
            for region in held {
                let subject = place.clone();
                if subject.is_variable() && matches!(pn.fact, RegionFact::Guard { op: NarrowOp::Defined { .. } | NarrowOp::ImpliesDefined { .. }, .. }) {
                    self.partition_guards.push((subject.clone(), region));
                }
                if let RegionFact::Use { needs, .. } = &pn.fact {
                    if !uses.hold((subject.clone(), *needs), region) {
                        continue;
                    }
                }
                match &pn.fact {
                    RegionFact::Guard { op, .. } => {
                        if let Some(refined) = op.clone().payload() {
                            // The proof marks the region as a guard's, which a
                            // bound on the subject reads (declared-bounds.md).
                            let proof = refined.proof();
                            for payload in [refined, proof] {
                                facts.push(Witness::tested(&subject, payload, region, WitnessSource::Builder("narrowing".into())));
                            }
                        }
                    }
                    RegionFact::Use { needs, from } => {
                        facts.push(Witness {
                            attachment: crate::model::witnesses::WitnessAttachment::Uses(Box::new(crate::model::witnesses::WitnessAttachment::Place(Box::new(subject.clone())))),
                            source: WitnessSource::Builder("use".into()),
                            payload: WitnessPayload::Used { needs: *needs, operand: Span { start: *from, end: pn.region.start } },
                            span: region,
                        });
                    }
                }
            }
        }
        for w in facts {
            self.push_witness(w);
        }
        self.place_disturbances = places;
        self.emit_tag_narrowing_witnesses();
    }

    /// Whether the outcome `held` keeps is still that of its test on `place`
    /// where it is read. What rewrites `place` itself is its `since`'s to say.
    pub(super) fn held_stands(&self, held: &HeldTest<'a>, place: &Place) -> bool {
        let kept = |writes: &PlaceDisturbanceIndex, of: &Place| {
            crate::model::file_analysis::still_proved(&[held.until_read], |over| writes.earliest_in(of, over))
        };
        let root = Place::variable(place.root.clone());
        kept(&self.rebinds, &held.holder)
            && (!held.read.is(Kind::Array) || kept(&self.value_writes, &held.holder))
            && (!held.of_values || kept(&self.value_writes, &root))
            && (!held.of_undef || kept(&self.filled_undefs, place))
    }

    /// The earliest use within `over` that makes a container of the undef a
    /// part of a variable holds, where what is asked of it is proved of an
    /// undef: what the container holds there says what the use made. A
    /// variable has no container to say it, so its proof stands and the use
    /// meets it.
    pub(super) fn part_filled(&self, place: &Place, of_undef: bool, over: Span) -> Option<Point> {
        (of_undef && !place.is_variable()).then(|| self.filled_undefs.earliest_in(place, over)).flatten()
    }

    /// Every use among `pending` that makes a container of an undef, at
    /// where it has run; none where no test an undef passes asks.
    fn filled_undef_index(&self, pending: &[PendingNarrow<'a>]) -> PlaceDisturbanceIndex {
        use crate::model::witnesses::{UndefAtUse, Use, UseNeeds};
        let mut idx = PlaceDisturbanceIndex::default();
        let of_parts = pending.iter().any(|pn| match (&pn.subject, &pn.fact) {
            (NarrowSubject::Place { place, .. }, RegionFact::Guard { op, .. }) => !place.is_variable() && op.holds_of_undef(),
            _ => false,
        }) || self.untaken_proofs.iter().any(|p| !p.place.is_variable() && p.payload.holds_of_undef());
        if of_parts || self.held_tests(pending).any(|h| h.of_undef) {
            for pn in pending {
                if let (NarrowSubject::Place { place, .. }, RegionFact::Use { needs: Use::Ref(UseNeeds { undef: UndefAtUse::Vivifies, .. }), .. }) = (&pn.subject, &pn.fact) {
                    idx.add(pn.region.start, Access::Filled, place.clone());
                }
            }
        }
        idx.seal();
        idx
    }

    /// The held tests a fact of this file rests on.
    fn held_tests<'s>(&'s self, pending: &'s [PendingNarrow<'a>]) -> impl Iterator<Item = &'s HeldTest<'a>> {
        let of_regions = pending.iter().filter_map(|pn| match &pn.fact {
            RegionFact::Guard { held, .. } => held.as_ref(),
            RegionFact::Use { .. } => None,
        });
        of_regions.chain(self.untaken_proofs.iter().filter_map(|p| p.held.as_ref()))
    }

    /// Every write into a part of a variable, by the variable, where a held
    /// test of a list among `pending` asks for them.
    fn value_write_index(&self, pending: &[PendingNarrow<'a>]) -> PlaceDisturbanceIndex {
        let mut idx = PlaceDisturbanceIndex::default();
        if self.held_tests(pending).any(|h| h.of_values) {
            for w in &self.key_writes {
                idx.add(w.span.start, Access::Write, Place::variable(self.binding_of(&w.var_text, w.span.start, w.scope).0));
            }
            for (w, binding) in &self.alias_writes {
                idx.add(w.span.start, Access::Write, Place::variable(binding.clone()));
            }
        }
        idx.seal();
        idx
    }

    /// The earliest write within `over` of `place`, or of a variable one of
    /// its subscripts reads: either leaves a value nothing tested. Names bind
    /// as they do at `at`, in `scope`.
    pub(super) fn place_disturbed(
        &self,
        places: Option<&PlaceDisturbanceIndex>,
        place: &Place,
        key_vars: &[String],
        scope: ScopeId,
        at: Point,
        over: Span,
    ) -> Option<Point> {
        let own = match place.is_variable() {
            true => self.rebinds.earliest_in(place, over),
            false => places.and_then(|idx| idx.earliest_in(place, over)),
        };
        own.into_iter().chain(self.key_rebound(key_vars, scope, at, over)).min()
    }

    fn key_rebound(&self, key_vars: &[String], scope: ScopeId, at: Point, over: Span) -> Option<Point> {
        let write = |kv: &String| self.rebinds.earliest_in(&Place::variable(self.binding_of(kv, at, scope).0), over);
        key_vars.iter().filter_map(write).min()
    }

    /// Every FlowEdge target as a write of the whole variable it binds,
    /// and every call that may write a variable it was handed (its
    /// out-write lands at the call's end): what cuts a fact about that
    /// variable short.
    /// Each write disturbs its variable where it lands and again where
    /// control goes on past it (`control::runs_on_past`): a write in a
    /// modified statement (`$x = … if C`) runs after the modifier's head,
    /// so a region that starts at the head is cut only past the statement,
    /// while one inside the statement (the rest of a late part, which runs
    /// after the write) is cut where the write lands.
    fn rebind_index(&self) -> PlaceDisturbanceIndex {
        let mut idx = PlaceDisturbanceIndex::default();
        for (fe, &site) in self.flow_edges.iter().zip(&self.flow_edge_sites) {
            let (binding, _) = self.binding_of(&fe.target_name, fe.target_at, fe.target_scope);
            self.add_rebind(&mut idx, site, fe.target_at, Place::variable(binding));
        }
        let named = self.name_writes.iter().map(|w| (w.site, &w.binding));
        for (call, binding) in self.call_writes.iter().map(|(n, _, b, _)| (*n, b)).chain(named) {
            self.add_rebind(&mut idx, call, call.end_position(), Place::variable(binding.clone()));
        }
        for (construct, start, names) in &self.topic_rebinds {
            for name in *names {
                let binding = self.binding_key_in(name, *start, self.scope_at_point(*start));
                idx.add(*start, Access::Write, Place::variable(binding.clone()));
                idx.add(construct.end_position(), Access::Write, Place::variable(binding));
            }
        }
        idx.seal();
        idx
    }

    /// `site`'s write of `place`, landing at `at`, in `idx`: there and,
    /// when control goes on past `site` only later, there too.
    fn add_rebind(&self, idx: &mut PlaceDisturbanceIndex, site: Node<'a>, at: Point, place: Place) {
        let past = super::control::runs_on_past(self.syntax, self.control_roles(), site).filter(|p| *p > at);
        if let Some(past) = past {
            // One column on, so that a write in the modifier's own head
            // (`STMT if $x = f()`), which lands where the statement ends, is
            // told from one in STMT.
            idx.add(Point { row: past.row, column: past.column + 1 }, Access::Write, place.clone());
        }
        idx.add(at, Access::Write, place);
    }

    /// The unqualified, sigiled name a binding was declared or written
    /// with: what every spelling of it shares.
    pub(super) fn binding_name<'b>(&'b self, binding: &'b Binding) -> &'b str {
        match binding {
            Binding::Lexical(sid) => &self.symbols[sid.0 as usize].name,
            Binding::Package(_, name) => name,
            Binding::Arguments(_) => crate::model::conventions::ARGUMENT_ARRAY,
            // Perl has no elided receiver: `$self` is a lexical.
            Binding::Receiver(_) => "",
        }
    }

    /// Every access of a place rooted at a `wanted` name, over the file's
    /// trees: one survey, with each name bound by position.
    ///
    /// The same survey mints the deref sites whose receiver is a part of a
    /// variable (`$self->{cb}->()`): only a narrowed place can type one,
    /// and only a wanted root is read here.
    fn place_disturbances(
        &self,
        roots: impl IntoIterator<Item = Node<'a>>,
        wanted: &std::collections::HashSet<String>,
    ) -> (PlaceDisturbanceIndex, Vec<crate::model::file_analysis::ArrowDerefSite>, Vec<(Span, Place)>) {
        let mut idx = PlaceDisturbanceIndex::default();
        let mut sites = Vec::new();
        let mut reads = Vec::new();
        for root in roots {
            let mut binder = SurveyBinder { builder: self, wanted };
            let mut read_through = std::collections::HashSet::new();
            super::pipeline::survey(root, |node| {
                let kind: Kind = node.kind_of();
                if !matches!(
                    kind,
                    Kind::HashElementExpression
                        | Kind::ArrayElementExpression
                        | Kind::SliceExpression
                        | Kind::KeyvalExpression
                        | Kind::Scalar
                        | Kind::Array
                        | Kind::Hash
                        | Kind::CoderefCallExpression
                ) {
                    return;
                }
                if let Some((receiver, form)) = crate::cst::deref_of_part(node) {
                    let read = crate::cst::read_place(self.syntax, receiver, self.source, &mut binder)
                        .filter(|r| r.exact && !r.place.is_variable());
                    if let (Some(read), Ok(text)) = (read, receiver.utf8_text(self.source)) {
                        let dies_on_undef = self.deref_dies_on_undef(node, &form);
                        let span = node_to_span(node);
                        sites.push(crate::model::file_analysis::ArrowDerefSite {
                            receiver: text.to_string(),
                            place: Box::new(read.place),
                            span,
                            form,
                            dies_on_undef,
                            evaluated_before: self.evaluated_before(node),
                        });
                    }
                }
                if kind == Kind::CoderefCallExpression {
                    return;
                }
                if matches!(kind, Kind::HashElementExpression | Kind::ArrayElementExpression) {
                    let read = crate::cst::read_place(self.syntax, node, self.source, &mut binder);
                    if let Some(read) = read.filter(|r| r.exact && !r.place.is_variable()) {
                        reads.push((node_to_span(node), read.place));
                    }
                }
                // Preorder reaches an access before what it reads through,
                // so the outer access marks the inner one: a deref's operand
                // sits below the access, not as its direct child.
                if let Some(inner) = crate::cst::place_inner(node) {
                    read_through.insert(inner.id());
                }
                if read_through.remove(&node.id()) {
                    return;
                }
                // Binding first: most accesses hang off a root no subject
                // names, and classifying the access is the costly half.
                let Some(read) = crate::cst::read_place(self.syntax, node, self.source, &mut binder) else { return };
                let access = match kind {
                    Kind::HashElementExpression | Kind::ArrayElementExpression => {
                        if self.element_write_kind(node).is_some() { Access::Write } else { Access::Opaque }
                    }
                    // A slice can write every slot it names, read or not.
                    Kind::SliceExpression | Kind::KeyvalExpression => Access::Write,
                    _ => {
                        if crate::cst::is_assignment_target(self.syntax, node) { Access::Write } else { Access::Opaque }
                    }
                };
                // A write through one member of a closed alias group may
                // land on what any other holds: it disturbs theirs too.
                if access == Access::Write {
                    // An assignment lands once its right side has read what it
                    // replaces (`$h->{q} = $h->{q}[0]`), as a variable's does.
                    let (site, at) = match crate::cst::assignment_targeting(self.syntax, node) {
                        Some(assign) => (assign, assign.end_position()),
                        None => (node, node.start_position()),
                    };
                    if let Binding::Lexical(sid) = &read.place.root {
                        if let Some(group) = self.alias_groups.get(sid) {
                            for &m in group.iter().filter(|&&m| m != *sid) {
                                let place = crate::model::file_analysis::Place { root: Binding::Lexical(m), path: read.place.path.clone() };
                                self.add_rebind(&mut idx, site, at, place);
                            }
                        }
                    }
                    self.add_rebind(&mut idx, site, at, read.place);
                    return;
                }
                idx.add(node.start_position(), access, read.place);
            });
        }
        idx.seal();
        (idx, sites, reads)
    }

    /// Run the declarative `@flow` query (`queries/perl/flow.scm`) and mint a
    /// FlowEdge per `(target, source)` with the builder's OWN scope. The
    /// assignment shapes are captured in the `.scm`; the minting + scope live
    /// here — the same FlowEdge concept the cpp pack produces. The forcing-
    /// function start of Perl-on-the-query-engine. Provenance-only for now
    /// (no lowering): the shapes' types still come from the walk.
    pub(super) fn mint_flow_edges_via_query(&mut self) {
        // The plugin walk carries the document's matches when it ran; a
        // build with no walk patterns traverses for them here.
        let pending = match self.flow_matches.take() {
            Some(m) => m,
            None => self.collect_flow_matches(),
        };
        for caps in pending {
            // Bind shapes: no inflowing value. A bare `my`, `local` or `undef` CLEARS to
            // undef (`Cleared`); a `foreach` var rebinds per element (`Rebind`,
            // type TBD). Both record the rebind for the narrowing cutoff.
            if let Some(bare) = caps.clear {
                let at = bare.start_position();
                for (name, token) in self.bare_binds(bare) {
                    // `my %h;` is an empty hash, a closed shape its element
                    // writes extend — the same value as `my %h = ()`.
                    if name.starts_with('%') && bare.is(Kind::VariableDeclaration) {
                        self.push_type_constraint(crate::model::file_analysis::TypeConstraint::stated(
                            name.clone(),
                            self.scope_of(bare),
                            node_to_span(bare),
                            StatedType::no_keys(crate::model::file_analysis::ListForm::Values),
                        ));
                    }
                    // Record the rebind (for the narrowing cutoff). A scalar
                    // clears to undef — but that `Undef` is a REGION assertion
                    // truncated at the next rebind (`my $x; $x->[0]` autoviv
                    // ends it), so it lands with the narrowing tier (where
                    // region+cutoff compose), not as a plain bag witness here.
                    self.push_flow_edge(
                        name,
                        token,
                        bare,
                        at,
                        node_to_span(bare),
                        crate::model::file_analysis::Extraction::Rebind,
                        false,
                    );
                }
                continue;
            }
            if let Some(loopvar) = caps.rebind {
                if let (Ok(name), Some(src)) = (loopvar.utf8_text(self.source), caps.source) {
                    let site = caps.pass.unwrap_or(loopvar);
                    self.push_flow_edge(
                        name.to_string(),
                        loopvar,
                        site,
                        site.start_position(),
                        node_to_span(src),
                        crate::model::file_analysis::Extraction::Rebind,
                        false,
                    );
                }
                continue;
            }
            let Some(src) = caps.source else { continue };
            let mut source_span = node_to_span(src);
            // The write lands where `assignment_write_point` says, and a
            // compound write stores the assignment's value, not the RHS; an
            // in-place edit (`$x++`) stores its own value.
            let mut write_at = None;
            // `my $was = $n++` is two writes: the edit's own, of `$n`, and the
            // assignment's, whose source the edit is.
            if crate::cst::scalar_edit_target(src).is_some_and(|edited| caps.target.is_some_and(|t| t.id() == edited.id())) {
                write_at = Some(crate::cst::assignment_write_point(self.syntax, src));
                // A statement `$x++;` is no value the walk typed.
                self.emit_expr_witness(src);
            } else if let Some(assign) = self.syntax.parent(src).filter(|p| p.is(Kind::AssignmentExpression)) {
                write_at = Some(crate::cst::assignment_write_point(self.syntax, assign));
                source_span = node_to_span(self.stored_value(assign, src));
            }
            if let Some(lhs_node) = caps.target {
                if let Some(slots) = self.lhs_list_slots(lhs_node) {
                    // List/destructuring: each slot edges to its literal element
                    // (Whole) or a Positional projection; an element target
                    // records its write with the same value. An element stands
                    // at the slot it is written at only while it and those
                    // before it are one value each: from one that may give a
                    // list on, a slot is read off the list they all give.
                    use crate::model::witnesses::{WitnessAttachment, WrittenValue};
                    let elem_nodes: Option<Vec<_>> = self.list_element_nodes(src).map(|nodes| {
                        nodes.into_iter().take_while(|n| self.entry_gives(*n) == crate::model::file_analysis::EntryGives::One).collect()
                    });
                    let at = write_at.unwrap_or_else(|| lhs_node.start_position());
                    let reassigns = !lhs_node.is(Kind::VariableDeclaration);
                    let plain = self
                        .syntax
                        .parent(src)
                        .filter(|p| p.is(Kind::AssignmentExpression))
                        .map_or(true, |a| crate::cst::assign_op(a) == Some(crate::cst::AssignOp::Plain));
                    for slot in slots {
                        let (vt, token, extraction) = match slot {
                            ListSlot::Var(vt, token, extraction) => (vt, token, extraction),
                            ListSlot::Referent(target) => {
                                let write = self.syntax.parent(src).unwrap_or(target);
                                self.record_referent_write(write, target, super::visit_calls::Assigned::Unseen, self.scope_of(target));
                                continue;
                            }
                            ListSlot::Element(elem, n) => {
                                let scope = self.scope_of(elem);
                                let n = n.filter(|_| plain);
                                let value = n.map(|n| match elem_nodes.as_ref().and_then(|nodes| nodes.get(n)) {
                                    Some(node) => WrittenValue::Of(WitnessAttachment::Expr(node_to_span(*node))),
                                    None => WrittenValue::Slot { list: WitnessAttachment::Expr(node_to_span(src)), slot: n as u32 },
                                });
                                self.record_key_write(elem, value, n.is_some(), scope);
                                continue;
                            }
                        };
                        let (source, extraction) = match (&elem_nodes, &extraction) {
                            (Some(nodes), crate::model::file_analysis::Extraction::Positional(n))
                                if *n < nodes.len() =>
                            {
                                self.emit_expr_witness(nodes[*n]);
                                (node_to_span(nodes[*n]), crate::model::file_analysis::Extraction::Whole)
                            }
                            _ => (source_span, extraction),
                        };
                        self.push_flow_edge(vt, token, lhs_node, at, source, extraction, reassigns);
                    }
                } else if let (Some(token), Some(vt)) = (self.lhs_variable(lhs_node), self.get_var_text_from_lhs(lhs_node)) {
                    let reassigns = !lhs_node.is(Kind::VariableDeclaration);
                    // An array or hash stores the list as its sigil reads it,
                    // which the assignment's own value states
                    // (`assignment_after_rhs`).
                    if let Some(assign) = self.syntax.parent(src).filter(|p| p.is(Kind::AssignmentExpression)) {
                        if vt.starts_with(['@', '%']) && self.has_expression_witness(node_to_span(assign)) {
                            source_span = node_to_span(assign);
                        }
                    }
                    self.push_flow_edge(
                        vt,
                        token,
                        lhs_node,
                        write_at.unwrap_or_else(|| lhs_node.start_position()),
                        source_span,
                        crate::model::file_analysis::Extraction::Whole,
                        reassigns,
                    );
                }
            }
        }
    }

    /// The test of `stmt` that assigns the topic for each pass
    /// ([`crate::cst::test_into_the_topic`]), and the `Expr` of what it
    /// assigned: the point past the test.
    fn topic_test(&self, stmt: Node<'a>) -> Option<(Node<'a>, Span)> {
        let test = crate::cst::test_into_the_topic(stmt, self.source)?;
        let own = crate::cst::callee_word(test, self.source).is_none_or(|name| self.runs_perls_own(name, test));
        let read = test.end_position();
        own.then_some((test, Span { start: read, end: read }))
    }

    /// `while (<$fh>)` is `while (defined($_ = <$fh>))`: the test writes the
    /// topic. What it proves of it is `narrow_loop`'s.
    pub(super) fn mint_topic_reads(&mut self) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        for stmt in self.syntax.file_nodes_of_kind(crate::cst::TESTED_LOOPS) {
            let Some((test, read)) = self.topic_test(stmt.ts()) else { continue };
            self.emit_expr_witness(test);
            let payload = WitnessPayload::ScalarOf { of: WitnessAttachment::Expr(node_to_span(test)), reads: self.scalar_reads(test) };
            self.push_witness(Witness {
                attachment: WitnessAttachment::Expr(read),
                source: WitnessSource::Builder("topic_read".into()),
                payload,
                span: read,
            });
            let topic = crate::model::conventions::TOPIC_VARIABLE.to_string();
            self.push_flow_edge(topic, test, test, read.start, read, crate::model::file_analysis::Extraction::Whole, true);
        }
    }

    /// The `@flow` document's matches, by its own traversal.
    fn collect_flow_matches(&self) -> Vec<FlowMatch<'a>> {
        crate::util::ghost_stats::count("flow.own_walk");
        let (query, caps_of) = super::flow_query();
        let (matches, _) = self.file_matches(query, |_| true);
        matches
            .into_iter()
            .filter_map(|(_, caps)| FlowMatch::of(caps.into_iter().map(|(i, n)| (Some(caps_of[i as usize]), n))))
            .collect()
    }

    /// The variables a clear (`@flow.clear`) targets, each with its token: a
    /// `variable_declaration` (single or paren list) or a `localization`
    /// name.
    fn bare_binds(&self, bare: Node<'a>) -> Vec<(String, Node<'a>)> {
        if let Some(slots) = self.lhs_list_slots(bare).filter(|_| bare.is(Kind::VariableDeclaration)) {
            return slots
                .into_iter()
                .filter_map(|slot| match slot {
                    ListSlot::Var(name, token, _) => Some((name, token)),
                    ListSlot::Element(..) | ListSlot::Referent(_) => None,
                })
                .collect();
        }
        let token = if bare.is(Kind::VariableDeclaration) { self.lhs_variable(bare) } else { Some(bare) };
        token.and_then(|t| Some((t.utf8_text(self.source).ok()?.to_string(), t))).into_iter().collect()
    }

    /// Mint a FlowEdge and lower it to the variable's value edge. Every
    /// write lowers, declaration or reassignment: the edge is the value the
    /// fold reads at the write. The single mint+lower for the query pass.
    /// The write is in `site`'s scope: `at` may be where an inner block
    /// ends (`$x ||= do { … }`), which no longer holds it.
    pub(super) fn push_flow_edge(
        &mut self,
        name: String,
        token: Node<'a>,
        site: Node<'a>,
        at: Point,
        source: Span,
        extraction: crate::model::file_analysis::Extraction,
        reassigns: bool,
    ) {
        let scope = self.scope_of(site);
        // The write's reset marker, idempotent with the walk's own — the two
        // lanes agree on every write site by construction.
        self.push_reset_marker(name.clone(), scope, at);
        let fe = crate::model::file_analysis::FlowEdge {
            target_name: name,
            target_scope: scope,
            target_at: at,
            target_token: Some(node_to_span(token)),
            source,
            extraction,
            reassigns,
        };
        if let Some(w) = fe.lower_to_witness() {
            // The walk mints a single-target write's edge as it passes;
            // the `@flow` pass reaches the same write again.
            let w = self.bound_witness(w);
            if self.bag.starting_at(&w.attachment, w.span.start).any(|o| o.span == w.span && o.payload == w.payload) {
                return;
            }
            self.bag.push(w);
        }
        self.flow_edges.push(fe);
        self.flow_edge_sites.push(site);
    }
}
