//! The reducer vocabulary (`ReducerQuery` / `BagContext` /
//! `WitnessReducer`) and the built-in reducer implementations.

use crate::model::file_analysis::{fit, names_class, passes, EntryGives, Fit, ListForm};
use super::*;

// ---- Reducers ----

/// Input to a reducer query: the attachment plus an optional point of
/// interest (so narrowing-scoped reducers pick the closest containing
/// witness).
///
/// The four BINDERS — `point`, `arity_hint`, `receiver`, `args` — are what a
/// caller supplies and a stored system leaves free, so they are private:
/// a read goes through an accessor that marks it (`reads`), and the chase
/// carries the marks up to the question that supplied the binder
/// (`docs/adr/stored-equations.md`). A query built from another
/// with `derive` hands its binders down unchanged (`passed`); a `with_*` sets
/// one afresh, and a read of it is then the new query's own. Memo keys read
/// the binders through `keyed`, which marks nothing.
///
/// A mark reaches the chase only through an effect frame opened for the
/// query that carries it (`QueryState::push_effect`): `query_rec` opens one,
/// and a query read without going through it is read under
/// `QueryState::asking`. A query dropped with a mark on a binder it was
/// handed is a read the chase lost, which a test's read audit counts
/// (`read_audit::with_audit`).
pub struct ReducerQuery<'a> {
    pub attachment: &'a WitnessAttachment,
    point: Option<ReadPoint>,
    /// Arity hint for arity-dispatch reducers. `Some(N)` = caller passed
    /// N additional args; `None` = unknown (reducer returns the default
    /// branch).
    arity_hint: ArgCount,
    /// What the caller does with the value (Perl's context), set by a
    /// call's `Invoke` and forwarded by a call in tail position. `None`:
    /// no call states one, and a demand-guarded arm reads as written.
    demand: Option<super::CallDemand>,
    /// Receiver type for `ReturnExpr::Receiver` substitution. Set by a
    /// call's `Invoke` and by `Member{...}` chases originating from a
    /// method call with a known invocant. `None` for build-time symbol probes — `Receiver`
    /// then evaluates to `None` rather than guessing.
    receiver: Option<InferredType>,
    /// Call-site argument types for `ReturnExpr::Arg(n)` substitution — the
    /// positional mirror of `receiver`. `Arg(n)` evaluates to `args[n]`,
    /// `None` when empty (build-time symbol probe / no call site), exactly
    /// as `Receiver` returns `None` without a receiver. Threaded through
    /// edge chases like `receiver`, and bound to the callee the call
    /// reaches (`CallArgs::entering`).
    args: CallArgs,
    /// Optional scope topology. Lets the registry chase
    /// `Edge(Variable{...})` with `query_variable_type` semantics (the
    /// scope-chain walk) instead of a flat lookup. `None` for context-free queries (tests, self-contained
    /// targets).
    pub context: Option<&'a BagContext<'a>>,
    /// The binders this query took unchanged from the one it was derived
    /// from: a read of one of them is a read of that query's too.
    passed: Binders,
    /// The binders read so far and not yet collected by the chase.
    reads: std::cell::Cell<Binders>,
    /// What of the value is asked. Carried only along hops whose answer is
    /// the value read (`ReducerQuery::whole_as`); a derived question is a
    /// full one.
    part: Part,
    /// The question forces what it answers: every lazy right side in the
    /// value is typed before it is handed back (`LazyRhs`), inside this
    /// frame, so a right side that reaches the frame again closes the cycle
    /// here as the eager lay did.
    forcing: bool,
}

/// What of a value a question reads. A write is a step, and a read takes
/// only the steps that touch what it asks for: one of the others changes
/// nothing it can see.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) enum Part {
    #[default]
    Whole,
    /// Only what the value is as a whole (its classes and its kind, as a
    /// write's object is), which a write to one of its parts never changes:
    /// a place reads without laying its part writes over it.
    Identity,
    /// `Identity`, for a reader that asks whether a reference is known to be
    /// no object: a container the code makes (`[@x]`, `\%h`) is told as an
    /// exact one that holds nothing, whatever it holds, which one known only
    /// by its uses never is. What it holds is never read off this answer.
    Unblessed,
    /// What was written there: what a test of its text says it is
    /// (`ProjectionStep::Compared`) is left off. Which `ref` made a string
    /// is asked so, since the text a test found equal to it names no value.
    Written,
    /// What it holds down these keys and indexes, outermost first; `AnyKey`
    /// or `AnyIndex` last for one no write names, which every such one reads
    /// alike; `Remove` last for whether anything is there (`Reads::Under`).
    /// The answer
    /// is the value as far as they go: it may lack any other key, so only a
    /// read down them looks at it.
    Under(std::sync::Arc<[crate::model::file_analysis::WriteKey]>),
}

impl Part {
    /// The most keys a part goes down. `$x->{a}{b}…` N keys long is asked at
    /// every step by each step past it: named in full, each of those is a
    /// question of its own, N² of them. Short of them it asks for all that
    /// lies under the first few, which every longer read shares.
    const DEEPEST: usize = 4;

    /// The key or index `step` reads by, where a part can be named by it.
    pub(super) fn key(step: &ProjectionStep) -> Option<crate::model::file_analysis::WriteKey> {
        match step {
            ProjectionStep::HashKey(k) => Some(crate::model::file_analysis::WriteKey::Hash(k.clone())),
            ProjectionStep::ArrayIndex(i) => Some(crate::model::file_analysis::WriteKey::Index(*i)),
            ProjectionStep::Slot(i) => i32::try_from(*i).ok().map(crate::model::file_analysis::WriteKey::Index),
            _ => None,
        }
    }

    /// This part of what holds the value at `first`.
    pub(super) fn below(&self, first: crate::model::file_analysis::WriteKey) -> Part {
        let rest: &[crate::model::file_analysis::WriteKey] = match self {
            Part::Under(keys) => keys,
            Part::Whole | Part::Identity | Part::Unblessed | Part::Written => &[],
        };
        Part::Under(std::iter::once(first).chain(rest.iter().cloned()).take(Part::DEEPEST).collect())
    }

    /// What of `to` is asked where `from` is read by an edge to it. Keys are
    /// carried between a place and its joins alone: what a whole write
    /// stored is one value every later key read shares.
    fn carried(&self, from: &WitnessAttachment, to: &WitnessAttachment) -> Part {
        use WitnessAttachment::{Expr, Join, Place};
        match (self, from, to) {
            (Part::Under(_), Place(_), Join { .. }) | (Part::Under(_), Join { .. } | Expr(_), Place(_)) | (Part::Under(_), Join { .. }, Join { .. }) => self.clone(),
            (Part::Under(_), ..) => Part::Whole,
            (Part::Whole | Part::Identity | Part::Unblessed | Part::Written, ..) => self.clone(),
        }
    }

    /// The keys it lies under.
    pub(super) fn keys(&self) -> &[crate::model::file_analysis::WriteKey] {
        match self {
            Part::Under(keys) => keys,
            Part::Whole | Part::Identity | Part::Unblessed | Part::Written => &[],
        }
    }

    /// Whether a write through `hops` leaves what this part asks for alone.
    pub(super) fn untouched_by(&self, hops: &[crate::model::file_analysis::WriteKey]) -> bool {
        crate::model::file_analysis::WriteKey::apart(self.keys(), hops)
    }
}

/// A set of a query's binders (`ReducerQuery`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Binders(u32);

impl Binders {
    pub const NONE: Binders = Binders(0);
    pub const POINT: Binders = Binders(1);
    pub const ARITY: Binders = Binders(1 << 1);
    pub const RECEIVER: Binders = Binders(1 << 2);
    /// The arguments' values, and with them how many there are.
    pub const ARGS: Binders = Binders(1 << 3 | 1 << 6 | 1 << 7 | !0 << Binders::FIRST_ARG);
    /// The bit of the first value a call passes; the values past the last
    /// bit share bit 3.
    const FIRST_ARG: u32 = 8;
    /// The invocant no caller supplied, answered by name (`FirstParam`).
    /// Free while the answer still names it, since whoever supplies the
    /// receiver settles it; a receiver read where the answer turns it into
    /// something else (`ref($self)->SUPER::new`), since a subclass caller
    /// gets another class (`QueryState::settle_invocant_read`).
    pub const INVOCANT: Binders = Binders(1 << 4);
    pub const DEMAND: Binders = Binders(1 << 5);
    /// How many arguments there are, how each is passed and which of them
    /// never completes, whatever else their values: what picks the row a call
    /// reads, and which of them a place of `@_` holds.
    pub const ARG_SHAPE: Binders = Binders(1 << 6);
    /// Whether an object is passed at all: a reader of it that found none would
    /// have read one.
    const OBJECT: Binders = Binders(1 << 7);
    pub const ALL: Binders = Binders(0b1111111 | Binders::ARGS.0);

    /// The value a call passes at `i` of its list, those by name and the
    /// object after those by place (`PassedArgs`), and which value that is.
    pub(super) fn arg(i: usize) -> Binders {
        let bit = u32::try_from(i).ok().and_then(|i| i.checked_add(Binders::FIRST_ARG)).filter(|b| *b < u32::BITS);
        Binders(bit.map_or(1 << 3, |b| 1 << b)).union(Binders::ARG_SHAPE)
    }

    /// Whether it holds the value of an argument, or that of the object the
    /// call is made on, which may have none.
    pub(super) fn any_arg(self) -> bool {
        !self.intersect(Binders::ARGS.without(Binders::ARG_SHAPE)).is_empty()
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn contains(self, other: Binders) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Binders) -> Binders {
        Binders(self.0 | other.0)
    }

    pub fn intersect(self, other: Binders) -> Binders {
        Binders(self.0 & other.0)
    }

    pub(crate) fn without(self, other: Binders) -> Binders {
        Binders(self.0 & !other.0)
    }
}

/// A query's binders as a memo key reads them: identity, not a read.
pub(crate) struct KeyedBinders<'q> {
    pub point: Option<ReadPoint>,
    pub arity_hint: ArgCount,
    pub demand: Option<super::CallDemand>,
    pub receiver: &'q Option<InferredType>,
    pub args: &'q CallArgs,
}

impl<'a> ReducerQuery<'a> {
    /// A question with no binders: no point, arity, receiver or arguments.
    pub fn new(
        attachment: &'a WitnessAttachment,
        context: Option<&'a BagContext<'a>>,
    ) -> Self {
        ReducerQuery {
            attachment,
            point: None,
            arity_hint: ArgCount::NoCall,
            demand: None,
            receiver: None,
            args: CallArgs::default(),
            context,
            passed: Binders::NONE,
            reads: std::cell::Cell::new(Binders::NONE),
            part: Part::Whole,
            forcing: false,
        }
    }

    /// The question about `attachment` asked under this one's binders,
    /// handed down unchanged.
    pub fn derive<'b>(&self, attachment: &'b WitnessAttachment) -> ReducerQuery<'b>
    where
        'a: 'b,
    {
        ReducerQuery {
            attachment,
            point: self.point,
            arity_hint: self.arity_hint,
            demand: self.demand,
            receiver: self.receiver.clone(),
            args: self.args.clone(),
            context: self.context,
            passed: Binders::ALL,
            reads: std::cell::Cell::new(Binders::NONE),
            part: Part::Whole,
            forcing: false,
        }
    }

    pub fn at(mut self, point: Option<ReadPoint>) -> Self {
        self.point = point;
        self.passed = self.passed.without(Binders::POINT);
        self
    }

    /// A call of `called` that passes `args`, `arity` of them.
    pub(crate) fn of_call(called: &'a super::Called, context: Option<&'a BagContext<'a>>, args: PassedArgs, arity: ArgCount) -> Self {
        ReducerQuery::new(called.attachment(), context).counting(arity).passing(args, arity)
    }

    /// The call of `called` made on this question's behalf: it passes `args`,
    /// `arity` of them.
    pub(super) fn calling<'b>(&self, called: &'b super::Called, args: PassedArgs, arity: ArgCount) -> ReducerQuery<'b>
    where
        'a: 'b,
    {
        self.derive(called.attachment()).counting(arity).passing(args, arity)
    }

    /// This question, asked by the call it stands in, with that call's
    /// arguments as `args`, `arity` of them: the callable is looked up
    /// already.
    pub(super) fn same_call(self, args: PassedArgs, arity: ArgCount) -> Self {
        self.counting(arity).passing(args, arity)
    }

    /// This question as asked inside a sub that `by` entered; as it stands
    /// where nothing did.
    pub(crate) fn entered_by(mut self, bag: &WitnessBag, by: Option<&EnteredBy>) -> Self {
        if let Some(by) = by {
            self.args = by.frame(bag);
        }
        self
    }

    /// This question with no arguments counted and nothing asked of a call's
    /// answer: a value read, whatever call its asker stands in.
    pub(super) fn uncounted(self) -> Self {
        self.counting(ArgCount::NoCall).with_demand(None)
    }

    /// This question as the body of the sub holding it meets it in a call that
    /// says nothing of its arguments.
    pub(super) fn in_a_call(self) -> Self {
        self.passing(PassedArgs::default(), ArgCount::AtLeast(0))
    }

    /// This question under the call one asked before stood in.
    pub(super) fn as_asked(self, arity: ArgCount, demand: Option<super::CallDemand>, args: CallArgs) -> Self {
        self.counting(arity).with_demand(demand).with_args(args)
    }

    fn counting(mut self, arity: ArgCount) -> Self {
        self.arity_hint = arity;
        self.passed = self.passed.without(Binders::ARITY);
        self
    }

    fn passing(self, args: PassedArgs, arity: ArgCount) -> Self {
        self.with_args(CallArgs::passed_args(args, arity))
    }

    #[cfg(test)]
    pub fn with_arity(self, arity: ArgCount) -> Self {
        self.counting(arity)
    }

    pub fn with_demand(mut self, demand: Option<super::CallDemand>) -> Self {
        self.demand = demand;
        self.passed = self.passed.without(Binders::DEMAND);
        self
    }

    /// The demand a call hands its callee. Its own replaces this query's;
    /// one it forwards from its own caller (a tail call) stays this
    /// query's binder, so the callee reading it reads the caller's.
    pub fn handed(mut self, h: Handed) -> Self {
        if !h.forwarded {
            return self.with_demand(h.demand);
        }
        self.demand = h.demand;
        self.passed = self.passed.union(Binders::DEMAND);
        self
    }

    pub fn with_receiver(mut self, receiver: Option<InferredType>) -> Self {
        self.receiver = receiver;
        self.passed = self.passed.without(Binders::RECEIVER.union(Binders::INVOCANT));
        self
    }

    /// The same question with its receiver and arguments as `receiver` and
    /// `args`, standing for the same values (forced: no term of the asker's
    /// bag in them), so the binders it was handed stay handed.
    pub(super) fn with_values_handed(mut self, receiver: Option<InferredType>, args: CallArgs) -> Self {
        self.receiver = receiver;
        self.args = args;
        self
    }

    /// This question under the arguments of a call already made: only a
    /// question about a call mints them.
    pub fn with_args(mut self, args: CallArgs) -> Self {
        self.args = args;
        self.passed = self.passed.without(Binders::ARGS);
        self
    }

    /// This question with no call behind it: neither the object nor the
    /// arguments, which count from the object.
    pub(super) fn uncalled(&self) -> Self {
        self.derive(self.attachment).with_receiver(None).with_args(CallArgs::default())
    }

    /// This question asks only what the value is as a whole
    /// (`ReducerQuery::identity`).
    pub(super) fn for_identity(mut self) -> Self {
        self.part = Part::Identity;
        self
    }

    /// This question, asked as `from` asks its own: a hop whose answer is
    /// the whole value `from` reads (an edge, a variable's binding, a
    /// join's arm) keeps what of it is asked.
    pub(super) fn whole_as(mut self, from: &ReducerQuery) -> Self {
        self.part = from.part.carried(from.attachment, self.attachment);
        self
    }

    /// This question asking for the whole value: a drill into a part
    /// reads its container's parts.
    /// Every binder is this query's own, so a question derived from the
    /// whole one hands its reads straight back here.
    pub(super) fn whole(&self) -> Self {
        let mut whole = self.derive(self.attachment).at(self.point);
        whole.passed = Binders::ALL;
        whole
    }

    /// Whether only what the value is as a whole is asked.
    pub(super) fn identity(&self) -> bool {
        matches!(self.part, Part::Identity | Part::Unblessed)
    }

    pub(super) fn part(&self) -> &Part {
        &self.part
    }

    /// This question asking for `part`.
    pub(super) fn for_part(mut self, part: Part) -> Self {
        self.part = part;
        self
    }

    /// This question forcing its answer (`ReducerQuery::forcing`).
    pub(super) fn forced(mut self) -> Self {
        self.forcing = true;
        self
    }

    pub(super) fn forcing(&self) -> bool {
        self.forcing
    }

    pub fn with_context<'b>(self, context: Option<&'b BagContext<'b>>) -> ReducerQuery<'b>
    where
        'a: 'b,
    {
        let mut q = self;
        ReducerQuery {
            attachment: q.attachment,
            point: q.point,
            arity_hint: q.arity_hint,
            demand: q.demand,
            receiver: q.receiver.take(),
            args: std::mem::take(&mut q.args),
            context,
            passed: q.passed,
            reads: std::cell::Cell::new(q.reads.take()),
            part: std::mem::take(&mut q.part),
            forcing: q.forcing,
        }
    }

    fn mark(&self, b: Binders) {
        self.reads.set(self.reads.get().union(b));
    }

    /// The point a place is read at. `None` for any other question, asked at
    /// a point or not: what a join or an expression holds is one value
    /// wherever it is read from, so its answer is filed for every reader.
    pub fn point(&self) -> Option<ReadPoint> {
        self.attachment.is_temporal().then(|| self.askers_point()).flatten()
    }

    /// The point whoever asks stands at, whatever the question. An answer
    /// that reads it is that point's alone (`at_its_point`), and asked from
    /// N points is worked out N times.
    pub fn askers_point(&self) -> Option<ReadPoint> {
        self.mark(Binders::POINT);
        self.point
    }

    pub fn arity_hint(&self) -> ArgCount {
        self.mark(Binders::ARITY);
        self.arity_hint
    }

    pub fn demand(&self) -> Option<super::CallDemand> {
        self.mark(Binders::DEMAND);
        self.demand
    }

    pub fn receiver(&self) -> &Option<InferredType> {
        self.mark(Binders::RECEIVER);
        &self.receiver
    }

    /// The receiver, when a caller supplied one. Asking reads it only then:
    /// a reader that answers the binder by name without one (`FirstParam`,
    /// settled by whoever supplies it) depends on no caller.
    pub fn supplied_receiver(&self) -> Option<&InferredType> {
        if self.receiver.is_some() {
            self.mark(Binders::RECEIVER);
        }
        self.receiver.as_ref()
    }

    pub fn args(&self) -> &CallArgs {
        self.mark(Binders::ARGS);
        &self.args
    }

    /// The arguments, for a reader of how many there are and how each is
    /// passed alone. Their values are read through [`ReducerQuery::args`].
    pub(super) fn arg_shape(&self) -> &CallArgs {
        self.mark(Binders::ARG_SHAPE);
        &self.args
    }

    /// The value passed at `i` of the call's list (`Binders::arg`).
    pub(super) fn arg(&self, i: usize) -> Option<&InferredType> {
        self.mark(Binders::arg(i));
        self.args.get(i)
    }

    /// The object the call is made on, with what is known of its inside
    /// (`PassedArgs::object`).
    pub(super) fn object(&self) -> Option<&InferredType> {
        self.mark(Binders::OBJECT);
        match self.arg_shape().passed_as().last() {
            Some(PassedAs::Object) => self.arg(self.args.len() - 1).filter(|t| t.is_object()),
            _ => None,
        }
    }

    /// What the call gives a parameter that takes `takes`.
    pub(super) fn given(&self, takes: &super::Takes) -> Given {
        let args = self.arg_shape();
        match takes {
            super::Takes::One { place, name } => {
                let named = name.as_ref().and_then(|n| args.passed_as().iter().position(|p| matches!(p, PassedAs::Name(k) if k == n)));
                let at = named.or_else(|| place.map(|p| p as usize).filter(|p| *p < args.by_place().len()));
                match at.and_then(|at| self.arg(at)) {
                    Some(t) => Given::Value(t.clone()),
                    // A spread nothing measured may give any place or name
                    // no value here fills.
                    None if args.whole() => Given::Nothing,
                    None => Given::Untold,
                }
            }
            super::Takes::Places { .. } | super::Takes::Names { .. } => self.args().given_many(takes),
        }
    }

    /// The binders for a memo or cycle key. Not a read.
    pub(crate) fn keyed(&self) -> KeyedBinders<'_> {
        KeyedBinders { point: self.point, arity_hint: self.arity_hint, demand: self.demand, receiver: &self.receiver, args: &self.args }
    }

    /// Collect the reads made so far.
    pub(super) fn take_reads(&self) -> Binders {
        self.reads.replace(Binders::NONE)
    }

    /// The binders this query took unchanged from the one it was derived from.
    pub(super) fn passed(&self) -> Binders {
        self.passed
    }

    /// This query as it enters the callable `sid` of `bag`, its arguments
    /// re-framed for it (`CallArgs::entering`); `None` when they carry in
    /// unchanged. Every binder is still this query's, so the entered one
    /// hands all its reads to this one (`passed`).
    pub(super) fn entering(&self, bag: &WitnessBag, sid: crate::model::file_analysis::SymbolId) -> Option<Self> {
        let args = self.args.entering(bag, sid, self.receiver.is_some())?;
        let mut entered = self.derive(self.attachment).at(self.point);
        entered.args = args;
        entered.passed = Binders::ALL;
        entered.part = self.part.clone();
        Some(entered)
    }

    /// This query, of a place no call enters (a slot, a parameter's or an
    /// alias's type), without the call its asker stands in; `None` where there
    /// is none to leave. What a class's member holds is what every body that
    /// writes it left there, and one call's arguments bear on what its own body
    /// wrote alone: with them on the question, each reader would have the place
    /// answered again. So a callable of `bag` keeps its own where it writes the
    /// member (`$o->name('x')` returns what it was given), or where the place
    /// is no member: a window there reads what its writes were passed
    /// (`CallArgs::binds`).
    pub(super) fn leaving_call(&self, bag: Option<&WitnessBag>) -> Option<Self> {
        let stands = match (&self.args.0, bag) {
            (Frame::None, _) => false,
            _ if !super::registry::is_uncalled_place(self.attachment) => false,
            (Frame::Bound(_, (sid, of)), Some(bag)) if *of == bag.id() => match self.attachment {
                WitnessAttachment::Member { name, aspect: super::MemberAspect::Holds, .. } => self.context.is_some_and(|c| !bag.writes_member(c.scopes, *sid, name)),
                _ => false,
            },
            (Frame::Passed(_) | Frame::Bound(..), _) => true,
        };
        stands.then(|| {
            let mut out = self.derive(self.attachment).at(self.point);
            out.args = CallArgs::default();
            out.passed = Binders::ALL.without(Binders::ARGS);
            out.part = self.part.clone();
            out.forcing = self.forcing;
            out
        })
    }

    /// This query with each unknown call it was passed as the one value a
    /// call is counted as; `None` where it was passed none. Its reads are
    /// this one's, as `entering`'s are.
    pub(super) fn counted_as_written(&self) -> Option<Self> {
        let args = self.args().counted_as_written()?;
        let mut counted = self.derive(self.attachment).at(self.point);
        counted.args = args;
        counted.passed = Binders::ALL;
        counted.part = self.part.clone();
        Some(counted)
    }

    /// A read of `b` made on this query's behalf by code that holds the
    /// binders some other way (a memo keyed by them).
    pub(super) fn read(&self, b: Binders) {
        self.mark(b);
    }
}

impl Drop for ReducerQuery<'_> {
    fn drop(&mut self) {
        let lost = self.reads.get().intersect(self.passed);
        if !lost.is_empty() {
            super::read_audit::lost_read(self.attachment, lost);
        }
    }
}

/// The demand a call hands its callee (`docs/adr/return-expr.md` §Demand):
/// its own, or (`forwarded`) the one its own caller put on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handed {
    pub demand: Option<super::CallDemand>,
    pub forwarded: bool,
}

impl Handed {
    pub const NONE: Handed = Handed { demand: None, forwarded: false };
}

/// A call's argument types, shared: a memo key holding them costs a
/// refcount, and they key by value (`Hash`/`Eq` on `InferredType`), never by
/// a rendering. The places that may give a list are few and rare, so they
/// cost every other key one word.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArgTypes(std::sync::Arc<[InferredType]>, Untyped, std::sync::Arc<[PassedAs]>, Option<u32>);

/// What a call passes past the values it holds types of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Untyped {
    /// Values counted, with no type.
    pub counted: u32,
    /// A spread nothing measured, ahead of those.
    pub open: bool,
}

impl Untyped {
    /// A call that says nothing of what it passes.
    pub const NOTHING_SAID: Untyped = Untyped { counted: 0, open: true };

    /// What a call that passes `passes` has beside `args`.
    fn beside(args: &PassedArgs, passes: ArgCount) -> Self {
        let lists = args.passed_as.iter().filter(|p| **p == PassedAs::Place(EntryGives::List)).count();
        let typed = (args.places() - lists) as u32;
        match passes {
            ArgCount::NoCall => Untyped::NOTHING_SAID,
            ArgCount::Exactly(n) => Untyped { counted: n.saturating_sub(typed), open: lists > 0 || n < typed },
            ArgCount::AtLeast(n) => Untyped { counted: n.saturating_sub(typed), open: true },
        }
    }
}

/// How a call passes one of its values.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PassedAs {
    /// By place, with what the place's syntax gives where its value does not
    /// say (`InferredType::gives`).
    Place(EntryGives),
    /// By name (`f(b: 2)`): it fills no place.
    Name(String),
    /// As the object the call is made on, with what it holds: last, and only
    /// where something is known of that. The receiver says its class alone
    /// (`registry::self_receiver`).
    Object,
}

impl PassedAs {
    const ONE: PassedAs = PassedAs::Place(EntryGives::One);
}

/// The values a call passes, one per place as the call counted them, then
/// those it passes by name in the order of the names, and how it passes each
/// (`PassedAs`): the argument window lists the places by it
/// (`InferredType::listed`). `passed_as` ends at the last value that is not
/// one value by place, so a call whose every place is one value holds none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct PassedArgs {
    values: Vec<InferredType>,
    passed_as: Vec<PassedAs>,
    /// The name of the round call (`RoundCall`) whose unknowns the values
    /// are, standing for what every call that comes back round passes. Its
    /// own, not an unknown's: a round call may pass no counted place.
    round: Option<u32>,
}

impl PassedArgs {
    /// Places that each hold one value, or the list their type says.
    pub fn new(values: Vec<InferredType>) -> Self {
        PassedArgs { values, passed_as: Vec::new(), round: None }
    }

    /// Values passed as before (`PassedArgs::passed_as`), now `values`.
    pub fn passed_like(values: Vec<InferredType>, passed_as: &[PassedAs]) -> Self {
        PassedArgs { values, passed_as: passed_as.to_vec(), round: None }
    }

    /// `values` by place, then each of `names`' by name.
    pub fn with_names(values: Vec<InferredType>, names: impl IntoIterator<Item = (String, InferredType)>) -> Self {
        let mut args = PassedArgs::new(values);
        args.name(names.into_iter().collect());
        args
    }

    /// Pass `names` too, past the places.
    pub fn name(&mut self, names: Vec<(String, InferredType)>) {
        // One order for one set of names: two calls that write them in
        // another order pass the same.
        for (name, t) in names.into_iter().collect::<std::collections::BTreeMap<_, _>>() {
            self.passed_as.resize(self.values.len(), PassedAs::ONE);
            self.passed_as.push(PassedAs::Name(name));
            self.values.push(t);
        }
    }

    /// These, passed to a method called on `on`, whose body meets it as
    /// `this` (`registry::self_receiver`): where something is known of what
    /// it holds, that goes with them. The call that stands for a recursion's
    /// (`RoundCall`) is made on any object of the class.
    pub(super) fn on(mut self, on: &Option<InferredType>, this: &Option<InferredType>) -> PassedArgs {
        if let (Some(inside), Some(this), None) = (on.as_ref().and_then(InferredType::inside), this, self.round) {
            self.push_object(InferredType::object_with(this.clone(), inside.clone()));
        }
        self
    }

    fn push_object(&mut self, object: InferredType) {
        self.passed_as.resize(self.values.len(), PassedAs::ONE);
        self.passed_as.push(PassedAs::Object);
        self.values.push(object);
    }

    /// The object they are passed to, with what is known of its inside.
    pub(super) fn object(&self) -> Option<&InferredType> {
        matches!(self.passed_as.last(), Some(PassedAs::Object)).then(|| self.values.last()).flatten().filter(|t| t.is_object())
    }

    /// Whether the type of a value passed is still being solved.
    pub(super) fn being_solved(&self) -> bool {
        self.iter().any(|t| t.names_a_pass() || t.holds_lazy())
    }

    /// These as the list they are passed in holds them: a value that may be
    /// missing (`f($h{k})`) is one that may be undef there.
    pub(super) fn stored(mut self) -> PassedArgs {
        for i in 0..self.values.len() {
            let t = std::mem::replace(&mut self.values[i], InferredType::Unknown);
            self.values[i] = self.stored_at(i, t);
        }
        self
    }

    /// `t`, passed at `i`, as that list holds it.
    pub(super) fn stored_at(&self, i: usize, t: InferredType) -> InferredType {
        match self.passed_as.get(i) {
            Some(PassedAs::Place(gives)) if *gives != EntryGives::One => t,
            _ => t.stored(),
        }
    }

    /// These as a reader of `read` saw them (`seen`).
    pub(super) fn seen_by(&self, read: Binders) -> PassedArgs {
        PassedArgs { values: seen(&self.values, read).collect(), passed_as: self.passed_as.clone(), round: self.round }
    }

    /// These, passed to any object of the class.
    pub(super) fn on_any(mut self) -> PassedArgs {
        if self.passed_as.last() == Some(&PassedAs::Object) {
            self.values.pop();
            self.passed_as.pop();
            while self.passed_as.last() == Some(&PassedAs::ONE) {
                self.passed_as.pop();
            }
        }
        self
    }

    /// How many of the values are passed by place.
    pub fn places(&self) -> usize {
        places_of(&self.values, &self.passed_as)
    }

    /// How many values they are at the least: a place whose syntax may give
    /// a list may give none.
    pub(super) fn at_least(&self) -> usize {
        self.places() - self.passed_as.iter().filter(|p| matches!(p, PassedAs::Place(gives) if *gives != EntryGives::One)).count()
    }

    pub fn push_one(&mut self, t: InferredType) {
        self.values.push(t);
    }

    pub fn extend(&mut self, ts: impl IntoIterator<Item = InferredType>) {
        self.values.extend(ts);
    }

    /// A place whose syntax may give a list.
    pub fn push_entry(&mut self, t: InferredType, gives: EntryGives) {
        let gives = t.gives(gives);
        if gives != EntryGives::One {
            self.passed_as.resize(self.values.len(), PassedAs::ONE);
            self.passed_as.push(PassedAs::Place(gives));
        }
        self.values.push(t);
    }

    /// The same places, holding the unknowns `names` of the call `round`.
    pub(super) fn held(&self, names: &[u32], round: u32) -> PassedArgs {
        PassedArgs { values: names.iter().map(|&n| InferredType::pending(n)).collect(), passed_as: self.passed_as.clone(), round: Some(round) }
    }

    /// `t` in front of every place.
    pub fn push_first(&mut self, t: InferredType) {
        self.values.insert(0, t);
        if !self.passed_as.is_empty() {
            self.passed_as.insert(0, PassedAs::ONE);
        }
    }

    /// The first place holds the first value passed: a call there whose list
    /// `measure` tells gives its values in its place, and no place where it
    /// gives none. The count of the call, `passes`, then counts them.
    pub(super) fn open_first(&mut self, passes: ArgCount, measure: &dyn Fn(&InferredType) -> Option<Vec<InferredType>>) -> ArgCount {
        let mut passes = passes;
        while self.passed_as.first() == Some(&PassedAs::Place(EntryGives::Call)) {
            let Some(values) = measure(&self.values[0]) else { break };
            passes = passes.with_first_giving(values.len());
            self.passed_as.splice(..1, values.iter().map(|_| PassedAs::ONE));
            self.values.splice(..1, values);
        }
        while self.passed_as.last() == Some(&PassedAs::ONE) {
            self.passed_as.pop();
        }
        passes
    }

    /// The first place, taken off as a receiver (`$cb->($obj, …)`).
    pub fn take_first(&mut self) -> Option<InferredType> {
        if self.places() == 0 {
            return None;
        }
        if !self.passed_as.is_empty() {
            self.passed_as.remove(0);
        }
        Some(self.values.remove(0))
    }

    /// These places with each list `measure` tells the values of giving them
    /// in its places, and whether every place is counted then. `None` where
    /// it tells none.
    pub(super) fn measured(&self, measure: &dyn Fn(&InferredType) -> Option<Vec<InferredType>>) -> Option<(Self, bool)> {
        let passed_as = self.passed_as.iter().cloned().chain(std::iter::repeat(PassedAs::ONE));
        let mut places = PassedArgs::default();
        let mut names = Vec::new();
        let mut object = None;
        let (mut any, mut all) = (false, true);
        for (t, passed) in self.values.iter().zip(passed_as) {
            match passed {
                PassedAs::Name(name) => names.push((name, t.clone())),
                PassedAs::Object => object = Some(t.clone()),
                PassedAs::Place(gives) => match (gives == EntryGives::List).then(|| measure(t)).flatten() {
                    Some(values) => {
                        any = true;
                        places.extend(values);
                    }
                    None => {
                        all &= t.gives(gives) != EntryGives::List;
                        places.push_entry(t.clone(), gives);
                    }
                },
            }
        }
        places.name(names);
        if let Some(object) = object {
            places.push_object(object);
        }
        any.then_some((places, all))
    }

    /// These places after one that holds `first` (`take_first` takes it off).
    pub fn after(mut self, first: InferredType) -> Self {
        if !self.passed_as.is_empty() {
            self.passed_as.insert(0, PassedAs::ONE);
        }
        self.values.insert(0, first);
        PassedArgs { round: None, ..self }
    }

    /// How each value is passed, up to the last that is not one value by
    /// place.
    pub fn passed_as(&self) -> &[PassedAs] {
        &self.passed_as
    }
}

/// How many of `values` are passed by place: those by name are last, before
/// the object the call is made on.
fn places_of(values: &[InferredType], passed_as: &[PassedAs]) -> usize {
    values.len() - passed_as.iter().rev().take_while(|p| matches!(p, PassedAs::Name(_) | PassedAs::Object)).count()
}

impl std::ops::Deref for PassedArgs {
    type Target = [InferredType];
    fn deref(&self) -> &[InferredType] {
        &self.values
    }
}

impl std::ops::DerefMut for PassedArgs {
    fn deref_mut(&mut self) -> &mut [InferredType] {
        &mut self.values
    }
}

impl ArgTypes {
    /// `PassedArgs::round`.
    pub(super) fn round(&self) -> Option<u32> {
        self.3
    }

    /// No value, no round call that asks with none, and no word of how many
    /// the call passes.
    fn states_nothing(&self) -> bool {
        self.0.is_empty() && self.1 == Untyped::NOTHING_SAID && self.3.is_none()
    }

    /// The bytes a memo entry holding these accounts for.
    pub(super) fn heap_bytes(&self) -> usize {
        self.0.len() * std::mem::size_of::<InferredType>()
    }
}

/// A callable and the bag it is in: a `SymbolId` names one only in its own
/// file's bag.
type CallableAt = (crate::model::file_analysis::SymbolId, super::BagId);

/// `CallArgs::key`: the types and the callable they are bound to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct CallArgsKey {
    types: ArgTypes,
    bound: Option<CallableAt>,
}

impl CallArgsKey {
    pub(super) fn heap_bytes(&self) -> usize {
        self.types.heap_bytes()
    }
}

/// The argument types a call passes, and where the chase stands with them.
///
/// Only a call mints them (`ReducerQuery::calling`): they are `Passed` to the
/// callee and bound to the first callable the chase enters with them
/// (`entering`), whose argument window then reads them. Entering any other
/// callable after that — an alias, a default's closure, a bridge into a
/// sub nobody called — binds nothing, so a window reads only the arguments
/// of the call that reached it.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallArgs(Frame);

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Frame {
    /// No call: the question is about what the body states.
    #[default]
    None,
    /// Passed by a call, on the way to its callee.
    Passed(ArgTypes),
    /// Bound to the callee the call reached.
    Bound(ArgTypes, CallableAt),
}

/// What the calls of a sub pass it, joined: the frame a person's question
/// about its body is asked in (`docs/adr/callers-types.md`). Made by
/// `FileAnalysis::from_callers` alone, which hands no type on.
#[derive(Debug, Clone)]
pub struct EnteredBy {
    sub: crate::model::file_analysis::SymbolId,
    args: ArgTypes,
}

impl EnteredBy {
    /// The arguments as the sub they are passed to reads them.
    pub(super) fn frame(&self, bag: &WitnessBag) -> CallArgs {
        CallArgs(Frame::Bound(self.args.clone(), (self.sub, bag.id())))
    }

    /// `sub` entered with each of its first `places` arguments free
    /// (`solver::engine::free`), but for those it states itself: what a value
    /// in it names then is what it turns on.
    pub(super) fn left_free(sub: crate::model::file_analysis::SymbolId, places: usize, stated: &[InferredType]) -> Self {
        let free = (0..places).map(|n| stated.get(n).cloned().unwrap_or_else(|| super::solver::engine::free(1 + n as u32)));
        EnteredBy::new(sub, free.collect())
    }

    /// `args` passed to `sub`, by calls that agree on no count.
    pub fn new(sub: crate::model::file_analysis::SymbolId, args: Vec<InferredType>) -> Self {
        EnteredBy { sub, args: ArgTypes(args.into(), Untyped::NOTHING_SAID, std::sync::Arc::default(), None) }
    }
}

impl CallArgs {
    #[cfg(test)]
    pub fn passed(types: Vec<InferredType>, arity: ArgCount) -> Self {
        CallArgs::passed_args(PassedArgs::new(types), arity)
    }

    /// The arguments a call passes to its callee, as far as they are
    /// typed, each place as the call counted it (`PassedArgs`): `arity` is
    /// how many it passes, so a call whose arity is their number passed
    /// exactly these, and one of more passes values nothing types beside
    /// them. Private, so that only a question about a callable already looked
    /// up holds any (`ReducerQuery::calling`).
    fn passed_args(args: PassedArgs, arity: ArgCount) -> Self {
        let untyped = Untyped::beside(&args, arity);
        let args = args.stored();
        CallArgs(Frame::Passed(ArgTypes(args.values.into(), untyped, args.passed_as.into(), args.round)))
    }

    /// The same call's, with `args` standing for the values it passes.
    pub(super) fn standing_for(&self, args: PassedArgs, arity: ArgCount) -> Self {
        CallArgs::passed_args(args, arity)
    }

    /// The key of the arguments a call would pass (`types_key`).
    pub(super) fn key_of(args: &PassedArgs, arity: ArgCount, on_receiver: bool) -> Option<ArgTypes> {
        CallArgs::passed_args(args.clone(), arity).types_key(on_receiver)
    }

    /// The values passed, each place as the call counted it.
    pub(super) fn passed_values(&self) -> PassedArgs {
        PassedArgs { values: self.types().map_or_else(Vec::new, |t| t.0.to_vec()), passed_as: self.passed_as().to_vec(), round: self.round() }
    }

    /// What a call passes, and whether that is all of it; `None` where no
    /// call asks. One that passes nothing (`$o->m`) is a call too: its
    /// callee's body is walked for that, and for no other arguments.
    pub(super) fn of_a_call(&self) -> Option<(PassedArgs, bool)> {
        self.types().filter(|t| !t.states_nothing()).map(|_| (self.passed_values(), self.whole()))
    }

    /// How each value is passed (`PassedArgs::passed_as`).
    pub(super) fn passed_as(&self) -> &[PassedAs] {
        self.types().map_or(&[], |t| &t.2)
    }

    /// The values passed by place, in order.
    pub(super) fn by_place(&self) -> &[InferredType] {
        &self[..places_of(self, self.passed_as())]
    }

    /// The values passed by name, each with it.
    fn by_name(&self) -> impl Iterator<Item = (&str, &InferredType)> {
        self.passed_as().iter().zip(self.iter()).filter_map(|(p, t)| match p {
            PassedAs::Name(name) => Some((name.as_str(), t)),
            PassedAs::Place(_) | PassedAs::Object => None,
        })
    }

    /// What these arguments give a parameter that takes many of them
    /// (`ReducerQuery::given`).
    fn given_many(&self, takes: &super::Takes) -> Given {
        use crate::model::file_analysis::{Held, KeyRest, ListForm, Seq, SharedKeys};
        use super::Takes;
        let places = self.by_place();
        match takes {
            Takes::One { .. } => unreachable!("one value is read as one"),
            Takes::Places { from, beside } => {
                if beside.as_ref().is_some_and(|taken| self.by_name().any(|(k, _)| !taken.iter().any(|t| t == k))) {
                    return Given::Untold;
                }
                let slots = places.iter().skip(*from as usize).cloned().map(Held::new).collect();
                let rest = if self.whole() { Vec::new() } else { vec![Held::new(InferredType::Unknown)] };
                Given::Value(Seq::new(slots, rest, ListForm::Ref).into_value())
            }
            Takes::Names { but } => {
                let keys = self.by_name().filter(|(k, _)| !but.iter().any(|b| b == k)).map(|(k, t)| (k.to_string(), Some(Held::new(t.clone())))).collect();
                let open = || KeyRest { key: Held::new(InferredType::Unknown), value: Held::new(InferredType::Unknown) };
                Given::Value(InferredType::HashWithKeys { keys: SharedKeys::new(keys), rest: (!self.whole()).then(open), form: ListForm::Ref })
            }
        }
    }

    /// These arguments, each value as `f` reads it, in the same frame.
    pub(super) fn map_types(&self, mut f: impl FnMut(&InferredType) -> InferredType) -> CallArgs {
        let map = |t: &ArgTypes, f: &mut dyn FnMut(&InferredType) -> InferredType| ArgTypes(t.0.iter().map(f).collect(), t.1, t.2.clone(), t.3);
        CallArgs(match &self.0 {
            Frame::None => Frame::None,
            Frame::Passed(t) => Frame::Passed(map(t, &mut f)),
            Frame::Bound(t, at) => Frame::Bound(map(t, &mut f), *at),
        })
    }

    /// These, passed to any object of the class.
    pub(super) fn on_any(&self) -> CallArgs {
        if self.passed_as().last() != Some(&PassedAs::Object) {
            return self.clone();
        }
        let any = |t: &ArgTypes| {
            let args = PassedArgs { values: t.0.to_vec(), passed_as: t.2.to_vec(), round: t.3 }.on_any();
            ArgTypes(args.values.into(), t.1, args.passed_as.into(), t.3)
        };
        CallArgs(match &self.0 {
            Frame::None => Frame::None,
            Frame::Passed(t) => Frame::Passed(any(t)),
            Frame::Bound(t, at) => Frame::Bound(any(t), *at),
        })
    }

    /// These arguments with each unknown call as one value; `None` where
    /// none is.
    fn counted_as_written(&self) -> Option<CallArgs> {
        let counted = |t: &ArgTypes| {
            t.2.contains(&PassedAs::Place(EntryGives::Call)).then(|| {
                let one = |p: &PassedAs| if *p == PassedAs::Place(EntryGives::Call) { PassedAs::ONE } else { p.clone() };
                ArgTypes(t.0.clone(), t.1, t.2.iter().map(one).collect(), t.3)
            })
        };
        Some(CallArgs(match &self.0 {
            Frame::None => return None,
            Frame::Passed(t) => Frame::Passed(counted(t)?),
            Frame::Bound(t, at) => Frame::Bound(counted(t)?, *at),
        }))
    }

    /// `PassedArgs::round`.
    pub(super) fn round(&self) -> Option<u32> {
        self.types().and_then(ArgTypes::round)
    }

    /// Are these every value the call passed (`ArgTypes`)?
    pub(super) fn whole(&self) -> bool {
        self.types().is_some_and(|t| t.1 == Untyped::default())
    }

    /// What the call passes past these, everything where none did.
    pub(super) fn untyped(&self) -> Untyped {
        self.types().map_or(Untyped::NOTHING_SAID, |t| t.1)
    }

    /// The frame the chase carries into the callable `sid` of `bag`; `None`
    /// when it carries this one unchanged. Arguments still on their way bind
    /// here when the call passed anything (a receiver counts); arguments
    /// already bound to another callable do not follow the chase in.
    pub(super) fn entering(
        &self,
        bag: &WitnessBag,
        sid: crate::model::file_analysis::SymbolId,
        has_receiver: bool,
    ) -> Option<CallArgs> {
        let at = (sid, bag.id());
        match &self.0 {
            Frame::None => None,
            Frame::Passed(types) if types.states_nothing() && !has_receiver => Some(CallArgs::default()),
            Frame::Passed(types) => Some(CallArgs(Frame::Bound(types.clone(), at))),
            Frame::Bound(_, bound) if *bound == at => None,
            Frame::Bound(..) => Some(CallArgs::default()),
        }
    }

    /// These, passed on to a callable that stands in for the one they
    /// entered: it binds them as it is entered itself.
    pub(super) fn passed_on(self) -> CallArgs {
        match self.0 {
            Frame::Bound(types, _) => CallArgs(Frame::Passed(types)),
            frame => CallArgs(frame),
        }
    }

    /// Were these passed to the callable `sid` of `bag`?
    pub(super) fn binds(&self, bag: &WitnessBag, sid: crate::model::file_analysis::SymbolId) -> bool {
        matches!(&self.0, Frame::Bound(_, at) if *at == (sid, bag.id()))
    }

    /// The callable of `bag` these were passed to.
    pub(super) fn bound_in(&self, bag: &WitnessBag) -> Option<crate::model::file_analysis::SymbolId> {
        match &self.0 {
            Frame::Bound(_, (sid, of)) if *of == bag.id() => Some(*sid),
            _ => None,
        }
    }

    fn types(&self) -> Option<&ArgTypes> {
        match &self.0 {
            Frame::None => None,
            Frame::Passed(t) | Frame::Bound(t, _) => Some(t),
        }
    }

    /// The memo key: `None` where no frame stands. A call that passed
    /// nothing stands as one only beside a receiver (`entering`), so a
    /// question about what the body states never answers such a call.
    pub(super) fn key(&self, has_receiver: bool) -> Option<CallArgsKey> {
        let bound = match &self.0 {
            Frame::Bound(_, at) => Some(*at),
            _ => None,
        };
        let types = self.types_key(has_receiver)?;
        Some(CallArgsKey { types, bound })
    }

    /// The memo key of a question asked of another file: the types alone.
    /// That file's callables bind them as the chase enters them, and no
    /// window there answers a binding made here.
    pub(super) fn types_key(&self, has_receiver: bool) -> Option<ArgTypes> {
        match &self.0 {
            Frame::None => None,
            Frame::Passed(t) if t.states_nothing() && !has_receiver => None,
            Frame::Passed(t) | Frame::Bound(t, _) => Some(t.clone()),
        }
    }
}

/// What a call gives a parameter (`CallArgs::given`).
pub(super) enum Given {
    Value(InferredType),
    /// The call passes nothing there: the parameter holds its default.
    Nothing,
    /// The call may pass something there; what is not known.
    Untold,
}

impl CallArgsKey {
    /// This with every value outside `read` blanked: what a reader of those
    /// binders saw of it.
    pub(super) fn seen_by(&self, read: Binders) -> CallArgsKey {
        if read.contains(Binders::ARGS) {
            return self.clone();
        }
        let t = &self.types;
        CallArgsKey { types: ArgTypes(seen(&t.0, read).collect(), t.1, t.2.clone(), t.3), bound: self.bound }
    }

    /// The values it and `other`, which passes as many in the same way,
    /// differ in; every argument binder where it does not.
    pub(super) fn apart(&self, other: &CallArgsKey) -> Binders {
        if self.seen_by(Binders::ARG_SHAPE) != other.seen_by(Binders::ARG_SHAPE) {
            return Binders::ARGS;
        }
        let differ = self.types.0.iter().zip(other.types.0.iter()).enumerate().filter(|(_, (a, b))| a != b);
        differ.fold(Binders::NONE, |set, (i, _)| set.union(Binders::arg(i).without(Binders::ARG_SHAPE)))
    }
}

/// The values a call passes as a reader of `read` saw them: one it did not
/// read is anything, but for one that never completes, which ends the list it
/// is in (`InferredType::listed`).
pub(super) fn seen(values: &[InferredType], read: Binders) -> impl Iterator<Item = InferredType> + '_ {
    values.iter().enumerate().map(move |(i, t)| if t.is_never() || read.contains(Binders::arg(i)) { t.clone() } else { InferredType::Unknown })
}

impl KeyedBinders<'_> {
    /// The arguments' memo key (`CallArgs::key`).
    pub(super) fn args_key(&self) -> Option<CallArgsKey> {
        self.args.key(self.receiver.is_some())
    }

    /// The arguments' key for a question asked of another file
    /// (`CallArgs::types_key`).
    pub(super) fn args_types_key(&self) -> Option<ArgTypes> {
        self.args.types_key(self.receiver.is_some())
    }
}

impl std::ops::Deref for CallArgs {
    type Target = [InferredType];
    fn deref(&self) -> &[InferredType] {
        self.types().map_or(&[], |t| &t.0)
    }
}

/// Where a temporal read asks: every fact made at or before `at`, except
/// those made inside `skips` — the statement the read is evaluated before
/// though it follows it in the source (`WitnessPayload::EvaluatedBefore`,
/// `docs/adr/flow-narrowing.md` §Evaluation order). A read the builder
/// recorded carries its own (`Ref::read_point`); a bare position is
/// `ReadPoint::position`, said out loud.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReadPoint {
    pub at: Point,
    pub skips: Option<Span>,
}

impl ReadPoint {
    /// A position no recorded read stands at — a cursor, a scope's end, a
    /// declaration — which every fact made at or before it reaches.
    pub fn position(at: Point) -> Self {
        ReadPoint { at, skips: None }
    }

    /// Does a fact made at `site` reach this read?
    pub fn reaches(&self, site: Point) -> bool {
        site <= self.at && !self.skips_site(site)
    }

    /// Is `site` made by the statement this read is evaluated before: inside
    /// it, or just past it, where the joins of a construct ending it land?
    pub fn skips_site(&self, site: Point) -> bool {
        self.skips.is_some_and(|s| s.start <= site && site <= crate::model::file_analysis::control::past(s))
    }
}

/// File-scope context the registry needs to chase edges correctly.
/// Carries the scope tree and per-package framework so materialization
/// can run `query_variable_type` for `Variable` targets — the only edge
/// target whose resolution needs more than the bag itself.
///
/// `index` lets materialization recurse into cached modules' bags
/// when a `Member{package,...}` names a class in another file.
/// `package_parents` is the per-class inheritance graph (Perl DFS-MRO);
/// the registry walks it for `Member{C, m}` queries the local bag
/// can't answer, chasing `Member{P, m}` per parent. Both are
/// `None`/empty for in-file callers.
pub struct BagContext<'a> {
    /// The bag's file, where its analysis knows it
    /// (`FileAnalysis::origin`): what a recursion closed here names its
    /// declarations in.
    pub file: Option<&'a std::path::Path>,
    /// The file whose question this is: `file`, or the one a stored row was
    /// solved from. The programs it runs in say which other files it is sure
    /// to run with (`CrossFileLookup::always_runs_one_of`).
    pub asked_in: Option<&'a std::path::Path>,
    pub scopes: &'a crate::model::file_analysis::Nested<Scope>,
    /// The bag's file's symbols: a variable place's binding names its
    /// declaration. Empty for a copy whose symbols were evicted.
    pub symbols: &'a crate::model::file_analysis::SymbolTable,
    /// The bag's file's templates and spellings: where a member access on
    /// an instance looks (`ClassTable`).
    pub pack: &'a crate::model::file_analysis::PackFacts,
    /// The bag's file's `use` lines: what a bare call written in it names, and
    /// the import a class runs before the method it inherits.
    pub imports: &'a crate::model::file_analysis::ImportTable,
    /// The index, reachable only through a handle that records each
    /// question as an exit (`IndexReads`).
    pub index: super::IndexReads<'a>,
    pub package_parents: &'a dyn crate::model::file_analysis::LocalParents,
    /// The rails plugins declare, so the `Member` inheritance walk reaches
    /// them via `parents_of`, matching the FA-side ancestor walks. Empty for
    /// in-file callers that carry none.
    pub rails: &'a [crate::model::file_analysis::Rail],
    /// The classes whose objects are containers: of one, an answer keeps the
    /// slot that says what is in it.
    pub containers: &'a [crate::model::file_analysis::Container],
    /// The plugins' code the bag's facts are written as
    /// (`WitnessPayload::Code`).
    pub plugin_code: &'a crate::model::file_analysis::PluginCode,
    /// For code that stands in another file: that file, which answers what
    /// is asked of a class or its members.
    pub stands_in: Option<(&'a super::WitnessBag, &'a BagContext<'a>)>,
    /// The file whose stored rows are read in place of a bag: its `main` is
    /// the one they speak of, which an index asked for no file in particular
    /// can't say. `None` for a bag of witnesses.
    pub row_of: Option<&'a std::sync::Arc<crate::model::file_analysis::CachedModule>>,
    /// Which equations the bag holds: what a stored row of the file is held
    /// against. `None` for a bag that was never sealed.
    pub equations: Option<Equations>,
    /// The bag's language's subsumption rules (`conventions::lattice_for`): which
    /// cross-family types its joins fold into one another.
    pub lattice: &'a crate::model::file_analysis::LatticeRules,
    /// The bag's language's member namespaces (`conventions::member_spaces_for`):
    /// where a slot no declaration names lives.
    pub member_spaces: &'a crate::model::file_analysis::MemberSpaces,
    /// The bag's language's iteration protocol (`LanguageConventions::iteration`):
    /// what a loop over a class value binds.
    pub iteration: &'a crate::model::conventions::IterationProtocol,
    /// What the bag's language keeps in a variable of its own
    /// (`LanguageConventions::variable_holds`).
    pub variable_holds: fn(&str) -> Option<crate::model::builtins::Holds>,
}

impl BagContext<'_> {
    /// The file whose program `package` is the `main` of, where what is read
    /// is a stored row of it.
    pub(super) fn whose(&self, package: &str) -> Option<&std::sync::Arc<crate::model::file_analysis::CachedModule>> {
        self.row_of.filter(|_| Some(package) == self.pack.names.root_package.as_deref())
    }

    /// The package that declares what `package` calls `name`, and the name it
    /// has there: brought by a `use` in this file, else declared or brought by
    /// another file of the package. `None` when nothing says.
    pub(crate) fn declarer_of(&self, package: &str, name: &str) -> Option<(String, String)> {
        use crate::model::file_analysis::{declaring_package, ImportScope};
        let idx = self.index.lookup()?;
        let own = self.imports.in_scope(ImportScope::in_package(package)).rev().find_map(|import| import.shared(name, idx));
        let from = own.or_else(|| {
            // A script's `main` is its own program's, which an index asked
            // for no file in particular can't tell apart.
            let whose = self.whose(package);
            let declared = match whose {
                Some(file) => crate::model::file_analysis::Declarers::program_declares(idx, file, package, name),
                None => package != crate::model::conventions::PERL_ROOT_PACKAGE && !idx.declaring_files(package, name).is_empty(),
            };
            if declared {
                return Some(crate::model::file_analysis::SharedImport { module: package.to_string(), remote: name.to_string(), keyword: false });
            }
            match whose {
                Some(file) => idx.program_of(&file.analysis, &file.path)?.imported_elsewhere(package, name, idx),
                None => idx.imported_elsewhere(package, name),
            }
        })?;
        let owner = declaring_package(idx, &from.module, &from.remote).unwrap_or(from.module);
        Some((owner, from.remote))
    }
}

/// The equations of a sealed bag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Equations {
    /// `FileAnalysis::equations_stamp` as the bag was sealed.
    pub stamp: u64,
    /// Whether enrichment has added to the bag since.
    pub added_to: bool,
}

impl<'a> BagContext<'a> {
    /// The same context, reaching the index through `index`.
    pub fn reading<'b>(&self, index: super::IndexReads<'b>) -> BagContext<'b>
    where
        'a: 'b,
    {
        let BagContext { file, asked_in, scopes, symbols, index: _, package_parents, rails, containers, plugin_code, stands_in, row_of, equations, lattice, member_spaces, iteration, variable_holds, pack, imports } = *self;
        BagContext { file, asked_in, scopes, symbols, index, package_parents, rails, containers, plugin_code, stands_in, row_of, equations, lattice, member_spaces, iteration, variable_holds, pack, imports }
    }
}

/// A deferred question is decided by the same isa graph and index a join
/// reads, so a read through the index records what decided it.
impl crate::model::file_analysis::DecideFacts for BagContext<'_> {
    fn parents(&self) -> &dyn crate::model::file_analysis::LocalParents {
        self.package_parents
    }
    fn index(&self) -> Option<&dyn crate::model::file_analysis::CrossFileLookup> {
        self.index.lookup()
    }
    fn declares_here(&self, class: &str, name: &str) -> bool {
        self.symbols.callables_in(name, Some(class)).next().is_some()
    }
}

/// A bag's context is the order its joins read: its isa graph (local
/// parents plus the cross-file graph) and its language's rules. Read in
/// place, so a join asks it without building anything.
impl crate::model::file_analysis::TypeOrder for BagContext<'_> {
    fn ancestry(&self, class: &str) -> crate::model::file_analysis::Ancestry {
        crate::model::file_analysis::ancestry(class, self.package_parents, self.index.lookup())
    }

    fn holds(&self, rule: crate::model::file_analysis::Subsumption) -> bool {
        self.lattice.holds(rule)
    }

    fn ancestry_closed(&self, class: &str) -> bool {
        let declared = |c: &str| crate::model::file_analysis::class_declared(c, self.symbols, self.index.lookup());
        crate::model::file_analysis::ancestry_closed(class, self.package_parents, self.index.lookup(), &declared)
    }
}

/// The class order a query's joins read: its context's, else none.
/// The namespaces of the querying bag's language; a context-free query
/// keeps the default a language that declares none has.
pub(crate) fn member_spaces<'q>(q: &'q ReducerQuery) -> &'q crate::model::file_analysis::MemberSpaces {
    static DEFAULT: crate::model::file_analysis::MemberSpaces = crate::model::file_analysis::MemberSpaces::PER_FAMILY;
    match q.context {
        Some(ctx) => ctx.member_spaces,
        None => &DEFAULT,
    }
}

pub(crate) fn class_order<'q>(q: &'q ReducerQuery) -> &'q dyn crate::model::file_analysis::TypeOrder {
    match q.context {
        Some(ctx) => ctx,
        None => &crate::model::file_analysis::Unordered,
    }
}

/// A reducer's answer.
///
/// **Adding a variant here is not additive** — so every `match` on it names
/// its variants explicitly, no `_` catch-all, the way
/// `FileAnalysis::surface_feed` destructures with no `..`. A new variant is
/// then a compile error at each site that must decide what it means, instead
/// of compiling everywhere and silently answering `None` — which is how type
/// inference would go dark with nothing to say so. Keep it that way: a
/// catch-all re-introduced here buys one line and costs the enforcement.
///
/// `if let ReducedValue::Type(t) = …` is the same hole wearing a different
/// hat — it falls through silently and no exhaustiveness check reaches it —
/// so those sites are spelled as matches too, even where the extra arm is
/// empty. The payoff is that a variant carrying richer payload (the resolved
/// owner alongside the type — see `docs/adr/skipping-cross-file-work.md`)
/// arrives as a list of compile errors naming every site that must decide.
#[derive(Debug, Clone, PartialEq)]
pub enum ReducedValue {
    Type(InferredType),
    None,
    /// How something ends: the answer of an attachment that
    /// `asks_effects`, never of one that holds a value. A type reader
    /// treats it as no type.
    Effects(super::types::Ends),
}

impl ReducedValue {
    /// The type it is, for a reader with nothing to say of any other answer.
    pub(crate) fn as_type(&self) -> Option<&InferredType> {
        match self {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::None | ReducedValue::Effects(_) => None,
        }
    }
}

pub trait WitnessReducer: Send + Sync {
    #[cfg_attr(not(test), expect(dead_code, reason = "names the reducer in a debugger"))]
    fn name(&self) -> &str;

    fn claims(&self, w: &Witness) -> bool;

    fn reduce(&self, ws: &[&Witness], q: &ReducerQuery) -> ReducedValue;
}

// ---- Built-in: framework-aware type-fold reducer ----

/// Folds a value's writes and class assertions into a type:
///
/// 1. `ClassName(Foo)` dominates.
/// 2. `FirstParam { package }` (an invocant) is the object it names.
/// 3. Otherwise the latest write live at the read.
///
/// What a use says of the value (a deref, a scalar context) is no witness
/// here: the read meets it after the fold (`registry::meet_uses`).
pub struct FrameworkAwareTypeFold;

/// The class-identity axis of `FrameworkAwareTypeFold`: the standing
/// `ClassName`, its source priority, and WHERE it was
/// made. Identity dominates rep, so this axis answers ahead of the plain
/// axis — which is why it has to be retired explicitly: a plain-type write
/// Retirement is the reset cutoff's job (`my $x = Foo->new; $x = 'str'`
/// reads `String` because the rebind's marker kills the assertion before
/// it), never a comparison of the newcomer against the class: a deref's
/// bare `HashRef` and an assignment's are the same value, and only the
/// marker tells a write from an observation.
#[derive(Default)]
struct ClassIdentity {
    object: Option<crate::model::file_analysis::ObjectOf>,
    priority: u8,
}

impl ClassIdentity {
    fn assert(&mut self, object: &crate::model::file_analysis::ObjectOf, priority: u8) {
        if priority >= self.priority {
            self.object = Some(object.clone());
            self.priority = priority;
        }
    }
}

/// Which of a variable's witnesses are live at a query point: none past the
/// point, none behind the latest write at or before it. The fold owns this
/// rule; the registry's chase asks it (`is_dead`) so it never chases an
/// edge the fold would discard — a write chain (`$x = $x->next` × N) would
/// otherwise re-chase every earlier write from every point.
///
/// TODO(def-use): this is reaching-definitions computed at query time. The
/// builder should mint reaching writes as facts in the flow lane, and the
/// chase follow those instead of asking a reducer —
/// `docs/adr/flow-narrowing.md` §Reaching writes.
pub(crate) struct LiveWindow {
    point: Option<ReadPoint>,
    reset_at: Option<Point>,
    /// The guards' regions a later guard read its subject in
    /// ([`Self::is_dead`]).
    outdone: Vec<crate::model::file_analysis::Span>,
}

impl LiveWindow {
    /// Point-narrowing is variable-lifetime semantics; every other
    /// attachment folds all its witnesses.
    pub(crate) fn at(ws: &[&Witness], q: &ReducerQuery) -> Self {
        let point = q.point();
        let in_window = |w: &&&Witness| point.is_none_or(|p| p.reaches(w.span.start));
        let reset_at = ws
            .iter()
            .filter(in_window)
            .filter(|w| matches!(w.payload, WitnessPayload::Reset))
            .map(|w| w.span.start)
            .max();
        let holds = |w: &&&Witness| point.is_some_and(|p| p.reaches(w.span.start) && super::reaches(w, p.at));
        let mut outdone: Vec<_> = ws.iter().filter(|w| matches!(w.payload, WitnessPayload::Proof(_))).filter(holds).map(|w| w.span).collect();
        let restated = (outdone.len() > 1).then(|| {
            let narrows: std::collections::HashSet<_> =
                ws.iter().filter(|w| matches!(w.payload, WitnessPayload::Proof(Proves::Narrows))).filter(holds).map(|w| w.span).collect();
            ws.iter().filter(|w| narrows.contains(&w.span)).filter_map(|w| w.restates_from()).max()
        });
        outdone.retain(|s| restated.flatten().is_some_and(|from| s.start <= from));
        LiveWindow { point, reset_at, outdone }
    }

    fn in_window(&self, w: &Witness) -> bool {
        self.point.is_none_or(|p| p.reaches(w.span.start))
    }

    pub(crate) fn admits(&self, w: &Witness) -> bool {
        self.in_window(w) && self.reset_at.is_none_or(|r| w.span.start >= r)
    }

    /// A witness the fold will discard, so the chase may skip it: what a
    /// guard proves over a region another guard read the subject in, and
    /// answers all it read (`Witness::restates_from`); or a dead
    /// `Edge`. Only edges: the fold's "bound before" still reads the other
    /// witnesses.
    /// A reset only retires edges when an earlier marker already answers
    /// "was anything bound before it" — a first write resets nothing, and
    /// deciding that would need the very edges being skipped.
    pub(crate) fn is_dead(&self, ws: &[&Witness], w: &Witness) -> bool {
        if self.outdone.contains(&w.span) {
            return true;
        }
        if !matches!(w.payload, WitnessPayload::Edge(_)) {
            return false;
        }
        if !self.in_window(w) {
            return true;
        }
        self.reset_at.is_some_and(|r| {
            w.span.start < r
                && ws
                    .iter()
                    .any(|m| m.span.start < r && matches!(m.payload, WitnessPayload::Reset))
        })
    }
}

/// What the witnesses of one region say of its value.
struct Region<'a> {
    over: Span,
    says: Vec<&'a InferredType>,
    /// Whether a guard stated a type over it, rather than a write or a test
    /// that only narrowed the value it read.
    stated: bool,
}

impl Region<'_> {
    /// The region's value. Guards that hold over one region all hold
    /// (`$x->isa('A') && $x->isa('B')`), so what they say is true together;
    /// where they say nothing together, and for writes that tie (a member's
    /// class-wide ones), the value is one or another.
    fn value(&self, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<InferredType> {
        let (first, rest) = self.says.split_first()?;
        let together = self
            .stated
            .then(|| rest.iter().try_fold((*first).clone(), |t, next| t.both(next, order)))
            .flatten();
        together.or_else(|| crate::model::file_analysis::join_all(&self.says.iter().map(|t| (*t).clone()).collect::<Vec<_>>(), order))
    }
}

impl WitnessReducer for FrameworkAwareTypeFold {
    fn name(&self) -> &str {
        "framework_aware_type_fold"
    }

    fn claims(&self, w: &Witness) -> bool {
        matches!(
            w.attachment,
            WitnessAttachment::Variable { .. } | WitnessAttachment::Place(_) | WitnessAttachment::Expression(_)
        ) && matches!(
            w.payload,
            WitnessPayload::InferredType(_) | WitnessPayload::Reset | WitnessPayload::Bound { .. } | WitnessPayload::Proof(_)
        )
    }

    fn reduce(&self, ws: &[&Witness], q: &ReducerQuery) -> ReducedValue {
        // Point-narrowing is variable-lifetime semantics: at the query point,
        // which assignment of `$x` is live. It only makes sense for `Variable`
        // attachments. This reducer also claims `Expression` (a method call's
        // resolved return type) — those carry one witness spanning the call,
        // and filtering them by a point inherited from a chasing variable's
        // scope wrongly discards them (`my $g = X->new->m` chased at `$g`'s
        // scope-end, where the call span doesn't contain it). So only narrow
        // for variables; expressions fold every witness.
        let window = LiveWindow::at(ws, q);
        let narrow_point = window.point.map(|p| p.at);
        // Narrowing: with a `point`, pick the narrowest-span
        // InferredType witness containing it (already post-narrowing).
        // Falls through to the full fold otherwise.
        if let Some(point) = narrow_point {
            // A region holds its value until something later says otherwise:
            // a write's reset or a fact stated at a point after the region
            // opened (a key write extending the shape the region holds).
            let latest_point_fact = ws
                .iter()
                .filter(|w| span_is_zero(&w.span) && window.admits(w))
                .filter(|w| matches!(w.payload, WitnessPayload::InferredType(_)))
                .map(|w| w.span.start)
                .max();
            let mut regions: Vec<Region> = Vec::new();
            for w in ws {
                let live = || {
                    span_contains(&w.span, point)
                        && !span_is_zero(&w.span)
                        && window.admits(w)
                        && latest_point_fact.is_none_or(|p| p <= w.span.start)
                };
                let (says, stated) = match &w.payload {
                    WitnessPayload::InferredType(t) => (Some(t.handed_on()), false),
                    WitnessPayload::Proof(p) => (None, *p == Proves::States),
                    _ => continue,
                };
                if !live() {
                    continue;
                }
                let region = match regions.iter_mut().find(|r| r.over == w.span) {
                    Some(region) => region,
                    None => {
                        regions.push(Region { over: w.span, says: Vec::new(), stated: false });
                        regions.last_mut().expect("just pushed")
                    }
                };
                region.says.extend(says);
                region.stated |= stated;
            }
            regions.retain(|r| !r.says.is_empty());
            regions.sort_by_key(|r| crate::model::file_analysis::inner_first(&r.over));
            // The narrowest region wins, and what the guards around it stated
            // holds there too. One that narrowed the value it read already
            // read it under them.
            if let Some((inner, around)) = regions.split_first() {
                let order = class_order(q);
                if let Some(t) = inner.value(order) {
                    let stated = around.iter().filter(|r| inner.stated && r.stated).filter_map(|r| r.value(order));
                    return ReducedValue::Type(stated.fold(t, |t, outer| t.both(&outer, order).unwrap_or(t)));
                }
            }
        }

        // Class assertions break ties on source priority first, then
        // iteration order — a `Plugin`-sourced assertion (the helper-`$c`
        // override) dominates a `Builder` one (`my $c = shift` typed as the
        // enclosing class). Same axis as `PluginOverrideReducer` on Symbols.
        let mut class_assertion = ClassIdentity::default();
        let mut first_param_class: Option<String> = None;
        // A branded object is its class identity plus marks, so it
        // dominates a bare `ClassName` of the same class (the walk's own
        // typing of the assignment) instead of losing its marks to it.
        let mut branded: Option<InferredType> = None;
        // An object known with what it holds says its class, and more.
        let mut known: Option<InferredType> = None;
        let mut plain_type: Option<InferredType> = None;
        let mut plain_type_at: Option<Point> = None;
        // How strongly what the class axis holds, and what the plain one
        // does, was said.
        let (mut class_said, mut plain_said) = (0, 0);

        // A write (`WitnessPayload::Reset`, zero-width at the write's site —
        // a declaration or a plain assignment) is a temporal RESET: at the
        // query point every belief strictly before the latest one is dead —
        // the class axis included, which otherwise wins in any order, so
        // `$r = Foo->new; $r = {}` reads the hash. Facts anchored at the
        // site survive; what lands after accrues. A first write in a scope
        // resets nothing and is not a value.
        // "Bound before" counts an earlier WRITE as a binding whatever it
        // produced: a write whose RHS nothing typed leaves only its own
        // marker behind, and the next write still replaces something.
        let bound_before = |site: Point| {
            ws.iter().filter(|w| window.in_window(w)).any(|w| {
                w.span.start < site
                    && (w.payload.binds_value() || matches!(w.payload, WitnessPayload::Reset))
            })
        };
        for w in ws {
            // Temporal ordering: only consider witnesses emitted at or
            // before the query point — a later reassignment shouldn't
            // influence a lookup at an earlier line.
            if !window.admits(w) {
                continue;
            }
            // Skip region witnesses that don't contain the query point —
            // a narrowing or a use's observation for a different slice of
            // the variable's lifetime (past the arm it was made in).
            if let (Some(point), WitnessPayload::InferredType(_)) = (narrow_point, &w.payload)
            {
                if !span_is_zero(&w.span) && !span_contains(&w.span, point) {
                    continue;
                }
            }
            let prio = w.source.priority();
            match &w.payload {
                WitnessPayload::InferredType(t) => match t.read() {
                    Said::Known(InferredType::ClassName(name)) => {
                        class_assertion.assert(name, prio);
                    }
                    Said::Known(InferredType::FirstParam { package }) => {
                        first_param_class = Some(package.clone());
                        class_said = class_said.max(prio);
                    }
                    Said::Known(b @ InferredType::Branded { base, .. }) if base.class_name().is_some() => {
                        branded = Some(b.clone())
                    }
                    Said::Known(t @ InferredType::Object { on, .. }) if on.class_name().is_some() => {
                        match &**on {
                            InferredType::ClassName(name) => class_assertion.assert(name, prio),
                            on => first_param_class = on.class_name().map(str::to_string),
                        }
                        known = Some(t.clone());
                    }
                    // The latest value stands: what a use shows of a value is
                    // no value (`registry::meet_uses`), and a declared type
                    // bounds what this fold answers
                    // (`ReducerRegistry::cap_by_bound`). What a stronger
                    // source says stands until something later is said, as on
                    // the class axis: the `@_` a parameter is read off knows
                    // less than the framework that passes it.
                    Said::Known(_) | Said::Waits(_) if prio < plain_said && plain_type_at.is_some_and(|at| w.span.start <= at) => {}
                    Said::Known(other) | Said::Waits(other) => {
                        plain_type = Some(other.clone());
                        plain_type_at = Some(w.span.start);
                        plain_said = prio;
                    }
                },
                // A reset's `Unknown` has supremacy over its PAST only: it
                // never displaces a typed value at or after its own site (the
                // write's RHS, or a later write), and a write that retired
                // nothing is not a value at all.
                WitnessPayload::Reset => {
                    let stands = plain_type_at.is_some_and(|at| at >= w.span.start);
                    if !stands && bound_before(w.span.start) {
                        plain_type = Some(InferredType::Unknown);
                        plain_type_at = Some(w.span.start);
                    }
                }
                _ => {}
            }
        }
        // What a plugin says is passed stands over the class the walk reads a
        // `my $c = shift` as, whatever it is: a class, one of several, or a
        // class in part.
        if plain_said > class_said.max(class_assertion.priority) {
            if let Some(t) = plain_type.as_ref().filter(|t| t.is_known()) {
                return ReducedValue::Type(t.clone());
            }
        }
        if let Some(b) = branded {
            if class_assertion.object.as_ref().is_none_or(|c| b.class_name() == Some(&c.class)) {
                return ReducedValue::Type(b);
            }
        }
        let class = class_assertion.object.as_ref().map(|c| &c.class).or(first_param_class.as_ref());
        let known = known.filter(|t| t.class_name() == class.map(|c| c.as_str()));
        // The class axis wins over rep, consistent or not: the user's intent
        // is object-typed use, and a rep mismatch is a separate diagnostic.
        // An undef written or declared beside it is no rep but absence: the
        // place holds the class or nothing.
        if let Some(object) = class_assertion.object {
            let class = known.unwrap_or(InferredType::ClassName(object));
            return ReducedValue::Type(match plain_type {
                Some(t) if t.is_undef() => InferredType::Optional(Box::new(class)),
                Some(InferredType::Optional(inner)) if *inner == class => InferredType::Optional(inner),
                _ => class,
            });
        }
        // The sub's own invocant came in bound to its call's receiver
        // (`WitnessPayload::OverInvocant`), or stays the object some caller
        // will supply: naming the class here would state the method's class
        // as if every caller passed exactly it. Any other invocant is a value
        // of some other call's, so neither is bound here.
        if let Some(package) = first_param_class {
            let invocant = known.unwrap_or(InferredType::FirstParam { package });
            // As on the class axis: an undef beside it is absence, not a rep.
            return ReducedValue::Type(match plain_type {
                Some(t) if t.is_undef() || t.optional_inner().is_some_and(InferredType::names_invocant) => {
                    InferredType::Optional(Box::new(invocant))
                }
                _ => invocant,
            });
        }

        // Explicit assignments dominate rep observations — `my $x = []`
        // overrides an earlier `$x->{k}` inference because reassignment
        // breaks the binding. Latest by iteration order (source order).
        if let Some(t) = plain_type {
            return ReducedValue::Type(t);
        }

        // A write that retired something and was never displaced is the
        // answer; a first write (a declaration nothing typed) is absence.
        if window.reset_at.is_some_and(bound_before) {
            return ReducedValue::Type(InferredType::Unknown);
        }
        ReducedValue::None
    }
}

fn span_contains(span: &Span, point: tree_sitter::Point) -> bool {
    span.start <= point && point <= span.end
}

fn span_is_zero(span: &Span) -> bool {
    span.start == span.end
}

// ---- Branch-arm fold reducer (ternary `$c ? A : B`) ----

/// Folds a ternary's per-arm types on the `BranchArm(span)` attachment.
/// An arm nothing types comes as one (`FACT_UNTYPED_ARM`), so the arms seen
/// here are all of them. Claims by attachment shape — the ternary's
/// `Expr(span)` carries one `Edge(BranchArm(span))` so a query on the
/// expression materializes this fold's answer. Symbol-attached return
/// arms go through `SymbolReturnArmFold` instead.
pub struct BranchArmFold;

impl WitnessReducer for BranchArmFold {
    fn name(&self) -> &str {
        "branch_arm_fold"
    }

    fn claims(&self, w: &Witness) -> bool {
        if !matches!(w.attachment, WitnessAttachment::BranchArm(_)) {
            return false;
        }
        match &w.payload {
            WitnessPayload::InferredType(_) => true,
            WitnessPayload::Fact { family, .. } => {
                family == tags::FACT_UNDEF_ARM || family == tags::FACT_SHORT_CIRCUIT || family == tags::FACT_UNTYPED_ARM
            }
            _ => false,
        }
    }

    fn reduce(&self, ws: &[&Witness], _q: &ReducerQuery) -> ReducedValue {
        let mut typed: Vec<InferredType> = Vec::new();
        // `||` / `//` fallback (RHS) arms — the guaranteed floor, tagged with
        // a distinct source at emission so this fold can prefer them.
        let mut fallback: Vec<InferredType> = Vec::new();
        let mut undef_arms = 0usize;
        let mut untyped_arms = 0usize;
        // Whether this is a short-circuit, whether or not its arms typed.
        let mut short_circuit = false;
        for w in ws {
            let is_fallback =
                matches!(&w.source, WitnessSource::Builder(t) if t == "fallback_arm");
            match &w.payload {
                WitnessPayload::InferredType(t) if is_fallback => fallback.push(t.handed_on().clone()),
                WitnessPayload::InferredType(t) => typed.push(t.handed_on().clone()),
                WitnessPayload::Fact { family, .. } if family == tags::FACT_UNDEF_ARM => undef_arms += 1,
                // An arm nothing types is an arm: the registry leaves the
                // join open beside it (`X|…`).
                WitnessPayload::Fact { family, .. } if family == tags::FACT_UNTYPED_ARM => untyped_arms += 1,
                WitnessPayload::Fact { family, .. } if family == tags::FACT_SHORT_CIRCUIT => short_circuit = true,
                _ => {}
            }
        }
        if short_circuit {
            // `X || return`: a fallback that never comes back (`Never`)
            // assigns nothing when it runs, so the value is `X` minus its
            // false part — an `Optional` peels, and a plain `undef` never
            // gets past the exit.
            if !fallback.is_empty() && fallback.iter().all(InferredType::is_never) {
                return match typed.first().and_then(InferredType::without_undef) {
                    Some(t) => ReducedValue::Type(t),
                    None => ReducedValue::None,
                };
            }
            // Writing a fallback says the author expects it to run, so the
            // operator is a hint and both arms count, whatever the LHS's
            // truthiness: the value is `left ⊔ right`, the left minus its
            // undef half. A left nothing types is an arm nothing types: the
            // join stays open beside the floor (`$ENV{X} || 10` is
            // `Numeric|…`, `$opts // {}` is `{}|…`). An untyped RHS answers
            // nothing.
            // TODO(dead-fallback-lint): an LHS that can't be false (a
            // reference, an object without `bool` overloading) makes the
            // fallback dead; that belongs in a diagnostic, not in the type.
            let defined = typed.iter().filter_map(InferredType::without_undef);
            if fallback.is_empty() {
                return ReducedValue::None;
            }
            let unseen_left = typed.is_empty() && undef_arms == 0;
            let all: Vec<InferredType> = defined.chain(fallback).collect();
            return match crate::model::file_analysis::join_all(&all, class_order(_q)) {
                // A fallback that leaves (`X // fatal()`) is `Never`, the
                // join's identity; with no left in sight that says nothing.
                Some(t) if t.is_never() && unseen_left => ReducedValue::None,
                Some(t) if unseen_left => {
                    ReducedValue::Type(crate::model::file_analysis::join(&t, &InferredType::Unknown, class_order(_q)))
                }
                Some(t) => ReducedValue::Type(t),
                None => ReducedValue::None,
            };
        }
        // Every arm that runs gives `undef`.
        if typed.is_empty() && untyped_arms == 0 && undef_arms > 0 {
            return ReducedValue::Type(InferredType::Undef);
        }
        if typed.is_empty() {
            return ReducedValue::None;
        }
        // The arms' join; an `undef` arm makes it `Optional`.
        // TODO(brand-join): arms compare whole types, marks included, so one
        // plugin's disagreeing mark costs every other plugin's agreeing ones.
        // Agree on the unbranded base, then keep each namespace's marks the
        // arms share (docs/adr/brands.md, "Joins and the fold").
        match crate::model::file_analysis::join_return_arms(&typed, undef_arms > 0, class_order(_q)) {
            Some(t) => ReducedValue::Type(t),
            None => ReducedValue::None,
        }
    }
}

/// The arms one arity band returns, joined: an `undef` arm makes the
/// others `Optional`, and every arm `undef` is `undef`.
fn join_band(arms: Vec<InferredType>, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<InferredType> {
    let (undef, typed): (Vec<_>, Vec<_>) = arms.into_iter().partition(|t| matches!(t, InferredType::Undef));
    if typed.is_empty() {
        return (!undef.is_empty()).then_some(InferredType::Undef);
    }
    crate::model::file_analysis::join_return_arms(&typed, !undef.is_empty(), order)
}

// ---- Join fold ----

/// The value of a place where control paths rejoin: the join of what it
/// holds at the end of every arm that reaches the join. Its arms arrive
/// materialized, an untyped one as `Unknown` (`folds_every_arm`), so one
/// arm the chase could not type makes the place `Unknown` rather than
/// letting the others answer for it.
pub struct JoinFold;

impl WitnessReducer for JoinFold {
    fn name(&self) -> &str {
        "join_fold"
    }

    fn claims(&self, w: &Witness) -> bool {
        matches!(w.attachment, WitnessAttachment::Join { .. })
            && matches!(w.payload, WitnessPayload::InferredType(_))
    }

    fn reduce(&self, ws: &[&Witness], q: &ReducerQuery) -> ReducedValue {
        let arms: Vec<InferredType> = ws
            .iter()
            .filter_map(|w| match &w.payload {
                WitnessPayload::InferredType(t) => Some(t.handed_on().clone()),
                _ => None,
            })
            .collect();
        match join_arms_at(q.attachment, &arms, class_order(q)) {
            Some(t) => ReducedValue::Type(t),
            None => ReducedValue::None,
        }
    }
}

/// The arms of a join folded by the lattice join, opened where the join
/// says its writes are not all in sight. An arm that is a shared
/// part of this join (`JoinRole::names_ways`, `JoinRole::Run`) joins as the arms it holds, so the
/// width cap counts them all once, here.
pub(super) fn join_arms_at(att: &WitnessAttachment, arms: &[InferredType], order: &dyn crate::model::file_analysis::TypeOrder) -> Option<InferredType> {
    match att {
        WitnessAttachment::Join { role: super::JoinRole::EntryOpen | super::JoinRole::WritesOpen, .. } => {
            return crate::model::file_analysis::join_with_part(arms, order).map(|t| super::mutation_extension::opened(t, order));
        }
        WitnessAttachment::Join { role: super::JoinRole::Entry, .. } => {
            return crate::model::file_analysis::join_with_part(arms, order);
        }
        WitnessAttachment::Join { role, .. } if role.names_ways() || *role == super::JoinRole::Run => {
            return crate::model::file_analysis::join_part(arms, order);
        }
        _ => {}
    }
    crate::model::file_analysis::join_all(arms, order)
}

// ---- Effect fold ----

/// How a callable ends: the union of the `Ends` its arms state, from the
/// highest-priority source present, so a declaration or a plugin's
/// statement answers instead of the body's inferred arms
/// (`WitnessSource::priority`). It answers only an attachment that
/// `asks_effects`: an expression's own effect sits beside its value
/// witnesses and must never answer a type question asked of it.
pub struct EffectFold;

impl WitnessReducer for EffectFold {
    fn name(&self) -> &str {
        "effect_fold"
    }

    fn claims(&self, w: &Witness) -> bool {
        matches!(w.payload, WitnessPayload::Effect(_))
    }

    fn reduce(&self, ws: &[&Witness], q: &ReducerQuery) -> ReducedValue {
        if !q.attachment.asks_effects() {
            return ReducedValue::None;
        }
        let Some(top) = ws.iter().map(|w| w.source.priority()).max() else {
            return ReducedValue::None;
        };
        let top: Vec<&&Witness> = ws.iter().filter(|w| w.source.priority() == top).collect();
        let declared = top
            .iter()
            .any(|w| matches!(w.payload, WitnessPayload::Effect(super::types::Effect::Declared(_))));
        let ends = top.iter().fold(super::types::Ends::empty(), |acc, w| match &w.payload {
            WitnessPayload::Effect(super::types::Effect::Declared(e)) => acc | *e,
            WitnessPayload::Effect(super::types::Effect::Ends(e)) if !declared => acc | *e,
            _ => acc,
        });
        ReducedValue::Effects(ends)
    }
}

// ---- Symbol-attached return-arm fold ----
//
// Claims `SymbolReturnArm(sub_id)` attachments carrying `InferredType`
// payloads (Edges materialized into types). Each witness is one return
// arm; `join_return_arms` joins them under the query's class order.
// `Symbol(sub_id)` carries an `Edge(SymbolReturnArm(sub_id))` chain so
// consumers querying the symbol see the arm-fold answer via standard
// edge materialization.

pub struct SymbolReturnArmFold;

impl WitnessReducer for SymbolReturnArmFold {
    fn name(&self) -> &str {
        "symbol_return_arm_fold"
    }

    fn claims(&self, w: &Witness) -> bool {
        if !matches!(w.attachment, WitnessAttachment::SymbolReturnArm(_) | WitnessAttachment::ReturnArmsUnder { .. }) {
            return false;
        }
        match &w.payload {
            WitnessPayload::InferredType(_) => true,
            // `undef_arm`: the provably-undef marker (no rvalue type to
            // materialize). `value_arm`: the per-value-arm counter — an Edge
            // whose target never materializes leaves no InferredType, so the
            // all-undef gate below counts ways-out through these Facts, not
            // through the arms it managed to type.
            WitnessPayload::Fact { family, .. } => {
                family == tags::FACT_UNDEF_ARM || family == tags::FACT_VALUE_ARM
            }
            _ => false,
        }
    }

    fn reduce(&self, ws: &[&Witness], _q: &ReducerQuery) -> ReducedValue {
        let mut arms: Vec<InferredType> = Vec::new();
        let mut has_undef_arm = false;
        let mut value_arms = 0usize;
        for w in ws {
            match &w.payload {
                WitnessPayload::InferredType(t) => arms.push(t.handed_on().clone()),
                // Where the caller asks for a list, `return;` and `()` give
                // no values: an empty list, not an undef (`tags::UndefArm`).
                WitnessPayload::Fact { family, value, .. }
                    if family == tags::FACT_UNDEF_ARM
                        && _q.demand() == Some(super::CallDemand::List)
                        && tags::UndefArm::from_fact_value(value) == Some(tags::UndefArm::EmptyList) =>
                {
                    arms.push(InferredType::Sequence(crate::model::file_analysis::Seq::tuple(
                        Vec::<InferredType>::new().into(),
                        crate::model::file_analysis::ListForm::Values,
                    )));
                    value_arms += 1;
                }
                WitnessPayload::Fact { family, .. } if family == tags::FACT_UNDEF_ARM => {
                    has_undef_arm = true
                }
                WitnessPayload::Fact { family, .. } if family == tags::FACT_VALUE_ARM => {
                    value_arms += 1
                }
                _ => {}
            }
        }
        // Every way out is provably undef → the definitive bottom `Undef`,
        // not the silent `None`. `arms.is_empty()` alone would NOT justify
        // this: an untypeable value arm leaves no InferredType either, and
        // reading that as "no value arm exists" is how a sub that returns
        // something gets typed as returning nothing.
        if arms.is_empty() && has_undef_arm && value_arms == 0 {
            return ReducedValue::Type(InferredType::Undef);
        }
        // The same reading guards a typed arm that is itself undef
        // (`return $self->_log(..)` where `_log` returns nothing): with a
        // value arm left untyped, the sub may still return a value, and an
        // `Undef` answer would claim every caller's deref dies.
        if arms.len() < value_arms && arms.iter().all(|t| t.is_undef()) {
            return ReducedValue::None;
        }
        // A value arm nothing types may return any value: it joins as the
        // top, so the answer stays open (`T|…`), as every fold with an
        // untyped side does. Dropping it let a recursion's own name and an
        // undef arm close the sub to `Undef`.
        if arms.len() < value_arms {
            arms.extend(std::iter::repeat_n(InferredType::Unknown, value_arms - arms.len()));
        }
        match crate::model::file_analysis::join_return_arms(&arms, has_undef_arm, class_order(_q)) {
            Some(t) => ReducedValue::Type(t),
            None => ReducedValue::None,
        }
    }
}

/// One stored slot's value over its writes: each `InferredType` is an arm,
/// joined under the query's class order (two classes neither of which
/// inherits from the other don't join: a slot can't be both `A` and `B`).
fn agree_slot_arms(ws: &[&Witness], q: &ReducerQuery) -> ReducedValue {
    let arms: Vec<InferredType> = ws
        .iter()
        .filter_map(|w| match &w.payload {
            WitnessPayload::InferredType(t) => Some(t.handed_on().clone()),
            _ => None,
        })
        .collect();
    match crate::model::file_analysis::join_all(&arms, class_order(q)) {
        Some(t) => ReducedValue::Type(t),
        None => ReducedValue::None,
    }
}

// Sub-return delegation chains (`return other()`, `shift->method(...)`)
// are `Edge(Symbol(...))` / `Edge(Member{...})` payloads; registry
// materialization chases them, so no procedural delegation pass remains.
// `TypeProvenance::Delegation` is recorded at synthesis time by the
// emitter that pushes the Edge, and preserved across worklist iterations.

// ---- Expression reducer ----
//
// Claims `InferredType` payloads on `Expr(_)` — the unified
// expression-result attachment every rvalue publishes through. The
// walker pushes `Type(t)` directly or `Edge(target)` for resolution;
// edges are materialized by the registry before any reducer claims, so
// this reducer always sees plain types. Latest-wins: `emit_expr_witness`
// runs from multiple walk sites, so the same node may receive several
// witnesses; reading from the back picks the most recent.

pub struct ExprReturn;

impl WitnessReducer for ExprReturn {
    fn name(&self) -> &str {
        "expr_return"
    }

    fn claims(&self, w: &Witness) -> bool {
        matches!(w.attachment, WitnessAttachment::Expr(_) | WitnessAttachment::Outcome { .. })
            && matches!(w.payload, WitnessPayload::InferredType(_))
    }

    fn reduce(&self, ws: &[&Witness], _q: &ReducerQuery) -> ReducedValue {
        let mut said = ws.iter().rev().filter_map(|w| match &w.payload {
            WitnessPayload::InferredType(t) => Some(t.handed_on()),
            _ => None,
        });
        let Some(last) = said.next() else { return ReducedValue::None };
        // The last to answer wins, and a call left to the reader's index has
        // not answered yet: what was said before it stands if it never does
        // (`Foo->new`, where `Foo` may be an imported sub).
        let settled = said.find(|t| *t != last).and_then(|before| super::solver::engine::or_else(last, before));
        ReducedValue::Type(settled.unwrap_or_else(|| last.clone()))
    }
}

// ---- Symbol return reducer ----
//
// Claims plain `InferredType` payloads on `Symbol(_)` — the id-keyed
// "what does THIS sym return?" answer. Pushed by writeback (local
// subs/methods) and hand-crafted test FileAnalyses. Class-scoped
// multi-overload dispatch goes through `Member{owner, name}`
// instead. Latest wins, so a later writeback re-publish dominates;
// registered AFTER every more-precise reducer (plugin override,
// ReturnExpr arity dispatch) so those claim first. Per-arm answers route
// through `SymbolReturnArm(_)`; `Symbol(sub_id)` carries an
// `Edge(SymbolReturnArm(_))` that materializes the arm-fold answer here.

pub struct SubReturnReducer;

impl WitnessReducer for SubReturnReducer {
    fn name(&self) -> &str {
        "sub_return"
    }

    fn claims(&self, w: &Witness) -> bool {
        // `Symbol(_) + InferredType`, latest-wins. No source-tag filter
        // — the claim discriminator lives on the attachment shape.
        matches!(w.attachment, WitnessAttachment::Symbol(_))
            && matches!(w.payload, WitnessPayload::InferredType(_))
    }

    fn reduce(&self, ws: &[&Witness], _q: &ReducerQuery) -> ReducedValue {
        for w in ws.iter().rev() {
            if let WitnessPayload::InferredType(t) = &w.payload {
                return ReducedValue::Type(t.handed_on().clone());
            }
        }
        ReducedValue::None
    }
}

// ---- Class-keyed method-on-class reducer ----
//
// Claims `Member{owner, name}` carrying a plain `InferredType` —
// the class-scoped, name-keyed default return. `write_back_sub_return_types`
// publishes the primary as `Edge(Symbol(sid))` (materialized to a type
// before this reducer sees it). `ReturnExprReducer` runs first and
// handles arity-aware / receiver-relative dispatch; this fires only when
// no symbol-declarative ReturnExpr answers. Latest-wins: writeback clears
// its `local_return` / `plugin_bridge` / `inheritance` witnesses each
// fold iteration and re-publishes from current state.

pub struct MemberReturnsReducer;

impl WitnessReducer for MemberReturnsReducer {
    fn name(&self) -> &str {
        "method_on_class"
    }

    fn claims(&self, w: &Witness) -> bool {
        matches!(w.attachment, WitnessAttachment::Member { aspect: crate::model::witnesses::MemberAspect::Returns, .. })
            && matches!(w.payload, WitnessPayload::InferredType(_))
    }

    fn reduce(&self, ws: &[&Witness], _q: &ReducerQuery) -> ReducedValue {
        for w in ws.iter().rev() {
            if let WitnessPayload::InferredType(t) = &w.payload {
                return ReducedValue::Type(t.handed_on().clone());
            }
        }
        ReducedValue::None
    }
}

// Claims `TypeName(name)` carrying a plain `InferredType` — a typedef/using
// alias's resolved underlying type. The typedef site pushes the leaf value
// (`ClassName("unsigned short")`, `Numeric`) or an `Edge(TypeName(_))` for an
// alias chain; the edge is materialized before this reducer sees the list, so
// a chain resolves through the generic chase. Latest-wins. The terminal
// `ClassName(name)` fallback (unresolved alias IS a type of that name) lives
// in `query_rec_body`, not here — `reduce` only runs when a witness matched.

pub struct TypeNameReducer;

impl WitnessReducer for TypeNameReducer {
    fn name(&self) -> &str {
        "type_name"
    }

    fn claims(&self, w: &Witness) -> bool {
        matches!(w.attachment, WitnessAttachment::TypeName(_))
            && matches!(w.payload, WitnessPayload::InferredType(_))
    }

    fn reduce(&self, ws: &[&Witness], _q: &ReducerQuery) -> ReducedValue {
        for w in ws.iter().rev() {
            if let WitnessPayload::InferredType(t) = &w.payload {
                return ReducedValue::Type(t.handed_on().clone());
            }
        }
        ReducedValue::None
    }
}

// ---- Field value ----
//
// Claims `Member{owner, name, Holds}` carrying a materialized `InferredType` — the
// storage slot's value edges after `materialize` chased them: one per field
// declaration (`Edge(Variable{decl})`, whose own fold already ranked
// annotation over assignment) and one per write to a slot nothing in the
// writing file declares (`$obj->{k} = rhs`, `obj.k = rhs`). Each is an arm,
// and the arms join (`agree_slot_arms`): `$self->{h} = A->new` in one
// method and `= B->new` in another genuinely conflict.

pub struct FieldValueReducer;

impl WitnessReducer for FieldValueReducer {
    fn name(&self) -> &str {
        "field_value"
    }

    fn claims(&self, w: &Witness) -> bool {
        matches!(w.attachment, WitnessAttachment::Member { aspect: crate::model::witnesses::MemberAspect::Holds, .. })
            && matches!(w.payload, WitnessPayload::InferredType(_))
    }

    fn reduce(&self, ws: &[&Witness], q: &ReducerQuery) -> ReducedValue {
        agree_slot_arms(ws, q)
    }
}

// ---- Domain-coherence fold (int-used-as-enum) ----
//
// Claims `Member{owner, name, Holds}` carrying `DomainCompare{enum_type}` — the
// per-site evidence that a storage slot is *used as* a value of some enum.
// Folds every site project-wide: a slot mostly compared/assigned against
// one enum HAS that enum as its domain; a truly-mixed slot has none. The
// `FrameworkAwareTypeFold` pattern retargeted (observations → a folded
// verdict), here as a majority vote. Deterministic: counts collect into a
// `BTreeMap` (sorted keys) and ties break by enum name ascending, so the
// verdict never depends on witness-push order or HashMap iteration.
//
// The domain is defeasible — it refines the human surfaces (hover / the
// navigation bridge), never the storage type that flows. The flow axis
// reaches a `Holds` member only through a `ValueHop`, and `FieldValueReducer` is
// registered ahead of this fold, so a slot with a value edge answers its
// storage type before the vote is consulted; the vote itself is asked only
// by `field_domain_for_owner`, over a private bag of `DomainCompare`.

pub struct DomainCoherenceFold;

impl WitnessReducer for DomainCoherenceFold {
    fn name(&self) -> &str {
        "domain_coherence_fold"
    }

    fn claims(&self, w: &Witness) -> bool {
        matches!(w.attachment, WitnessAttachment::Member { aspect: crate::model::witnesses::MemberAspect::Holds, .. })
            && matches!(w.payload, WitnessPayload::DomainCompare { .. })
    }

    fn reduce(&self, ws: &[&Witness], _q: &ReducerQuery) -> ReducedValue {
        match domain_coherence(ws) {
            Some((domain, _count, _total)) => {
                ReducedValue::Type(InferredType::ClassName(domain.into()))
            }
            None => ReducedValue::None,
        }
    }
}

/// The coherence vote over `DomainCompare` witnesses: the dominant enum,
/// its site count, and the total, when the dominant share is a strict
/// majority over ≥2 sites; else `None`. The total counts EVERY site,
/// including `enum_type: None` counter-evidence — the denominator is the
/// slot's whole interaction story, so the enum must be a majority of all
/// uses, not of the enum-shaped subset. Deterministic (sorted counts,
/// name-ascending tie-break). Shared by the reducer and the query method
/// (which reports `confidence = count / total`).
pub fn domain_coherence(ws: &[&Witness]) -> Option<(String, usize, usize)> {
    use std::collections::BTreeMap;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut total: usize = 0;
    for w in ws {
        if let WitnessPayload::DomainCompare { enum_type } = &w.payload {
            total += 1;
            if let Some(e) = enum_type {
                *counts.entry(e.clone()).or_default() += 1;
            }
        }
    }
    if total < 2 {
        return None;
    }
    // Dominant enum: BTreeMap iterates keys ascending, and we keep the
    // incumbent on ties (`v <= best`), so the smallest-named enum wins a
    // tie — a stable, source-order-independent choice.
    let mut best: Option<(&String, usize)> = None;
    for (k, v) in &counts {
        if best.is_none_or(|(_, bv)| *v > bv) {
            best = Some((k, *v));
        }
    }
    let (dom, dom_count) = best?;
    // Mostly-agree: a strict majority. op_type shows ~99.9% coherence
    // on real op_type, so any threshold in (0.5, 0.99) fires cleanly;
    // majority is the simplest defensible line.
    if dom_count * 2 > total {
        Some((dom.clone(), dom_count, total))
    } else {
        None
    }
}

// ---- Plugin-override priority reducer ----
//
// Claims `Symbol(_)` attachments with an `InferredType` from a
// high-priority source (Plugin). When such a witness exists it
// short-circuits the symbol-return fold — overrides dominate inference.
// Registered first so its short-circuit beats every inferred fold.
//
// Kept a distinct, named reducer (rather than a branch in
// FrameworkAwareTypeFold) so (a) the `claims` predicate only fires on a
// priority>10 witness, not every Symbol+InferredType fact, and (b)
// dump-package can attribute the answer to `plugin_override` specifically.

pub struct PluginOverrideReducer;

impl WitnessReducer for PluginOverrideReducer {
    fn name(&self) -> &str {
        "plugin_override"
    }

    fn claims(&self, w: &Witness) -> bool {
        matches!(w.attachment, WitnessAttachment::Symbol(_))
            && matches!(w.payload, WitnessPayload::InferredType(_))
            && w.source.outranks_inference()
    }

    fn reduce(&self, ws: &[&Witness], _q: &ReducerQuery) -> ReducedValue {
        // Highest priority wins; ties go to the last pushed.
        let mut best: Option<(&Witness, u8)> = None;
        for w in ws {
            let pr = w.source.priority();
            match best {
                None => best = Some((*w, pr)),
                Some((_, prev)) if pr >= prev => best = Some((*w, pr)),
                _ => {}
            }
        }
        if let Some((w, _)) = best {
            if let WitnessPayload::InferredType(t) = &w.payload {
                return ReducedValue::Type(t.handed_on().clone());
            }
        }
        ReducedValue::None
    }
}

// ---- Return-expression reducer ----
//
// Claims `Symbol(_)` and `Member{...}` attachments carrying a
// `ReturnExpr(_)` payload — the symbol-declarative return machinery.
// Substitutes `q.receiver` for `Receiver`, dispatches `UnionOnArgs`
// against `q.arity_hint`, and evaluates `Operator(_)`. Registered
// before `MemberReturnsReducer` / `SubReturnReducer` so declarative
// answers dominate primary-sym writeback.
//
// Per CLAUDE.md #10: no peeking at method names, classes, or payloads
// beyond `q.receiver` / `q.arity_hint` — the sub's policy lives entirely
// in the pushed `ReturnExpr`. Highest-priority source wins, ties to
// latest-pushed, so a plugin re-publish dominates a build-time inference.

pub struct ReturnExprReducer;

impl WitnessReducer for ReturnExprReducer {
    fn name(&self) -> &str {
        "return_expr"
    }

    fn claims(&self, w: &Witness) -> bool {
        // The policy lives on the payload, not the attachment: a
        // `ReturnExpr(_)` is a deferred (receiver/arity)-relative return
        // wherever it's pushed. `Symbol(_)` / `Member{..}` carry
        // the class-keyed declarations; `Expr(_)` carries a method body's
        // own deferred return (`sub me { return $_[0] }` → `Receiver` on
        // the `$_[0]` body span), reached through the `SymbolReturnArm`
        // edge chase; `Variable{..}` carries a statement-position
        // receiver bless (`bless $obj, $class; ...; return $obj` — the
        // deferred class rides the VARIABLE so the return-arm chase
        // substitutes the call site's receiver); `Member{.., Holds}` a data member
        // typed by its class's template parameters, substituted against the
        // `ValueHop`'s receiver. Claiming these lets a self-returning method
        // substitute the call's receiver at arbitrary chain depth.
        matches!(
            w.attachment,
            WitnessAttachment::Symbol(_)
                | WitnessAttachment::Member { aspect: crate::model::witnesses::MemberAspect::Returns, .. }
                | WitnessAttachment::Expr(_)
                | WitnessAttachment::Expression(_)
                | WitnessAttachment::Variable { .. }
                | WitnessAttachment::Place(_)
                | WitnessAttachment::Member { aspect: crate::model::witnesses::MemberAspect::Holds, .. }
        ) && matches!(w.payload, WitnessPayload::ReturnExpr(_))
    }

    fn reduce(&self, ws: &[&Witness], q: &ReducerQuery) -> ReducedValue {
        // Highest-priority source wins; ties resolve to latest-pushed.
        // Variable-attached witnesses are temporal like the framework
        // fold: a bless mid-body types the variable only PAST the bless
        // site — a query before it keeps the rep answer (HashRef pre-,
        // instance post-bless).
        let temporal_gate = |w: &&Witness| !w.attachment.is_temporal() || q.point().is_none_or(|p| p.reaches(w.span.start));
        let mut best: Option<(&Witness, u8)> = None;
        for w in ws.iter().rev().filter(|w| temporal_gate(w)) {
            let pr = w.source.priority();
            match best {
                None => best = Some((*w, pr)),
                Some((_, prev)) if pr > prev => best = Some((*w, pr)),
                _ => {}
            }
        }
        let Some((w, _)) = best else {
            return ReducedValue::None;
        };
        let WitnessPayload::ReturnExpr(re) = &w.payload else {
            return ReducedValue::None;
        };
        // A stated contract that reads the shape of a stored system's free
        // receiver or argument (`ParamOf(Receiver)` on the instance a
        // reader will fill in) has no answer yet: the contract itself is the exit,
        // applied by the reader once it fills the value in. It is never
        // applied to the free value here, since a reader may pass anything.
        if projects_free_value(re, q) {
            let call = super::solver::engine::AskCall {
                question: super::solver::engine::Question::Stated(Box::new(re.clone())),
                args: q.args().passed_values(),
                arity: q.arity_hint(),
                demand: Handed { demand: q.demand(), forwarded: false },
                on_receiver: q.receiver().is_some(),
                answer: None,
                otherwise: None,
            };
            let base = q.receiver().clone().unwrap_or(InferredType::Unknown);
            return ReducedValue::Type(super::solver::engine::mint_aux(base, super::solver::engine::AuxOp::Ask(Box::new(call))));
        }
        match eval_return_expr(re, q) {
            Some(t) => ReducedValue::Type(t),
            None => ReducedValue::None,
        }
    }
}

/// Whether `re` projects a part of a value a stored system holds free (an
/// operator over the receiver or an argument a reader fills in), which
/// `eval_return_expr` cannot see into.
fn projects_free_value(re: &ReturnExpr, q: &ReducerQuery) -> bool {
    let free = |inner: &ReturnExpr| {
        matches!(eval_return_expr(inner, q), Some(InferredType::Pending { pass }) if super::solver::engine::is_free(pass))
    };
    let projects = match re {
        ReturnExpr::Operator(ParametricOp::ParamOf { of, .. }) | ReturnExpr::New(of) | ReturnExpr::Read(_, of) | ReturnExpr::As { of, .. } | ReturnExpr::When { of, .. } => free(of),
        ReturnExpr::AnyOf(_) | ReturnExpr::AllOf(_) | ReturnExpr::Refined { .. } | ReturnExpr::Filled { .. } | ReturnExpr::Picked { .. } | ReturnExpr::Under { .. } | ReturnExpr::Run { .. } => re.parts().into_iter().any(free),
        _ => false,
    };
    projects || re.parts().into_iter().any(|p| projects_free_value(p, q))
}

/// What `re` gives, any value where it says nothing.
fn or_any(re: &ReturnExpr, q: &ReducerQuery) -> InferredType {
    eval_return_expr(re, q).unwrap_or(InferredType::Unknown)
}

/// Evaluate a `ReturnExpr` against a query. Pure substitution — the only
/// context read is `q.receiver` / `q.arity_hint`. Returns `None` when:
///   - `Receiver` is encountered but `q.receiver` is `None`.
///   - No `UnionOnArgs` branch matches `q.arity_hint`.
///   - An operator's sub-expression evaluates to `None`, or to a type
///     the operator can't project (`ParamOf(NotAnInstance)` → `None`).
pub(super) fn eval_return_expr(re: &ReturnExpr, q: &ReducerQuery) -> Option<InferredType> {
    match re {
        ReturnExpr::Concrete(t) => Some(t.handed_on().clone()),
        ReturnExpr::Receiver => q.receiver().clone(),
        ReturnExpr::Arg(i) => Some(*i as usize).filter(|i| *i < q.arg_shape().by_place().len()).and_then(|i| q.arg(i).cloned()),
        // The registry resolves `Of` before reducing; one left here had no answer.
        ReturnExpr::Of(_) => None,
        // Resolved by the registry against the call it binds; one left here
        // had no call, and the window answers as it would without one.
        ReturnExpr::Passed { .. } => None,
        // Resolved by the registry under the call it reads; one left here was
        // read outside one.
        ReturnExpr::Called(_) => None,
        // Resolved by the registry; one left here says no more than is declared.
        ReturnExpr::Filled { says, .. } => eval_return_expr(says, q),
        // Resolved by the registry; one left here is of no such class.
        ReturnExpr::As { .. } => None,
        // Resolved by the registry; one left here runs nothing it can read.
        ReturnExpr::Run { .. } => None,
        ReturnExpr::ReceiverOr(fallback) => Some(q.receiver().clone().unwrap_or_else(|| fallback.handed_on().clone())),
        // A class's name stands for the class: `bless {}, ref $x` is `$x`'s
        // class. A string that spells no class known here names no value.
        ReturnExpr::New(inner) => {
            eval_return_expr(inner, q).and_then(InferredType::new_object)
        }
        ReturnExpr::AnyOf(arms) => {
            let arms = arms.iter().map(|a| eval_return_expr(a, q)).collect::<Option<Vec<_>>>()?;
            crate::model::file_analysis::join_all(&arms, class_order(q))
        }
        ReturnExpr::Refined { says, under } => match (eval_return_expr(says, q), eval_return_expr(under, q)) {
            (Some(s), Some(u)) => Some(crate::model::file_analysis::refined(&s, &u, class_order(q))),
            (s, u) => u.or(s),
        },
        ReturnExpr::Under { of, bound, evidence } => {
            let bound = eval_return_expr(bound, q).filter(InferredType::is_known);
            match eval_return_expr(of, q).filter(InferredType::is_known) {
                Some(t) => Some(evidence.held_under(t, || bound, class_order(q))),
                None => bound,
            }
        }
        ReturnExpr::Given { takes, default } => match q.given(takes) {
            Given::Value(t) => Some(t),
            Given::Nothing => default.as_ref().map(|d| or_any(d, q)),
            Given::Untold => Some(InferredType::Unknown),
        },
        ReturnExpr::Read(what, of) => {
            let t = eval_return_expr(of, q)?;
            match what {
                ValueRead::Element => t.any_element(class_order(q)),
                // An empty one says nothing of the keys it will have.
                ValueRead::Key if t.holds_no_entry() => None,
                ValueRead::Key => t.any_key(class_order(q)),
                ValueRead::Set => t.without_undef(),
                ValueRead::Object => t.named_object(class_order(q)),
            }
        }
        ReturnExpr::Picked { picks, otherwise } => {
            let picks: Vec<_> = picks.iter().filter_map(|p| eval_return_expr(p, q)).collect();
            let otherwise = or_any(otherwise, q);
            let picked = crate::model::file_analysis::join_all(&picks, class_order(q)).filter(|t| t.is_known());
            Some(match picked {
                Some(t) if fit(&t, &otherwise, class_order(q)) != Fit::No => t,
                _ => otherwise,
            })
        }
        ReturnExpr::AllOf(parts) => {
            let objects = parts.iter().filter_map(|p| eval_return_expr(p, q)).filter(|t| t.is_object());
            InferredType::all_of(objects.collect(), class_order(q))
        }
        ReturnExpr::When { of, is, then, otherwise } => {
            let goes = passes(&or_any(of, q), |of| match is {
                ArgTest::NamesClass => names_class(of),
                // A class's name reads as the class, so which of the two a
                // value is does not show.
                ArgTest::Is(t) if t.handed_on().is_string() && of.is_object() => Fit::Undecided,
                ArgTest::Is(t) => fit(of, t.handed_on(), class_order(q)),
                ArgTest::Among(t) => match fit(of, t.handed_on(), class_order(q)) {
                    Fit::No => Fit::No,
                    _ => Fit::Undecided,
                },
                ArgTest::Unread => Fit::Undecided,
            });
            let branch = |e: &ReturnExpr| or_any(e, q);
            Some(match goes {
                Fit::Yes => branch(then),
                Fit::No => branch(otherwise),
                Fit::Undecided => crate::model::file_analysis::join(&branch(then), &branch(otherwise), class_order(q)),
            })
        }
        // A slot is open until the whole program vouches for every writer,
        // as a `$self->{k}` read of it is: what the writes seen hold AND `…`.
        ReturnExpr::StoredDefault(inner) => Some(match eval_return_expr(inner, q).filter(|t| !t.is_undef()) {
            Some(t) => crate::model::file_analysis::join(&super::read_from_store(t, class_order(q)), &InferredType::Unknown, class_order(q)),
            None => InferredType::Unknown,
        }),
        ReturnExpr::Constrained(inner) => eval_return_expr(inner, q).and_then(|t| t.constrained_inner().cloned()),
        ReturnExpr::Operator(op) => match op {
            ParametricOp::ParamOf { index, of } => {
                // The receiver's i-th type argument. Only a template
                // `Instance` carries the positional-arg axis; anything
                // else has no i-th parameter, so → `None` (a bare
                // `ClassName(Box)` receiver honestly can't answer what
                // `T` is).
                match eval_return_expr(of, q)? {
                    InferredType::Parametric(ParametricType::Instance { args, .. }) => {
                        args.get(*index as usize).cloned()
                    }
                    _ => None,
                }
            }
            ParametricOp::InstanceOf { of, args } => {
                let args = args.iter().map(|a| eval_return_expr(a, q)).collect::<Option<Vec<_>>>()?;
                eval_return_expr(of, q)?.with_type_args(&args, class_order(q))
            }
            ParametricOp::ListOf(of) => Some(InferredType::list_of(eval_return_expr(of, q)?, ListForm::Ref)),
            ParametricOp::MapOf(of) => {
                Some(InferredType::map_of(eval_return_expr(&of.0, q)?, eval_return_expr(&of.1, q)?, ListForm::Ref))
            }
            ParametricOp::CallableOf { parts, form } => {
                Some(InferredType::callable_type(parts.iter().map(|p| or_any(p, q)).collect(), form.clone()))
            }
        },
        ReturnExpr::UnionOnArgs { branches } => {
            // A count picks the first guard that admits it; every arm under
            // that same guard can return there (`return undef unless $h;
            // return join …`), so they join. A broader guard after it is a
            // fall-through the picked one already left by.
            let band = |picked: Option<ArgGuard>| {
                let picked = picked?;
                let arms: Option<Vec<InferredType>> =
                    branches.iter().filter(|(g, _)| *g == picked).map(|(_, sub)| eval_return_expr(sub, q)).collect();
                join_band(arms?, class_order(q))
            };
            // A call past an unmeasured list may take the branch of any count
            // it may have, so what each returns joins. One nothing types
            // leaves the answer open beside the rest, never out of it.
            match q.arity_hint().with_object(q.receiver().is_some()).picked(branches.iter().map(|(g, _)| *g))[..] {
                [] => {}
                [picked] => return band(picked),
                ref several => {
                    let bands: Vec<_> = several.iter().map(|g| band(*g)).collect();
                    if bands.iter().all(Option::is_none) {
                        return None;
                    }
                    return join_band(bands.into_iter().map(|t| t.unwrap_or(InferredType::Unknown)).collect(), class_order(q));
                }
            }
            // No call asks (introspection / class-keyed lookup with no
            // call site): prefer the `Any` arm (the union's catch-all),
            // else fall back to the bare call's (the typical primary for Mojo
            // `has` getter+writer pairs and DBIC accessors). Keeps
            // per-call-site dispatch strict while answering introspection.
            // TODO(no-arity-case-terms): a hint-less read is a dependent
            // answer and picks one arm by convention. Rule (Veesh
            // 2026-12-10): answer a case term over arity, one arm per band
            // (`0 args: String; 1+: Mojo::Parameters`), once the receiver
            // algebra's case terms exist.
            for (guard, sub) in branches {
                if matches!(guard, ArgGuard::Any) {
                    return eval_return_expr(sub, q);
                }
            }
            // A sub with one arm is asked for that arm (a Mojo writer).
            if let [(_, only)] = &branches[..] {
                return eval_return_expr(only, q);
            }
            for (guard, sub) in branches {
                if guard.takes_a_bare_call() {
                    return eval_return_expr(sub, q);
                }
            }
            None
        }
    }
}
